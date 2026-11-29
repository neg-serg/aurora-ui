// SPDX-License-Identifier: MPL-2.0
//! The renderer boundary.
//!
//! Everything above this line is a `DrawList`: a CPU-side command list in logical units, already
//! snapped to the device grid, with one vertex format, batched ranges and scissor rectangles. It
//! does not name a GPU API, a window or a swapchain. Everything below it is a backend: a native or
//! portable GPU renderer, or a headless recorder used by tests. Backends choose their own GPU API
//! and presentation model.
//!
//! The trait is deliberately smaller than any backend. Clearing, uploads and present are the
//! backend's own business; what a frame means is this: resize, submit the list, say what the
//! backend can actually draw. The extra methods carry the one piece of per-frame state the shaders
//! read ([`FrameUniforms`]) and the two textures the CPU builds beside the list (the glyph atlas
//! and the sleeves). A backend that does not support one of them returns
//! [`RenderError::Unsupported`] instead of binding an unwritten image.

use std::fmt;
use std::sync::Arc;

use crate::scene::{Atlas, Batch, DrawList, Kind, Vertex};

/// Pixel size of one sleeve layer in every backend that samples `Kind::Cover`.
///
/// The number belongs to the frame, not to Vulkan: the CPU decodes a sleeve into this tile before
/// any GPU sees it, and the wgpu backend has to allocate the same array.
pub const COVER_SLOT: u32 = 512;
/// Layers in the sleeve array. A frame names a layer in `params.w`; the host owns assignment.
pub const COVER_LAYERS: u32 = 64;

/// How hard the frame is antialiased: the one setting whose price is paid per frame.
///
/// The ladder exists because the same picture can be bought at three prices, and which one a
/// machine can afford is the owner's call, not the renderer's. `Off` is the frame as the primitive
/// shaders already drew it (analytic coverage only); `analytic` keeps that and turns the carousel
/// stage's 2x2 fragment shading off — the one coarse-rate surface whose grid and horizon seam a
/// 2x display could see stepping; `ssaa2` and `ssaa4` draw the whole frame at twice or four times
/// the resolution and resolve it down with exact 2:1 blits, which is the only tier that also
/// smooths the shaders' own edges, the glyph atlas and the stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Antialias {
    /// Analytic coverage only, and the stage is allowed its 2x2 tier.
    Off,
    /// The same geometry at the full fragment rate: no supersampling, no coarse stage.
    Analytic,
    /// The frame at 2x, resolved with one 2:1 box blit. The default: four samples is the cheapest
    /// tier that removes the edge the complaint was about, and the owner's window pays about a
    /// millisecond for it. `ssaa4` is one press away for a frame that costs four times as much.
    #[default]
    Ssaa2,
    /// The frame at 4x, resolved 4 -> 2 -> 1.
    Ssaa4,
}

impl Antialias {
    /// The ladder in the order the settings row cycles and the state file names it.
    pub const ALL: [Antialias; 4] = [
        Antialias::Off,
        Antialias::Analytic,
        Antialias::Ssaa2,
        Antialias::Ssaa4,
    ];

    /// The word the state file, the command line and the settings row use.
    pub fn name(self) -> &'static str {
        match self {
            Antialias::Off => "off",
            Antialias::Analytic => "analytic",
            Antialias::Ssaa2 => "ssaa2",
            Antialias::Ssaa4 => "ssaa4",
        }
    }

    /// What the settings row reads. The number is the frame's own resolution against the window's,
    /// which is the honest way to say what the tier costs.
    pub fn label(self) -> &'static str {
        match self {
            Antialias::Off => "off",
            Antialias::Analytic => "analytic (no 2x2 stage)",
            Antialias::Ssaa2 => "ssaa 2x (4 samples)",
            Antialias::Ssaa4 => "ssaa 4x (16 samples)",
        }
    }

    /// A name from the command line, the environment or the state file; anything else is `None`,
    /// so a typo keeps the stored preference instead of silently turning the ladder off.
    pub fn parse(text: &str) -> Option<Antialias> {
        match text.trim().to_ascii_lowercase().as_str() {
            "off" | "none" | "0" | "1" => Some(Antialias::Off),
            "analytic" | "analytic2" | "full" => Some(Antialias::Analytic),
            "ssaa2" | "2" => Some(Antialias::Ssaa2),
            "ssaa4" | "4" => Some(Antialias::Ssaa4),
            _ => None,
        }
    }

    /// The factor the frame is drawn at: 1 draws it straight into its own target.
    pub fn factor(self) -> u32 {
        match self {
            Antialias::Off | Antialias::Analytic => 1,
            Antialias::Ssaa2 => 2,
            Antialias::Ssaa4 => 4,
        }
    }

    /// Whether the carousel's stage may use the device's 2x2 fragment shading rate. Only the
    /// cheapest tier does: the coarse tier is exactly the aliasing this setting exists to remove.
    pub fn coarse_stage(self) -> bool {
        matches!(self, Antialias::Off)
    }

    /// The next tier, cycling the row.
    pub fn next(self) -> Antialias {
        let index = Self::ALL.iter().position(|a| *a == self).unwrap_or(0);
        Self::ALL[(index + 1) % Self::ALL.len()]
    }
}

/// Everything the fragment shaders read from the frame, packed into one `vec4`.
///
/// The layout is a contract with every backend's shader set, so it lives here instead of next to
/// one backend's device: `push_constants` is the only place the slots are decided, and a test holds
/// it to the order the shaders declare.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameUniforms {
    /// Stroke weight of the text shader (a font-stack constant, not a preference).
    pub text_gamma: f32,
    /// Seconds since start: the only animation input in the whole renderer.
    pub frame_time: f32,
}

impl Default for FrameUniforms {
    fn default() -> Self {
        FrameUniforms {
            text_gamma: 1.0,
            frame_time: 0.0,
        }
    }
}

impl FrameUniforms {
    /// The frame, and only the frame: `res.xy` (logical/virtual resolution the vertex stage divides
    /// by), the text gamma and the seconds. Every stage declares the members it reads; a stage that
    /// reads none (the jewel face) declares no block at all and still gets the same layout.
    pub fn push_constants(&self, res: [f32; 2]) -> [f32; 4] {
        [res[0], res[1], self.text_gamma, self.frame_time]
    }
}

/// What a backend can actually draw.
///
/// A frame is authored for the richest surface the run has, and a phone gets the UI first: a
/// backend reports `effects: false` and the composition falls back to a flat skin, rather than the
/// renderer silently skipping a batch and leaving a hole in the picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capabilities {
    /// Rounded rectangles, gradients and shadows.
    pub shapes: bool,
    /// The glyph atlas.
    pub text: bool,
    /// A single RGBA picture (now-playing art).
    pub images: bool,
    /// The sleeve array, sampled by layer.
    pub covers: bool,
    /// Procedural backgrounds (`Kind::Effect`).
    pub effects: bool,
    /// Projective jewel-case faces.
    pub jewels: bool,
    /// The carousel's studio backdrop.
    pub stage: bool,
    /// Spectrogram pictures.
    pub waterfalls: bool,
    /// Coarse fragment shading rate on the stage.
    pub vrs: bool,
    /// Anisotropic filtering for the sleeve array; 0 when the backend has no answer.
    pub cover_anisotropy: u32,
    /// Sleeve tile edge in pixels. The backend refuses a layer whose payload is not this size.
    pub cover_slot: u32,
    pub cover_layers: u32,
}

impl Capabilities {
    /// A backend that draws the primitives every screen needs: the shape and glyph pipelines, art,
    /// sleeves — and the vote mark, the one effect a phone's frame composes (the effect shader's
    /// heart; the desktop's plasma and tunnel backgrounds are not part of it). This is the mobile
    /// first cut.
    pub const BASIC: Capabilities = Capabilities {
        shapes: true,
        text: true,
        images: true,
        covers: true,
        effects: true,
        jewels: false,
        stage: false,
        waterfalls: false,
        vrs: false,
        cover_anisotropy: 0,
        cover_slot: COVER_SLOT,
        cover_layers: COVER_LAYERS,
    };

    /// Everything the desktop Vulkan path draws.
    pub const FULL: Capabilities = Capabilities {
        shapes: true,
        text: true,
        images: true,
        covers: true,
        effects: true,
        jewels: true,
        stage: true,
        waterfalls: true,
        vrs: false,
        cover_anisotropy: 16,
        cover_slot: COVER_SLOT,
        cover_layers: COVER_LAYERS,
    };

    /// A recorder that only answers questions about the list. Every drawable capability is off,
    /// because this backend draws nothing.
    pub const RECORD: Capabilities = Capabilities {
        shapes: false,
        text: false,
        images: false,
        covers: false,
        effects: false,
        jewels: false,
        stage: false,
        waterfalls: false,
        vrs: false,
        cover_anisotropy: 0,
        cover_slot: COVER_SLOT,
        cover_layers: COVER_LAYERS,
    };

    /// Whether a batch of this kind can be submitted at all.
    pub fn draws(&self, kind: Kind) -> bool {
        match kind {
            Kind::Shape => self.shapes,
            Kind::Text => self.text,
            Kind::Image => self.images,
            Kind::Cover => self.covers,
            Kind::Effect => self.effects,
            Kind::Jewel => self.jewels,
            Kind::Stage | Kind::StageCoarse => self.stage,
            Kind::Waterfall => self.waterfalls,
        }
    }
}

impl Default for Capabilities {
    fn default() -> Self {
        Capabilities::BASIC
    }
}

/// Why a frame did not reach the screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenderError {
    /// The backend could not acquire or configure a target (a lost surface, a zero-sized window).
    Backend(String),
    /// The backend understands the request but cannot draw this thing (an upload of the wrong
    /// size, a texture feature the device lacks).
    Unsupported(String),
}

impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RenderError::Backend(what) => write!(f, "renderer backend: {what}"),
            RenderError::Unsupported(what) => write!(f, "renderer cannot draw {what}"),
        }
    }
}

impl std::error::Error for RenderError {}

/// The one interface a frame has to a GPU.
pub trait Renderer {
    /// Tell the backend the target's new size in physical pixels and the device scale the UI was
    /// laid out at.
    fn resize(&mut self, physical: [u32; 2], scale: f32);

    /// Draw one frame. The list is already in device pixels; `resize` is what the shaders divide
    /// by.
    fn submit(&mut self, frame: &DrawList) -> Result<(), RenderError>;

    fn capabilities(&self) -> Capabilities;

    /// The uniforms for the frames that follow. A backend that ignores them (the recorder) keeps
    /// the default.
    fn set_uniforms(&mut self, uniforms: FrameUniforms) {
        let _ = uniforms;
    }

    /// The colour the target is cleared to before the list is drawn.
    fn set_clear(&mut self, color: [f32; 4]) {
        let _ = color;
    }

    /// Replace the glyph atlas. Called only when the CPU says it changed.
    fn upload_atlas(&mut self, atlas: &Atlas) -> Result<(), RenderError> {
        let _ = atlas;
        Err(RenderError::Unsupported("a glyph atlas".into()))
    }

    /// Replace one layer of the sleeve array. `rgba` must be
    /// `cover_slot * cover_slot * 4` bytes.
    fn upload_cover(&mut self, layer: u32, rgba: &[u8]) -> Result<(), RenderError> {
        let _ = (layer, rgba);
        Err(RenderError::Unsupported("a sleeve array".into()))
    }

    /// Replace the single now-playing art picture.
    fn upload_art(&mut self, width: u32, height: u32, rgba: &[u8]) -> Result<(), RenderError> {
        let _ = (width, height, rgba);
        Err(RenderError::Unsupported("an art picture".into()))
    }
}

/// One submitted frame, kept whole so a test can ask a question about the command list rather
/// than about pixels.
#[derive(Clone, Debug)]
pub struct FrameRecord {
    pub extent: [u32; 2],
    pub scale: f32,
    pub uniforms: FrameUniforms,
    pub clear: [f32; 4],
    pub vertices: Vec<Vertex>,
    pub batches: Vec<Batch>,
    pub waterfalls: Vec<Arc<Vec<u8>>>,
}

impl FrameRecord {
    /// How many vertices the frame asked for.
    pub fn vertex_count(&self) -> usize {
        self.vertices.len()
    }

    /// How many vertices of a kind the frame asked for, for the "did this pane ask for a sleeve"
    /// questions a scene harness asks.
    pub fn vertices_of(&self, kind: Kind) -> usize {
        self.batches
            .iter()
            .filter(|b| b.kind == kind)
            .map(|b| b.count as usize)
            .sum()
    }

    /// Whether the frame named any batch the backend cannot draw.
    pub fn unsupported(&self, caps: Capabilities) -> Vec<Kind> {
        let mut kinds: Vec<Kind> = Vec::new();
        for batch in &self.batches {
            if !caps.draws(batch.kind) && !kinds.contains(&batch.kind) {
                kinds.push(batch.kind);
            }
        }
        kinds
    }
}

/// Drop every batch `caps` cannot draw, and name the kinds that went.
///
/// The composition substitutes a supported surface where it can — the carousel falls back to the
/// wall when `jewels` is absent, and the headphones plot is not built without `waterfalls` — but
/// the last guard belongs at the backend boundary. A host calls this before `submit`, so an
/// unsupported surface is a recorded decision the host can log, not a batch a backend silently
/// skips.
///
/// The list's waterfall payloads are left in place: a batch names one by index, and the payloads
/// are a handful of shared pictures. Removing the geometry is what makes the frame drawable; the
/// unused payload costs one clone of an `Arc`.
pub fn retain_supported(list: &mut DrawList, caps: Capabilities) -> Vec<Kind> {
    let mut dropped: Vec<Kind> = Vec::new();
    if list.batches.iter().all(|batch| caps.draws(batch.kind)) {
        return dropped;
    }
    let mut vertices = Vec::with_capacity(list.vertices.len());
    let mut batches = Vec::with_capacity(list.batches.len());
    for batch in list.batches.drain(..) {
        if !caps.draws(batch.kind) {
            if !dropped.contains(&batch.kind) {
                dropped.push(batch.kind);
            }
            continue;
        }
        let start = batch.first as usize;
        let end = start + batch.count as usize;
        let first = vertices.len() as u32;
        vertices.extend_from_slice(&list.vertices[start..end]);
        batches.push(Batch { first, ..batch });
    }
    list.vertices = vertices;
    list.batches = batches;
    dropped
}

/// A backend that draws nothing and records everything.
///
/// It is not a mock in the "returns success" sense: it keeps the frame's vertices and batches, so
/// a test can assert that a pane asked for the sleeve it promised, that a transition multiplied
/// the alpha, or that a window size produced the batches the layout intended — none of which needs
/// a GPU or a window.
#[derive(Default)]
pub struct NullRenderer {
    extent: [u32; 2],
    scale: f32,
    capabilities: Capabilities,
    uniforms: FrameUniforms,
    clear: [f32; 4],
    frames: Vec<FrameRecord>,
    atlas_uploads: usize,
    cover_uploads: Vec<u32>,
    art_uploads: Vec<[u32; 2]>,
    uploads_rejected: usize,
}

impl NullRenderer {
    pub fn new() -> Self {
        Self {
            extent: [1, 1],
            scale: 1.0,
            capabilities: Capabilities::RECORD,
            uniforms: FrameUniforms::default(),
            clear: [0.0, 0.0, 0.0, 1.0],
            frames: Vec::new(),
            atlas_uploads: 0,
            cover_uploads: Vec::new(),
            art_uploads: Vec::new(),
            uploads_rejected: 0,
        }
    }

    pub fn frames(&self) -> &[FrameRecord] {
        &self.frames
    }

    pub fn last(&self) -> Option<&FrameRecord> {
        self.frames.last()
    }

    pub fn uploads_rejected(&self) -> usize {
        self.uploads_rejected
    }
}

impl Renderer for NullRenderer {
    fn resize(&mut self, physical: [u32; 2], scale: f32) {
        self.extent = [physical[0].max(1), physical[1].max(1)];
        self.scale = scale;
    }

    fn submit(&mut self, frame: &DrawList) -> Result<(), RenderError> {
        self.frames.push(FrameRecord {
            extent: self.extent,
            scale: self.scale,
            uniforms: self.uniforms,
            clear: self.clear,
            vertices: frame.vertices.clone(),
            batches: frame.batches.clone(),
            waterfalls: frame.waterfalls.iter().map(|w| Arc::clone(&w.levels)).collect(),
        });
        Ok(())
    }

    fn capabilities(&self) -> Capabilities {
        self.capabilities
    }

    fn set_uniforms(&mut self, uniforms: FrameUniforms) {
        self.uniforms = uniforms;
    }

    fn set_clear(&mut self, color: [f32; 4]) {
        self.clear = color;
    }

    fn upload_atlas(&mut self, _atlas: &Atlas) -> Result<(), RenderError> {
        self.atlas_uploads += 1;
        Ok(())
    }

    fn upload_cover(&mut self, layer: u32, rgba: &[u8]) -> Result<(), RenderError> {
        if layer >= self.capabilities.cover_layers
            || rgba.len() as u64
                != (self.capabilities.cover_slot as u64 * self.capabilities.cover_slot as u64 * 4)
        {
            self.uploads_rejected += 1;
            return Err(RenderError::Unsupported("a sleeve of that size".into()));
        }
        self.cover_uploads.push(layer);
        Ok(())
    }

    fn upload_art(&mut self, width: u32, height: u32, rgba: &[u8]) -> Result<(), RenderError> {
        if width == 0 || height == 0 || rgba.len() != (width as usize * height as usize * 4) {
            self.uploads_rejected += 1;
            return Err(RenderError::Unsupported("an art picture of that size".into()));
        }
        self.art_uploads.push([width, height]);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame_with_shape() -> DrawList {
        let mut list = DrawList::new();
        list.set_scale(1.0);
        list.rect(0.0, 0.0, 10.0, 10.0, [1.0, 0.0, 0.0, 1.0]);
        list
    }

    #[test]
    fn the_uniform_layout_is_the_one_the_shaders_declare() {
        let u = FrameUniforms::default();
        assert_eq!(u.push_constants([640.0, 480.0]), [640.0, 480.0, 1.0, 0.0]);
    }

    #[test]
    fn the_recorder_keeps_the_frame_it_was_handed() {
        let mut r = NullRenderer::new();
        r.resize([400, 300], 2.0);
        r.submit(&frame_with_shape()).unwrap();
        let frame = r.last().expect("a frame");
        assert_eq!(frame.extent, [400, 300]);
        assert_eq!(frame.scale, 2.0);
        assert_eq!(frame.vertex_count(), 6);
        assert_eq!(frame.vertices_of(Kind::Shape), 6);
    }

    #[test]
    fn a_fallback_backend_reports_what_it_cannot_draw() {
        let mut r = NullRenderer::new();
        let mut list = frame_with_shape();
        list.glyph(0.0, 0.0, 8.0, 8.0, [0.0, 0.0, 1.0, 1.0], [1.0; 4]);
        r.submit(&list).unwrap();
        let shapes_only = Capabilities {
            text: false,
            ..Capabilities::BASIC
        };
        assert_eq!(r.last().unwrap().unsupported(shapes_only), vec![Kind::Text]);
    }

    #[test]
    fn uploads_are_checked_against_the_capabilities_not_accepted_blindly() {
        let mut r = NullRenderer::new();
        let tile = vec![0u8; (COVER_SLOT * COVER_SLOT * 4) as usize];
        assert!(r.upload_cover(0, &tile).is_ok());
        assert!(r.upload_cover(COVER_LAYERS, &tile).is_err());
        assert_eq!(r.uploads_rejected(), 1);
    }

    #[test]
    fn the_list_keeps_only_what_the_backend_can_draw() {
        let mut list = frame_with_shape();
        list.waterfall(
            0.0,
            0.0,
            10.0,
            10.0,
            crate::scene::Waterfall {
                width: 1,
                height: 1,
                levels: std::sync::Arc::new(vec![0]),
                stamp: 0,
                ramp: [[0.0; 4]; 4],
                transparent: false,
            },
            [1.0; 4],
            [1.0; 4],
        );
        let before = list.vertices.len();
        let dropped = retain_supported(&mut list, Capabilities::BASIC);
        assert_eq!(dropped, vec![Kind::Waterfall]);
        assert!(list.batches.iter().all(|batch| batch.kind != Kind::Waterfall));
        assert_eq!(list.vertices.len(), before - 6, "the shape's six vertices stay");
        assert!(retain_supported(&mut list, Capabilities::BASIC).is_empty());
    }
}
