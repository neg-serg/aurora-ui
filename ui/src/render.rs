// SPDX-License-Identifier: MPL-2.0
//! Render a tree into a `DrawList`.
//!
//! This is the bridge the whole refactor exists for: the tree is *what* the frame is, a `DrawList` is
//! what the GPU eats, and this is the only place that knows both. Two rules keep it honest:
//!
//! 1. **A node paints itself, in paint order.** No pass decides geometry again — the rects come from
//!    layout, and a renderer that recomputes one would be the second layout implementation this
//!    refactor exists to delete.
//! 2. **Every primitive belongs to a node.** Text goes through `paint::with_id(node.path)`, so the
//!    paint record names the element and a test can ask "did this node paint anything".
//!
//! What it does *not* do: choose colours by state (a selected row's wash is its style token, decided
//! by whoever built the tree), measure text for fit decisions the tree already declared, or clip more
//! than the node's own rect.

use crate::canvas::SEPARATORS;
use crate::paint;
use crate::scene::DrawList;
use crate::text::Fonts;
use crate::theme::{Face, Rgba, Theme, GEOM, TYPE};
use crate::tree::{Fit, Kind, Node, Preview, Rect, Tree};

/// What one render produced, per node: the number of primitives it emitted.
///
/// This is a draw-list snapshot cheap enough to keep in `cargo test`,
/// which catches "the renderer ignored a property" without a pixel.
#[derive(Clone, Debug, Default)]
pub struct RenderPass {
    pub primitives: usize,
    /// `(node path, primitives)` in paint order, only for nodes that emitted something.
    pub emitted: Vec<(String, usize)>,
}

impl RenderPass {
    pub fn nodes_painted(&self) -> usize {
        self.emitted.len()
    }
}

/// A class can name its corner: markup says `class="chip"` and the pill radius comes from the token
/// table rather than from a number in the document.
fn class_radius(class: &str, height: f32) -> Option<f32> {
    Some(match class {
        // A bar is a band of the frame, not a card: the top bar and the footer run edge to edge, and
        // a rounded corner there would show the ground through it.
        "bar" => 0.0,
        // A chip's corner is the pill token *clamped by its own height*: the shader clamps a radius to
        // half the box, so a token above that draws a shorter curve than the theme asked for, silently.
        "chip" => GEOM.radius_pill.min(height * 0.5),
        "pill" => GEOM.radius_pill,
        "tile" => GEOM.radius_art,
        "raised" => GEOM.radius_lg,
        // A panel is a card on top of the frame: the settings overlay and the key table both take
        // the large radius, and a document that asks for one gets it by name.
        "panel" => GEOM.radius_lg,
        // A plate is the music card's shape: a hairline *rectangle* — the shell's corner radius is 0,
        // and the transfer keeps "card", not "pill". The large radius is what `panel` takes, and a
        // plate is the same kind of thing, one layer down.
        "plate" => GEOM.radius_lg,
        // A band three pixels tall: the progress track and its fill are half-round, which is the
        // largest radius that box can carry.
        "strip" => height * 0.5,
        // A mark is a rule, not a chip: three pixels wide with the frame's own hairline as its
        // corner, so it reads as a stroke rather than a lozenge.
        "mark" => GEOM.line,
        // A halo is a plate's outline a couple of pixels proud of it: the radius follows, or the
        // corners read as a second, tighter rectangle.
        "halo" => GEOM.radius_md + 2.0,
        // The completion box is the line's own corner, not a dialog's: it sits closer to what it
        // belongs to, and its radius says so.
        "box" => GEOM.radius_md,
        // A wash inside a list is tighter than a plate: it hugs the line it belongs to.
        "wash" => GEOM.radius_sm,
        // The frame around a sleeve is three pixels proud of it, so its corner is the sleeve's plus
        // the inset: the old wall draws `GEOM.radius_lg + inset` and this is that, by name.
        "frame" => GEOM.radius_lg + 3.0,
        _ => return None,
    })
}

fn ink(th: &Theme, token: Option<&'static str>) -> Rgba {
    token.and_then(|t| th.get(t)).unwrap_or(th.text)
}

/// How much of the accent the plate under a chord is washed with.
///
/// A key is a **chip**, not a pane: the owner's reference is the hint box in his SurfingKeys
/// stylesheet — `background: #003b88`, `color: #e8f1ff`, `border: 1px solid #4779b3`, radius 4 —
/// and the palette answers it in its own hue. `#003b88` is a dark, saturated blue; the accent at
/// this weight composites to `#1a3a54` on `neg`'s panel, the same darkness with the theme's
/// accent in it, so the chip follows a skin and a sleeve-derived palette instead of carrying a
/// blue of its own. The owner asked for the box twice more as "чуть контрастнее" and then
/// "подкрути чуть", and the weight came down from 0.35 to 0.25 and then 0.20: a darker fill is
/// what separates the bright label from the plate (7.0:1 → 9.2:1) and the border from the fill
/// (1.9 → 2.6:1). The weight is pinned by
/// `tests::a_key_chip_is_the_hint_box_in_the_palettes_accent`.
pub const KEY_CAP_WEIGHT: f32 = 0.20;

/// The plate under a chord: the accent at [`KEY_CAP_WEIGHT`] — the cap is a weight on the theme's
/// mark, not a colour of its own.
fn key_cap(th: &Theme) -> Rgba {
    let mut fill = th.accent;
    fill[3] *= KEY_CAP_WEIGHT;
    fill
}

/// How much of the accent the hairline round a key is drawn with.
///
/// The border is the second of the reference's three colours (`#4779b3` under `#003b88`): one step
/// and a half lighter than the fill, and the thing that makes the label read as a **key** rather
/// than a washed strip. The accent draws it whole — `#367cb0` over the plate on `neg`, 2.61:1 off
/// the fill, which is the reference's own rim (its `#003b88` under `#4779b3` is 1.9:1) and the
/// loudest edge the palette has — while the chord itself stays the bright ink
/// ([`crate::theme::Theme::text`]), the way `#e8f1ff` stands on `#003b88`.
pub const KEY_CAP_RING: f32 = 1.0;

/// One run of a hairline between two points, as a thin affine quad.
fn key_ring_segment(list: &mut DrawList, a: [f32; 2], z: [f32; 2], half: f32, ink: Rgba) {
    let (dx, dy) = (z[0] - a[0], z[1] - a[1]);
    let len = (dx * dx + dy * dy).sqrt().max(1e-3);
    let (nx, ny) = (-dy / len * half, dx / len * half);
    list.facet(
        [
            [a[0] + nx, a[1] + ny],
            [z[0] + nx, z[1] + ny],
            [z[0] - nx, z[1] - ny],
            [a[0] - nx, a[1] - ny],
        ],
        ink,
        ink,
    );
}

/// A hairline of `ink` along the inside of a rounded rectangle.
///
/// The draw list has no stroke primitive: a border is a ring box with the *page's* colour laid back
/// over it (`Style::frame`), and the page is the node's `surface2`. A key's cap has no page of its
/// own — it is a translucent wash over whatever the row wears, and a ring box under it would tint
/// the whole plate with its own border. The perimeter is stroked as short quads instead: the list
/// already takes any affine quad (`facet`), so a corner is three of them.
fn key_ring(list: &mut DrawList, x: f32, y: f32, w: f32, h: f32, radius: f32, ink: Rgba) {
    let r = radius.min(w.min(h) * 0.5).max(0.0);
    let half = GEOM.line * 0.5;
    // The path runs half a hairline inside the box, so the stroke fills the cap's outer pixel.
    let (l, t) = (x + half, y + half);
    let (rr, b) = (x + w - half, y + h - half);
    if rr <= l || b <= t {
        return;
    }
    key_ring_segment(list, [l + r, t], [rr - r, t], half, ink);
    key_ring_segment(list, [rr, t + r], [rr, b - r], half, ink);
    key_ring_segment(list, [rr - r, b], [l + r, b], half, ink);
    key_ring_segment(list, [l, b - r], [l, t + r], half, ink);
    // Each corner is a quarter arc, three runs at the size of a hairline.
    const STEPS: usize = 3;
    let corners = [
        (l + r, t + r, std::f32::consts::PI),
        (rr - r, t + r, -std::f32::consts::FRAC_PI_2),
        (rr - r, b - r, 0.0),
        (l + r, b - r, std::f32::consts::FRAC_PI_2),
    ];
    for (cx, cy, start) in corners {
        for step in 0..STEPS {
            let a0 = start + std::f32::consts::FRAC_PI_2 * (step as f32 / STEPS as f32);
            let a1 = start + std::f32::consts::FRAC_PI_2 * ((step + 1) as f32 / STEPS as f32);
            key_ring_segment(
                list,
                [cx + a0.cos() * r, cy + a0.sin() * r],
                [cx + a1.cos() * r, cy + a1.sin() * r],
                half,
                ink,
            );
        }
    }
}

/// Paint one key's chip: the plate, then the hairline drawn inside its edge.
///
/// The box is sized to the run by its caller. `alpha` is the line's own weight — a hint line that
/// fades takes its keys with it, plate and border both, or the plates stand under words that are
/// no longer there.
fn paint_key_cap(list: &mut DrawList, th: &Theme, x: f32, y: f32, w: f32, h: f32, alpha: Option<f32>) {
    let weight = alpha.unwrap_or(1.0);
    let radius = GEOM.radius_lg;
    let mut fill = key_cap(th);
    fill[3] *= weight;
    list.rounded(x, y, w, h, radius, fill, fill);
    let mut ring = th.accent;
    ring[3] *= KEY_CAP_RING * weight;
    key_ring(list, x, y, w, h, radius, ring);
}

/// The marks a **link** wears under the hand, painted before its glyphs.
///
/// The frame calls this only for the node the pointer is on: a link at rest keeps the still frame it
/// had — the accent glyph, the muted value — and the reader's reward for arriving is this, not a
/// permanent button on every door. Three marks, each with one job:
///
/// * **the haze** — a wash sized to the *words*, never to the column, feathered in three steps so it
///   has no edge to read as a cap. A hard plate would turn a card of links into a row of keycaps.
/// * **the halo** — the accent breathing around every letter. A dark ground gains the glow; a light
///   one gains a shadow instead, because a lit halo on a lit ground is a blur, not a highlight.
/// * **the rule** — the line under the words: "this is a door" is what the haze says, "this one,
///   now" is what the rule says.
///
/// `glow` is the frame's own setting on the two marks that are **light** — the haze and the halo —
/// and not on the rule: `0` is the owner's "no glow", which still underlines the word, because the
/// underline is what says *this one, now* and it is ink rather than light.
fn paint_link(
    list: &mut DrawList,
    fonts: &mut Fonts,
    th: &Theme,
    run: &str,
    x: f32,
    cap_top: f32,
    cap_h: f32,
    baseline_y: f32,
    width: f32,
    size: f32,
    face: Face,
    bold: bool,
    alpha: Option<f32>,
    glow: f32,
) {
    let weight = alpha.unwrap_or(1.0);
    // The frame's glow setting as a weight on the light: the haze and the halo both take it, and
    // the line's own `alpha` multiplies with it, so a mark inside a folded-away caption still folds
    // away. `0` paints no light at all and the rule below is untouched.
    let glow_w = weight * glow.max(0.0);
    // A light ground takes the mark the other way round: the haze is the ground's own shadow and
    // the halo is dropped under the letters, because a lit halo on a lit ground is a blur.
    let light = crate::color::luminance(th.bg_top) >= 0.5;
    let soft = th.accent_soft[3];
    // Three steps of the same wash, each a little tighter and a little louder. Their edges are what
    // a single plate cannot lose: the outermost step is wide enough to fade before the eye finds
    // the rectangle, and the innermost is small enough to still be "behind this word".
    // A dark ground gets the accent's haze; a light one gets a shadow of its own, because the
    // request is that the word be *lit* on black and *shaded* on white — a tint copied from the
    // dark case would be a pink plate on a pale ground, which reads as a second accent.
    let gain = if light { 1.0 } else { 0.60 };
    let steps: [(f32, f32); 3] = [
        (5.0, soft * 0.75 * gain),
        (3.0, soft * 1.10 * gain),
        (1.5, soft * 1.45 * gain),
    ];
    for (pad, alpha) in steps {
        let mut wash = if light { [0.0, 0.0, 0.0, 1.0] } else { th.accent };
        wash[3] = alpha * glow_w;
        // The run's air is the cap's: the box hugs the glyph band, and its corners are as round as
        // the wash is wide — a corner tighter than the step would still be a rectangle.
        let rise = pad * 0.34;
        list.rounded(
            x - pad,
            cap_top - rise,
            width + pad * 2.0,
            cap_h + rise * 2.0,
            GEOM.radius_sm + pad * 0.5,
            wash,
            wash,
        );
    }
    if light {
        let shadow = [0.0, 0.0, 0.0, 0.16 * glow_w];
        for &(dx, dy) in &[(0.0, 1.6), (0.0, 2.6), (1.4, 1.6), (-1.4, 1.6)] {
            fonts.layout_line_weighted(list, run, x + dx, baseline_y + dy, size, face, shadow, bold);
        }
    } else {
        let mut glow = th.accent;
        glow[3] = 0.17 * glow_w;
        for &(dx, dy) in &[
            (-1.6, 0.0),
            (1.6, 0.0),
            (0.0, -1.6),
            (0.0, 1.6),
            (-1.3, -1.3),
            (1.3, -1.3),
            (-1.3, 1.3),
            (1.3, 1.3),
        ] {
            fonts.layout_line_weighted(list, run, x + dx, baseline_y + dy, size, face, glow, bold);
        }
    }
    // The rule is the accent's on either ground: it is the second half of the mark ("this one,
    // now"), and a shadow cannot carry it.
    // `layout_line` takes the em box's top, not the baseline, so the rule is placed off the cap band
    // (`cap_top + cap_h` is the baseline under the letters) — a rule hung on the raw `y` argument
    // lands over the glyphs' heads, which is a strikethrough nobody asked for.
    let mut rule = th.accent;
    rule[3] *= weight;
    list.rect(x - 1.0, cap_top + cap_h + 2.0, width + 2.0, 1.5, rule);
}

/// Paint one setting's sample inside `rect` (see [`crate::tree::Preview`]).
///
/// The samples live in one function because they share two rules: a monochrome one draws the
/// frame's own tokens (it shows a *shape*), and a skin's draws the target palette's colours (it
/// shows a *skin*, and no token of the frame drawing the button can name them). The label's alpha
/// is the whole sample's, so a chip that fades takes its picture with it — the cap's rule.
fn paint_preview(list: &mut DrawList, th: &Theme, node: &Node, rect: Rect, preview: Preview) -> usize {
    let alpha = node.style.alpha.unwrap_or(1.0);
    let weight = |mut rgba: Rgba| {
        rgba[3] *= alpha;
        rgba
    };
    // A monochrome sample draws in the node's own ink. On an active chip — a solid accent — the
    // frame's accent would be painted on itself and vanish, while the chip's ink (`text_on_accent`)
    // is the one colour that is legible on it; the quiet parts are the same ink at a lower weight.
    let base = node
        .style
        .ink
        .and_then(|token| th.get(token))
        .unwrap_or(th.accent);
    let dim = crate::theme::with_alpha(base, base[3] * 0.55);
    let (x, y) = (rect.x, rect.y);
    let (w, h) = (rect.w.max(1.0), rect.h.max(1.0));
    let mut emitted = 0;
    match preview {
        Preview::Swatch { ground, text, accent } => {
            // A skin in a box: a hairline of the frame's border keeps a dark ground legible on a
            // dark chip, then the theme's own ground, a line of its ink and its accent at the foot.
            let radius = (h * 0.28).min(GEOM.radius_sm);
            list.rounded(x, y, w, h, radius, weight(th.border), weight(th.border));
            let inset = GEOM.line;
            let (ix, iy) = (x + inset, y + inset);
            let (iw, ih) = ((w - 2.0 * inset).max(1.0), (h - 2.0 * inset).max(1.0));
            list.rounded(
                ix,
                iy,
                iw,
                ih,
                (radius - inset).max(0.0),
                weight(ground),
                weight(ground),
            );
            let line_h = (ih * 0.14).max(1.0);
            let pad = (iw * 0.16).max(1.0);
            list.rect(
                ix + pad,
                iy + ih * 0.34 - line_h * 0.5,
                iw - 2.0 * pad,
                line_h,
                weight(text),
            );
            let bar_h = (ih * 0.20).max(1.0);
            list.rounded(
                ix,
                iy + ih - bar_h,
                iw,
                bar_h,
                0.0,
                weight(accent),
                weight(accent),
            );
            emitted = 4;
        }
        Preview::Rows { pitch } => {
            // Three rows, the first the cursor's: the style is the thickness of a row, so a taller
            // style draws thicker bars and the compact one draws thin ones with air between them.
            let t = pitch.clamp(0.0, 1.0);
            let bar = (h * (0.10 + 0.15 * t)).max(1.0);
            let gap = ((h - 3.0 * bar) * 0.5).max(0.5);
            let mut top = (h - (3.0 * bar + 2.0 * gap)) * 0.5;
            for index in 0..3 {
                let ink = if index == 0 { base } else { dim };
                let width = if index == 0 { w } else { w * 0.82 };
                list.rounded(x, y + top, width, bar, bar * 0.5, weight(ink), weight(ink));
                top += bar + gap;
                emitted += 1;
            }
        }
        Preview::Hint { shown, fade } => {
            // The foot's line in a box: a key's plate and the words beside it. The three answers
            // differ by the line — it holds, it thins out, or it is not there at all.
            if shown {
                let cap_h = h * 0.62;
                let cap_w = (w * 0.30).min(cap_h * 1.4).max(2.0);
                let cy = y + (h - cap_h) * 0.5;
                list.rounded(
                    x,
                    cy,
                    cap_w,
                    cap_h,
                    (cap_h * 0.30).min(GEOM.radius_sm),
                    weight(base),
                    weight(base),
                );
                let line_x = x + cap_w + (w * 0.12);
                let line_w = (x + w - line_x).max(1.0);
                let line_h = (h * 0.22).max(1.0);
                let ly = y + (h - line_h) * 0.5;
                if fade {
                    list.rounded(
                        line_x,
                        ly,
                        line_w * 0.50,
                        line_h,
                        line_h * 0.5,
                        weight(dim),
                        weight(dim),
                    );
                    let mut faint = dim;
                    faint[3] *= 0.35;
                    list.rounded(
                        line_x + line_w * 0.55,
                        ly,
                        line_w * 0.45,
                        line_h,
                        line_h * 0.5,
                        weight(faint),
                        weight(faint),
                    );
                    emitted = 3;
                } else {
                    list.rounded(line_x, ly, line_w, line_h, line_h * 0.5, weight(dim), weight(dim));
                    emitted = 2;
                }
            }
        }
        Preview::Picture { shown } => {
            if shown {
                // A sleeve: the picture's square with the pane's own inset, the shape a row wears
                // when the lists show their covers.
                let side = h.min(w).max(1.0);
                let sx = x + (w - side) * 0.5;
                list.rounded(sx, y, side, side, side * 0.22, weight(base), weight(base));
                list.rounded(
                    sx + side * 0.22,
                    y + side * 0.22,
                    side * 0.56,
                    side * 0.56,
                    side * 0.12,
                    weight(th.panel),
                    weight(th.panel),
                );
                emitted = 2;
            } else {
                // No picture: the row is its lines.
                for index in 0..2 {
                    let line_h = (h * 0.14).max(1.0);
                    let line_y = y + h * (0.34 + index as f32 * 0.34) - line_h * 0.5;
                    list.rounded(
                        x + w * 0.08,
                        line_y,
                        w * 0.72,
                        line_h,
                        line_h * 0.5,
                        weight(dim),
                        weight(dim),
                    );
                    emitted += 1;
                }
            }
        }
        Preview::Rail { side } => {
            // The strip's place: a bar down the side or across the top, with the body beside it.
            let bar = 2.5;
            let gap = 2.0;
            if side {
                list.rounded(x, y, bar, h, bar * 0.5, weight(base), weight(base));
                for index in 0..2 {
                    let line_h = (h * 0.16).max(1.0);
                    let line_y = y + h * (0.30 + index as f32 * 0.40) - line_h * 0.5;
                    list.rounded(
                        x + bar + gap,
                        line_y,
                        (w - bar - gap) * 0.82,
                        line_h,
                        line_h * 0.5,
                        weight(dim),
                        weight(dim),
                    );
                }
                emitted = 3;
            } else {
                list.rounded(x, y, w, bar, bar * 0.5, weight(base), weight(base));
                for index in 0..2 {
                    let line_h = (h * 0.16).max(1.0);
                    let line_y = y + bar + gap + h * 0.18 + index as f32 * h * 0.30;
                    list.rounded(
                        x,
                        line_y,
                        w * 0.82,
                        line_h,
                        line_h * 0.5,
                        weight(dim),
                        weight(dim),
                    );
                }
                emitted = 3;
            }
        }
        Preview::Levels { colour } => {
            // The equaliser in miniature: four bands, in their ten hues or in one tone.
            let hues = [th.accent, th.accent2, th.mood_energy, th.mood_love];
            let gap = 1.5;
            let bw = ((w - 3.0 * gap) / 4.0).max(1.0);
            for index in 0..4 {
                let ink = if colour { hues[index] } else { base };
                list.rounded(
                    x + index as f32 * (bw + gap),
                    y,
                    bw,
                    h,
                    bw * 0.30,
                    weight(ink),
                    weight(ink),
                );
                emitted += 1;
            }
        }
        Preview::Flag { bands } => {
            // A language's flag: the frame's hairline, then three equal bands in the colours the
            // matrix carries. The corner is the sample's own radius clamped to the box's height,
            // so a small flag is a rounded chip rather than a striped sliver.
            let hair = weight(th.border);
            let radius = (h * 0.22).min(GEOM.radius_sm);
            list.rounded(x, y, w, h, radius, hair, hair);
            let inset = GEOM.line;
            let (ix, iy) = (x + inset, y + inset);
            let (iw, ih) = ((w - 2.0 * inset).max(1.0), (h - 2.0 * inset).max(1.0));
            let band_h = ih / 3.0;
            for (index, band) in bands.iter().enumerate() {
                list.rect(ix, iy + index as f32 * band_h, iw, band_h, weight(*band));
            }
            // The plate and its three bands: four shapes, the same count the skin's sample uses.
            emitted = 4;
        }
    }
    emitted
}

/// The key side of one ` · ` segment of a hint line: the whole text before its ` — ` when it has
/// one, however many keys that names (`[ ]`, `o или esc` — the plate is the thing to press and the
/// words after the dash are the line's), or the first word when it has no dash (the foot's own
/// shape, `⏎ play`). One function because the renderer measures the cap here and nowhere else.
fn hint_head(segment: &str) -> &str {
    match segment.split_once(" — ") {
        Some((keys, _)) => keys,
        None => segment.split_once(' ').map_or(segment, |(head, _)| head),
    }
}

fn rect_is_empty(r: crate::tree::Rect) -> bool {
    r.w <= 0.0 || r.h <= 0.0
}

fn surface(th: &Theme, node: &Node) -> Option<Rgba> {
    // A computed fill wins over everything: it is only ever set by the one consumer that computes one.
    if let Some(rgb) = node.style.rgb {
        return Some(rgb);
    }
    if let Some(token) = node.style.surface {
        // `none` is a real answer: most rows have no plate at all, and painting the pane's own colour
        // over it changes the pixels wherever the pane is not flat — a gradient or a picture.
        if token == "none" {
            return None;
        }
        return th.get(token);
    }
    // State paints only from tokens, in priority order: plain < hover < playing < selection, so a
    // row that is playing keeps its own wash when the pointer crosses it and only a row with nothing
    // else to say answers the hand. The three are different tokens on purpose — the pointer and the
    // key cursor must never read as one thing.
    if node.state.selected {
        return Some(th.selection);
    }
    if node.state.playing {
        return Some(th.playing_bg);
    }
    if node.state.hovered {
        return Some(th.hover);
    }
    None
}

/// The box a row's wash is painted in — and the box its marks hang off.
///
/// A row's *box* is the rhythm the next row is placed by; the plate is the wash inside that rhythm,
/// and the two are not the same rectangle. The queue draws its plate hanging one `row_inset` above
/// the row and one `row_gap` short of it; the library's listing insets it left and right instead,
/// because its rows are wider than the plate the pane has always drawn. The class says which, and
/// this is the one place that knows: the wash and the rail beside it must agree, or the rail ends up
/// six pixels high of the row it belongs to.
/// The typing caret's width: a terminal's cursor, not a hairline. It was 1.5 units in the label's
/// own ink, which is invisible at a panel's title step and against a dim row — the one thing a line
/// editor is read by is where the next character goes, and a cursor nobody finds is a field that
/// looks like it is not listening. Three units in the accent, rounded up to whole device pixels by
/// the draw list. A constant, not a literal at the call site: the caret is one object drawn by one
/// renderer, and its weight should not be tuned per document.
const CARET_W: f32 = 3.0;

fn plate_box(node: &Node) -> crate::tree::Rect {
    let rect = node.rect;
    match node.style.class {
        Some("librow") => crate::tree::Rect {
            x: rect.x + GEOM.row_inset,
            y: rect.y + GEOM.row_gap * 0.5,
            w: (rect.w - 2.0 * GEOM.row_inset).max(0.0),
            h: (rect.h - GEOM.row_gap).max(0.0),
        },
        // An unclassed row is a list row: its box is the rhythm, and the wash sits *centred* in that
        // rhythm, one `row_gap` shorter so two plates never touch.
        //
        // It used to hang: `y - row_inset` and `row_gap` short of the bottom, so a selected row's
        // wash stood six units above the middle of its own row and stopped three short of the row's
        // foot — six of air above the plate, three below. On a queue of one-line rows that is the
        // highlight sitting visibly high of the text it highlights, which is what a reader reports as
        // "the selection is not level". A row with a class is a *widget* — a chip, a settings row —
        // and its plate is exactly its own box; the class is what says the difference.
        _ if node.kind == Kind::Row && node.style.class.is_none() => crate::tree::Rect {
            x: rect.x,
            y: rect.y + GEOM.row_gap * 0.5,
            w: rect.w,
            h: (rect.h - GEOM.row_gap).max(0.0),
        },
        _ => rect,
    }
}

/// The face a label is set in: what the node names, else the body face.
fn face(face: Option<&'static str>) -> Face {
    match face {
        Some("mono") => Face::Mono,
        Some("mono-medium") => Face::MonoMedium,
        Some("ui-regular") => Face::UiRegular,
        Some("ui-semibold") => Face::UiSemiBold,
        Some("symbols") => Face::Symbols,
        _ => Face::UiMedium,
    }
}

/// The type a label is set in: the size the document or the model named, and the face. One rule
/// with two readers — the label branch below, which centres that type's cap band in the node's box,
/// and the walk, which hands the same line down to the marks in the row.
fn label_type(node: &Node) -> (f32, Face) {
    let size = node.props.size.unwrap_or(match node.kind {
        Kind::Header => TYPE.micro,
        _ => TYPE.body,
    });
    (size, face(node.props.face))
}

/// The fitted line cut into the pieces that wear the line's ink and the pieces that wear its second
/// one: a maximal run of [`SEPARATORS`] glyphs is a mark, and everything between two of them is
/// text. The spaces around a mark stay with the text — they carry no ink of their own, and the
/// advance is the same whichever side of the cut they stand on.
///
/// Nothing here measures or places anything. The renderer lays the pieces out in order at the pen
/// [`Fonts::layout_line`] hands back, which is the same shaper the whole line would have used, so
/// the split cannot move a glyph. A line with no mark in it comes back as one piece and is painted
/// exactly as it was before this existed.
fn separator_runs(text: &str) -> Vec<(&str, bool)> {
    let mut runs = Vec::new();
    let mut start = 0;
    let mut last: Option<bool> = None;
    for (index, ch) in text.char_indices() {
        let is_sep = SEPARATORS.contains(ch);
        if last != Some(is_sep) {
            if let Some(was_sep) = last {
                runs.push((&text[start..index], was_sep));
                start = index;
            }
            last = Some(is_sep);
        }
    }
    if let Some(was_sep) = last {
        runs.push((&text[start..], was_sep));
    }
    runs
}

/// Which of a line's inks one piece wears.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Piece {
    /// The label's own ink.
    Line,
    /// The label's second ink, for the marks between its facts ([`separator_runs`]).
    Sep,
    /// The label's own ink at [`crate::theme::PAD_WEIGHT`]: the zeros that pad its number.
    Pad,
    /// The chip's ink: the head of a hint line's segment, the key a cap is drawn under
    /// ([`hint_runs`]).
    Key,
}

/// A hint line cut into the pieces a reader meets: **keys** separated by ` · `, each `key — words`.
///
/// The caps are painted from the same heads ([`hint_head`]), so the ink and the plate are one
/// reading of the string. The pieces are slices of the fitted text, in order, and they add up to
/// it — the sum is checked by `tests::a_hint_line_is_its_own_pieces`.
fn hint_runs(text: &str) -> Vec<(&str, Piece)> {
    const SEP: &str = " · ";
    let mut runs = Vec::new();
    let mut start = 0;
    for (at, _) in text.match_indices(SEP) {
        hint_segment(&mut runs, &text[start..at]);
        runs.push((&text[at..at + SEP.len()], Piece::Sep));
        start = at + SEP.len();
    }
    hint_segment(&mut runs, &text[start..]);
    runs
}

/// One `key — words` piece of a hint line: the head is the key, the dash and the words are the
/// line's own ink, and a segment with no words is the key alone.
fn hint_segment<'a>(runs: &mut Vec<(&'a str, Piece)>, segment: &'a str) {
    if segment.is_empty() {
        return;
    }
    let head = hint_head(segment);
    if !head.is_empty() {
        runs.push((head, Piece::Key));
    }
    let rest = &segment[head.len()..];
    if !rest.is_empty() {
        runs.push((rest, Piece::Line));
    }
}

/// The fitted line cut into the pieces that wear the line's own ink and the pieces that do not.
///
/// Two cuts, in the order a reader meets them. First the **pad**: a run of zeros at the head of the
/// text is the column's width, not the number ([`crate::tree::Props::pad_zeros`]), and it takes
/// a piece of its own. Then the **marks** between the remaining facts. Both are prefix rules over
/// one string, so neither can move a glyph: every piece is laid out at the pen the previous one
/// handed back, and the sum of the pieces is the line the shaper would have drawn in one go.
fn inked_runs(text: &str, pad: bool) -> Vec<(&str, Piece)> {
    let (zeros, rest) = if pad { pad_split(text) } else { ("", text) };
    let mut runs = Vec::new();
    if !zeros.is_empty() {
        runs.push((zeros, Piece::Pad));
    }
    for (piece, is_sep) in separator_runs(rest) {
        runs.push((piece, if is_sep { Piece::Sep } else { Piece::Line }));
    }
    runs
}

/// Where a padded number's zeros end: the maximal run of `0` at the head of the text, and the
/// number it pads. `"07"` is `("0", "7")`, `"10"` is `("", "10")`, and `"007"` is `("00", "7")`.
///
/// A string that is nothing but zeros keeps its **last** one with the number: `"00"` is one zero of
/// pad and a value that is zero. A gauge that pads to a width it cannot fill still has to print a
/// number, and a zero with no number beside it is not a value.
fn pad_split(text: &str) -> (&str, &str) {
    let end = text.find(|ch: char| ch != '0').unwrap_or(text.len());
    if end == text.len() {
        // All zeros (or nothing at all): the last character is the number.
        let cut = text.char_indices().next_back().map_or(0, |(at, _)| at);
        return (&text[..cut], &text[cut..]);
    }
    (&text[..end], &text[end..])
}

/// How an icon's ink is placed vertically. A document says `anchor="cap" | "box" | "none"`, and the
/// three words live in [`crate::tree::Anchor`] beside the field that carries them — this module only reads
/// the answer, so re-exporting keeps `render::Anchor` as the name a caller knows.
///
/// `Box` is the default so that a mark nobody has retranslated keeps the placement it had: `box`
/// centres a glyph's ink in the box the layout gave it, and leaves a drawn mark where the mark's
/// own code puts it.
pub use crate::tree::Anchor;

impl Anchor {
    /// The anchor this node asked for, `Box` when it asked for nothing.
    pub fn of(node: &Node) -> Anchor {
        node.props.anchor.unwrap_or(Anchor::Box)
    }
}

/// The line of type a row's marks stand beside: the box the row's *title* was given, and the type it
/// is set in.
///
/// A mark and its word are two nodes with two boxes, and the boxes are not the same rectangle — the
/// library's folder sits in a 41-unit column inside a 52-unit row, the picker's mark in a box the
/// height of the whole row while the name is one line of it. The line is the frame the eye reads, so
/// the walk hands it down the way it hands the plate down (see [`draw_node`]).
#[derive(Clone, Copy, Debug)]
struct Line {
    y: f32,
    h: f32,
    size: f32,
    face: Face,
}

/// The row's line: the label set **largest** in it — ties go to the first in document order, which
/// is the leftmost — because that is the line the row is read by.
///
/// A label with no text is not a line at all: it paints nothing, so there is nothing for a mark to
/// stand beside. `None` when the row holds no painted type, and then a cap-anchored mark keeps its
/// own box rather than being moved somewhere arbitrary.
fn row_line(node: &Node) -> Option<Line> {
    fn scan(node: &Node, best: &mut Option<Line>) {
        if node.state.hidden {
            return;
        }
        if node.kind == Kind::Label && !node.props.text.is_empty() {
            let (size, face) = label_type(node);
            let box_ = if node.rect_exact.is_empty() {
                node.rect
            } else {
                node.rect_exact
            };
            // Strictly larger, so the first of equals wins.
            if box_.h > 0.0 && best.map_or(true, |seen| size > seen.size) {
                *best = Some(Line {
                    y: box_.y,
                    h: box_.h,
                    size,
                    face,
                });
            }
        }
        for child in &node.children {
            scan(child, best);
        }
    }
    let mut best = None;
    scan(node, &mut best);
    best
}

/// The `y` an ink centre belongs on when a mark stands beside `line`: the middle of that line's cap
/// band, which is where the label's own ink is centred.
fn cap_centre(fonts: &mut Fonts, line: Line) -> f32 {
    let (cap_top, cap_h) = fonts.cap_band(line.size, line.face);
    // The label's rule, written out: the cap band is centred in the box, so the band's top sits half
    // of the slack below the box's top, and the baseline is one band further down.
    let band_top = line.y + (line.h - cap_h) * 0.5;
    let baseline = band_top - cap_top;
    baseline + cap_top + cap_h * 0.5
}

/// The vertical centre of everything painted since `first`, in logical units — the ink a mark just
/// laid down, measured from the vertices rather than assumed from the mark's name.
fn ink_centre(list: &DrawList, first: usize) -> Option<f32> {
    let painted = list.vertices.get(first..)?;
    let (mut top, mut bottom) = (f32::INFINITY, f32::NEG_INFINITY);
    for vertex in painted {
        top = top.min(vertex.pos[1]);
        bottom = bottom.max(vertex.pos[1]);
    }
    (top <= bottom).then(|| (top + bottom) * 0.5 / list.scale())
}

/// Move everything painted since `first` so that its ink centre lands on `centre`.
///
/// The mark is painted first and measured after, rather than placed by a formula per mark: the ink
/// of a glyph comes from the rasteriser and the ink of a drawn mark from the shapes its arm pushes,
/// and both are already the truth by the time the vertices exist. Nothing here knows which arm ran.
fn put_ink_on(list: &mut DrawList, first: usize, centre: f32) {
    let Some(current) = ink_centre(list, first) else {
        return;
    };
    let dy = (centre - current) * list.scale();
    if dy == 0.0 {
        return;
    }
    if let Some(painted) = list.vertices.get_mut(first..) {
        for vertex in painted {
            vertex.pos[1] += dy;
        }
    }
}

/// Draw one node's own primitives (not its children's).
///
/// `plate` is the wash box of the row this node sits in, when it sits in one: a row's marks hang off
/// the plate and not off the row's box, and the two are not the same rectangle (see [`plate_box`]).
/// It is inherited down the walk rather than recomputed, because a mark is a child and a child does
/// not get to know its parent's class.
///
/// `line` is the same idea one layer up in the type: the box and the type of the row's title, which
/// is what an `anchor="cap"` mark centres its ink on (see [`row_line`]).
fn draw_node(
    node: &Node,
    fonts: &mut Fonts,
    list: &mut DrawList,
    th: &Theme,
    look: &Look,
    plate: Option<crate::tree::Rect>,
    line: Option<Line>,
    // Whether an ancestor (or this node) is selected. One rule, inherited down the walk: every
    // label under a selected row, cell or chip is set in the loud weight, so a document does not
    // have to repeat `weight="bold"` on each word a selection can reach.
    selected: bool,
) -> usize {
    let rect = node.rect;
    // Glyphs and pictures are placed from the unsnapped box; plates and rails from the snapped one.
    let exact = if node.rect_exact.is_empty() {
        rect
    } else {
        node.rect_exact
    };
    // An icon may have no box of its own — it is placed by its column and paints from a nudge — so it
    // is the one kind that is allowed to be zero-sized.
    if rect.is_empty() && node.kind != Kind::Icon {
        return 0;
    }
    let mut emitted = 0;

    // A picture paints its own box: the generic plate would fill the node's whole rect and then be
    // covered by the picture, which is one wasted quad and, worse, a visible tint under a sleeve whose
    // air margins are rounded off.
    if node.style.frame == Some("panel") {
        // The overlay panel: a border-coloured box, the panel face inset by one hairline, and a
        // highlight along the top's straight segment only — its corners belong to the ring.
        let radius = GEOM.radius_lg.min(rect.w.min(rect.h) * 0.5);
        list.rounded(rect.x, rect.y, rect.w, rect.h, radius, th.border, th.border);
        list.rounded(
            rect.x + GEOM.line,
            rect.y + GEOM.line,
            (rect.w - 2.0 * GEOM.line).max(0.0),
            (rect.h - 2.0 * GEOM.line).max(0.0),
            (radius - GEOM.line).max(0.0),
            th.panel,
            th.panel,
        );
        list.rect(
            rect.x + radius,
            rect.y,
            (rect.w - 2.0 * radius).max(0.0),
            GEOM.line,
            th.border_hi,
        );
        emitted += 3;
    }
    // A button is an outline, not a slab: one hairline ring in the node's `surface` token, with the
    // box left transparent. `class` names the corner (`box` is the toolkit's `radius_md`, the light
    // rounding a control wants), and a document that names no class gets the middle one.
    if node.style.frame == Some("outline") {
        let radius = node
            .style
            .radius
            .or_else(|| node.style.class.and_then(|class| class_radius(class, rect.h)))
            .unwrap_or(GEOM.radius_md);
        // A weight on the node is a weight on its ring and its face: a dimmed control must dim as a
        // whole, or an unbound key's outline stays as loud as a bound one's.
        let weight = |mut rgba: Rgba| {
            if let Some(alpha) = node.style.alpha {
                rgba[3] *= alpha;
            }
            rgba
        };
        let ink = weight(
            th.get(node.style.surface.unwrap_or("border_hi"))
                .unwrap_or(th.border_hi),
        );
        // The ring is a box of the ring's colour with the *page's* colour laid back over it, inset by
        // one hairline: the draw list has no stroke primitive, and a transparent interior would show
        // whatever is underneath only if there were a stencil. `surface2` is that page — the surface
        // the control stands on — and a document that names none gets a filled box, which is the
        // honest reading of "no background declared".
        list.rounded(rect.x, rect.y, rect.w, rect.h, radius, ink, ink);
        if let Some(face) = node.style.surface2.and_then(|token| th.get(token)).map(weight) {
            list.rounded(
                rect.x + GEOM.line,
                rect.y + GEOM.line,
                (rect.w - 2.0 * GEOM.line).max(0.0),
                (rect.h - 2.0 * GEOM.line).max(0.0),
                (radius - GEOM.line).max(0.0),
                face,
                face,
            );
            emitted += 1;
        }
        emitted += 1;
    }
    let paints_itself =
        matches!(node.kind, Kind::Picture | Kind::Image | Kind::Icon) || node.style.frame.is_some();
    if !paints_itself {
        // The shadow is a property of the node's *box*, not of its fill: the centre column and the
        // library column float over the frame's ground with no surface of their own, and a shadow
        // that only existed when there was something to paint could not say so.
        if let Some(offset) = node.style.shadow {
            let plate = plate_box(node);
            let (up, down) = node.style.shadow_spread.unwrap_or((0.0, 0.0));
            list.shadow(
                plate.x - up,
                plate.y + offset - up,
                plate.w + up * 2.0,
                plate.h + up + down,
                GEOM.radius_lg,
                node.style.shadow_blur.unwrap_or(30.0),
                0.55,
            );
            emitted += 1;
        }
        if let Some(fill) = surface(th, node) {
            let plate = plate_box(node);
            let (plate_x, plate_w2) = (plate.x, plate.w);
            let (plate_y, height) = (plate.y, plate.h);
            // A plate may be a vertical gradient: the second token is what the bottom edge fades
            // to. Without one it is the same colour twice, which is a flat surface.
            let fill = match node.style.alpha {
                // A scrim: the ground's own token, heavier. Multiply, never replace — the token still
                // decides the hue, and the audit still sees a named colour.
                Some(alpha) => {
                    let mut rgba = fill;
                    rgba[3] *= alpha;
                    rgba
                }
                None => fill,
            };
            let foot = node
                .style
                .surface2
                .and_then(|token| th.get(token))
                .map(|mut rgba| {
                    // `with_alpha` *replaces* the alpha; a weight multiplies it. The document's weight
                    // is the replacement, so a token that is opaque becomes a twelfth of itself.
                    if let Some(alpha) = node.style.alpha2 {
                        rgba[3] = alpha;
                    }
                    rgba
                })
                .unwrap_or(fill);
            let radius = node
                .style
                .radius
                .or_else(|| node.style.class.and_then(|class| class_radius(class, height)))
                .unwrap_or(GEOM.radius_md);
            list.rounded(plate_x, plate_y, plate_w2, height, radius, fill, foot);
            emitted += 1;
        }
    }

    // A setting's sample: the plate is painted first, the sample on it, and the node's own ink
    // after — a button's picture sits under its word, not over it.
    if let Some(preview) = node.style.preview {
        emitted += paint_preview(list, th, node, rect, preview);
    }

    // A procedural field under the node's own ink. `shader="plasma"` on a pane paints a moving
    // surface across its plate and every label on the pane stays readable on top of it; a stack
    // (`shader="tunnel+plasma"`) is one pass per name, in the order the markup named them, so the
    // second blends over the first. The plate's own colour is the shader's ground and the accent
    // is its second stop — a node without a surface (a bare row, a label) grounds on the frame's
    // own bottom colour, which is what "the background of anything" means for a node that had no
    // background of its own.
    if !node.style.shaders.is_empty() {
        let plate = plate_box(node);
        let radius = node
            .style
            .radius
            .or_else(|| node.style.class.and_then(|class| class_radius(class, plate.h)))
            .unwrap_or(GEOM.radius_md);
        let mut base = surface(th, node).unwrap_or(th.bg_bottom);
        if let Some(alpha) = node.style.alpha {
            base[3] *= alpha;
        }
        let accent = th.accent;
        for shader in node.style.shaders.iter() {
            // The node's own number, when the markup gave one (`shader-arg`), takes the scale slot:
            // the readout mode draws it, and every other mode ignores that slot.
            let scale = node.props.shader_arg.unwrap_or(shader.scale);
            list.effect(
                plate.x,
                plate.y,
                plate.w,
                plate.h,
                shader.mode as f32,
                scale,
                shader.intensity,
                radius,
                base,
                accent,
            );
            // The readout is *data*, not a field: record the ink its digits are drawn in, so the
            // paint audit can hold a number to the line it belongs to. Zero draws nothing — the
            // playing row's bars stand in the number's place — so there is no ink to name.
            if shader.mode == 3 {
                if let Some(value) = node.props.shader_arg {
                    if value >= 1.0 {
                        let ink_box = vfd_ink(plate, value as u32);
                        paint::shape(paint::Shape {
                            id: node_id(&node.path),
                            x: ink_box.x,
                            y: ink_box.y,
                            w: ink_box.w,
                            h: ink_box.h,
                            // The accent the digits are drawn in — the same `accent` handed to the
                            // stage two lines up, so the record cannot disagree with the frame. It
                            // is the sleeve's hue whenever the cover theme is on, which is the
                            // owner's rule: an indicator is decoration, and decoration wears the
                            // sleeve.
                            ink: th.accent,
                            anchored: false,
                        });
                    }
                }
            }
            emitted += 1;
        }
    }

    if node.kind == Kind::Picture {
        // The sleeve is the column's picture, and the column decides how it takes the box: **fit**
        // (the default) shows the whole picture — the largest box with its own aspect, centred — and
        // `fill` crops it to the box. The owner's rule: cut an album cover only when asked to,
        // because the picture is the pane's reason to exist and half a sleeve is not a sleeve. A
        // fitted picture paints nothing around itself, and the pane must not put an opaque plate
        // under that air, or the letterbox reads as a black band and the picture as a stamp in it.
        if exact.w <= 1.0 || exact.h <= 1.0 {
            return 0;
        }
        match look.picture {
            Some((aw, ah)) if aw > 0 && ah > 0 => {
                if look.picture_fill {
                    list.image_fill(exact.x, exact.y, exact.w, exact.h, GEOM.radius_art, [1.0; 4]);
                } else {
                    let picture = contained(exact, aw as f32, ah as f32);
                    list.image(
                        picture.x,
                        picture.y,
                        picture.w,
                        picture.h,
                        GEOM.radius_art,
                        [1.0; 4],
                    );
                }
            }
            _ => {
                // A stopped player keeps the pane: the plate with one note is the "nothing here yet"
                // that a listener recognises, and it is cheaper than an empty hole. The plate is the
                // picture's own box, so the pane does not jump when the sleeve lands.
                let fill = surface(th, node).unwrap_or(th.panel_inset);
                list.rounded(
                    exact.x,
                    exact.y,
                    exact.w,
                    exact.h,
                    GEOM.radius_art,
                    fill,
                    th.panel,
                );
                let side = exact.w.min(exact.h);
                let glyph_size = (side * 0.26).clamp(20.0, 64.0);
                let mut buf = [0u8; 4];
                let glyph = '\u{266a}'.encode_utf8(&mut buf);
                let gw = fonts.measure(glyph, glyph_size, Face::Symbols);
                fonts.layout_line(
                    list,
                    glyph,
                    exact.x + (exact.w - gw) * 0.5,
                    exact.y + exact.h * 0.5 - glyph_size * 0.55,
                    glyph_size,
                    Face::Symbols,
                    // A watermark, not a label: at 8% the note reads as texture on the plate, and the
                    // pane still says "nothing is playing" without shouting it.
                    crate::theme::with_alpha(th.text, 0.08),
                );
            }
        }
        return 1;
    }

    if node.kind == Kind::Image {
        // A projected face paints its own four corners; the node's rect is then only the box the
        // tree lays out, hit-tests and culls against. The renderer must not recompute the corners —
        // the projection is the pane's, and a second copy of it here is the second layout this
        // refactor exists to delete.
        if let Some(face) = node.props.quad {
            let layer = node
                .props
                .image
                .as_ref()
                .and_then(|image| look.images.and_then(|images| images.layer(&image.key)));
            let mut face = face;
            let alpha = node.style.alpha.unwrap_or(1.0);
            // A face that has a picture and wants it is the sleeve; everything else is the case's
            // own body, whose material belongs to the case shader and not to the document — of the
            // surface token's fill only the alpha survives. A sleeve that has not arrived falls
            // back to that plate instead of leaving a hole in the middle of the carousel.
            let tint = if layer.is_some() && face.blend > 0.0 {
                [1.0, 1.0, 1.0, alpha]
            } else {
                face.blend = 0.0;
                let mut fill = surface(th, node).unwrap_or(th.panel_inset);
                fill[3] *= alpha;
                fill
            };
            list.jewel(face, layer.unwrap_or(0), tint);
            return 1;
        }
        // The picture first, then a hairline of the pane's own surface stops a bright sleeve from
        // bleeding into the pane's edge.
        let layer = node
            .props
            .image
            .as_ref()
            .and_then(|image| look.images.and_then(|images| images.layer(&image.key)));
        match layer {
            Some(layer) => {
                // A sleeve's corner is the art radius, not the plate's: a picture rounded like a
                // card reads as a card, and the wall's cells are the first place it shows.
                list.cover(
                    rect.x,
                    rect.y,
                    rect.w,
                    rect.h,
                    node.style
                        .class
                        .and_then(|class| class_radius(class, rect.h))
                        .unwrap_or(GEOM.radius_lg),
                    layer,
                    [1.0, 1.0, 1.0, 1.0],
                );
                return 1;
            }
            None => return 0,
        }
    }

    if node.kind == Kind::Icon {
        // Where this node's ink begins in the vertex list: the two exits below record the box it
        // occupied, and a recorded box lets an optical audit measure the mark's placement.
        let first_vertex = list.vertices.len();
        // What the document asked for, and where the row's own line of type is: the two answers an
        // `anchor="cap"` mark needs before it knows where its ink belongs.
        let anchor = Anchor::of(node);
        let cap_target = match (anchor, line) {
            (Anchor::Cap, Some(line)) => Some(cap_centre(fonts, line)),
            _ => None,
        };
        // A drawn mark first: the folder is part of the design's language, so it is shapes and not a
        // character that happens to exist in the font.
        if let Some(mark) = node.props.mark {
            // `alpha` on a mark is a weight on its ink, not on a surface: the tab strip dims the
            // marks of the tabs that are not lit, and the connection dot breathes. A weight keeps the
            // colour a token — the alternative is a second, translucent copy of every hue.
            let mut colour = ink(th, node.style.ink);
            if let Some(weight) = node.style.alpha {
                colour[3] *= weight;
            }
            match mark {
                "folder" => {
                    // The same two rounded rects the old `tab_icon` drew: a tab on the left shoulder
                    // and the body under it. The pair is twelve units tall inside a thirteen-unit
                    // box, and it is the *pair* that gets centred — drawn from the box's top it
                    // hung half a unit low, and the folder read as a mark that had slipped.
                    let top = rect.y + (rect.h - 12.0) * 0.5;
                    list.rounded(rect.x, top, 6.0, 3.0, 1.0, colour, colour);
                    list.rounded(rect.x, top + 2.0, 13.0, 10.0, 1.5, colour, colour);
                }
                "note" => {
                    list.rounded(rect.x, rect.y, 13.0, 13.0, 2.0, colour, colour);
                }
                // The finder's two marks are the same *ideas* at a smaller scale: its rows are a
                // path and a file under a prompt, and the library's 13-pixel folder is a fifth of
                // the row there. They are named apart rather than unified here, because unifying
                // them is a visual decision about the frame, not a fact about the migration.
                "folder-small" => {
                    // The pair is nine and a half units tall: centred on the box's middle it was
                    // two and a quarter units high, because the tab above the body was not counted
                    // when the body was placed against the base.
                    let top = rect.y + (rect.h - 9.5) * 0.5;
                    list.rounded(rect.x, top + 2.0, 10.0, 7.5, 1.0, colour, colour);
                    list.rounded(rect.x, top, 4.5, 2.5, 1.0, colour, colour);
                }
                // An output: a cone, and two rings of the same ink when it is sounding. The rings
                // fade with the mark's own colour rather than a second token, so "on" is one hue.
                "speaker-on" | "speaker-off" => {
                    // The cone and its wave are twelve units tall between them, and that ink is what
                    // is centred in the box — the document gives the mark the height of the row's
                    // *first line*, because a two-line row's mark belongs to that line and not to
                    // the middle of the pair. `rect.y + 8` was the same intent done by hand, and it
                    // was two units off the line it was written for.
                    let top = rect.y + (rect.h - 12.0) * 0.5 + 2.0;
                    // Centred across as well: the cone, its wave and the two rings are one
                    // thirteen-unit silhouette, and drawn from the box's left edge it sat a unit
                    // and a half left of the middle of a sixteen-unit gutter.
                    let left = rect.x + (rect.w - 13.0) * 0.5;
                    list.rounded(left, top, 5.0, 8.0, 1.0, colour, colour);
                    list.rounded(left + 5.0, top - 2.0, 3.0, 12.0, 1.0, colour, colour);
                    if mark == "speaker-on" {
                        for (ring, alpha) in [(0.0_f32, 0.9_f32), (3.0, 0.45)] {
                            let mut c = colour;
                            c[3] *= alpha;
                            list.rounded(
                                left + 9.0 + ring,
                                top + 2.0 - ring,
                                GEOM.line,
                                4.0 + ring * 2.0,
                                GEOM.line * 0.5,
                                c,
                                c,
                            );
                        }
                    }
                }
                "note-small" => {
                    let base = rect.y + rect.h * 0.5;
                    let note = rect.x + 4.0;
                    list.rect(note, base - 2.0, 1.5, 6.0, colour);
                    list.rounded(note + 1.5, base - 4.5, 4.0, 3.5, 1.5, colour, colour);
                }
                "rail-cursor" => {
                    // The cursor rail of a settings row: the row's own box, inset by three at each end.
                    let x = rect.x + node.props.text_dx.unwrap_or(0.0);
                    list.rounded(
                        x,
                        rect.y + 3.0,
                        GEOM.rail_w,
                        (rect.h - 6.0).max(1.0),
                        GEOM.rail_w * 0.5,
                        colour,
                        colour,
                    );
                }
                "rail" | "rail-playing" => {
                    // The rail a selected or playing row carries at its left edge. Two names because
                    // the design gives them two shapes: a selection rail is the accent at full height,
                    // a playing rail is shorter and thinner and sits inside the plate.
                    let dx = node.props.text_dx.unwrap_or(0.0);
                    // Rails hang off the *plate*, not the box: the plate is the wash the row paints,
                    // and a rail drawn from the row's own rect sits six pixels high of it.
                    let plate = plate.unwrap_or(rect);
                    let plate_y = plate.y;
                    let plate_h = plate.h;
                    // Both rails are centred on the plate *by arithmetic*: `plate_y + 5` put a
                    // ten-unit-shorter rail five units from the top and five from the bottom only
                    // while the plate happened to be the height the number was written for, and the
                    // library's plate is not. Half of what is left over is the definition of centred.
                    let (x, w, r, inset) = if mark == "rail" {
                        (rect.x + dx, GEOM.rail_w, GEOM.rail_w * 0.5, 10.0)
                    } else {
                        (
                            rect.x + dx + GEOM.line,
                            GEOM.rail_w * 0.66,
                            GEOM.rail_w * 0.33,
                            14.0,
                        )
                    };
                    let h = (plate_h - inset).max(1.0);
                    let y = plate_y + (plate_h - h) * 0.5;
                    list.rounded(x, y, w, h, r, colour, colour);
                }
                "bars" => {
                    // Three bars, with two readings. **Some levels** are the track's own spectrum,
                    // cut to the three bands the gutter has room for — the analyser's FFT, heavily
                    // simplified — and each bar is its band, from a floor a quiet passage still
                    // shows to the height this mark has carried since the queue was first drawn.
                    // **None** is a frame with no analyser at all: the headphones tab's mark, a
                    // phone, a player whose `cava` is missing. There the shape is an *icon* — three
                    // bars of three sizes, the equaliser every listener knows — and it claims
                    // "playing" rather than a level; a chart of a silence nobody measured would be
                    // a lie with data in it. Both readings stand on one baseline, because three
                    // levels read as a spectrum and three blinks read as a lamp.
                    let base_x = rect.x + node.props.text_dx.unwrap_or(0.0);
                    // Centred on the *plate*, like the rails, so the marker reads as inside the row
                    // rather than below it. The tallest bar's middle is the row's middle.
                    let plate = plate.unwrap_or(rect);
                    let centre = plate.y + plate.h * 0.5;
                    let (floor, ceiling) = (3.0, 12.0);
                    let baseline = centre + ceiling * 0.5;
                    let heights = match look.meter {
                        Some(bands) => bands.map(|level| floor + (ceiling - floor) * level.clamp(0.0, 1.0)),
                        None => [ceiling * 0.40, ceiling, ceiling * 0.66],
                    };
                    for (bar, h) in heights.into_iter().enumerate() {
                        list.rounded(
                            base_x + bar as f32 * 5.0,
                            baseline - h,
                            2.5,
                            h,
                            1.25,
                            th.accent,
                            th.accent2,
                        );
                    }
                }
                "dot" => {
                    // A round marker: the header line's play state, and the gutter mark of a playing
                    // row. The document says how big it is and where it sits; the mark is a circle
                    // whatever that box is, so the two sizes are one shape.
                    let side = rect.w.min(rect.h).max(1.0);
                    let x = rect.x + (rect.w - side) * 0.5 + node.props.text_dx.unwrap_or(0.0);
                    let y = rect.y + (rect.h - side) * 0.5 + node.props.glyph_dy.unwrap_or(0.0);
                    list.rounded(x, y, side, side, side * 0.5, colour, colour);
                }
                "switch-on" | "switch-off" => {
                    // A settings row's switch: one rounded track and one knob, so the two states
                    // are the knob's two stops rather than two words a reader has to compare.
                    // **On** fills the track with the row's ink (accent, or danger when a plugin
                    // failed) and puts a dark knob at the far end; **off** leaves the track as a
                    // faint wash and parks the knob at the near end in the row's ink. The shape
                    // carries the state, which is what keeps "on" from being a hue alone.
                    let track_h = rect.h.max(1.0);
                    let track_w = rect.w.max(1.0);
                    let on = mark == "switch-on";
                    let track = if on {
                        colour
                    } else {
                        crate::theme::with_alpha(colour, colour[3] * 0.28)
                    };
                    let radius = track_h * 0.5;
                    list.rounded(rect.x, rect.y, track_w, track_h, radius, track, track);
                    let knob = (track_h - 4.0).max(1.0);
                    let travel = (track_w - knob - 4.0).max(0.0);
                    let knob_x = rect.x + 2.0 + if on { travel } else { 0.0 };
                    let knob_ink = if on { th.text_on_accent } else { colour };
                    list.rounded(
                        knob_x,
                        rect.y + (track_h - knob) * 0.5,
                        knob,
                        knob,
                        knob * 0.5,
                        knob_ink,
                        knob_ink,
                    );
                }
                "aurora" => {
                    // The logo: four ribbons rising from one baseline, a curtain of light rather than
                    // a letter in a chip. The tallest carries the accent; the rest fade to a tenth of
                    // their hue at the foot, so the mark reads as light dying out downward. The
                    // baseline sits above the box's edge, which is what gives the mark air on all
                    // four sides.
                    let logo = rect.h;
                    let (ribbon, gap, air) = (4.0, 3.5, 5.0);
                    let base = rect.y + logo - air;
                    let ribbons = [
                        (0.34, th.text_faint),
                        (0.60, th.text_dim),
                        (1.00, colour),
                        (0.70, th.text_dim),
                    ];
                    for (index, (share, hue)) in ribbons.iter().enumerate() {
                        let height = logo * share;
                        let x = rect.x + index as f32 * (ribbon + gap);
                        let foot = crate::theme::with_alpha(*hue, hue[3] * 0.10);
                        list.rounded(x, base - height, ribbon, height, ribbon * 0.5, *hue, foot);
                    }
                }
                "tab-list" => {
                    // The tabs' marks, the shapes `tab_icon` drew by hand: a list of tracks, a
                    // person, a cover, a running order, a lens. A tab's hue is its identity, so the
                    // marks take the node's ink and never a colour of their own.
                    //
                    // Three rules eleven units tall: the *rules* are centred in the tab's box, not
                    // started at its top. Every mark is centred by its own ink (`tab_ink`), because
                    // a strip of marks centred half by the em and half by the box is a strip whose
                    // icons sit at four different heights — which is exactly what it looked like.
                    let top = rect.y + (rect.h - 11.0) * 0.5;
                    for (index, width) in [13.0, 10.0, 11.5].into_iter().enumerate() {
                        list.rounded(rect.x, top + index as f32 * 4.5, width, 2.0, 1.0, colour, colour);
                    }
                }
                "tab-artists" => {
                    list.rounded(rect.x + 3.5, rect.y, 6.0, 6.0, 3.0, colour, colour);
                    list.rounded(rect.x + 1.0, rect.y + 7.5, 11.0, 5.5, 2.5, colour, colour);
                }
                "tab-albums" => {
                    // A cover with a label block cut out of it: the punches are the bar's own ground,
                    // which is what makes the mark read as a sleeve instead of a square.
                    let ground = th.bg_top;
                    list.rounded(rect.x, rect.y, 13.0, 13.0, 2.0, colour, colour);
                    list.rounded(rect.x + 3.0, rect.y + 3.0, 4.0, 4.0, 1.0, ground, ground);
                    list.rounded(rect.x + 3.0, rect.y + 8.5, 7.0, 1.5, 0.75, ground, ground);
                }
                "tab-playlists" => {
                    // Dots and rules, eleven units tall like the list mark beside it — same ink
                    // height, same centring, so the two tabs' marks read as one row of marks.
                    let top = rect.y + (rect.h - 11.0) * 0.5;
                    for index in 0..3 {
                        let y = top + index as f32 * 4.5;
                        list.rounded(rect.x, y, 2.0, 2.0, 1.0, colour, colour);
                        list.rounded(rect.x + 4.0, y, 9.0, 2.0, 1.0, colour, colour);
                    }
                }
                "tab-search" => {
                    // The lens and its handle are ten and a half units tall between them: the handle
                    // hangs past the lens, so the lens starts half a unit above the middle of the
                    // handle's foot and the mark's ink — not the lens — is what is centred.
                    let top = rect.y + (rect.h - 10.5) * 0.5;
                    let ground = th.bg_top;
                    list.rounded(rect.x, top, 9.5, 9.5, 4.75, colour, colour);
                    list.rounded(rect.x + 2.0, top + 2.0, 5.5, 5.5, 2.75, ground, ground);
                    list.rounded(rect.x + 8.0, top + 8.5, 4.5, 2.0, 1.0, colour, colour);
                }
                "tab-tag" => {
                    // A tag: a square label with a punched hole and two rules, so the Tags tab has
                    // its own mark instead of wearing the Search lens.
                    let ground = th.bg_top;
                    list.rounded(rect.x + 1.0, rect.y + 1.0, 11.0, 11.0, 2.0, colour, colour);
                    list.rounded(rect.x + 3.5, rect.y + 3.5, 2.5, 2.5, 1.25, ground, ground);
                    list.rounded(rect.x + 7.0, rect.y + 4.0, 3.5, 1.5, 0.75, ground, ground);
                    list.rounded(rect.x + 4.0, rect.y + 7.0, 6.5, 1.5, 0.75, ground, ground);
                }
                "tab-settings" => {
                    // A cog: four teeth through a ring, with the axle punched out in the bar's
                    // ground. Same 13-unit box and same ink height as the other tab marks.
                    let ground = th.bg_top;
                    list.rounded(rect.x + 4.5, rect.y, 4.0, 13.0, 1.5, colour, colour);
                    list.rounded(rect.x, rect.y + 4.5, 13.0, 4.0, 1.5, colour, colour);
                    list.rounded(rect.x + 1.5, rect.y + 1.5, 10.0, 10.0, 5.0, colour, colour);
                    list.rounded(rect.x + 4.5, rect.y + 4.5, 4.0, 4.0, 2.0, ground, ground);
                }
                // The phone's transport: a play triangle, two pause bars, and a skip mark on
                // either side. Shapes, not glyphs — Roboto has none of `◀ ▶ ▮`, and the
                // phone's font stack is Roboto alone. The triangle is a degenerate `facet` (a
                // quad with two corners on one point): the shape pipeline's inside test is an
                // affine image of the unit square with a radius of zero, so it fills the
                // triangle exactly.
                "transport-play" => {
                    let (cx, cy) = (rect.x + rect.w * 0.5, rect.y + rect.h * 0.5);
                    list.facet(
                        [
                            [cx - 6.5, cy - 8.0],
                            [cx + 6.5, cy],
                            [cx + 6.5, cy],
                            [cx - 6.5, cy + 8.0],
                        ],
                        colour,
                        colour,
                    );
                }
                "transport-pause" => {
                    let (cx, cy) = (rect.x + rect.w * 0.5, rect.y + rect.h * 0.5);
                    list.rounded(cx - 6.0, cy - 8.0, 4.0, 16.0, 1.0, colour, colour);
                    list.rounded(cx + 2.0, cy - 8.0, 4.0, 16.0, 1.0, colour, colour);
                }
                "transport-prev" | "transport-next" => {
                    let (cx, cy) = (rect.x + rect.w * 0.5, rect.y + rect.h * 0.5);
                    let right = mark == "transport-next";
                    // The bar is the wall the skip points at — `|◀` and `▶|` — and the
                    // triangle's point stands one unit off it.
                    let bar_x = if right { cx + 5.0 } else { cx - 7.0 };
                    list.rounded(bar_x, cy - 8.0, 2.0, 16.0, 0.5, colour, colour);
                    let base = if right { cx - 6.0 } else { cx + 6.0 };
                    let point = if right { cx + 4.0 } else { cx - 4.0 };
                    list.facet(
                        [[base, cy - 8.0], [base, cy - 8.0], [base, cy + 8.0], [point, cy]],
                        colour,
                        colour,
                    );
                }

                _ => {}
            }
            // Rails and the playing bars are placed against their *plate*, not against their own
            // box: a rail is an edge mark and the bars breathe from the plate's middle. Everything
            // else in this list is centred in the box the layout gave it, and the record says which
            // is which so the audit does not have to guess from the ink's shape.
            let anchored = matches!(mark, "rail" | "rail-playing" | "rail-cursor" | "bars");
            // A mark that asked for `anchor="cap"` is moved once it has been drawn, because a drawn
            // mark's ink is whatever its arm pushed — the folder's pair of rects, the tab strip's
            // three rules — and only the vertices know where that ended up.
            if let Some(centre) = cap_target {
                put_ink_on(list, first_vertex, centre);
            }
            record_mark(list, first_vertex, node, colour, anchored);
            return 1;
        }
        if let Some(glyph) = node.props.icon {
            let size = node.props.glyph_size.unwrap_or(node.rect.h.min(TYPE.body));
            let mut buf = [0u8; 4];
            let text = glyph.encode_utf8(&mut buf);
            let width = fonts.measure(text, size, Face::Symbols);
            // Centred in its column: an icon is placed by the layout, never by the glyph's advance.
            let x = exact.x + (exact.w - width) * 0.5;
            // ...and, under `anchor="box"`, centred *by its own ink*, not by the em box it was cut
            // from. `(h - size) * 0.5` put every mark at the height its glyph happened to sit inside
            // the em, so a row of icons — the tab strip is seven different glyphs — came out as a
            // row of marks on seven different lines. `glyph_optical_y` is the same rule the labels
            // get, measured on the bitmap instead of on the cap height. `anchor="none"` is that old
            // em-box placement kept as an escape hatch, and `anchor="cap"` moves the ink onto the
            // row's line below, once the glyph has been painted and its ink can be measured.
            let nudge = node.props.glyph_dy.unwrap_or(0.0);
            let y = match anchor {
                Anchor::None => exact.y + (exact.h - size) * 0.5,
                _ => fonts.glyph_optical_y(exact.y, exact.h, text, size, Face::Symbols),
            } + if cap_target.is_some() {
                // The anchor places the ink; the nudge goes on top of that placement below, so a
                // document that still carries a `glyph_dy` is not swallowed by the measurement.
                0.0
            } else {
                nudge
            };
            paint::with_id(node_id(&node.path), || {
                fonts.layout_line(list, text, x, y, size, Face::Symbols, ink(th, node.style.ink))
            });
            if let Some(centre) = cap_target {
                put_ink_on(list, first_vertex, centre + nudge);
            }
            record_mark(list, first_vertex, node, ink(th, node.style.ink), false);
            return 1;
        }
        return 0;
    }

    let is_text = matches!(node.kind, Kind::Label | Kind::Header);
    if is_text && !node.props.text.is_empty() {
        let (size, face) = label_type(node);
        // Fitting measures against the *exact* width: a box snapped to the device grid can be half a
        // pixel narrower than the room the layout gave it, and half a pixel is enough to turn
        // "quiet-plasma" into "quiet-plasm…".
        let room = if exact.w > 0.0 { exact.w } else { rect.w };
        // A line the document set one weight louder (`weight="bold"`), or every line inside a
        // selected node: the selection's loudness is decided here, once, for every document. The
        // fit, the cap band, the measure and the glyphs all read the same answer.
        let bold = node.props.bold || selected;

        let fitted = match node.props.fit {
            Fit::None => node.props.text.clone(),
            Fit::End => end_fit(
                fonts,
                &node.props.text,
                size,
                room,
                face,
                crate::i18n::rtl(),
                bold,
            ),
            Fit::Middle => fonts.fit_middle_weighted(&node.props.text, size, room, face, bold),
            // The tail survives and the ellipsis leads: a path is told from its neighbour by its
            // end, and its head is the shelf every row of that album shares.
            Fit::Start => fonts.fit_tail_weighted(&node.props.text, size, room, face, bold),
            // Nothing is cut: the line is whole and slides inside the box below, because its reader
            // has left it alone long enough to want its end.
            Fit::Marquee => node.props.text.clone(),
        };
        let marquee = node.props.fit == Fit::Marquee;
        // Vertical centring lives here, not in layout: the tree gives a label its row's height, and
        // the glyphs sit on a baseline inside that box.
        //
        // It is the *cap box* that gets centred, not the em box: `(h - size) * 0.5` left every line
        // of caps a pixel and a half above the middle and every line with descenders two below, and
        // the difference between those two readings is what the hand-tuned `text_dy` on half the
        // panes was compensating for. `cap_metrics` measures the face instead of assuming it, so a
        // label's ink keeps as much room above it as below its baseline whatever the type size.
        let (line_y, cap_h) = fonts.cap_metrics_weighted(size, face, bold);
        let baseline_target = exact.y + (exact.h - cap_h) * 0.5 + cap_h;
        let baseline_y = baseline_target - line_y + node.props.text_dy.unwrap_or(0.0);
        // A line that names a second ink, or a pad, is cut after the fit and before the measurement:
        // the pieces are what the shaper will lay out, so their sum is the width the alignment has
        // to use. The whole-line measurement would disagree with the painted runs by the shaper's
        // kerning, and a right-aligned bar would end a fraction of a pixel off its edge.
        let runs = match node.props.angle == 0.0 {
            // A hint line is keys and words, and the keys wear the chip's ink rather than the
            // line's: the ` · ` between segments is the line's second ink. Only an untruncated
            // line can be cut this way — a cut in the middle of a hint is not the string the caps
            // were measured against, so a folded line is painted plain.
            true if node.style.keys && !marquee && fitted == node.props.text => Some(hint_runs(&fitted)),
            // A turned line stays one run: the rotation is performed on a single shaped line and
            // every caller of the rotation is a column header, not a number in a gutter.
            true if node.props.sep_ink.is_some() || node.props.pad_zeros => {
                Some(inked_runs(&fitted, node.props.pad_zeros))
            }
            _ => None,
        };
        let width = match &runs {
            Some(runs) => runs
                .iter()
                .map(|(text, _)| fonts.measure_weighted(text, size, face, bold))
                .sum(),
            None => fonts.measure_weighted(&fitted, size, face, bold),
        };
        let x = match node.props.align {
            crate::tree::Align::Start => exact.x,
            crate::tree::Align::Middle => {
                // Centred lines land on a whole logical pixel: half a pixel either way is what makes
                // a stack of centred text look like it is swaying. The old overlay rounded here too.
                let centred = exact.x + (exact.w - width) * 0.5;
                if !node.props.no_round {
                    centred.round()
                } else {
                    centred
                }
            }
            crate::tree::Align::End => exact.x + (exact.w - width).max(0.0),
        } + node.props.text_dx.unwrap_or(0.0);
        // The marquee's offset: what the box cannot hold is the travel, and the label's `slide` is
        // the clock. The renderer measures the travel itself, so no document repeats the geometry
        // of the box it is drawn in — the reason this is the text layer's job and not a pane's.
        let (marquee_offset, marquee_travel) = if marquee {
            let ink = fonts.measure_weighted(&fitted, size, face, bold);
            let travel = (ink - room).max(0.0);
            (
                crate::marquee::offset(node.props.slide.unwrap_or(0.0), travel),
                travel,
            )
        } else {
            (0.0, 0.0)
        };
        let x = x - marquee_offset;
        // A key's cap: a small rounded plate under the glyphs, sized to the run and never to the
        // column it sits in — a chord's cap that filled a two-hundred-unit column would be a bar,
        // and the point is that the box fills the *key*. The plate is the ink's own wash at
        // [`KEY_CAP_WEIGHT`]: a dark key on every ground a skin ships, dark enough that the accent
        // chord standing on it is the loud part, and never a grey button the pointer could press.
        if node.style.key && !marquee && width > 0.0 {
            let pad = 4.0;
            let cap_h = (size * 1.5).min(exact.h - 1.0).max(size);
            let cap_y = exact.y + (exact.h - cap_h) * 0.5;
            // The cap is the key's plate, and the label's own weight is the line's: a hint
            // line that folds away must take its keys with it, or the plates stay standing
            // under words that are no longer there.
            paint_key_cap(
                list,
                th,
                x - pad,
                cap_y,
                width + pad * 2.0,
                cap_h,
                node.style.alpha,
            );
        }
        // A hint line is one string and one run, and each key in it wears the cap: the segments
        // are `key — words`, joined by ` · `, so the caps are painted first at the advances the
        // shaper will use for the words themselves. Truncated text is left plain: a cut in the
        // middle of a hint is not the string the caps were measured against.
        if node.style.keys && !marquee && width > 0.0 && fitted == node.props.text {
            let pad = 4.0;
            let cap_h = (size * 1.5).min(exact.h - 1.0).max(size);
            let cap_y = exact.y + (exact.h - cap_h) * 0.5;
            // The cap is the key's plate, and the label's own weight is the line's: a hint
            // line that folds away must take its keys with it, or the plates stay standing
            // under words that are no longer there.
            let mut pen = x;
            for (index, segment) in fitted.split(" · ").enumerate() {
                if index > 0 {
                    pen += fonts.measure_weighted(" · ", size, face, bold);
                }
                let head = hint_head(segment);
                let head_w = fonts.measure_weighted(head, size, face, bold);
                paint_key_cap(
                    list,
                    th,
                    pen - pad,
                    cap_y,
                    head_w + pad * 2.0,
                    cap_h,
                    node.style.alpha,
                );
                pen += fonts.measure_weighted(segment, size, face, bold);
            }
        }
        // The hand is what lights a link: at rest it keeps the still frame (the accent glyph and
        // the value's own ink), and arriving on it draws the haze, the halo and the rule. `runs`
        // is `None` for a link by construction — the pieces belong to the hint line and the padded
        // number, and neither is a word a press acts on. `lit` is the same mark from a host that
        // already knows the hand is on the word without a pointer over the node (a plugin's link
        // box, `State::lit`), and it is how the bar's links wear one set of marks and not two.
        // `look.link_glow` weighs the light; the rule is ink and stays at any weight.
        if (node.state.lit || (node.state.link && node.state.hovered))
            && node.props.angle == 0.0
            && runs.is_none()
            && width > 0.0
            && !marquee
        {
            paint_link(
                list,
                fonts,
                th,
                &fitted,
                x,
                baseline_y + line_y - cap_h,
                cap_h,
                baseline_y,
                width,
                size,
                face,
                bold,
                node.style.alpha,
                look.link_glow,
            );
        }
        // `alpha` on a text run is a weight on its ink — the same rule marks follow. A plugin's
        // caption is "a token at low alpha", and the weight has to survive the trip through the
        // tree or every translucent label would come out at full strength.
        let mut colour = ink(th, node.style.ink);
        if let Some(weight) = node.style.alpha {
            colour[3] *= weight;
        }
        // The marks are the same weight as the line: a label's alpha is the whole label's, and a
        // separator that escaped it would be the one part of a faint caption at full strength. The
        // second ink is a token of its own — a plugin cannot invent a colour for the marks either.
        let mut sep_colour = ink(th, node.props.sep_ink);
        if let Some(weight) = node.style.alpha {
            sep_colour[3] *= weight;
        }
        // The pad is the line's **own** ink one step down, not a token of its own: the gutter's
        // number wears the accent in the queue and `text_faint` in the picker, and a grey zero
        // beside a red digit would read as two different things. A weight keeps the hue — which is
        // the sleeve's whenever the cover theme is on — and moves only how loud the padding is.
        let mut pad_colour = colour;
        pad_colour[3] *= crate::theme::PAD_WEIGHT;
        // A hint line's keys wear the chip's ink, which is the renderer's own choice: the plate and
        // its border are drawn here, and the ink standing on them belongs to the same decision. A
        // line's alpha is still the whole line's, keys included.
        let mut key_colour = th.text;
        if let Some(weight) = node.style.alpha {
            key_colour[3] *= weight;
        }

        // A sliding line is painted inside its own box: the word is whole, so something has to end
        // it at the box's edge, and the clip is that answer rather than a cut of the string.
        let marquee_clip = if marquee_travel > 0.0 {
            let previous = list.clip();
            list.set_clip(Some([exact.x, exact.y, exact.w, exact.h]));
            Some(previous)
        } else {
            None
        };
        paint::with_id(node_id(&node.path), || {
            // The box the line is centred in, recorded beside the run: the check that asks "is this
            // ink centred" must compare like with like, and the tree holds the snapped rect.
            paint::with_box(exact.y, exact.h, || {
                let Some(runs) = &runs else {
                    return if node.props.angle == 0.0 {
                        fonts.layout_line_weighted(list, &fitted, x, baseline_y, size, face, colour, bold)
                    } else {
                        fonts.layout_line_angled_weighted(
                            list,
                            &fitted,
                            x,
                            baseline_y,
                            size,
                            face,
                            colour,
                            node.props.angle,
                            bold,
                        )
                    };
                };
                // One run per ink, walked from the line's first pen: each piece starts where the
                // previous one ended, so the string still reads as one line and only the marks
                // between its facts, or the zeros that pad its number, change colour.
                let mut pen = x;
                for (text, kind) in runs {
                    let ink = match kind {
                        Piece::Line => colour,
                        Piece::Sep => sep_colour,
                        Piece::Pad => pad_colour,
                        Piece::Key => key_colour,
                    };
                    pen += fonts.layout_line_weighted(list, text, pen, baseline_y, size, face, ink, bold);
                }
                pen
            })
        });
        if let Some(previous) = marquee_clip {
            list.set_clip(previous);
        }
        // The caret is a bar the renderer places at the measured prefix, not a character in the
        // string: a glyph would advance the line, and a value that shifts under the cursor as it
        // moves is a value that looks like it is sliding. A byte offset keeps the bar on the text
        // the reader already sees, whatever the face measures — and when the label was truncated
        // the offset is mapped through the fit, or a cursor anywhere past the cut would park the
        // bar at the line's end.
        if let Some(caret) = node.props.caret {
            let raw = &node.props.text;
            let mut index = caret.min(raw.len());
            while index > 0 && !raw.is_char_boundary(index) {
                index -= 1;
            }
            let caret_chars = raw[..index].chars().count();
            let prefix = fitted_prefix(raw, &fitted, caret_chars);
            let dx = fonts.measure_weighted(&prefix, size, face, bold);
            // `baseline_y` is the top of the line's em box (`layout_line` puts the glyphs on the
            // baseline itself); the bar has to sit on the cap band, which starts one cap above the
            // baseline and not one cap above the line's top.
            let cap_top = baseline_y + line_y - cap_h;
            // The accent, not the line's ink: a caret the colour of the text is a caret a reader
            // finds only by moving it. It does not blink — a frame is a still picture and the
            // owner asked for one that is always there.
            list.rect(x + dx, cap_top, CARET_W, cap_h, th.accent_bright);
        }
        emitted += 1;
    }

    match node.kind {
        Kind::Waterfall => {
            if let Some(image) = &node.props.waterfall {
                // One quad: the renderer uploads the picture and the shader applies the ramp.
                // The ramp's ends are the quad's two colours: the shader interpolates between them
                // through the level, and the plugin's middle stops are what the palette snaps to
                // when the op is built, so nothing here invents a colour.
                let tint = image.ramp[0];
                let tint2 = image.ramp[3];
                list.waterfall(rect.x, rect.y, rect.w, rect.h, image.clone(), tint, tint2);
                emitted += 1;
            }
        }
        Kind::Slot => {
            // A plugin slot paints nothing of its own: its ops arrive as child nodes.
        }
        Kind::FamilyMark => {
            if let Some(mark) = node.props.family_mark {
                // One effect quad, mode 6..12 in the background effect shader: the ink is the
                // snapped family token and the shape is the stage's. Like the heart, the mark is a
                // fact — no plate, no shadow, no animation, only coverage.
                let mut ink = node
                    .style
                    .ink
                    .and_then(|token| th.get(token))
                    .unwrap_or(th.text_dim);
                if let Some(alpha) = node.style.alpha {
                    ink[3] = alpha;
                }
                list.effect(
                    rect.x,
                    rect.y,
                    rect.w,
                    rect.h,
                    mark.mode(),
                    0.0,
                    1.0,
                    0.0,
                    ink,
                    ink,
                );
                emitted += 1;
            }
        }
        Kind::Heart => {
            if let Some(state) = node.props.heart {
                // One effect quad, mode 4 in the background effect shader: the state rides in the
                // effect's `scale` slot and the ink is the snapped token. The mark is a fact, so it
                // has no shadow, no glow and no animation — only coverage.
                let mut ink = node
                    .style
                    .ink
                    .and_then(|token| th.get(token))
                    .unwrap_or(th.text_dim);
                if let Some(alpha) = node.style.alpha {
                    ink[3] = alpha;
                }
                list.effect(
                    rect.x,
                    rect.y,
                    rect.w,
                    rect.h,
                    4.0,
                    state.state(),
                    1.0,
                    0.0,
                    ink,
                    ink,
                );
                emitted += 1;
            }
        }
        _ => {}
    }

    emitted
}

/// The end fit, with its ellipsis at the end the reader comes to last.
///
/// [`Fonts::fit`] keeps the head and appends the ellipsis to the logical end. In a right-to-left
/// line that end is the left edge, but the ellipsis is drawn by the frame's own face rather than by
/// the script's fallback, so cosmic-text gives it a span of its own — and a trailing span like that
/// lands at the visual right, i.e. at the reading *start*, where the cut is not. A LEFT-TO-RIGHT
/// MARK in front of the ellipsis gives it an LTR run of its own, which an RTL paragraph places at
/// its left edge; the mark advances nothing, so neither the fit's search nor the measured width
/// changes. A line that fits whole, or one that does not end in the fit's ellipsis, is untouched.
fn end_fit(fonts: &mut Fonts, text: &str, size: f32, room: f32, face: Face, rtl: bool, bold: bool) -> String {
    let fitted = fonts.fit_weighted(text, size, room, face, bold);
    if !rtl || fitted == text || !fitted.ends_with('…') {
        return fitted;
    }
    let head = &fitted[..fitted.len() - '…'.len_utf8()];
    format!("{head}\u{200e}…")
}

/// The part of the visible line the cursor at `caret` (a char index into `raw`) sits after.
///
/// `fit_middle` keeps a head, one ellipsis and the raw tail; offsets past the cut therefore do not
/// index the fitted string. Without this mapping the caret of a value longer than its box was
/// clamped to the end of the line, so it stood at the far right wherever the cursor actually was.
fn fitted_prefix(raw: &str, fitted: &str, caret: usize) -> String {
    let raw_chars: Vec<char> = raw.chars().collect();
    // An end fit marks the ellipsis it appended with a zero-width LEFT-TO-RIGHT MARK (`end_fit`);
    // it is not a character of the line the reader sees, so it must not count as a head character
    // here. A line that was not truncated is taken as it is, mark or no mark.
    let fitted_chars: Vec<char> = if fitted == raw {
        fitted.chars().collect()
    } else {
        fitted.chars().filter(|ch| *ch != '\u{200e}').collect()
    };
    if fitted_chars.len() >= raw_chars.len() {
        // Not truncated (or cut by `fit`, which keeps the head): the prefix is the raw head.
        return raw_chars[..caret.min(raw_chars.len())].iter().collect();
    }
    // The tail of a middle fit is the raw tail verbatim; everything before the ellipsis is the
    // head. The fitted line is `head + '…' + tail`, so the common suffix is the tail.
    let mut tail = 0;
    while tail + 1 < fitted_chars.len()
        && fitted_chars[fitted_chars.len() - 1 - tail] == raw_chars[raw_chars.len() - 1 - tail]
    {
        tail += 1;
    }
    let head = fitted_chars.len().saturating_sub(1 + tail);
    if caret <= head {
        return raw_chars[..caret].iter().collect();
    }
    if caret + tail >= raw_chars.len() {
        // In the visible tail: the head, the ellipsis, then the raw characters before the cursor.
        let mut prefix: Vec<char> = fitted_chars[..head + 1].to_vec();
        let from = raw_chars.len() - tail;
        prefix.extend_from_slice(&raw_chars[from..caret]);
        return prefix.into_iter().collect();
    }
    // In the cut middle: there is no visible character there, so the bar stands at the ellipsis.
    fitted_chars[..head + 1].iter().collect()
}

/// The ink the seven-segment readout draws: the box of the lit segments, glow excluded, inside the
/// label's box (which is only the ink's frame — the readout has no plate of its own).
///
/// The shader's own geometry, written once more here because the paint record has to name the ink
/// the eye reads as *the number*: 72% of the box's height (capped by 90% of its width, so a narrow
/// gutter does not run the digits into each other), right-aligned in the box, and vertically
/// centred in it. The segments' capsules reach 0.085..1.915 of the cell's two units, symmetric
/// about 1.0, so the ink's centre is the cell's centre — and that is the point the audit measures.
fn vfd_ink(plate: crate::tree::Rect, value: u32) -> crate::tree::Rect {
    let height = (plate.h * 0.72).min(plate.w * 0.90);
    let width = height * 0.5;
    let gap = height * 0.18;
    let digits = if value < 10 { 1.0 } else { 2.0 };
    let total = digits * width + (digits - 1.0) * gap;
    let x0 = plate.x + plate.w - total;
    let y0 = plate.y + (plate.h - height) * 0.5;
    // The capsules' radius (0.115 unit in the 0..2 cell) is what the segment ends reach past
    // their endpoints: 0.085..1.915 on the vertical axis, in the cell's own units.
    const INK_LOW: f32 = 0.085;
    const INK_HIGH: f32 = 1.915;
    crate::tree::Rect {
        x: x0 + INK_LOW * width,
        y: y0 + (2.0 - INK_HIGH) * height * 0.5,
        w: total - 2.0 * INK_LOW * width,
        h: (INK_HIGH - INK_LOW) * height * 0.5,
    }
}

/// `paint::with_id` takes `&'static str`, and node paths are built at runtime. Interning them keeps
/// one copy per distinct path for the life of the process — a frame builds the same paths every
/// frame, so the map settles after the first one.
/// Record the box an icon's ink actually occupied, so a check can ask "is this mark centred in the
/// box the layout gave it" without guessing from pixels.
///
/// The renderer knows both numbers — the node's rect and the vertices it just pushed — and the
/// picture does not: a pixel probe has to choose a window, and the window either cuts a mark that
/// overflows its box or catches the neighbour's rule. This is the same reason the painted runs
/// carry their own baseline instead of a check measuring ink bottoms.
fn record_mark(list: &DrawList, first: usize, node: &Node, colour: [f32; 4], anchored: bool) {
    if !paint::enabled() {
        return;
    }
    let Some(painted) = list.vertices.get(first..).filter(|v| !v.is_empty()) else {
        return;
    };
    let (mut x0, mut y0, mut x1, mut y1) =
        (f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY);
    for vertex in painted {
        x0 = x0.min(vertex.pos[0]);
        y0 = y0.min(vertex.pos[1]);
        x1 = x1.max(vertex.pos[0]);
        y1 = y1.max(vertex.pos[1]);
    }
    let inv = 1.0 / list.scale();
    paint::shape(paint::Shape {
        id: node_id(&node.path),
        x: x0 * inv,
        y: y0 * inv,
        w: (x1 - x0) * inv,
        h: (y1 - y0) * inv,
        ink: colour,
        anchored,
    });
}

fn node_id(path: &crate::tree::NodePath) -> &'static str {
    if paint::enabled() {
        leak_path(path)
    } else {
        ""
    }
}

fn leak_path(path: &crate::tree::NodePath) -> &'static str {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static PATHS: OnceLock<Mutex<HashMap<String, &'static str>>> = OnceLock::new();
    let map = PATHS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut map = map.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(interned) = map.get(path.as_str()) {
        return interned;
    }
    let leaked: &'static str = Box::leak(path.as_str().to_string().into_boxed_str());
    map.insert(path.as_str().to_string(), leaked);
    leaked
}

/// Render the whole tree.
/// Everything a node needs to paint that is not in the tree: the clock, the window's opacity, and
/// the pictures the frame can supply.
///
/// It is a struct rather than four arguments because each of them is a *fact about the frame*, and a
/// renderer that reaches for globals instead is a renderer a test cannot put on a stage.
pub struct Look<'a> {
    pub t: f32,
    pub window_opacity: f32,
    /// The keyed pictures a document can name, by the table the frame supplies.
    pub images: Option<&'a dyn Images>,
    /// The frame's one picture, when it has one, as its **pixel size**: the renderer needs the
    /// aspect to fit it into the box (`Kind::Picture`), and a boolean could not say "fit" anything.
    pub picture: Option<(u32, u32)>,
    /// Whether that picture is cropped to its box instead of fitted into it. The owner's rule is the
    /// default: a picture is cut only when asked to be.
    pub picture_fill: bool,
    /// The playing row's marker, as three band levels in `0..=1` — the analyser's spectrum cut
    /// down to the little the gutter has room for (low, mid, high). It travels with the frame and
    /// not with the row because it is the *source's* state, not the row's: one meter, one answer,
    /// and a row that is not playing draws none of it. `None` is "this frame has no meter" — a
    /// tab's icon, a phone, a player whose `cava` is gone — and the mark falls back to the equaliser
    /// glyph; `Some` of zeros is a measured silence, which still draws a level.
    pub meter: Option<[f32; 3]>,
    /// How loud a linked run's marks are — the haze and the halo, as a weight: `1` is the palette's
    /// own glow and `0` is "no glow", which still underlines the word (the rule is ink, and the
    /// frame's setting is about light). The three answers the settings screen offers — quiet,
    /// normal, bright — are three numbers, so the frame hands over the weight rather than a flag:
    /// a boolean here would have to grow a second field the moment one arrived.
    ///
    /// It travels with the look and not with the node because it is the owner's taste about the
    /// whole frame, and a document cannot know it: a link in a card and a link in the bar are one
    /// mark, measured once.
    pub link_glow: f32,
}

impl<'a> Look<'a> {
    /// A look for tests and for any frame that is just text on a flat ground.
    pub fn flat(t: f32) -> Look<'a> {
        Look {
            t,
            window_opacity: 1.0,
            images: None,
            picture: None,
            picture_fill: false,
            meter: None,
            link_glow: 1.0,
        }
    }
}

/// The largest box with the picture's own aspect that fits in `box_`, centred across it and flush
/// with its top: the fit rule, in one place, so `Kind::Picture` and a test cannot disagree about
/// what "the whole picture" means. The sleeve stands on the column's top edge like the preview
/// column's picture does, and the room a fitted picture leaves is *under* it — where the facts and
/// the analyser already are — not a pair of equal bands with the record floating between them.
fn contained(box_: crate::tree::Rect, aw: f32, ah: f32) -> crate::tree::Rect {
    let scale = (box_.w / aw).min(box_.h / ah);
    let (w, h) = (aw * scale, ah * scale);
    crate::tree::Rect::new(box_.x + (box_.w - w) * 0.5, box_.y, w, h)
}

/// The pictures a frame can draw: a key in, an atlas layer out.
pub trait Images {
    fn layer(&self, key: &str) -> Option<u32>;
}

/// Render the tree. `t` is the frame clock: a tree is a pure function of the model *and* the instant,
/// so time is an input here rather than a global the renderer digs for.
pub fn render(tree: &Tree, fonts: &mut Fonts, list: &mut DrawList, th: &Theme, look: &Look) -> RenderPass {
    let mut pass = RenderPass::default();
    fn visit(
        node: &Node,
        fonts: &mut Fonts,
        list: &mut DrawList,
        th: &Theme,
        look: &Look,
        plate: Option<crate::tree::Rect>,
        line: Option<Line>,
        selected: bool,
        pass: &mut RenderPass,
    ) {
        if node.state.hidden {
            // Hidden is a state, not an absence: the node keeps its rect (layout ran) and paints
            // nothing, which is what a check can assert.
            return;
        }
        let selected = selected || node.state.selected;
        let emitted = draw_node(node, fonts, list, th, look, plate, line, selected);
        // A row hands its plate down to everything inside it: that is what makes a rail, a playing
        // marker or a plugin decoration hang off the wash instead of off the rhythm.
        let plate = if node.kind == Kind::Row {
            Some(plate_box(node))
        } else {
            plate
        };
        // ...and its line of type, for the same reason: a mark and the word it leads are two boxes,
        // and the mark has to be placed against the word's line and not against its own box. A row
        // with no text keeps whatever line it was already inside, so a nested list cannot accidentally
        // erase its parent's.
        let line = if node.kind == Kind::Row {
            row_line(node).or(line)
        } else {
            line
        };
        if emitted > 0 {
            pass.primitives += emitted;
            // The path strings are only consumed by paint diagnostics; without them keep the
            // delivery count without allocating a full path clone per emitting node.
            let path = if paint::enabled() {
                node.path.as_str().to_string()
            } else {
                String::new()
            };
            pass.emitted.push((path, emitted));
        }
        // A clipping node bounds its whole subtree, and restores whatever clip was in force: a list
        // inside a clipped list must not inherit its parent's box as a hard limit by accident.
        let clipped = node.style.clip && !rect_is_empty(node.rect);
        if clipped {
            let previous = list.clip();
            let r = node.rect;
            list.set_clip(Some([r.x, r.y, r.w, r.h]));
            for child in &node.children {
                visit(child, fonts, list, th, look, plate, line, selected, pass);
            }
            list.set_clip(previous);
            return;
        }
        for child in &node.children {
            visit(child, fonts, list, th, look, plate, line, selected, pass);
        }
    }
    visit(&tree.root, fonts, list, th, look, None, None, false, &mut pass);
    pass
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::DEFAULT;
    use crate::tree::{Kind, Node, NodePath};

    fn node(kind: Kind) -> Node {
        Node::new(NodePath::new("n"), kind)
    }

    #[test]
    fn a_fitted_picture_keeps_its_aspect_and_stands_on_the_column_top() {
        use crate::tree::Rect;
        // A square sleeve in the column's portrait box: full width, equal air above and below.
        let box_ = Rect::new(24.0, 22.0, 536.0, 866.0);
        let picture = contained(box_, 1000.0, 1000.0);
        assert_eq!((picture.x, picture.w), (24.0, 536.0));
        assert_eq!(picture.h, 536.0);
        assert_eq!(picture.y, 22.0, "flush with the column's top");
        // The whole picture is inside the box, and the room it leaves is below it.
        assert!(picture.y + picture.h <= box_.y + box_.h);
        assert!(picture.y == box_.y);
        // A wide picture in a tall box is limited by width; a tall one by height.
        let wide = contained(box_, 2000.0, 1000.0);
        assert_eq!((wide.w, wide.h), (536.0, 268.0));
        let tall = contained(box_, 500.0, 1000.0);
        assert_eq!((tall.w, tall.h), (433.0, 866.0));
        // A landscape box limits a square by its height.
        let short = contained(Rect::new(0.0, 0.0, 600.0, 200.0), 1000.0, 1000.0);
        assert_eq!((short.w, short.h), (200.0, 200.0));
        assert_eq!(short.x, 200.0);
    }

    /// A marquee draws its whole line and slides it inside the box: nothing is cut, the run moves
    /// left by the clock the label was handed, and the scissor is the box the line stands in. The
    /// travel is the renderer's own measurement — that is the point of doing this here rather than
    /// in a pane that would have to repeat the layout's arithmetic.
    #[test]
    fn a_marquee_slides_its_whole_line_inside_the_box() {
        use crate::paint;
        use crate::tree::{Fit, Rect};
        let mut fonts = Fonts::new();
        if !fonts.has_fonts() {
            return;
        }
        let box_ = Rect::new(40.0, 20.0, 120.0, 20.0);
        let label = |slide: f32| {
            let mut label = node(Kind::Label);
            label.path = NodePath::new("word");
            label.props.text = "a word far too long for its little box, twice over and then some".to_string();
            label.props.fit = Fit::Marquee;
            label.props.slide = Some(slide);
            label.rect = box_;
            label.rect_exact = box_;
            label
        };
        let mut painted = |label: Node| {
            let mut root = node(Kind::Pane);
            root.rect = Rect::new(0.0, 0.0, 400.0, 100.0);
            root.rect_exact = root.rect;
            root.children.push(label);
            paint::force(Some(true));
            let _ = paint::take();
            let mut list = scene::scene::DrawList::new();
            list.set_scale(1.0);
            render(
                &Tree::new(root),
                &mut fonts,
                &mut list,
                &DEFAULT,
                &Look::flat(0.0),
            );
            paint::take()
        };
        let head = painted(label(0.0));
        let run = head
            .iter()
            .find(|run| run.id == Some("word"))
            .expect("the word is painted");
        assert_eq!(
            run.text, "a word far too long for its little box, twice over and then some",
            "nothing is cut: the whole line is handed to the shaper"
        );
        assert_eq!(run.x, box_.x, "a warm reader sees the head of the word");
        // The clip is the box whenever the line is wider than it — at the head too, or the word
        // would paint over its neighbours before it ever moved.
        assert_eq!(
            run.clip,
            Some([box_.x, box_.y, box_.w, box_.h]),
            "the box ends the line"
        );
        // Half a second into the leg: the word has travelled, and the box is its scissor. The leg is
        // `travel / SPEED`, and any travel wider than 18 units is still on the way at 0.5 s.
        let slid = painted(label(crate::marquee::HOLD + 0.5));
        let run = slid
            .iter()
            .find(|run| run.id == Some("word"))
            .expect("the word is painted");
        assert!(
            (run.x - (box_.x - 0.5 * crate::marquee::SPEED)).abs() < 1.0,
            "half a second of the leg: {}",
            run.x
        );
        assert_eq!(
            run.clip,
            Some([box_.x, box_.y, box_.w, box_.h]),
            "and the box still ends it while it travels"
        );
    }

    #[test]
    fn a_class_names_its_corner() {
        assert_eq!(class_radius("bar", 40.0), Some(0.0), "the bars run edge to edge");
        // A chip's radius is clamped by its own height: the shader would shorten it silently.
        assert_eq!(class_radius("chip", 40.0), Some(GEOM.radius_pill));
        assert_eq!(
            class_radius("chip", 4.0),
            Some(2.0),
            "a short chip gets half its height, not the pill token"
        );
        assert_eq!(class_radius("pill", 40.0), Some(GEOM.radius_pill));
        assert_eq!(class_radius("tile", 40.0), Some(GEOM.radius_art));
        assert_eq!(class_radius("panel", 40.0), Some(GEOM.radius_lg));
        assert_eq!(class_radius("plate", 40.0), Some(GEOM.radius_lg));
        assert_eq!(class_radius("strip", 3.0), Some(1.5));
        assert_eq!(class_radius("mark", 3.0), Some(GEOM.line));
        assert_eq!(class_radius("frame", 3.0), Some(GEOM.radius_lg + 3.0));
        assert_eq!(class_radius("wash", 3.0), Some(GEOM.radius_sm));
        assert_eq!(class_radius("nope", 3.0), None);
    }

    #[test]
    fn a_labels_type_comes_from_the_document_then_the_frame() {
        assert_eq!(face(None), Face::UiMedium);
        assert_eq!(face(Some("mono")), Face::Mono);
        assert_eq!(face(Some("symbols")), Face::Symbols);
        assert_eq!(face(Some("nope")), Face::UiMedium);
        // A header defaults to the micro size, everything else to the body size.
        assert_eq!(label_type(&node(Kind::Header)), (TYPE.micro, Face::UiMedium));
        assert_eq!(label_type(&node(Kind::Label)), (TYPE.body, Face::UiMedium));
        // The document's own size and face win.
        let mut styled = node(Kind::Label);
        styled.props.size = Some(13.0);
        styled.props.face = Some("mono-medium");
        assert_eq!(label_type(&styled), (13.0, Face::MonoMedium));
        // The anchor defaults to the box, and the document can move it.
        assert_eq!(Anchor::of(&styled), Anchor::Box);
        styled.props.anchor = Some(Anchor::Cap);
        assert_eq!(Anchor::of(&styled), Anchor::Cap);
    }

    #[test]
    fn an_ink_falls_back_to_the_text_colour() {
        assert_eq!(
            ink(&DEFAULT, Some("accent")),
            DEFAULT.get("accent").expect("the accent token")
        );
        assert_eq!(ink(&DEFAULT, Some("nope")), DEFAULT.text);
        assert_eq!(ink(&DEFAULT, None), DEFAULT.text);
    }

    #[test]
    fn a_hint_segment_caps_its_keys_and_not_its_words() {
        // `key — words`: the plate covers the key side whole, including a pair (`[ ]`) and a
        // choice (`o или esc`); the words after the dash stay plain.
        assert_eq!(hint_head("⏎ — apply"), "⏎");
        assert_eq!(hint_head("[ ] — section"), "[ ]");
        assert_eq!(hint_head("↑/↓ — row"), "↑/↓");
        assert_eq!(hint_head("o или esc — close"), "o или esc");
        // The foot's own line has no dash: its first word is the key. A one-word segment is the
        // key entire, which is how `j/k` and the foot's `:` reach the cap.
        assert_eq!(hint_head("↑/↓ move"), "↑/↓");
        assert_eq!(hint_head("j/k"), "j/k");
        assert_eq!(hint_head(": команды"), ":");
    }

    #[test]
    fn a_hint_line_is_painted_from_its_own_pieces() {
        // The pieces the painter walks: the key heads, the words after the dash, the ` · ` between
        // segments. A key with no words (`j/k`) is the head entire.
        assert_eq!(
            hint_runs("⏎ — открыть · spc — в очередь"),
            vec![
                ("⏎", Piece::Key),
                (" — открыть", Piece::Line),
                (" · ", Piece::Sep),
                ("spc", Piece::Key),
                (" — в очередь", Piece::Line),
            ]
        );
        // The pieces add up to the line, so no glyph is dropped and none is painted twice.
        for line in ["⏎ — открыть · spc — в очередь", "j/k", ": команды", ""] {
            let joined: String = hint_runs(line).iter().map(|(text, _)| *text).collect();
            assert_eq!(joined, line);
        }
    }

    /// A key is the SurfingKeys hint box in the palette's own accent: a dark plate, a border one
    /// step and a half lighter than it, and the bright ink standing on top.
    ///
    /// The cap is drawn with the vertex colours the scene **linearises**, and the hardware blends
    /// them in linear light, so the numbers here are composites and not the sRGB mixes a flat
    /// renderer would give. Measured on `neg`'s panel: the plate is `#1a3a54`, the border
    /// `#367cb0` — 2.61:1 off the plate, a step past the reference's own (`#003b88`/`#4779b3`
    /// is 1.9:1) — and `text` clears 9:1 on the plate, so the chord is the brightest thing on the
    /// key. The weights themselves are pinned here so a later tweak has to argue with the numbers.
    #[test]
    fn a_key_chip_is_the_hint_box_in_the_palettes_accent() {
        // The GPU's blend, written out: both ends decoded to linear, mixed, encoded back.
        fn composite(top: [f32; 4], bottom: [f32; 4]) -> [f32; 4] {
            let a = top[3];
            let mut out = [0.0, 0.0, 0.0, 1.0];
            for i in 0..3 {
                let mixed = crate::color::decode(top[i]) * a + crate::color::decode(bottom[i]) * (1.0 - a);
                out[i] = crate::color::encode(mixed);
            }
            out
        }
        assert!((0.1..0.6).contains(&KEY_CAP_WEIGHT));
        assert!((0.6..=1.0).contains(&KEY_CAP_RING));
        for theme in [&DEFAULT] {
            let plate = composite(key_cap(theme), theme.panel);
            let step = crate::color::contrast(plate, theme.panel);
            assert!(
                (1.2..2.6).contains(&step),
                "{}: the cap sits {step:.2}:1 off its panel, which is a wash and not a chip",
                theme.name
            );
            let mut ring = theme.accent;
            ring[3] *= KEY_CAP_RING;
            let border = composite(ring, plate);
            let lip = crate::color::contrast(border, plate);
            assert!(
                (1.4..2.7).contains(&lip),
                "{}: the border sits {lip:.2}:1 off its plate, which is not the reference's step",
                theme.name
            );
            // The border is *lighter* than the fill it rings, as in the reference, and the ink is
            // the loudest of the three.
            assert!(
                crate::color::contrast(border, theme.panel) > crate::color::contrast(plate, theme.panel),
                "{}: the border is darker than the plate it rings",
                theme.name
            );
            let under_ink = crate::color::contrast(theme.text, plate);
            assert!(
                under_ink >= 6.0,
                "{}: the plate is only {under_ink:.2}:1 under its own ink",
                theme.name
            );
        }
        // The plate the key had before is the one that fails the band: a wash is not a chip.
        let mut text_wash = DEFAULT.text;
        text_wash[3] *= 0.03;
        let plate = composite(text_wash, DEFAULT.panel);
        assert!(crate::color::contrast(plate, DEFAULT.panel) < 1.5);
    }

    #[test]
    fn the_caret_maps_into_the_visible_part_of_a_fitted_line() {
        // Not truncated: the prefix is the raw head.
        assert_eq!(fitted_prefix("hello", "hello", 0), "");
        assert_eq!(fitted_prefix("hello", "hello", 2), "he");
        assert_eq!(fitted_prefix("hello", "hello", 5), "hello");
        // An end fit keeps the head, so a caret in it maps straight through; past the cut there is
        // no visible character and the bar stands at the ellipsis.
        assert_eq!(fitted_prefix("hello world", "hello…", 2), "he");
        assert_eq!(fitted_prefix("hello world", "hello…", 5), "hello");
        assert_eq!(fitted_prefix("hello world", "hello…", 7), "hello…");
        // A middle fit keeps the raw tail: a caret in it maps head + ellipsis + raw prefix.
        let raw = "abcdefghij";
        let fitted = "abc…hij";
        assert_eq!(fitted_prefix(raw, fitted, 1), "a");
        assert_eq!(fitted_prefix(raw, fitted, 3), "abc");
        assert_eq!(fitted_prefix(raw, fitted, 4), "abc…", "in the cut middle");
        assert_eq!(fitted_prefix(raw, fitted, 8), "abc…h");
        assert_eq!(fitted_prefix(raw, fitted, 10), "abc…hij");
    }

    #[test]
    fn a_separated_caption_paints_the_marks_in_their_own_ink() {
        let mut fonts = Fonts::new();
        if !fonts.has_fonts() {
            return;
        }
        let mut tree = Tree::new(Node::new(NodePath::root(), Kind::Pane));
        tree.root.rect = crate::tree::Rect::new(0.0, 0.0, 400.0, 40.0);
        let mut label = Node::new(NodePath::new("bar.right"), Kind::Label);
        label.props.text = "FLAC · 0:00".to_string();
        label.props.sep_ink = Some("accent");
        label.props.size = Some(TYPE.body);
        label.props.face = Some("ui-regular");
        label.props.align = crate::tree::Align::End;
        label.props.fit = Fit::Middle;
        label.style.ink = Some("text_dim");
        label.rect = crate::tree::Rect::new(0.0, 0.0, 400.0, 20.0);
        label.rect_exact = label.rect;
        tree.root.children.push(label);
        let mut list = DrawList::new();
        list.set_scale(1.0);
        let pass = render(&tree, &mut fonts, &mut list, &DEFAULT, &Look::flat(0.0));
        assert!(pass.primitives > 0, "the caption painted nothing");
        // The glyph quads carry the ink the renderer chose, linearised the way the vertex buffer
        // wants it. Both inks are there, and neither one swallowed the line.
        let accent = crate::scene::linear(DEFAULT.accent);
        let dim = crate::scene::linear(DEFAULT.text_dim);
        assert!(
            list.vertices.iter().any(|v| v.color == accent),
            "no mark was painted in the accent"
        );
        assert!(
            list.vertices.iter().any(|v| v.color == dim),
            "the facts lost the line's ink"
        );
    }

    /// The glow is the **light** of the marks: its weight scales the haze and the halo, and the rule
    /// under the words is ink — it stays lit at zero, because "no glow" is not "no link". A host
    /// that paints a plugin's words says `lit` (there is no pointer on the node to say `hovered`),
    /// and that is the other half of this test: the marks appear for `lit` alone.
    #[test]
    fn the_glow_weighs_the_light_and_keeps_the_rule() {
        fn marks(glow: f32) -> Vec<[f32; 4]> {
            let mut fonts = Fonts::new();
            if !fonts.has_fonts() {
                return Vec::new();
            }
            let mut tree = Tree::new(Node::new(NodePath::root(), Kind::Pane));
            tree.root.rect = crate::tree::Rect::new(0.0, 0.0, 400.0, 40.0);
            let mut label = Node::new(NodePath::new("bar.artist"), Kind::Label);
            label.props.text = "Terraformer".to_string();
            label.props.size = Some(TYPE.body);
            label.props.face = Some("ui-regular");
            label.props.align = crate::tree::Align::Start;
            label.props.fit = Fit::Middle;
            label.style.ink = Some("text_dim");
            // The host's answer, not the hit test's: no `hovered` anywhere in this test.
            label.state.link = true;
            label.state.lit = true;
            label.rect = crate::tree::Rect::new(12.0, 8.0, 120.0, 24.0);
            label.rect_exact = label.rect;
            tree.root.children.push(label);
            let mut list = DrawList::new();
            list.set_scale(1.0);
            let look = Look {
                link_glow: glow,
                ..Look::flat(0.0)
            };
            render(&tree, &mut fonts, &mut list, &DEFAULT, &look);
            list.vertices.iter().map(|v| v.color).collect()
        }
        let lit = marks(1.0);
        if lit.is_empty() {
            return;
        }
        let dark = marks(0.0);
        let accent = crate::scene::linear(DEFAULT.accent);
        // The rule is the accent whole at either weight: it is the underline, not the light. One
        // quad is six vertices, and a glow at zero leaves the accent in that quad alone.
        assert_eq!(
            dark.iter().filter(|colour| **colour == accent).count(),
            6,
            "the underline has to survive a glow that is off"
        );
        // And every mark the glow owns is clear at zero — if a vertex the glow painted were still
        // loud, the weight never reached the haze or the halo.
        let clear = |colour: &[f32; 4]| colour[3] <= 0.001;
        assert!(
            dark.iter().any(|colour| clear(colour)),
            "a glow of zero painted nothing clear: it was never applied"
        );
        assert!(
            !lit.iter().any(|colour| clear(colour)),
            "a glow of one left a mark clear"
        );
    }

    /// The playing marker is the track's spectrum, three levels high: one bar per band, all three
    /// standing on one baseline, so the mark reads as a spectrum rather than as three dashes
    /// breathing around the middle. A *measured* silence keeps the floor — the row is still
    /// playing — and a frame with no analyser at all gets the equaliser glyph instead.
    #[test]
    fn the_playing_marker_is_the_spectrum_in_three_bars() {
        fn bars_of(levels: Option<[f32; 3]>) -> Vec<([f32; 2], [f32; 2])> {
            let mut tree = Tree::new(Node::new(NodePath::root(), Kind::Pane));
            tree.root.rect = crate::tree::Rect::new(0.0, 0.0, 100.0, 52.0);
            let mut mark = Node::new(NodePath::new("row.mark"), Kind::Icon);
            mark.props.mark = Some("bars");
            mark.props.text_dx = Some(34.0);
            mark.rect = crate::tree::Rect::new(0.0, 0.0, 0.0, 52.0);
            mark.rect_exact = mark.rect;
            tree.root.children.push(mark);
            let mut list = DrawList::new();
            list.set_scale(1.0);
            let mut fonts = Fonts::new();
            let mut look = Look::flat(0.0);
            look.meter = levels;
            render(&tree, &mut fonts, &mut list, &DEFAULT, &look);
            // Each rounded rect is one quad of six vertices, and a quad starts at its top-left.
            list.vertices
                .chunks(6)
                .map(|quad| (quad[0].pos, [quad[0].params[1], quad[0].params[2]]))
                .collect()
        }

        let bars = bars_of(Some([0.9, 0.1, 0.5]));
        assert_eq!(bars.len(), 3, "three bands, three bars: {bars:?}");
        // The gutter's three slots, left to right, 2.5 wide on a 5-unit pitch.
        for (bar, (pos, size)) in bars.iter().enumerate() {
            assert_eq!(pos[0], 34.0 + bar as f32 * 5.0, "bar {bar}");
            assert!((size[0] - 2.5).abs() <= 1.0, "bar {bar} is {} wide", size[0]);
        }
        // Height is the level: the loud band tall, the quiet one short, on the 3-to-12 band.
        let heights: Vec<f32> = bars.iter().map(|(_, size)| size[1]).collect();
        let feet: Vec<f32> = bars.iter().map(|(pos, size)| pos[1] + size[1]).collect();
        assert!(heights[0] > heights[2] && heights[2] > heights[1], "{heights:?}");
        assert!((heights[0] - 11.1).abs() <= 1.0, "{heights:?}");
        assert!((heights[1] - 3.9).abs() <= 1.0, "{heights:?}");
        assert!(
            feet.windows(2).all(|pair| (pair[0] - pair[1]).abs() <= 1.0),
            "one baseline: {feet:?}"
        );
        // A measured silence is the floor, not an absence: three bars of three units.
        for (_, size) in bars_of(Some([0.0; 3])) {
            assert!((size[1] - 3.0).abs() <= 1.0, "a quiet row still says playing");
        }
        // No analyser at all is the glyph: three unequal bars, tall enough to read as an icon
        // beside the other tab marks (the same shape the headphones tab carries).
        let glyph = bars_of(None);
        let glyph: Vec<f32> = glyph.iter().map(|(_, size)| size[1]).collect();
        assert!(
            glyph.iter().all(|h| *h > 3.5) && glyph[1] > glyph[0] && glyph[1] > glyph[2],
            "the fallback is an equaliser glyph, not a silence: {glyph:?}"
        );
        assert!((glyph[1] - 12.0).abs() <= 1.0, "{glyph:?}");
    }

    #[test]
    fn a_line_is_cut_into_text_and_marks_in_paint_order() {
        // A mark is a maximal run of separator glyphs; the spaces around it stay with the text,
        // because they carry no ink and the advance does not care which side of the cut they are.
        assert_eq!(
            separator_runs("FLAC · 16/44.1 · 0:00 / 7:57"),
            vec![
                ("FLAC ", false),
                ("·", true),
                (" 16", false),
                ("/", true),
                ("44.1 ", false),
                ("·", true),
                (" 0:00 ", false),
                ("/", true),
                (" 7:57", false),
            ]
        );
        // A dash between two names is a mark too; a colon inside a clock is not.
        assert_eq!(
            separator_runs("Artist — Title"),
            vec![("Artist ", false), ("—", true), (" Title", false)]
        );
        assert_eq!(
            separator_runs("0:00"),
            vec![("0:00", false)],
            "a clock's colon is grammar, not a separator"
        );
        // No separator is one piece — the path every line took before `sep` existed.
        assert_eq!(
            separator_runs("Queens of the Stone Age"),
            vec![("Queens of the Stone Age", false)]
        );
        assert!(separator_runs("").is_empty());
    }

    #[test]
    fn a_padded_number_keeps_its_zeros_one_step_down() {
        // The pad is the maximal run of zeros at the head of a number, and the number is what is
        // left of it. `10` has no pad to give; `007` gives two.
        assert_eq!(pad_split("07"), ("0", "7"));
        assert_eq!(pad_split("10"), ("", "10"));
        assert_eq!(pad_split("007"), ("00", "7"));
        assert_eq!(
            pad_split("103"),
            ("", "103"),
            "a tag wider than the gutter is a number, not a pad"
        );
        // A string that is all zeros keeps its last one with the number: a gauge that pads to a
        // width it cannot fill still prints a value.
        assert_eq!(pad_split("0"), ("", "0"));
        assert_eq!(pad_split("00"), ("0", "0"));
        assert_eq!(pad_split(""), ("", ""));
        // A label that asked for the pad is cut where its zeros end, and only there.
        assert_eq!(
            inked_runs("03", true),
            vec![("0", Piece::Pad), ("3", Piece::Line)]
        );
        assert_eq!(inked_runs("12", true), vec![("12", Piece::Line)]);
        // A label that did not ask is one piece — the line every label painted before `pad`.
        assert_eq!(inked_runs("03", false), vec![("03", Piece::Line)]);
        // Both rules hold on one string, in the order a reader meets them: the pad first, then the
        // marks between the facts.
        assert_eq!(
            inked_runs("01 · 2", true),
            vec![
                ("0", Piece::Pad),
                ("1 ", Piece::Line),
                ("·", Piece::Sep),
                (" 2", Piece::Line),
            ]
        );
    }

    /// A selection is one rule, not a `weight="bold"` on every document: a selected row hands
    /// its loudness down to the labels inside it. The glyph atlas is what proves it — Iosevka is
    /// monospaced, so a width check would pass whatever weight was used.
    #[test]
    fn a_selected_rows_type_is_bold() {
        fn text_uvs(selected: bool) -> Option<Vec<[f32; 2]>> {
            let mut fonts = Fonts::new();
            if !fonts.has_fonts() {
                return None;
            }
            let mut tree = Tree::new(Node::new(NodePath::root(), Kind::Pane));
            tree.root.rect = crate::tree::Rect::new(0.0, 0.0, 400.0, 52.0);
            let mut row = Node::new(NodePath::new("row"), Kind::Row);
            row.rect = crate::tree::Rect::new(0.0, 0.0, 400.0, 52.0);
            row.state.selected = selected;
            let mut label = Node::new(NodePath::new("row.title"), Kind::Label);
            label.props.text = "Nightwalk".to_string();
            label.props.size = Some(19.0);
            label.props.face = Some("ui-regular");
            label.rect = crate::tree::Rect::new(8.0, 0.0, 300.0, 52.0);
            label.rect_exact = label.rect;
            row.children.push(label);
            tree.root.children.push(row);
            let mut list = DrawList::new();
            list.set_scale(1.0);
            render(&tree, &mut fonts, &mut list, &DEFAULT, &Look::flat(0.0));
            let mut uvs = Vec::new();
            for batch in &list.batches {
                if batch.kind != crate::scene::Kind::Text {
                    continue;
                }
                let first = batch.first as usize;
                let end = first + batch.count as usize;
                uvs.extend(list.vertices[first..end].iter().map(|vertex| vertex.uv));
            }
            Some(uvs)
        }
        let Some(plain) = text_uvs(false) else {
            return;
        };
        let Some(bold) = text_uvs(true) else {
            return;
        };
        assert!(!plain.is_empty() && !bold.is_empty(), "the row painted no type");
        assert_ne!(plain, bold, "a selected row painted the plain glyphs");
    }
}
