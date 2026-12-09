// SPDX-License-Identifier: MPL-2.0
//! Design tokens: colour, type and geometry.
//!
//! Everything the UI draws reads from a `Theme`, so a variant is a data change, not a code
//! change. Colours are authored as sRGB 0..1 floats for direct upload to the shader; the hex
//! value in the comment next to each token is the source of truth (see `scene::linear`, which
//! converts once on the CPU because the swapchain is an SRGB format).
//!
//! # Provenance
//!
//! The palette derives from the author's Neovim colourscheme `neg.nvim` (v4.72) — a "pure dark"
//! theme: pure black ground, one blue-grey neutral ink family, and a small, deliberately
//! unsaturated set of hues for meaning.
//! That scheme is the single source of truth for hue and chroma here, so every token below is
//! exactly one of two things:
//!
//! 1. **A neg entry, unchanged.** The comment names it (`neg whit`, `neg culc`, ...).
//! 2. **A derived tone**, written `derived(source, floor)` and produced by one rule: keep the
//!    source's OKLCh hue and chroma, move along the lightness axis until the WCAG contrast
//!    against `bg` reaches the stated floor. In OKLab terms that is the *nearest* colour to the
//!    neg original that satisfies the readability constraint — the smallest Euclidean
//!    displacement that makes the tone usable at UI text sizes.
//!
//! The floors, and why they are these numbers:
//!
//! - **4.5:1** for every token that carries text (WCAG 2.1 AA, normal size). neg itself targets
//!   AA and never AAA (`#6c7e96` on black is 5.06:1); its chrome tones are deliberately sub-AA
//!   in a terminal (comment 1.97:1, LineNr 1.71:1), which is fine for a cursor and not fine for
//!   an 11 px caption — hence the derivation rule above.
//! - **3.0:1** for non-text UI (WCAG 1.4.11): accent rails, the hairline that delimits a pane.
//! - **0.05 in OKLab** as the minimum perceptual distance between two tokens that mean different
//!   things. Below that, two colours are one colour — including for a dichromat.
//!
//! The palette's invariants cover contrast, OKLab distance, CIEDE2000, and simulated
//! protanopia/deuteranopia/tritanopia. `src/color.rs` carries the colour maths, and the unit tests
//! assert the rules that a replacement palette must preserve.
//!
//! # What "strictly neg" means for the layout
//!
//! neg separates surfaces the way Neovim does: the ground stays pure black, panes are told
//! apart by a hairline and by air, and *state* is what carries fill — the cursor row is the
//! grey `culc` bar (monochrome, exactly like the theme's Pmenu selection), the playing row is
//! the blue-tinted `selection_bg`, hover is the weakest of the three, and neither of them is a
//! coloured gradient. Panes at rest cast no shadow, because a terminal window does not either.

use crate::shader::Shader;

pub type Rgba = [f32; 4];

/// One step on the z axis: the surface a pane paints and the alpha of the drop shadow it casts.
///
/// The two travel together on purpose. A lighter surface over an unchanged shadow reads as a
/// paint mistake, and a deeper shadow under an unchanged surface only muddies the edge, so
/// elevation is one token of two fields instead of two free-floating numbers. neg has no
/// shadows at all (every window sits on the same black ground), so panes at rest cast none;
/// only a modal — the one surface that genuinely covers the app — keeps a light one.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Elevation {
    pub surface: Rgba,
    /// Alpha of the black drop shadow the pane throws on the background.
    pub shadow: f32,
}

/// The drop shadows a document may name, as `[y offset, blur, spread up, spread down]`.
///
/// One table instead of a number pair per document: a card, a menu, a toast and a readout are
/// the same scale seen at different heights, and a new surface picks a step rather than inventing
/// its own blur. The values preserve the steps the frame already shipped; the point is that the
/// step has a name a document and the z-order audit can agree on.
pub mod elevation {
    pub const QUEUE: [f32; 4] = [0.0, 30.0, 0.0, 0.0];
    pub const LIBRARY: [f32; 4] = [0.0, 26.0, 0.0, 0.0];
    pub const READOUT: [f32; 4] = [6.0, 20.0, 0.0, 0.0];
    pub const NOTE: [f32; 4] = [0.0, 18.0, 0.0, 0.0];
    pub const CLOCK: [f32; 4] = [0.0, 16.0, 6.0, 6.0];
    pub const MENU: [f32; 4] = [2.0, 16.0, 6.0, 8.0];
    pub const COMPLETION: [f32; 4] = [0.0, 10.0, 4.0, 6.0];
    pub const TOAST: [f32; 4] = [2.0, 10.0, 0.0, 0.0];
    pub const STATUS: [f32; 4] = [2.0, 8.0, 0.0, 0.0];
}

/// A named elevation step, or `None` when the word is not one of the table's names.
pub fn elevation(name: &str) -> Option<[f32; 4]> {
    match name {
        "queue" => Some(elevation::QUEUE),
        "library" => Some(elevation::LIBRARY),
        "readout" => Some(elevation::READOUT),
        "note" => Some(elevation::NOTE),
        "clock" => Some(elevation::CLOCK),
        "menu" => Some(elevation::MENU),
        "completion" => Some(elevation::COMPLETION),
        "toast" => Some(elevation::TOAST),
        "status" => Some(elevation::STATUS),
        _ => None,
    }
}

/// Which face to shape with. The UI keeps two families: the sans face for prose, the mono face
/// for numerals, times and the transport/symbol glyphs.
///
/// The variants name a **role**, not a loudness: the frame is set in one weight (see
/// `text::FRAME_WEIGHT`), so `UiRegular`, `UiMedium` and `UiSemiBold` differ in what they name and
/// not in the pixels. The hierarchy is carried by the type scale and the ink ladder; a document
/// still says which line is which, and a skin's `bold` moves the whole frame at once.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Face {
    UiRegular,
    UiMedium,
    UiSemiBold,
    Mono,
    MonoMedium,
    /// Geometric/icon glyphs: ▸ ▮ ◀ ▶ ♪ ▏
    Symbols,
}

/// Type scale (px): the seven steps the frame is set in, anchored at 19 px for list rows.
///
/// The anchor is deliberately well above a terminal's 12-13 px: the app runs full-screen on a
/// large display where the whole frame is read at arm's length, the compositor reports scale 1 on
/// that panel, and `neg.nvim`'s cell sizes do not apply to a window with no character grid.
///
/// The steps are the sizes the frame was set in, **not** a modular ratio: the neighbours are
/// 1.05–1.31 apart, and the table is where a change is made. The test at the foot freezes every
/// value; the row pitches above (`GEOM`) are sized for these lines, so moving a step without
/// moving a pitch clips a two-line row.
pub struct TypeScale {
    pub display: f32, // now-playing title
    pub title: f32,   // app name
    pub heading: f32, // pane headers, tabs
    pub body: f32,    // row titles
    pub label: f32,   // row secondary, chips
    pub caption: f32, // timings, hints
    pub micro: f32,   // uppercase pane labels
}

pub const TYPE: TypeScale = TypeScale {
    display: 34.0,
    title: 26.0,
    heading: 20.0,
    body: 19.0,
    label: 17.0,
    caption: 15.5,
    micro: 14.0,
};

/// Spacing and shape: the toolkit's own table.
///
/// Most of the **air** is on a 2 px rhythm (4, 6, 8, 10), which keeps half-pixel offsets out at
/// 1x. Not every number here is air: the hairline is 1, the radii are 2–4, the rail is 3, and two
/// insets are optical (5 and 7). A corner radius and a hairline are shapes and corrections, not
/// spacing — the grid is the air's rule, not every number's.
///
/// This is the **base** a document may name — air and gaps, row pitches, radii, the one hairline,
/// the touch floor, a picture tile. A screen's anatomy (a top bar's height, a tab chip's offsets,
/// a now-playing dot) is the app's, and is published to the builder by the document's binding
/// ([`Bind::geom`](crate::build::Bind::geom)); a token neither table answers is a build error.
/// The *shape* follows the theme: a terminal cell has no corner radius, so the radii stay
/// near-square instead of the 8-14 px pills of a web UI, and one hairline width is used everywhere
/// a surface is delimited.
pub struct Geometry {
    pub pad: f32,
    pub gap: f32,
    pub row_h: f32,
    /// The height of a line in a stack of labels (the column's facts, a form's field): not a row pitch, because
    /// a row of a list carries two lines and a wash, and this is one line with neither.
    pub line_h: f32,
    pub row_h_compact: f32,
    /// The dense style's row pitch: the smallest view the app offers.
    pub row_h_dense: f32,
    /// Side of the cover tile in the default (thin) row: the row less four of air. A document
    /// names it as `image_tile`; [`ViewStyle::tile`] answers the same number for the style.
    pub image_tile: f32,
    /// Side of the cover tile in a dense row, when the lists wear covers: small enough to sit
    /// inside the 28-pitch with air, big enough to read as the album.
    ///
    /// The two tiles are **not** one formula: the thin row keeps two units of air either side and
    /// the dense row four, so `row_h - tile` is 4 and 8. The styles breathe differently on purpose.
    pub image_tile_dense: f32,
    pub radius_sm: f32,
    pub radius_md: f32,
    pub radius_lg: f32,
    pub radius_pill: f32,
    pub radius_art: f32,
    pub line: f32, // hairline thickness
    /// Inset of a list row's surface from its pane edge. Rows never bleed to the border.
    pub row_inset: f32,
    /// Vertical gap between a row surface and the next row's surface.
    pub row_gap: f32,
    /// Accent rail drawn on the selected row.
    pub rail_w: f32,
    /// Index column of a list row: three digits in the label face plus air.
    pub gutter: f32,
    /// The scroll bar's own two numbers: how wide the grab is, and how far it sits from the pane's
    /// right edge. They used to be literals in four bindings (`pane_w - 7.0`, `"3"`), which is the
    /// same number written four times and invisible to the theme.
    pub bar_w: f32,
    pub bar_inset: f32,
    /// The alphabet rail: a column of section letters revealed beside the list, with its own air
    /// from the scroll bar's lane. A rail is a map, not a plate — `alphabet_w` is the room a
    /// letter needs, not a surface the pane reserves.
    pub alphabet_w: f32,
    pub alphabet_gap: f32,
    /// The magnifier's readout beside the rail: a plate just bigger than the letter it prints,
    /// and it stands a `alphabet_gap` to the left of the marks. The letter itself is `TYPE.title`
    /// — this box is the room the biggest letter on the rail needs, air included.
    pub alphabet_readout_w: f32,
    pub alphabet_readout_h: f32,
    /// The smallest box a finger may be asked to hit. A phone's back control is the first drawn
    /// target that takes the whole floor; the chips reach it with a probe around a 26-unit chip,
    /// which is a different (and weaker) promise.
    pub tap_min: f32,
    /// Air between two blocks of a vertical stack (art → metadata → progress → transport →
    /// modes → next-up). One value for the whole app, so blocks never drift apart.
    pub stack: f32,
    /// Air inside one block: a bar and its labels, a label and its value.
    pub inner: f32,
    /// Air between two panes. One token so the queue width and the now-playing x cannot drift
    /// apart, which is how an 8 px gap appeared where the layout claimed 24.
    pub pane_gap: f32,
}

/// A **view** of one list: how its rows are drawn. Four views, one grid: *thin* is a dense
/// one-line-per-track scan, *thick* trades rows for a larger cover tile, *compact* is the shortest
/// row — the view to read a large queue with, not the one to browse a library with — and *large* is
/// the step above thick, a sleeve that leads. The view is app-wide (it is persisted with the layout)
/// because a list that changed height per pane would break the shared row grid the whole UI is
/// built on.
///
/// The name is the owner's: a row's shape is a *view* (`:view`, the button in the strip), not a
/// "list style" — the list is the thing on screen, and the view is how it is drawn.
///
/// It lives here, with the tokens, because the row pitch is a token: `pitch` below is the one place
/// that turns a view and the pane's height into the number every camera, page step and hit test
/// needs. It used to be two functions in the binary that disagreed — the drawer made a thin list
/// taller rows in a tall window while the gesture kept the flat pitch, so a drag travelled a
/// different distance from the one the eye saw.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ViewStyle {
    #[default]
    Thin,
    /// The dense one-line view: the smallest row the app draws, and the second of the two the
    /// screen offers (the owner asked for the smallest and the one just above it, not four).
    Compact,
}

impl ViewStyle {
    /// Every view's word, in the order the `:` line offers them and the settings row steps them.
    /// The alias `dense` (an old spelling of `compact`) is accepted by [`ViewStyle::parse`] but is
    /// not offered: one view, one name.
    pub const ALL: [&'static str; 2] = ["thin", "compact"];

    /// The word the interface prints for this view: the settings row's button, the toast after
    /// `:view`/`L`, and the strip's own switch. One table, so the three cannot call one view by
    /// two names.
    pub fn label(self) -> &'static str {
        match self {
            ViewStyle::Thin => "Thin",
            ViewStyle::Compact => "Compact",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ViewStyle::Thin => "thin",
            ViewStyle::Compact => "compact",
        }
    }

    /// Anything unknown is thin: an unreadable state file must not invent a style. The retired
    /// `thick` and `large` words fall here too, so an older `ui.conf` opens on the bigger of the
    /// two views the app still draws instead of refusing the run.
    pub fn parse(text: &str) -> Self {
        match text.trim() {
            "compact" | "dense" => ViewStyle::Compact,
            _ => ViewStyle::Thin,
        }
    }

    pub fn next(self) -> Self {
        match self {
            ViewStyle::Thin => ViewStyle::Compact,
            ViewStyle::Compact => ViewStyle::Thin,
        }
    }

    /// The pitch this style owns, before the window's density rule: thin 52, compact 28.
    ///
    /// The one answer to "how tall is a row of this style", and the half [`pitch`] is built from.
    /// A caller that already knows it wants the list's own height — the painted row, a drag's hand
    /// travel, a decoration's box — reads this; a caller measuring a window asks [`pitch`], which
    /// adds the short-window step for the one style that breathes.
    ///
    /// Writing the match out by hand is what broke the vote column: an app-side copy of it had no
    /// `Compact` arm, so a 28-unit row handed the plugin a 52-unit one, and the heart it centred for
    /// a tall row was clamped to the bottom eleven pixels of a short one.
    pub fn row_h(self) -> f32 {
        match self {
            ViewStyle::Compact => GEOM.row_h_dense,
            ViewStyle::Thin => GEOM.row_h,
        }
    }

    /// The sleeve a row of this view wears, in logical units: the row less its own air, so the
    /// picture and the row are one shape. Thin 48, compact 20.
    ///
    /// The one table every list reads (`row.art` in the queue, `lib_art_w` in the Directories,
    /// `picker.row_h` — the row itself — in the two pickers): a style that owned the pitch in one
    /// pane and the tile in another was how a compact row got a 48-unit sleeve in a 28-unit box.
    pub fn tile(self) -> f32 {
        match self {
            ViewStyle::Thin => GEOM.image_tile,
            ViewStyle::Compact => GEOM.image_tile_dense,
        }
    }

    /// The tile's air above the row's top: the row and the picture are centred on each other, so
    /// this is the half they differ by (thin 2, compact 4).
    pub fn tile_top(self) -> f32 {
        ((self.row_h() - self.tile()) * 0.5).max(0.0)
    }
}

/// The pitch a list of `style` draws its rows at in a pane `pane_h` logical pixels tall.
///
/// The one answer to "how tall is a row here": the drawer, the camera clamp, the page step, the
/// wheel and the hit test all read it, so they cannot disagree about where the last visible row is.
pub fn pitch(style: ViewStyle, pane_h: f32) -> f32 {
    // The thin style is the one that breathes: a short window takes the compact pitch. The two
    // numbers are equal today (the design's one pitch for every list), so the branch changes
    // nothing yet — it is here so the short window can move independently when it has to.
    if style == ViewStyle::Thin && pane_h < THIN_TALL_BELOW {
        GEOM.row_h_compact
    } else {
        style.row_h()
    }
}

/// The pitch a **hand** gets: the style's own number raised to the tap floor.
///
/// A 28-unit row is a row a mouse aims at; a finger misses it more often than it hits. Every
/// measure of a list under a hand goes through this — the drawn rows, the tap that picks one, the
/// rows a drag scrolls — so the picture and the target cannot disagree about how tall a row is.
pub fn pitch_touch(style: ViewStyle, pane_h: f32, touch: bool) -> f32 {
    let pitch = pitch(style, pane_h);
    if touch {
        pitch.max(GEOM.tap_min)
    } else {
        pitch
    }
}

/// Below this pane height the thin style steps down to the compact pitch (`pitch`).
pub const THIN_TALL_BELOW: f32 = 760.0;

pub const GEOM: Geometry = Geometry {
    // A density pass: every number here is air around content, and air is what the owner kept
    // calling wasted space. The type did not shrink — only the gaps between things.
    pad: 8.0,
    gap: 6.0,
    pane_gap: 6.0,
    // One pitch for every list. Two lines of text (19 px title over a 15.5 px meta line) fit in
    // it with air on both sides, and a single-line row uses the same box — a pane that steps on a
    // different rhythm from its neighbour reads as misaligned even when both are internally
    // consistent, which is exactly what it looked like.
    row_h: 52.0,
    // One-line rows (library).
    line_h: 20.0,
    // The library's pitch, and the one a short window takes: the same 52 as `row_h` (one pitch
    // for every list), with its own name so a density pass can separate them without a rename.
    row_h_compact: 52.0,
    // The dense list style: one line per row, and the pitch that line needs with its air. 28 is
    // against the thin style's 52 — nearly twice the tracks in the same pane — and the row asks
    // the style for it (`row.height`). It is the smallest of the two views the screen offers.
    row_h_dense: 28.0,
    // The default (thin) row's sleeve: the row's 52 less four of air, so the picture and the row
    // are one shape. A document names it; `ViewStyle::tile` answers it for thin.
    image_tile: 48.0,
    // A dense row's sleeve, when the lists wear covers: the row's 28 less four of air either side.
    // It is the "thinnest with sleeves" the switch gives without a third pitch for it. The two
    // tiles are not one formula (2 units of air each side at thin, 4 at dense): a single
    // `row_h - k` would move one of them.
    image_tile_dense: 20.0,
    // Near-square on purpose: a corner radius is the one piece of geometry neg does not have.
    radius_sm: 2.0,
    radius_md: 3.0,
    radius_lg: 4.0,
    radius_pill: 3.0,
    radius_art: 3.0,
    line: 1.0,
    row_inset: 4.0,
    row_gap: 2.0,
    rail_w: 3.0,
    gutter: 34.0,
    // The bar is a grab, not a rail: three pixels of ink, seven from the pane's right edge, in all
    // four panes that show one.
    bar_w: 3.0,
    bar_inset: 7.0,
    // A single letter at the micro size, and the air between it and the bar's lane. The rail is
    // revealed by a scroll or the pointer, so this width is never a gutter the rows give up.
    alphabet_w: 18.0,
    alphabet_gap: 4.0,
    alphabet_readout_w: 40.0,
    alphabet_readout_h: 44.0,
    // 44 is the touch floor the mobile plan names; this is the token that makes it a design
    // number rather than a sentence in a plan.
    tap_min: 44.0,
    stack: 10.0,
    inner: 5.0,
};

/// The opacity ladder: the weights a document may put on a wash.
///
/// A document spells `alpha="panel"`; the builder resolves the name here, the same way `GEOM`
/// resolves a distance. The values are the steps the frame was tuned on — a scrim is not "any
/// 80%" — so this is a closed table: a new step is a new row, argued for once, and the test at the
/// foot keeps the ladder ordered and unique.
///
/// Why the toolkit owns it: the ladder is a property of the frame's surfaces, not of one screen,
/// and a name is worth little if every host re-teaches the builder its own table.
pub struct Alpha {
    /// A wash that is not there: the first frame of a fade, a rule that is off.
    pub off: f32,
    /// The halo behind a chip's edge, and the second stop of a two-colour plate.
    pub halo: f32,
    /// A plate faint enough to read as a tint: the monogram under a missing sleeve, the soft end
    /// of a scroll bar.
    pub wash: f32,
    /// A second stop one step above a wash (the output halo's pair).
    pub veil: f32,
    /// The scroll bar's grab over a list.
    pub scroll: f32,
    /// The grab's soft end, where the bar fades into the pane.
    pub scroll_soft: f32,
    /// The grab over a pane wide enough to carry a stronger bar.
    pub scroll_hi: f32,
    /// A separator that is a hint rather than a rule (the menu's verb line).
    pub rule_soft: f32,
    /// The alphabet rail's plate: a surface a letter can be read on.
    pub plate: f32,
    /// A rule the eye follows: the accent under the lit tab, the group hairline.
    pub rule: f32,
    /// The scrim under an overlay that leaves the frame readable behind it.
    pub scrim: f32,
    /// The deeper scrim: a clock over a quiet frame.
    pub scrim_deep: f32,
    /// A text plate's wash, and a drop ring over the rows.
    pub shadow: f32,
    /// The panel that carries a screen's own body.
    pub panel: f32,
    /// The modal: the keys table, where the frame behind is context and not content.
    pub modal: f32,
    /// No wash at all.
    pub opaque: f32,
}

pub const ALPHA: Alpha = Alpha {
    off: 0.0,
    halo: 0.08,
    wash: 0.10,
    veil: 0.12,
    scroll: 0.14,
    scroll_soft: 0.15,
    scroll_hi: 0.25,
    rule_soft: 0.35,
    plate: 0.45,
    rule: 0.55,
    scrim: 0.78,
    scrim_deep: 0.82,
    shadow: 0.85,
    panel: 0.86,
    modal: 0.96,
    opaque: 1.0,
};

/// The weight a name means, or `None` when the name is not a step of the ladder. The builder asks
/// this before it asks the model, so a document's `alpha="panel"` is the ladder's step and not a
/// binding path that happens to share the spelling.
pub fn alpha(name: &str) -> Option<f32> {
    Some(match name {
        "off" => ALPHA.off,
        "halo" => ALPHA.halo,
        "wash" => ALPHA.wash,
        "veil" => ALPHA.veil,
        "scroll" => ALPHA.scroll,
        "scroll_soft" => ALPHA.scroll_soft,
        "scroll_hi" => ALPHA.scroll_hi,
        "rule_soft" => ALPHA.rule_soft,
        "plate" => ALPHA.plate,
        "rule" => ALPHA.rule,
        "scrim" => ALPHA.scrim,
        "scrim_deep" => ALPHA.scrim_deep,
        "shadow" => ALPHA.shadow,
        "panel" => ALPHA.panel,
        "modal" => ALPHA.modal,
        "opaque" => ALPHA.opaque,
        _ => return None,
    })
}

#[derive(Clone, PartialEq, Debug)]
pub struct Theme {
    pub name: &'static str,
    /// Whether the frame's one weight is set Bold instead of Medium. A palette is not only
    /// colour: the alternative (`vivid`) asks for a bolder frame, and the weight has to travel with
    /// the palette so a skin switch changes the type as well as the hues.
    pub bold: bool,
    // surfaces
    pub bg_top: Rgba,
    pub bg_bottom: Rgba,
    /// Base surface of anything painted on a pane: chips, overlays, popovers.
    pub panel: Rgba,
    pub panel_hi: Rgba,
    /// Recessed wells: art placeholder, progress bed.
    pub panel_inset: Rgba,
    /// Elevation of the panes that do not hold the keyboard.
    pub pane_rest: Elevation,
    /// Elevation of the pane that does: a lifted surface, so focus is legible from the pane
    /// body itself instead of only from an accent outline.
    pub pane_raised: Elevation,
    pub border: Rgba,
    /// 1 px highlight on the edge a panel is read from (top edge of an overlay, the seam
    /// between a pane header and its rows).
    pub border_hi: Rgba,
    pub shadow: Rgba,
    // text
    pub text: Rgba,
    pub text_dim: Rgba,
    pub text_faint: Rgba,
    pub text_on_accent: Rgba,
    /// Non-text ink: separators, dots, the track of an unlabelled rule. Sits below the text
    /// floor on purpose — it never carries a glyph.
    pub rule: Rgba,
    // accents
    pub accent: Rgba,
    /// The accent at 55% — the wash a supporting mark is drawn in. A named token, because "a colour
    /// that is not in the palette" is exactly what the audit exists to refuse.
    pub accent_dim: Rgba,
    pub accent2: Rgba,
    pub accent_bright: Rgba,
    /// The owner's directory blue (#005faf): `DIR 01;38;5;25` in the dircolors and the rmpc prompt.
    /// Audited at the theme's non-text floor (3:1) against the resting surfaces only — on the cursor
    /// bar it is 2.32 and on the playing row 2.78, which is why `dir_hi` exists.
    pub dir: Rgba,
    /// The same hue lifted (#1c7fd0) for the washed surfaces: 3.55 on the cursor bar, 4.26 on the
    /// playing row. One token instead of a per-state mix, and both surfaces clear the floor.
    pub dir_hi: Rgba,
    pub warn: Rgba,
    pub accent_soft: Rgba,
    /// Fill of the cursor row. Monochrome, exactly like the theme's Pmenu selection bar: a
    /// neutral grey lit surface carrying the brightest ink.
    pub selection: Rgba,
    pub selection_edge: Rgba,
    /// Flat wash behind the playing row. Blue-biased, so "playing" and "the keyboard is here"
    /// stay two different things even for a dichromat, who still reads one as lighter.
    pub playing_bg: Rgba,
    /// Wash under the pointer, and the bottom stop of the same wash. The weakest of the three:
    /// hover answers "this is pressable", `playing_bg` answers "this is playing" and
    /// `selection` answers "this is where the keyboard is".
    pub hover: Rgba,
    pub hover_edge: Rgba,
    /// The hover wash over a recessed well (progress and volume beds). Thin bars cannot carry
    /// a two-stop gradient, so this is the flat value they paint instead.
    pub hover_well: Rgba,
    // states
    pub danger: Rgba,
    pub success: Rgba,
    // the moods palette: six named hues a screen uses to tell six kinds of thing apart
    //
    // The rest of the theme is one or two accents and an ink ladder, which is enough for a
    // player's chrome and is not enough for a column of forty rows where the *colour* has to say
    // "calm" or "work". These are ordinary tokens: a skin may repaint any of them by name, they
    // snap like every other colour a plugin passes, and the audit measures them at the non-text
    // floor (3:1) on the surfaces a mark lands on — the well and the cursor bar.
    pub mood_bright: Rgba,
    pub mood_energy: Rgba,
    pub mood_calm: Rgba,
    pub mood_dark: Rgba,
    pub mood_love: Rgba,
    pub mood_work: Rgba,
    /// Alpha wash used under the album art backdrop.
    pub backdrop: Rgba,
    /// The ambient field this palette paints under its panes: a pass from [`crate::shader`]
    /// (`plasma`, `tunnel`, …), or `None` for a flat ground.
    ///
    /// It lives in the palette rather than in a host's skin chooser for one reason: the frame's
    /// composition is handed a `Theme` and nothing else, and a picture-derived theme is a `Theme`
    /// too — a clone that has to keep wearing the field of the skin it came from. A token that is
    /// not a colour still travels with the colours it was authored beside.
    ///
    /// What makes a field visible is the surface above it: a palette with an opaque pane paints it
    /// away, so a skin that names one also gives its panes an alpha.
    ///
    /// The field is painted from two of the palette's own tokens — `bg_top` under it and
    /// `accent2` in it — so a skin decides the field's hue with its **second** accent. The accent
    /// proper is the frame's own mark (the cursor's rail, a link, a tab's identity), and a skin
    /// whose mark is warm may still want a cold field: `accent2` is what it is painted in.
    ///
    /// No shipped skin names one today — the four water palettes are flat since the `water` mode
    /// left the table — but the token stays: a document's `shader=` and a palette's field are the
    /// same pass, and the frame's composition reads it generically.
    pub field: Option<Shader>,
}

impl Theme {
    /// Replace one token by name. Returns false when the name is not a token this theme has,
    /// so a config typo is reported instead of silently doing nothing.
    ///
    /// This is what turns a skin from a preset into a palette: everything the UI draws goes
    /// through these fields, so overriding `accent` or `text_faint` here repaints the app
    /// without touching a draw call.
    pub fn set(&mut self, token: &str, color: Rgba) -> bool {
        let slot = match token {
            "bg_top" | "bg" => &mut self.bg_top,
            "bg_bottom" => &mut self.bg_bottom,
            "panel" => &mut self.panel,
            "panel_hi" => &mut self.panel_hi,
            "panel_inset" => &mut self.panel_inset,
            "border" => &mut self.border,
            "border_hi" => &mut self.border_hi,
            "text" => &mut self.text,
            "text_dim" => &mut self.text_dim,
            "text_faint" => &mut self.text_faint,
            "text_on_accent" => &mut self.text_on_accent,
            "rule" => &mut self.rule,
            "accent" => &mut self.accent,
            "accent_dim" => &mut self.accent_dim,
            "accent2" => &mut self.accent2,
            "accent_bright" => &mut self.accent_bright,
            "dir" => &mut self.dir,
            "dir_hi" => &mut self.dir_hi,
            "accent_soft" => &mut self.accent_soft,
            "warn" => &mut self.warn,
            "danger" => &mut self.danger,
            "success" => &mut self.success,
            "selection" => &mut self.selection,
            "selection_edge" => &mut self.selection_edge,
            "playing_bg" => &mut self.playing_bg,
            "hover" => &mut self.hover,
            "hover_edge" => &mut self.hover_edge,
            "hover_well" => &mut self.hover_well,
            "backdrop" => &mut self.backdrop,
            "mood_bright" => &mut self.mood_bright,
            "mood_energy" => &mut self.mood_energy,
            "mood_calm" => &mut self.mood_calm,
            "mood_dark" => &mut self.mood_dark,
            "mood_love" => &mut self.mood_love,
            "mood_work" => &mut self.mood_work,
            "pane_rest" => &mut self.pane_rest.surface,
            "pane_raised" => &mut self.pane_raised.surface,
            _ => return false,
        };
        *slot = color;
        true
    }

    /// Read one token by name — the mirror of [`Theme::set`], and the only way a node's style name
    /// becomes a colour. A name that is not a token returns `None`, so a typo in markup is a missing
    /// colour a check can catch instead of a silently different one.
    pub fn get(&self, token: &str) -> Option<Rgba> {
        // The band identity hues: `band_1` … `band_10`, the page's palette, one-based.
        if let Some(index) = token
            .strip_prefix("band_")
            .and_then(|rest| rest.parse::<usize>().ok())
        {
            return (1..=10).contains(&index).then(|| Self::band_hue(index - 1));
        }
        Some(match token {
            "bg_top" | "bg" => self.bg_top,
            "bg_bottom" => self.bg_bottom,
            "panel" => self.panel,
            "panel_hi" => self.panel_hi,
            "panel_inset" => self.panel_inset,
            "border" => self.border,
            "border_hi" => self.border_hi,
            "text" => self.text,
            "text_dim" => self.text_dim,
            "text_faint" => self.text_faint,
            "text_on_accent" => self.text_on_accent,
            "rule" => self.rule,
            "accent" => self.accent,
            "accent_dim" => self.accent_dim,
            "accent2" => self.accent2,
            "accent_bright" => self.accent_bright,
            "dir" => self.dir,
            "dir_hi" => self.dir_hi,
            "accent_soft" => self.accent_soft,
            "warn" => self.warn,
            "danger" => self.danger,
            "success" => self.success,
            "selection" => self.selection,
            "selection_edge" => self.selection_edge,
            "playing_bg" => self.playing_bg,
            "hover" => self.hover,
            "hover_edge" => self.hover_edge,
            "hover_well" => self.hover_well,
            "backdrop" => self.backdrop,
            // The mood palette: the six names a plugin's snapped colour can come back as
            // (`plugins::TOKEN_NAMES`), so the node's style name is a token like any other.
            "mood_bright" => self.mood_bright,
            "mood_energy" => self.mood_energy,
            "mood_calm" => self.mood_calm,
            "mood_dark" => self.mood_dark,
            "mood_love" => self.mood_love,
            "mood_work" => self.mood_work,
            "pane_rest" => self.pane_rest.surface,
            "pane_raised" => self.pane_raised.surface,
            // Derived hues: a tab's identity is one colour per tab, and two of them are a blend of
            // two palette entries rather than a token of their own. They are *read* from the
            // palette instead of frozen, so a skin that repaints `accent` or `warn` moves the tabs
            // with it. `set` refuses them for the same reason: setting a mix is setting two other
            // tokens through a back door.
            "hue_albums" => mix(self.accent, self.warn, 0.42),
            "hue_search" => mix(self.accent_bright, self.text, 0.35),
            // The target curve's teal: the reference line on the headphone plot, and the ink its
            // name wears in that plot's legend. A blend, not a field, so a skin that repaints
            // `success` or `text` moves the curve and its label together.
            "plot_target" => mix(self.success, self.text, 0.35),
            // The compared headphone's own curve: a fourth hue, because grey is the measurement,
            // teal the target and the accent the answer — a second measurement in any of those
            // colours is a line nobody can name.
            "plot_compare" => mix(self.warn, self.text, 0.25),
            _ => return None,
        })
    }

    /// The token names [`Theme::get`] answers but [`Theme::set`] does not: colours the palette
    /// derives. A node may paint with one; a config file may not set one.
    pub const DERIVED: [&'static str; 14] = [
        "hue_albums",
        "hue_search",
        "plot_target",
        "plot_compare",
        "band_1",
        "band_2",
        "band_3",
        "band_4",
        "band_5",
        "band_6",
        "band_7",
        "band_8",
        "band_9",
        "band_10",
    ];

    /// The band identity hues: ten fixed colours, one per band index, kept from the equalizer page
    /// the panel was drawn after (its `.band-1` … `.band-10` palette, converted from HSL to the
    /// renderer's linear RGB). The palette outlives the page.
    ///
    /// They are the palette's own, not a mix of this skin's: a band's colour is an *identity*
    /// the reader learns across the graph and the editor, so it must not drift when the skin does.
    /// The colour mode is opt-in; in mono the bands wear the skin's inks.
    pub const BAND_HUES: [[f32; 3]; 10] = [
        [0.0628, 0.4159, 0.9157], // hsl(205 90% 62%) blue
        [0.9529, 0.5697, 0.0275], // hsl(45 95% 58%) yellow
        [0.0451, 0.7199, 0.1666], // hsl(140 70% 55%) green
        [0.5870, 0.1128, 0.8481], // hsl(285 80% 65%) violet
        [0.9114, 0.1756, 0.0470], // hsl(18 90% 60%) orange
        [0.0239, 0.6123, 0.8533], // hsl(190 85% 55%) cyan
        [0.8522, 0.1246, 0.3931], // hsl(330 80% 66%) pink
        [0.2117, 0.7199, 0.0451], // hsl(95 70% 55%) lime
        [0.3062, 0.1385, 0.8943], // hsl(260 85% 68%) indigo
        [0.4770, 0.4770, 0.4770], // hsl(0 0% 72%) grey
    ];

    /// The token a band's hue is named by: `band_1` … `band_10`, one-based like the table.
    pub fn band_token(index: usize) -> &'static str {
        const NAMES: [&str; 10] = [
            "band_1", "band_2", "band_3", "band_4", "band_5", "band_6", "band_7", "band_8", "band_9",
            "band_10",
        ];
        NAMES[index % 10]
    }

    /// A band's identity hue, in the renderer's linear RGB — the palette a band paints with when
    /// the colour mode is on.
    pub fn band_hue(index: usize) -> Rgba {
        let [r, g, b] = Self::BAND_HUES[index % 10];
        [r, g, b, 1.0]
    }

    /// Every token name `set` accepts, for error messages and for the completion of a
    /// hypothetical `:set color` line.
    pub const TOKENS: [&'static str; 31] = [
        "bg_top",
        "bg_bottom",
        "panel",
        "panel_hi",
        "panel_inset",
        "border",
        "border_hi",
        "text",
        "text_dim",
        "text_faint",
        "text_on_accent",
        "rule",
        "accent",
        "accent_dim",
        "accent2",
        "accent_bright",
        // The directory mark: the owner's DIR blue and its lifted pair (plan §13.1).
        "dir",
        "dir_hi",
        "accent_soft",
        "warn",
        "danger",
        "success",
        "selection",
        "selection_edge",
        "playing_bg",
        "hover",
        "hover_edge",
        "hover_well",
        "backdrop",
        "pane_rest",
        "pane_raised",
    ];
}

/// The library's one palette: the flat frame with its hues removed.
///
/// A toolkit needs a ground to draw on and no opinion about the colour: the ink ladder, the
/// washes, the borders and the elevation steps are all here, and every accent, mood and mark is
/// a grey. A host that wants a voice overrides the tokens beside its own skin chooser.
pub const DEFAULT: Theme = Theme {
    name: "default",
    bold: false,
    bg_top: [0.0, 0.0, 0.0, 1.0],            // neg bclr: the ground is pure black
    bg_bottom: [0.0, 0.0, 0.0, 1.0],         // flat: neg never gradients a background
    panel: [0.0431, 0.0431, 0.0431, 1.0],    // #0b0b0b neg bg_panel, one step under #0f0f0f
    panel_hi: [0.0902, 0.0902, 0.0902, 1.0], // #171717 derived(panel, one step up)
    panel_inset: [0.0196, 0.0196, 0.0196, 1.0], // #050505 derived(bclr, well below panel)
    pane_rest: Elevation {
        surface: [0.0, 0.0, 0.0, 1.0], // neg Normal: panes share the ground
        shadow: 0.0,                   // a terminal window casts no shadow
    },
    pane_raised: Elevation {
        // The pane that owns the keyboard lifts one visible plane off the ground; 1.03:1 is
        // enough to read as a different plane and small enough not to fight the row washes
        // painted on top of it.
        surface: [0.0157, 0.0157, 0.0157, 1.0], // #040404 derived(bclr, +1 plane)
        shadow: 0.0,
    },
    border: [0.102, 0.102, 0.102, 1.0], // #1a1a1a derived(bclr, pane hairline)
    border_hi: [0.1835, 0.1835, 0.1835, 1.0], // #27303a one step under neg LineNr
    shadow: [0.0, 0.0, 0.0, 0.4],
    text: [0.8887, 0.8887, 0.8887, 1.0],          // #d1e5ff neg whit
    text_dim: [0.744, 0.744, 0.744, 1.0],         // #a5c1e6 neg high
    text_faint: [0.6027, 0.6027, 0.6027, 1.0], // #8a9cb1 lifted: the frost is lighter, so the dimmest ink is 4.72:1
    text_on_accent: [0.0, 0.0, 0.0, 1.0],      // neg bclr
    rule: [0.2543, 0.2543, 0.2543, 1.0],       // #2b4462 neg shade_10 (active divider)
    accent: [0.4427, 0.4427, 0.4427, 1.0],     // #367cb0 neg ops1 (keyword1)
    accent_dim: [0.4427, 0.4427, 0.4427, 0.55], // the accent at 55%: a supporting mark, not ink
    accent2: [0.4278, 0.4278, 0.4278, 1.0],    // #3f70d8 derived(neg dchg #1d4aaf, 4.5:1)
    accent_bright: [0.5611, 0.5611, 0.5611, 1.0], // #7095b0 neg func (same hue family)
    // The directory mark: the owner's DIR blue and its lifted pair.
    // The owner's `DIR 01;38;5;25` is #005faf *with bold*, and a terminal renders that as the bright
    // variant — so the two tokens are the lifted pair, not the flat colour: #1c7fd0 on the ground and
    // #4a94dd where a wash would dull it. Both clear the 3:1 floor on every surface the mark can land on.
    dir: [0.4384, 0.4384, 0.4384, 1.0], // #1c7fd0 — the bold reading of the owner's DIR
    dir_hi: [0.5394, 0.5394, 0.5394, 1.0], // #4a94dd — lifted again for the washed surfaces
    warn: [0.7056, 0.7056, 0.7056, 1.0], // #c8a8ef neg dwarn
    accent_soft: [0.4427, 0.4427, 0.4427, 0.1],
    selection: [0.1216, 0.1216, 0.1216, 1.0], // #1f1f1f neg culc, one step down: the mono PmenuSel bar
    selection_edge: [0.0902, 0.0902, 0.0902, 1.0], // #171717 derived(neg culc, bottom stop)
    playing_bg: [0.06257, 0.06257, 0.06257, 1.0], // #09111a neg selection_bg, one step down
    // The pointer's two washes. #060606 was the literal "one step above the ground", and on a ground
    // that *is* #000000 a step of six is a band nobody sees: measured on the queue, the hovered row
    // read (6,6,6) against the ground's (0,0,0), while the cursor's row read (31,31,31). It is a step
    // of half the cursor's now — #0e0e0e against `selection` #1f1f1f — which keeps the documented
    // order (plain < hover < playing < selection) and makes the pointer's row readable without ever
    // looking like the keyboard's.
    hover: [0.0549, 0.0549, 0.0549, 1.0], // #0e0e0e derived(neg bclr, half of culc)
    hover_edge: [0.0392, 0.0392, 0.0392, 1.0], // #0a0a0a derived(hover, bottom stop)
    hover_well: [0.0588, 0.0588, 0.0588, 1.0], // #0f0f0f neg bg_float
    danger: [0.43, 0.43, 0.43, 1.0],      // #b85869 derived(neg dred #6b0f2a, 4.64:1)
    success: [0.4308, 0.4308, 0.4308, 1.0], // #248562 derived(neg lit3 #127a57, 4.61:1)
    // The mood palette: six hues the rest of the theme has no room for. Measured on the two
    // surfaces a mark lands on — the well (`panel_inset` #050505) and the cursor bar
    // (`selection` #1f1f1f): bright 10.2/8.3, energy 6.4/5.1, calm 7.5/6.1, dark 5.8/4.7,
    // love 7.2/5.8, work 7.1/5.8, all above the audit's 3:1 non-text floor.
    mood_bright: [0.7101, 0.7101, 0.7101, 1.0], // #d9b26a warm sand: the positive end
    mood_energy: [0.5179, 0.5179, 0.5179, 1.0], // #e0703c ember: heat, motion, the loud end
    mood_calm: [0.5895, 0.5895, 0.5895, 1.0],   // #4aa8c8 glacier: the quiet end
    mood_dark: [0.5254, 0.5254, 0.5254, 1.0],   // #8f7bd8 dusk violet: the cinematic and the sad
    mood_love: [0.5725, 0.5725, 0.5725, 1.0],   // #e07a9a rose: the warmest mark
    mood_work: [0.5775, 0.5775, 0.5775, 1.0],   // #4fa88f moss: the daytime vocabulary
    backdrop: [0.2376, 0.2376, 0.2376, 0.12],   // neg drk2 #223f73
    // A flat ground: the frame paints its gradient and nothing else.
    field: None,
};

/// How much of its ink a padded number's **leading zeros** keep.
///
/// A number set in a fixed gutter pads itself to the column's width (`07`), and the zero that does
/// the padding says where the column is, not what the row holds. It is painted in the row's own ink
/// at this weight — same hue, one step down — so the significant digits stay the brightest thing in
/// the gutter without a second colour being invented for a shape.
///
/// 0.6 is measured, not eyeballed. On the neg ground it puts the picker's faintest gutter
/// (`text_faint`, no selection) at 3.2:1 and the queue's accent at 2.3:1, while their digits keep
/// 7.5:1 and 4.7:1 — the editor's own pair is the same kind of step (`line_zero` #607794 is 1.98:1
/// against its primary #9fabbb, 3.4:1 against the ground), and the shell's bar dims to
/// `textDisabled` for the same reason. Below ~0.5 the pad stops holding the column at a glance;
/// above ~0.7 it reads as a digit.
pub const PAD_WEIGHT: f32 = 0.6;

impl Theme {
    /// The palette part of the way from `self` to `other`: every colour token and both elevation
    /// shadows mixed by the same `k`, so a frame can wear a palette that is *between* two of them.
    ///
    /// This supports a host that derives colours from a changing picture. Adopting the next derived
    /// palette in the frame it arrives is a cut across the whole window — the ground's gradient,
    /// every plate, every accent — so the host can ease from one to the next with this arithmetic.
    ///
    /// `name` and `bold` are not colours and do not mix: both snap to `other` past the halfway
    /// point, because the dump and the frame's weight are the destination's once the blend has
    /// passed it. A cover theme keeps the skin's name anyway — only a skin switch differs here.
    pub fn blend(&self, other: &Theme, k: f32) -> Theme {
        let k = k.clamp(0.0, 1.0);
        // The ends are the palettes themselves. `a + (b - a) * 1` is not `b` in floating point, and
        // a frame that landed on its target has to be the palette `from_cover` derived — bit for
        // bit, because that is the value a settled frame is compared against.
        if k <= 0.0 {
            return self.clone();
        }
        if k >= 1.0 {
            return other.clone();
        }
        let past_half = k >= 0.5;
        let mix_token = |a: Rgba, b: Rgba| mix(a, b, k);
        let mix_shadow = |a: f32, b: f32| a + (b - a) * k;
        Theme {
            name: if past_half { other.name } else { self.name },
            bold: if past_half { other.bold } else { self.bold },
            bg_top: mix_token(self.bg_top, other.bg_top),
            bg_bottom: mix_token(self.bg_bottom, other.bg_bottom),
            panel: mix_token(self.panel, other.panel),
            panel_hi: mix_token(self.panel_hi, other.panel_hi),
            panel_inset: mix_token(self.panel_inset, other.panel_inset),
            pane_rest: Elevation {
                surface: mix_token(self.pane_rest.surface, other.pane_rest.surface),
                shadow: mix_shadow(self.pane_rest.shadow, other.pane_rest.shadow),
            },
            pane_raised: Elevation {
                surface: mix_token(self.pane_raised.surface, other.pane_raised.surface),
                shadow: mix_shadow(self.pane_raised.shadow, other.pane_raised.shadow),
            },
            border: mix_token(self.border, other.border),
            border_hi: mix_token(self.border_hi, other.border_hi),
            shadow: mix_token(self.shadow, other.shadow),
            text: mix_token(self.text, other.text),
            text_dim: mix_token(self.text_dim, other.text_dim),
            text_faint: mix_token(self.text_faint, other.text_faint),
            text_on_accent: mix_token(self.text_on_accent, other.text_on_accent),
            rule: mix_token(self.rule, other.rule),
            accent: mix_token(self.accent, other.accent),
            accent_dim: mix_token(self.accent_dim, other.accent_dim),
            accent2: mix_token(self.accent2, other.accent2),
            accent_bright: mix_token(self.accent_bright, other.accent_bright),
            dir: mix_token(self.dir, other.dir),
            dir_hi: mix_token(self.dir_hi, other.dir_hi),
            warn: mix_token(self.warn, other.warn),
            accent_soft: mix_token(self.accent_soft, other.accent_soft),
            selection: mix_token(self.selection, other.selection),
            selection_edge: mix_token(self.selection_edge, other.selection_edge),
            playing_bg: mix_token(self.playing_bg, other.playing_bg),
            hover: mix_token(self.hover, other.hover),
            hover_edge: mix_token(self.hover_edge, other.hover_edge),
            hover_well: mix_token(self.hover_well, other.hover_well),
            danger: mix_token(self.danger, other.danger),
            success: mix_token(self.success, other.success),
            mood_bright: mix_token(self.mood_bright, other.mood_bright),
            mood_energy: mix_token(self.mood_energy, other.mood_energy),
            mood_calm: mix_token(self.mood_calm, other.mood_calm),
            mood_dark: mix_token(self.mood_dark, other.mood_dark),
            mood_love: mix_token(self.mood_love, other.mood_love),
            mood_work: mix_token(self.mood_work, other.mood_work),
            backdrop: mix_token(self.backdrop, other.backdrop),
            // The field is not a colour and does not mix: it snaps like the name and the weight,
            // because half a field is not a quieter field — it is a different one, and a frame
            // caught between two of them would show neither.
            field: if past_half { other.field } else { self.field },
        }
    }
}

/// Alpha helpers, so call sites read as intent instead of float arithmetic.
pub fn with_alpha(c: Rgba, a: f32) -> Rgba {
    [c[0], c[1], c[2], a]
}

/// Blend two palette colours into a third, channel by channel. Used only for the derived tab hues:
/// a tab's colour is the palette's, but two of them are an interpolation of two tokens rather than
/// a token that exists on its own.
pub fn mix(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let t = t.clamp(0.0, 1.0);
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
        a[3] + (b[3] - a[3]) * t,
    ]
}

/// Blend `top` over `bottom` on the CPU, honouring `top`'s alpha. Needed wherever a translucent
/// ink has to be measured (contrast, layout) before it is drawn: the composited value, not the
/// authored one, is what the reader sees.
pub fn over(top: Rgba, bottom: Rgba) -> Rgba {
    let a = top[3];
    [
        top[0] * a + bottom[0] * (1.0 - a),
        top[1] * a + bottom[1] * (1.0 - a),
        top[2] * a + bottom[2] * (1.0 - a),
        1.0,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The type the frame is set in, frozen. A type step is a picture change: the row pitches are
    /// sized for these lines, so a step that moves without its pitch clips a two-line row. The
    /// values are not a formula (see [`TypeScale`]); this is where a change is stated.
    #[test]
    fn the_type_scale_is_the_one_the_frame_was_drawn_with() {
        assert_eq!(TYPE.display, 34.0);
        assert_eq!(TYPE.title, 26.0);
        assert_eq!(TYPE.heading, 20.0);
        assert_eq!(TYPE.body, 19.0);
        assert_eq!(TYPE.label, 17.0);
        assert_eq!(TYPE.caption, 15.5);
        assert_eq!(TYPE.micro, 14.0);
    }

    /// The toolkit's geometry, frozen for the same reason: a refactor may change the arithmetic
    /// and not the picture, and the app's chrome is derived from some of these values.
    #[test]
    fn the_geometry_is_the_one_the_frame_was_drawn_with() {
        assert_eq!(GEOM.pad, 8.0);
        assert_eq!(GEOM.gap, 6.0);
        assert_eq!(GEOM.pane_gap, 6.0);
        assert_eq!(GEOM.row_h, 52.0);
        assert_eq!(GEOM.line_h, 20.0);
        assert_eq!(GEOM.row_h_compact, 52.0);
        assert_eq!(GEOM.row_h_dense, 28.0);
        assert_eq!(GEOM.image_tile, 48.0);
        assert_eq!(GEOM.image_tile_dense, 20.0);
        assert_eq!(GEOM.radius_sm, 2.0);
        assert_eq!(GEOM.radius_md, 3.0);
        assert_eq!(GEOM.radius_lg, 4.0);
        assert_eq!(GEOM.radius_pill, 3.0);
        assert_eq!(GEOM.radius_art, 3.0);
        assert_eq!(GEOM.line, 1.0);
        assert_eq!(GEOM.row_inset, 4.0);
        assert_eq!(GEOM.row_gap, 2.0);
        assert_eq!(GEOM.rail_w, 3.0);
        assert_eq!(GEOM.gutter, 34.0);
        assert_eq!(GEOM.bar_w, 3.0);
        assert_eq!(GEOM.bar_inset, 7.0);
        assert_eq!(GEOM.alphabet_w, 18.0);
        assert_eq!(GEOM.alphabet_gap, 4.0);
        assert_eq!(GEOM.alphabet_readout_w, 40.0);
        assert_eq!(GEOM.alphabet_readout_h, 44.0);
        assert_eq!(GEOM.tap_min, 44.0);
        assert_eq!(GEOM.stack, 10.0);
        assert_eq!(GEOM.inner, 5.0);
    }

    /// The ladder is a ladder: strictly ascending, no two names for one weight, and a number is
    /// not a step — the builder asks this table, and the documents name it.
    #[test]
    fn the_opacity_ladder_is_ordered_and_unique() {
        let steps = [
            ("off", ALPHA.off),
            ("halo", ALPHA.halo),
            ("wash", ALPHA.wash),
            ("veil", ALPHA.veil),
            ("scroll", ALPHA.scroll),
            ("scroll_soft", ALPHA.scroll_soft),
            ("scroll_hi", ALPHA.scroll_hi),
            ("rule_soft", ALPHA.rule_soft),
            ("plate", ALPHA.plate),
            ("rule", ALPHA.rule),
            ("scrim", ALPHA.scrim),
            ("scrim_deep", ALPHA.scrim_deep),
            ("shadow", ALPHA.shadow),
            ("panel", ALPHA.panel),
            ("modal", ALPHA.modal),
            ("opaque", ALPHA.opaque),
        ];
        assert_eq!(
            steps.len(),
            16,
            "a step was added or removed; name it here and in the documents"
        );
        let mut previous = -1.0;
        for (name, value) in steps {
            assert_eq!(alpha(name), Some(value), "`{name}` does not answer");
            assert!(
                value > previous,
                "`{name}` ({value}) does not climb past {previous}"
            );
            previous = value;
        }
        assert_eq!(alpha("0.86"), None, "a number is not a step of the ladder");
        assert_eq!(alpha("not_a_step"), None);
    }

    /// A view's tile sits in its row: the air above it is the air below it, which is what the two
    /// styles' different pitches keep true without either tile being a formula of the other.
    #[test]
    fn a_views_tile_is_its_row_less_the_air_on_both_sides() {
        for style in [ViewStyle::Thin, ViewStyle::Compact] {
            assert_eq!(
                style.tile_top(),
                (style.row_h() - style.tile()) * 0.5,
                "{style:?} does not centre its tile"
            );
            assert!(style.tile() <= style.row_h(), "{style:?}");
        }
        // The two styles breathe differently: 2 units above the tile at thin, 4 at compact. A
        // single `row_h - k` formula would move one of the two tiles.
        assert_eq!(ViewStyle::Thin.tile_top(), 2.0);
        assert_eq!(ViewStyle::Compact.tile_top(), 4.0);
    }

    /// Only the thin style steps down in a short window, and exactly at the threshold: the
    /// breakpoint is a rule with a number, not a number with a comment.
    #[test]
    fn the_short_window_steps_only_the_thin_style() {
        assert_eq!(pitch(ViewStyle::Thin, THIN_TALL_BELOW), GEOM.row_h);
        assert_eq!(pitch(ViewStyle::Thin, THIN_TALL_BELOW - 1.0), GEOM.row_h_compact);
        assert_eq!(pitch(ViewStyle::Compact, THIN_TALL_BELOW - 1.0), GEOM.row_h_dense);
    }
}
