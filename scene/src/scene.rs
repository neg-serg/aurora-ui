// SPDX-License-Identifier: MPL-2.0
//! CPU-side draw data: a vertex format every UI pipeline shares, batching, and the
//! glyph atlas packer. Nothing in here touches Vulkan.

/// The glyph atlas is a single R8 sheet. It grew to 2048x2048 when the type scale did: 11-27 px
/// across two faces plus full Cyrillic is more coverage than 2048x1024 holds, and an atlas that
/// overflows does not fail — it silently drops glyphs, which read as tofu boxes in the middle of
/// a duration or a percentage.
pub const ATLAS_W: u32 = 2048;
pub const ATLAS_H: u32 = 2048;
pub const MAX_VERTICES: usize = 1 << 19;

/// One vertex layout for the whole UI: position in pixels, uv, two colours (gradient
/// endpoints) and shape parameters. Keeping a single layout means one vertex buffer and
/// one vertex shader; only the fragment stage differs per pipeline.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct Vertex {
    pub pos: [f32; 2],
    pub uv: [f32; 2],
    pub color: [f32; 4],
    pub color2: [f32; 4],
    /// x: corner radius px, y/z: quad size px, w: the primitive's own channel — a shadow's blur,
    /// the cover array's layer, or the image pipeline's fill flag.
    pub params: [f32; 4],
}

pub const VERTEX_SIZE: usize = std::mem::size_of::<Vertex>();

/// sRGB -> linear for one channel. Colours are authored as sRGB (the hex values in the theme),
/// while the swapchain format is SRGB: without this conversion the driver would encode them a
/// second time and the whole UI would look washed out.
fn lin_channel(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// sRGB triple/quad -> linear, alpha untouched.
pub fn linear(c: [f32; 4]) -> [f32; 4] {
    [lin_channel(c[0]), lin_channel(c[1]), lin_channel(c[2]), c[3]]
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Shape,
    Text,
    Image,
    /// A spectrogram: an 8-bit image of levels over time, painted through a four-stop ramp
    /// supplied by the host.
    Waterfall,
    /// A full-screen procedural background: tunnel or plasma.
    Effect,
    /// One row-sized album cover, sampled from a layer of the cover array.
    Cover,
    /// One face of an album's jewel case: an arbitrary quad of the cover array whose `uv` is
    /// projective. The host can draw an album as a box — a front, a spine and a top edge — so
    /// the picture is no longer a rectangle on the screen and the four corners are the only honest
    /// description of it.
    Jewel,
    /// A studio backdrop: one full-pane quad of a procedural wall and floor.
    /// Every pixel of it is a smooth gradient or a receding grid, so it is the one large surface where
    /// coarse fragment shading costs nothing the eye can see.
    Stage,
    /// The same stage at the device's **coarse fragment shading rate**. Devices without
    /// `VK_KHR_fragment_shading_rate` draw it through the full-rate pipeline; the kind exists so
    /// the drawing can say which tier the backdrop belongs to.
    StageCoarse,
}

impl Kind {
    /// The stable number used by draw-list serializers and renderers.
    ///
    /// Written out instead of cast from the discriminant: the wire number is a contract with
    /// external consumers, so a new kind must fail to compile here — a silent renumber would make
    /// a consumer draw one surface through another's shader.
    pub fn wire(self) -> u32 {
        match self {
            Kind::Shape => 0,
            Kind::Text => 1,
            Kind::Image => 2,
            // 3 was the frosted slab, retired with the material. The number is not reused: external
            // consumers switch on these values, and a reused wire number would make an old consumer
            // draw one surface through another's shader.
            Kind::Waterfall => 4,
            Kind::Effect => 5,
            // 6 was the wallpaper's mesh, retired with the wallpaper. The number is not reused:
            // external consumers switch on these values, and a reused wire number would make an old
            // consumer draw one surface through another's shader.
            Kind::Cover => 7,
            Kind::Jewel => 8,
            Kind::Stage => 9,
            // 9 on the wire too, on purpose: a consumer without fragment-shading-rate control
            // draws both tiers through the same shader and cannot tell them apart.
            // The kind still exists on this side because the drawing names the tier it asked for.
            Kind::StageCoarse => 9,
        }
    }

    /// The inverse of [`Kind::wire`], for consumers that decode serialized draw lists. The
    /// deliberate `Stage`/`StageCoarse` pair shares 9 and decodes to the full-rate tier, which uses
    /// the same shader; the retired numbers (3, 6) are refused instead of being folded into a
    /// neighbouring surface.
    pub fn from_wire(number: u32) -> Option<Kind> {
        Some(match number {
            0 => Kind::Shape,
            1 => Kind::Text,
            2 => Kind::Image,
            4 => Kind::Waterfall,
            5 => Kind::Effect,
            7 => Kind::Cover,
            8 => Kind::Jewel,
            9 => Kind::Stage,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Batch {
    pub kind: Kind,
    pub first: u32,
    pub count: u32,
    /// Scissor rect in *device* pixels: x, y, w, h. Clipping changes break batching.
    pub scissor: Option<[f32; 4]>,
}

/// One face of a jewel case, as the CPU's projection left it: four screen corners and the
/// projective mapping of the cover's own `uv` onto them.
///
/// A quad drawn by `cover` is affine — its two triangles interpolate `uv` linearly in screen space,
/// which is right for a rectangle and wrong for a plane seen in perspective: a rotated sleeve would
/// show its picture bent along the triangle's diagonal. A rasterizer interpolates *any* attribute
/// linearly in screen space, so the correction is arithmetic on the CPU side: each corner's
/// `uv` is divided by its view depth here, and the fragment stage divides by the interpolated
/// reciprocal again. No new vertex format, no geometry subdivision, one triangle pair.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Projected {
    /// Corners in logical units, in the order `[top-left, top-right, bottom-right, bottom-left]`
    /// of the face's own `uv`. They are outset by [`Projected::border`] of a pixel, so the
    /// fragment stage has a place to put the *outside* half of the edge's coverage; the geometry
    /// is watertight against its neighbours because every face overlaps them by the same half-pixel.
    pub corners: [[f32; 2]; 4],
    /// How far the corners stand outside the face's true edge, in the face's own `uv` units: the
    /// `u` and `v` inset that turns the geometry's `[0,1]` range into the picture's. The shader's
    /// coverage ramp is centred on `uv = 0`, so the visible edge of the case is still the true one.
    pub border: [f32; 2],
    /// Reciprocal view depth at each corner (same order). `1` is the depth of a face that is not
    /// tilted relative to the camera; the ratio is all the shader needs.
    pub inv_w: [f32; 4],
    /// The sub-rectangle of the cover this face samples: `u0, v0, du, dv`. A spine can show a
    /// thin strip of the artwork instead of a squeezed copy of the whole sleeve.
    pub tex: [f32; 4],
    /// How much of the sleeve is sampled: `1` the picture, `0` a flat fill (the case's own body).
    pub blend: f32,
    /// Whether this face is the floor's **reflection** of another face: the one print the shader
    /// samples a mip down, dims and cools. The CPU draws it under the case; the case itself is a
    /// print, not a mirror.
    pub mirror: bool,
    /// How much light this face gets at its two `u` edges, 0..1: the front of a case is lit, and
    /// its spine stands in its own shade and turns away from the light across its width. The
    /// vertex colours interpolate the pair, so a folded spine is one quad with two shades — the
    /// gradient is the light, not a second picture.
    pub shade: [f32; 2],
    /// How opaque the face is at its top and bottom edge (`uv.y = 0` and `1`). One and one for a
    /// case; the floor's reflection fades from the contact line into the distance.
    pub fade: [f32; 2],
}

/// One spectrogram: its size in cells, its levels (row-major, oldest row first) and the ramp that
/// turns a level into a colour.
#[derive(Clone, Debug, PartialEq)]
pub struct Waterfall {
    pub width: u32,
    pub height: u32,
    /// Shared so a cached plot is cloned by reference: a frame builds several curve layers and
    /// each one is copied into the tree and the draw list, which at native resolution is megabytes.
    pub levels: std::sync::Arc<Vec<u8>>,
    /// The picture's identity when it survives across frames (a cached EQ plot). Zero means the
    /// producer makes a fresh picture and the GPU compares the pixels.
    pub stamp: u64,
    /// Four stops from the quietest to the loudest, already linear (the renderer's convention).
    pub ramp: [[f32; 4]; 4],
    /// Blend this picture over what is under it, using the level as alpha. An opaque waterfall
    /// (a spectrogram, the old curve picture) ignores the level for coverage; the EQ's curve
    /// layers use it so several colours can stack over one grid.
    pub transparent: bool,
}

pub struct DrawList {
    pub vertices: Vec<Vertex>,
    pub batches: Vec<Batch>,
    /// The pictures a frame carries: a waterfall is the one primitive whose payload is pixels
    /// rather than geometry, so the list holds them beside its vertices and a batch points at one
    /// by index (`params.x`). At most a couple per frame — one per spectrum plugin.
    pub waterfalls: Vec<Waterfall>,
    clip: Option<[f32; 4]>,
    /// Device pixels per logical unit: exactly the ratio the vertex shader divides by
    /// (`physical extent / resolution`). The list is *authored* in logical units — the layout's
    /// own space, so the same numbers describe the frame at every scale — and *uploaded* in
    /// device pixels: every edge is rounded onto this grid here. That is what keeps a hairline
    /// one device pixel wide at 1.25x, 1.5x and 2x, and what makes two neighbouring rects share
    /// an edge instead of overlapping it by a fraction of a pixel.
    scale: f32,
}

impl Default for DrawList {
    fn default() -> Self {
        Self::new()
    }
}

impl DrawList {
    pub fn new() -> Self {
        Self {
            vertices: Vec::with_capacity(8192),
            batches: Vec::with_capacity(256),
            waterfalls: Vec::new(),
            clip: None,
            scale: 1.0,
        }
    }

    /// Set the logical -> device ratio this list snaps to. Called once per frame, before any
    /// primitive is pushed; the shader gets the physical extent as its resolution, so the
    /// vertices below are already final device pixels.
    pub fn set_scale(&mut self, scale: f32) {
        self.scale = scale.max(0.5);
    }

    /// Device pixels per logical unit, for the one caller that has to read a vertex back: the
    /// renderer records where an icon's ink landed, and the dump is in logical units like every
    /// other record.
    pub fn scale(&self) -> f32 {
        self.scale
    }

    /// Snap one logical coordinate to the device grid.
    fn dev(&self, v: f32) -> f32 {
        (v * self.scale).round()
    }

    /// Logical rect -> device (x, y, w, h). Both *edges* are rounded rather than the size, so
    /// adjacent rects land on one shared edge; a rect whose width would round away keeps one
    /// pixel, because a border that vanishes is worse than one that is a pixel wide.
    fn dev_rect(&self, x: f32, y: f32, w: f32, h: f32) -> (f32, f32, f32, f32) {
        let (x0, y0) = (self.dev(x), self.dev(y));
        let x1 = self.dev(x + w).max(x0 + if w > 0.0 { 1.0 } else { 0.0 });
        let y1 = self.dev(y + h).max(y0 + if h > 0.0 { 1.0 } else { 0.0 });
        (x0, y0, x1 - x0, y1 - y0)
    }

    /// A radius or blur in device pixels: the same physical softness at every scale.
    fn dev_len(&self, v: f32) -> f32 {
        (v * self.scale).round()
    }

    pub fn clear(&mut self) {
        self.vertices.clear();
        self.batches.clear();
        self.waterfalls.clear();
        self.clip = None;
    }

    fn push(&mut self, kind: Kind, quad: [Vertex; 6]) {
        let first = self.vertices.len() as u32;
        // The host's vertex buffer is exactly this many vertices; a frame that outgrows it is a
        // buffer copy past its end, not a dropped batch. Debug builds (tests, captures) fail here
        // with the number, which is the only place a frame can say how big it got.
        debug_assert!(
            self.vertices.len() + quad.len() <= MAX_VERTICES,
            "vertex budget exceeded: {} + {} > {MAX_VERTICES}",
            self.vertices.len(),
            quad.len()
        );
        self.vertices.extend_from_slice(&quad);
        let clip = self.clip;
        match self.batches.last_mut() {
            Some(b) if b.kind == kind && b.scissor == clip && b.first + b.count == first => b.count += 6,
            _ => self.batches.push(Batch {
                kind,
                first,
                count: 6,
                scissor: clip,
            }),
        }
    }

    fn quad(
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        color: [f32; 4],
        color2: [f32; 4],
        params: [f32; 4],
    ) -> [Vertex; 6] {
        let (x1, y1) = (x + w, y + h);
        let (color, color2) = (linear(color), linear(color2));
        let v = |px: f32, py: f32, u: f32, vv: f32| Vertex {
            pos: [px, py],
            uv: [u, vv],
            color,
            color2,
            params,
        };
        [
            v(x, y, 0.0, 0.0),
            v(x1, y, 1.0, 0.0),
            v(x1, y1, 1.0, 1.0),
            v(x, y, 0.0, 0.0),
            v(x1, y1, 1.0, 1.0),
            v(x, y1, 0.0, 1.0),
        ]
    }

    /// Flat rectangle (radius 0, no gradient).
    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: [f32; 4]) {
        let (x, y, w, h) = self.dev_rect(x, y, w, h);
        self.push(
            Kind::Shape,
            Self::quad(x, y, w, h, color, color, [0.0, w, h, 0.0]),
        );
    }

    /// Vertical gradient rectangle.
    pub fn gradient(&mut self, x: f32, y: f32, w: f32, h: f32, top: [f32; 4], bottom: [f32; 4]) {
        let (x, y, w, h) = self.dev_rect(x, y, w, h);
        self.push(Kind::Shape, Self::quad(x, y, w, h, top, bottom, [0.0, w, h, 0.0]));
    }

    /// Rounded rectangle, optionally with a vertical gradient.
    pub fn rounded(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, top: [f32; 4], bottom: [f32; 4]) {
        let (x, y, w, h) = self.dev_rect(x, y, w, h);
        // A radius larger than half the box inverts the SDF, so it is clamped *after* snapping:
        // the shape is evaluated in device pixels, next to the edges it rounds.
        let r = self.dev_len(radius).min(w.min(h) * 0.5);
        self.push(Kind::Shape, Self::quad(x, y, w, h, top, bottom, [r, w, h, 0.0]));
    }

    /// A procedural background quad. `mode` selects the renderer's effect (0 flat, 1 tunnel, 2
    /// plasma, 3 a seven-segment readout, 4 the vote mark, 6-12 the family marks), `scale` is the
    /// effect's own frequency knob (cell size, tunnel scale) and `intensity` blends it in (0 = the
    /// flat ground colour, 1 = full strength). The host chooses the effect; the frame has no
    /// wallpaper of its own.
    ///
    /// `radius` is the plate's corner radius in logical pixels; the shader masks itself with it,
    /// so a field painted under a rounded panel has the panel's silhouette instead of a rectangle.
    /// Zero for a pass that has no plate to round.
    ///
    /// The four `params` slots are packed to match the fragment shader exactly — `.x` mode,
    /// `.y` scale, `.z` radius (device pixels), `.w` intensity — because the shader was written
    /// against that contract; the usual "radius, width, height, blur" meaning of the slot does
    /// not apply to a full-screen quad.
    #[allow(clippy::too_many_arguments)]
    pub fn effect(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        mode: f32,
        scale: f32,
        intensity: f32,
        radius: f32,
        tint: [f32; 4],
        tint2: [f32; 4],
    ) {
        let (x, y, w, h) = self.dev_rect(x, y, w, h);
        // Device pixels: the shader works in them, and the list is authored in logical units.
        let radius = radius * self.scale;
        self.push(
            Kind::Effect,
            Self::quad(x, y, w, h, tint, tint2, [mode, scale, radius, intensity]),
        );
    }

    /// A solid quad with four arbitrary corners: one face of a projected box.
    ///
    /// The shape pipeline evaluates its rounded-box SDF in the quad's own uv metric, so with a
    /// radius of zero the inside test is exact for **any affine image of the unit square** — a
    /// parallelogram in screen space, which is what a face of a box is once its model matrix has
    /// been applied on the CPU. An affine face therefore needs no extra shader, pipeline or new
    /// [`Kind`]: the corners ride the vertices and the shape fragment stage still paints a rectangle
    /// of radius zero. The one thing it loses is a *Euclidean* edge width on a skewed face; the
    /// antialiasing band is measured in the face's own units, which at practical skews is under one
    /// pixel of difference.
    ///
    /// The corners are in *logical* units and are given in the order
    /// `[top-left, top-right, bottom-right, bottom-left]` of the face's own uv. Each one is
    /// snapped on its own: two faces that share an edge snap it the same way, so no crack opens
    /// between them.
    ///
    /// `top` is the ink at `uv.y = 0`, `bottom` at `uv.y = 1`, so a face is shaded along its own
    /// vertical axis. Colours are sRGB, like every other primitive here (the `quad` path
    /// linearises them).
    pub fn facet(&mut self, corners: [[f32; 2]; 4], top: [f32; 4], bottom: [f32; 4]) {
        self.facet_linear(corners, linear(top), linear(bottom));
    }

    /// [`DrawList::facet`] with the two inks already linear.
    ///
    /// The voxel viewer emits ten thousand faces a frame out of one ramp, and the ramp's stops are
    /// converted once per frame: a `powf` per channel per face would be the most expensive thing in
    /// the frame by an order of magnitude.
    pub fn facet_linear(&mut self, corners: [[f32; 2]; 4], top: [f32; 4], bottom: [f32; 4]) {
        let snapped: [[f32; 2]; 4] = corners.map(|c| [self.dev(c[0]), self.dev(c[1])]);
        // The shader only uses the size to place the SDF; radius zero makes the shape exact
        // whatever the number is, and the clamp keeps an edge-on face from dividing by zero.
        let side = |a: [f32; 2], b: [f32; 2]| (b[0] - a[0]).hypot(b[1] - a[1]).max(1.0);
        let w = side(snapped[0], snapped[1]);
        let h = side(snapped[0], snapped[3]);
        let vertex = |index: usize, u: f32, v: f32| Vertex {
            pos: snapped[index],
            uv: [u, v],
            color: top,
            color2: bottom,
            params: [0.0, w, h, 0.0],
        };
        self.push(
            Kind::Shape,
            [
                vertex(0, 0.0, 0.0),
                vertex(1, 1.0, 0.0),
                vertex(2, 1.0, 1.0),
                vertex(0, 0.0, 0.0),
                vertex(2, 1.0, 1.0),
                vertex(3, 0.0, 1.0),
            ],
        );
    }

    /// One face of a jewel case: a projected quad of a cover-array layer.
    ///
    /// The face is described by [`Projected`] — four corners in logical units, the uv border the
    /// coverage ramp needs, the reciprocal depth at each corner and the sub-rectangle of the sleeve
    /// it shows — and the vertices carry the corner uv *divided* by that depth, so the fragment
    /// stage can undo the division and get a projective texture map out of two triangles.
    ///
    /// Unlike every other primitive here the corners are **not** snapped: a snapped corner quantises
    /// the silhouette to whole pixels, which is exactly what the fragment stage's coverage ramp is
    /// there to smooth out. The sub-pixel position is the antialiasing.
    pub fn jewel(&mut self, face: Projected, layer: u32, tint: [f32; 4]) {
        let scale = self.scale;
        let snapped: [[f32; 2]; 4] = face.corners.map(|c| [c[0] * scale, c[1] * scale]);
        // The face's own light: the spine of a case stands away from the source, the front takes
        // it, and the two `u` edges differ when the face is a fold. The tint is linear and the
        // shade multiplies it there, so the gradient is light falling off a surface rather than a
        // second print.
        let tint = linear(tint);
        let light = |u_side: usize| face.shade[u_side].clamp(0.0, 1.0);
        // The corners are the *outset* geometry; the uv they carry runs from `-border` to
        // `1 + border`, which puts the face's true edge back on `uv = 0` and gives the fragment
        // stage a half-pixel of rendered geometry outside it for the coverage ramp.
        let (bu, bv) = (face.border[0], face.border[1]);
        let vertex = |index: usize, u: f32, v: f32| Vertex {
            pos: snapped[index],
            uv: [u * face.inv_w[index], v * face.inv_w[index]],
            // The alpha is the face's tint *and* its fade: a reflection is opaque at the contact
            // line and transparent at the far end, and the interpolation between the two v edges
            // is the gradient. The colour is the tint times the light of the `u` edge this corner
            // is on, so a fold shades across its width (corners 0 and 3 sit on `u = 0`).
            color: [
                tint[0] * light(if index == 0 || index == 3 { 0 } else { 1 }),
                tint[1] * light(if index == 0 || index == 3 { 0 } else { 1 }),
                tint[2] * light(if index == 0 || index == 3 { 0 } else { 1 }),
                tint[3] * if v > 0.5 { face.fade[1] } else { face.fade[0] },
            ],
            // The texture rectangle, raw: a colour would be linearised, and these are addresses.
            color2: face.tex,
            params: [
                face.inv_w[index],
                layer as f32,
                face.blend,
                if face.mirror { 1.0 } else { 0.0 },
            ],
        };
        self.push(
            Kind::Jewel,
            [
                vertex(0, -bu, -bv),
                vertex(1, 1.0 + bu, -bv),
                vertex(2, 1.0 + bu, 1.0 + bv),
                vertex(0, -bu, -bv),
                vertex(2, 1.0 + bu, 1.0 + bv),
                vertex(3, -bu, 1.0 + bv),
            ],
        );
    }

    /// The carousel's studio: one procedural wall-and-floor quad behind the fan.
    ///
    /// `params` is the fragment stage's own block: `x` the horizon (0..1 of the quad), `y`/`z` the
    /// fan's centre in the quad's coordinates, `w` its aspect. `wall` and `light` are linear colours
    /// (the caller hands over theme tokens), and `coarse` asks for the device's 2x2 shading rate —
    /// the one surface in the app where that is invisible by construction, because every pixel of
    /// the stage is a gradient or a receding grid.
    pub fn stage(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        wall: [f32; 4],
        light: [f32; 4],
        params: [f32; 4],
        coarse: bool,
    ) {
        let (x, y, w, h) = self.dev_rect(x, y, w, h);
        self.push(
            if coarse { Kind::StageCoarse } else { Kind::Stage },
            Self::quad(x, y, w, h, wall, light, params),
        );
    }

    /// A spectrogram: one quad, `image` uploaded once by the renderer, the ramp in the vertex.
    ///
    /// Unlike every other primitive here the payload is pixels, so the list carries them beside the
    /// vertices and the quad points at them through `params.x`. One quad, one texture, one draw:
    /// the alternative — a rectangle per cell — is forty thousand primitives for a picture the GPU
    /// can make in one fetch.
    pub fn waterfall(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        image: Waterfall,
        tint: [f32; 4],
        tint2: [f32; 4],
    ) {
        let (x, y, w, h) = self.dev_rect(x, y, w, h);
        let index = self.waterfalls.len() as f32;
        let transparent = image.transparent;
        self.waterfalls.push(image);
        // `params`: x = the image's index in this list, y/z = its size in cells, w = unused.
        let (cw, ch) = (
            self.waterfalls.last().map(|i| i.width).unwrap_or(1) as f32,
            self.waterfalls.last().map(|i| i.height).unwrap_or(1) as f32,
        );
        self.push(
            Kind::Waterfall,
            Self::quad(
                x,
                y,
                w,
                h,
                tint,
                tint2,
                [index, cw, ch, if transparent { 1.0 } else { 0.0 }],
            ),
        );
    }

    /// Soft shadow: a rounded rect whose alpha fades out over `blur` px outside the edge.
    ///
    /// The radius is clamped *after* snapping, exactly like `rounded`: a radius larger
    /// than half the box inverts the SDF, and the three callers that did clamp were the ones that
    /// remembered, which is not a rule — it is a coincidence waiting to end.
    pub fn shadow(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, blur: f32, alpha: f32) {
        let (x, y, w, h) = self.dev_rect(x, y, w, h);
        let r = self.dev_len(radius).min(w.min(h) * 0.5);
        let b = self.dev_len(blur).max(1.0);
        let c = [0.0, 0.0, 0.0, alpha];
        self.push(Kind::Shape, Self::quad(x, y, w, h, c, c, [r, w, h, b]));
    }

    /// Soft coloured halo: same SDF as `shadow`, but with an explicit colour (accent glows).
    pub fn glow(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, blur: f32, color: [f32; 4]) {
        let (x, y, w, h) = self.dev_rect(x, y, w, h);
        let (r, b) = (self.dev_len(radius), self.dev_len(blur).max(1.0));
        self.push(Kind::Shape, Self::quad(x, y, w, h, color, color, [r, w, h, b]));
    }

    /// Textured rounded quad (album art). `tint` multiplies the texture; alpha fades it.
    pub fn image(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, tint: [f32; 4]) {
        self.image_quad(x, y, w, h, radius, tint, false);
    }

    /// The same quad, **filled**: the picture is sampled through the centred sub-rect that has the
    /// box's aspect, so it crops at its edges instead of being squeezed into a box of another shape
    /// — `PreserveAspectFit` against `PreserveAspectCrop`. The texture's own shape is the shader's
    /// to know (`textureSize`), and `params.w` is the flag: the image pipeline leaves it at zero,
    /// which is what `image` writes and what `cover` spends on the layer index instead.
    pub fn image_fill(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, tint: [f32; 4]) {
        self.image_quad(x, y, w, h, radius, tint, true);
    }

    fn image_quad(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, tint: [f32; 4], fill: bool) {
        let (x, y, w, h) = self.dev_rect(x, y, w, h);
        let r = self.dev_len(radius).min(w.min(h) * 0.5);
        let flag = if fill { 1.0 } else { 0.0 };
        self.push(Kind::Image, Self::quad(x, y, w, h, tint, tint, [r, w, h, flag]));
    }

    /// One layer of the cover array: `layer` rides in `params.w`, which the image pipeline
    /// leaves at zero, and `uv` stays the quad's own 0..1 so the cover fragment stage's
    /// rounded-corner SDF keeps working. `tint` multiplies the picture, alpha fades it.
    pub fn cover(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, layer: u32, tint: [f32; 4]) {
        let (x, y, w, h) = self.dev_rect(x, y, w, h);
        let r = self.dev_len(radius).min(w.min(h) * 0.5);
        self.push(
            Kind::Cover,
            Self::quad(x, y, w, h, tint, tint, [r, w, h, layer as f32]),
        );
    }

    /// Raw glyph quad: `uv` are atlas coordinates, colour is flat. The bitmap was rasterised at
    /// the device scale, so its width and height are already whole device pixels: snapping the
    /// two edges keeps them exactly that, and the glyph lands 1:1 on the surface instead of
    /// being resampled.
    pub fn glyph(&mut self, x: f32, y: f32, w: f32, h: f32, uv: [f32; 4], color: [f32; 4]) {
        self.glyph_weighted(x, y, w, h, uv, color, 0.0);
    }

    /// The same glyph quad with its own coverage gamma: a bold run carries the value in the
    /// vertex, while `0.0` means "the frame's gamma" for every ordinary glyph. One channel, no
    /// second pass and no extra draw call.
    pub fn glyph_weighted(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        uv: [f32; 4],
        color: [f32; 4],
        gamma: f32,
    ) {
        let (x, y, w, h) = self.dev_rect(x, y, w, h);
        let (x1, y1) = (x + w, y + h);
        let (u0, v0, u1, v1) = (uv[0], uv[1], uv[2], uv[3]);
        let c = linear(color);
        let v = |px: f32, py: f32, u: f32, vv: f32| Vertex {
            pos: [px, py],
            uv: [u, vv],
            color: c,
            color2: c,
            params: [gamma, 0.0, 0.0, 0.0],
        };
        self.push(
            Kind::Text,
            [
                v(x, y, u0, v0),
                v(x1, y, u1, v0),
                v(x1, y1, u1, v1),
                v(x, y, u0, v0),
                v(x1, y1, u1, v1),
                v(x, y1, u0, v1),
            ],
        );
    }

    /// One glyph quad whose four corners are already device pixels: the text path's turned runs.
    ///
    /// A horizontal glyph is a rectangle and [`DrawList::glyph`] snaps its edges, which is what
    /// keeps it 1:1 on the surface. A line set at an angle is not axis-aligned any more, so the
    /// caller rotates the four corners of the snapped rectangle and hands them over here; the
    /// bitmap is sampled through the same quad and the rasteriser's bilinear filter does the rest.
    /// The order is `[top-left, top-right, bottom-right, bottom-left]` of the glyph's own `uv`.
    pub fn glyph_corners(&mut self, corners: [[f32; 2]; 4], uv: [f32; 4], color: [f32; 4]) {
        self.glyph_corners_weighted(corners, uv, color, 0.0);
    }

    /// The turned glyph with its own coverage gamma; the vertex format is the same one the
    /// horizontal path writes.
    pub fn glyph_corners_weighted(
        &mut self,
        corners: [[f32; 2]; 4],
        uv: [f32; 4],
        color: [f32; 4],
        gamma: f32,
    ) {
        let (u0, v0, u1, v1) = (uv[0], uv[1], uv[2], uv[3]);
        let c = linear(color);
        let v = |px: f32, py: f32, u: f32, vv: f32| Vertex {
            pos: [px, py],
            uv: [u, vv],
            color: c,
            color2: c,
            params: [gamma, 0.0, 0.0, 0.0],
        };
        let [a, b, d, e] = corners;
        self.push(
            Kind::Text,
            [
                v(a[0], a[1], u0, v0),
                v(b[0], b[1], u1, v0),
                v(d[0], d[1], u1, v1),
                v(a[0], a[1], u0, v0),
                v(d[0], d[1], u1, v1),
                v(e[0], e[1], u0, v1),
            ],
        );
    }

    /// Restrict subsequent primitives to a rect (break batching when it changes). The rect is
    /// authored in logical units like everything else and stored in device pixels, because that
    /// is the space the scissor is applied in.
    pub fn set_clip(&mut self, rect: Option<[f32; 4]>) {
        self.clip = rect.map(|[x, y, w, h]| {
            let (x, y, w, h) = self.dev_rect(x, y, w, h);
            [x, y, w, h]
        });
    }

    /// The scissor in force, in logical units — what the text record keeps, so a painted run can
    /// be checked against the pane it was supposed to stay inside.
    pub fn clip(&self) -> Option<[f32; 4]> {
        self.clip.map(|[x, y, w, h]| {
            let inv = 1.0 / self.scale.max(f32::MIN_POSITIVE);
            [x * inv, y * inv, w * inv, h * inv]
        })
    }

    pub fn is_empty(&self) -> bool {
        self.batches.is_empty()
    }
}

// ---------------------------------------------------------------- glyph atlas

pub struct Atlas {
    pub pixels: Vec<u8>,
    shelf_x: u32,
    shelf_y: u32,
    row_h: u32,
}

impl Atlas {
    pub fn new() -> Self {
        Self {
            pixels: vec![0; (ATLAS_W * ATLAS_H) as usize],
            shelf_x: 0,
            shelf_y: 0,
            row_h: 0,
        }
    }

    /// Returns the [u0, v0, u1, v1] rect for the block, or None when the atlas is full.
    ///
    /// Every block gets a one-pixel guard band and the returned rect covers the *texel centres*
    /// of the block, not its edges. Without both, the bilinear sampler at a glyph's edge averaged
    /// in the neighbouring glyph's coverage — which is what made text look ragged at 1:1 even
    /// though the rasteriser produced clean antialiasing.
    pub fn insert(&mut self, w: u32, h: u32, data: &[u8], stride: u32) -> Option<[f32; 4]> {
        const PAD: u32 = 1;
        if w == 0 || h == 0 || w + 2 * PAD > ATLAS_W || h + 2 * PAD > ATLAS_H {
            return None;
        }
        let cell_w = w + 2 * PAD;
        let cell_h = h + 2 * PAD;
        if self.shelf_x + cell_w > ATLAS_W {
            self.shelf_y += self.row_h;
            self.shelf_x = 0;
            self.row_h = 0;
        }
        if self.shelf_y + cell_h > ATLAS_H {
            return None;
        }
        let (x0, y0) = (self.shelf_x + PAD, self.shelf_y + PAD);
        for row in 0..h {
            let src = (row * stride) as usize;
            let dst = ((y0 + row) * ATLAS_W + x0) as usize;
            self.pixels[dst..dst + w as usize].copy_from_slice(&data[src..src + w as usize]);
        }
        self.shelf_x += cell_w;
        self.row_h = self.row_h.max(cell_h);
        let (fw, fh) = (ATLAS_W as f32, ATLAS_H as f32);
        // Half a texel in on every side: the quad's corners land on the centres of the first and
        // last glyph texels, so a linear fetch never reaches the guard band.
        Some([
            (x0 as f32 + 0.5) / fw,
            (y0 as f32 + 0.5) / fh,
            ((x0 + w) as f32 - 0.5) / fw,
            (y0 + h) as f32 / fh - 0.5 / fh,
        ])
    }

    /// How many rows of the image have ever been written, from the top.
    ///
    /// The packer only appends downwards (`shelf_y` is the top of the shelf being filled and
    /// `row_h` the tallest cell in it), so everything above `shelf_y + row_h` is untouched — zeros
    /// in the CPU mirror, and never sampled: a glyph's uv rect is inside the block `insert` wrote.
    /// What a GPU copy must carry is this height and not the image's: on the design's build a
    /// screen's glyphs cover tens of rows of the 2048-wide atlas, and the transfer used to be the
    /// whole 4 MB on every refresh.
    pub fn used_rows(&self) -> u32 {
        (self.shelf_y + self.row_h).min(ATLAS_H)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_device_grid_rounds_both_edges_and_keeps_a_hairline() {
        let mut list = DrawList::default();
        list.set_scale(1.25);
        let (x, y, w, h) = list.dev_rect(10.4, 10.4, 5.2, 5.2);
        assert_eq!((x, y), (13.0, 13.0), "the left edge rounds to the device pixel");
        assert_eq!(
            (w, h),
            (7.0, 7.0),
            "the right edge rounds to 20, not the width to 7"
        );
        // A rect thinner than a device pixel keeps one.
        let (_, _, w, h) = list.dev_rect(0.0, 0.0, 0.1, 0.1);
        assert_eq!((w, h), (1.0, 1.0));
        // A zero-size rect stays zero.
        let (_, _, w, h) = list.dev_rect(0.0, 0.0, 0.0, 0.0);
        assert_eq!((w, h), (0.0, 0.0));
        // A negative size never turns into a positive rectangle.
        let (_, _, w, h) = list.dev_rect(10.0, 10.0, -5.0, -5.0);
        assert_eq!((w, h), (0.0, 0.0));
    }

    #[test]
    fn adjacent_rects_share_the_edge_they_round_to() {
        let mut list = DrawList::default();
        list.set_scale(1.25);
        let (x, _, w, _) = list.dev_rect(10.4, 0.0, 5.2, 1.0);
        let (next_x, _, _, _) = list.dev_rect(15.6, 0.0, 5.2, 1.0);
        assert_eq!(x + w, next_x);
    }

    #[test]
    fn the_scale_is_floored_and_the_clip_reads_back_in_logical_units() {
        let mut list = DrawList::default();
        list.set_scale(0.0);
        assert_eq!(list.scale(), 0.5);
        list.set_scale(2.0);
        list.clip = Some([20.0, 40.0, 60.0, 80.0]);
        assert_eq!(list.clip(), Some([10.0, 20.0, 30.0, 40.0]));
    }

    #[test]
    fn quads_merge_into_one_batch_until_the_clip_changes() {
        let mut list = DrawList::default();
        list.rect(0.0, 0.0, 10.0, 10.0, [1.0, 1.0, 1.0, 1.0]);
        list.rect(10.0, 0.0, 10.0, 10.0, [1.0, 1.0, 1.0, 1.0]);
        assert_eq!(list.batches.len(), 1);
        assert_eq!(list.batches[0].count, 12);
        list.clip = Some([0.0, 0.0, 10.0, 10.0]);
        list.rect(0.0, 0.0, 10.0, 10.0, [1.0, 1.0, 1.0, 1.0]);
        assert_eq!(list.batches.len(), 2);
        list.clear();
        assert!(list.is_empty());
        assert!(list.vertices.is_empty());
        assert_eq!(list.clip(), None);
    }

    #[test]
    fn a_facet_is_the_shape_pipeline_over_four_arbitrary_corners() {
        // A parallelogram: the projection of a box face. The corners are what the vertex carries;
        // the uv runs 0..1 across the face's own axes, so the fragment stage's zero-radius SDF is
        // exact and the gradient runs along the face's v.
        let mut list = DrawList::default();
        list.set_scale(1.0);
        let corners = [[10.0, 20.0], [90.0, 5.0], [95.0, 60.0], [15.0, 75.0]];
        list.facet(corners, [1.0, 0.0, 0.0, 1.0], [0.0, 0.0, 1.0, 1.0]);
        assert_eq!(list.vertices.len(), 6, "one quad, two triangles");
        assert_eq!(list.batches.len(), 1);
        assert_eq!(list.batches[0].kind, Kind::Shape);
        // Every corner is snapped on its own and lands where the projection put it.
        for (vertex, corner) in list
            .vertices
            .iter()
            .take(3)
            .zip([corners[0], corners[1], corners[2]])
        {
            assert_eq!(vertex.pos, corner);
        }
        assert_eq!(list.vertices[5].pos, corners[3]);
        // The uv is the face's own, not the screen's.
        assert_eq!(list.vertices[0].uv, [0.0, 0.0]);
        assert_eq!(list.vertices[1].uv, [1.0, 0.0]);
        assert_eq!(list.vertices[2].uv, [1.0, 1.0]);
        // Radius 0 and the two side lengths, which the solid shape fragment stage expects in `params`.
        assert_eq!(list.vertices[0].params[0], 0.0);
        assert!(list.vertices[0].params[1] > 1.0);
        assert!(list.vertices[0].params[2] > 1.0);
        // The two inks are the gradient's ends, linearised once, like `rect` does.
        assert_eq!(list.vertices[0].color, linear([1.0, 0.0, 0.0, 1.0]));
        assert_eq!(list.vertices[0].color2, linear([0.0, 0.0, 1.0, 1.0]));
        // A degenerate (edge-on) face is clamped to one device pixel of side rather than zero.
        let mut flat = DrawList::default();
        flat.facet([[0.0; 2]; 4], [1.0; 4], [1.0; 4]);
        assert_eq!(flat.vertices[0].params[1], 1.0);
    }

    #[test]
    fn only_a_filled_picture_asks_the_shader_to_crop_it() {
        // `params.w` is the whole difference between the two calls and the only place the image
        // fragment stage can learn whether to crop the picture to the box; the ordinary path does not.
        let mut list = DrawList::default();
        list.image(0.0, 0.0, 100.0, 50.0, 3.0, [1.0; 4]);
        list.image_fill(0.0, 0.0, 100.0, 200.0, 3.0, [1.0; 4]);
        assert_eq!(list.vertices[0].params[3], 0.0);
        assert_eq!(list.vertices[6].params[3], 1.0);
        // The flag is the only thing that changed: the box is the quad's, at any aspect.
        assert_eq!(
            (list.vertices[6].params[1], list.vertices[6].params[2]),
            (100.0, 200.0)
        );
    }

    #[test]
    fn the_wire_numbers_are_a_contract_and_only_the_stage_tiers_share_one() {
        // External consumers switch on these numbers. A retired surface keeps its number out of
        // circulation; a new surface must choose a fresh one. The one deliberate pair is the stage and
        // its coarse tier: a consumer without fragment-shading-rate control draws both through the same
        // shader, and the wire cannot tell them apart by design.
        let kinds = [
            Kind::Shape,
            Kind::Text,
            Kind::Image,
            Kind::Waterfall,
            Kind::Effect,
            Kind::Cover,
            Kind::Jewel,
            Kind::Stage,
            Kind::StageCoarse,
        ];
        let mut seen: Vec<(u32, Kind)> = Vec::new();
        for kind in kinds {
            let number = kind.wire();
            if let Some((_, other)) = seen.iter().find(|(n, _)| *n == number) {
                assert!(
                    matches!(
                        (kind, *other),
                        (Kind::Stage, Kind::StageCoarse) | (Kind::StageCoarse, Kind::Stage)
                    ),
                    "{kind:?} and {other:?} share wire number {number}"
                );
            } else {
                seen.push((number, kind));
            }
            assert!(number != 3 && number != 6, "retired wire number reused");
            // The inverse is the reader's half of the same contract.
            // The coarse tier is the one deliberate exception: 9 decodes to the full-rate tier.
            if kind != Kind::StageCoarse {
                assert_eq!(
                    Kind::from_wire(number),
                    Some(kind),
                    "{kind:?} decodes from its wire number"
                );
            }
        }
    }

    /// The host's vertex buffer is exactly `MAX_VERTICES`; a frame that outgrows it fails in a
    /// debug build with the number, instead of a buffer copy past its end.
    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "vertex budget exceeded")]
    fn a_frame_past_the_vertex_budget_is_caught() {
        let mut list = DrawList::default();
        for _ in 0..=(MAX_VERTICES / 6) {
            list.rect(0.0, 0.0, 1.0, 1.0, [1.0; 4]);
        }
    }
}
