// SPDX-License-Identifier: MPL-2.0
//! The canvas vocabulary: the primitives a plugin may paint and the toolkit draws.
//!
//! `plugin-api` owns the *contract* (the `Plugin` trait, the manifest, the grants); this crate
//! owns the *canvas* those plugins speak — the closed primitive set ([`Op`]), the surfaces it may
//! land on ([`Layer`]), the marks that are design tokens rather than glyphs ([`Heart`]), the
//! separator alphabet a caption joins facts with ([`SEPARATORS`]), and the two budgets that bound
//! a frame.
//!
//! It has no dependencies, and every side names it directly: a plugin imports `canvas::Op`,
//! the toolkit imports the marks and the separators, and the contract carries the types in its
//! signatures without re-exporting them. That is what lets `ui` draw the same marks a plugin
//! paints without depending on the plugin runtime.
//!
//! # Why a closed set
//!
//! A plugin does not hand the runtime a draw list it built, it names a quad or a line of text; the
//! core owns the batching, the device-pixel snapping, the glyph atlas and the scissor. That is
//! what makes "no plugin can corrupt the frame" a property of the types rather than a promise in a
//! comment.

#![forbid(unsafe_code)]

use std::sync::Arc;

/// Where a line of text sits inside the box it was given.
///
/// A plugin cannot measure a glyph — the font stack is the runtime's — so it cannot right-align a
/// clock by arithmetic. It names the alignment instead and the runtime puts the line there, which is
/// the same division as everywhere else in this contract: the plugin says what, the frame says
/// where.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Start,
    Middle,
    End,
}

/// One answer to "do you want this in your favourites".
///
/// A design token, not a glyph: the runtime paints all three from one analytic shape in the effect
/// shader, so a plugin says which answer it carries and never picks a character or a face. That
/// is what keeps the column and the bar's mark the same object, and what lets the frame drop the
/// emoji fallback the text marks needed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Heart {
    /// Not voted. The runtime draws the outline: the row still says "this can be voted".
    #[default]
    None,
    /// Liked. A filled heart in the accent.
    Liked,
    /// Disliked. The same filled heart with a crack cut through it, in the dim ink.
    Disliked,
}

impl Heart {
    /// The value the fragment shader reads out of `params.y`: `0` not voted, `1` liked, `2`
    /// disliked. Two positive states, not `-1/0/1`: the effect slot is a float and the shader
    /// truncates, so a negative state would land on the outline's zero.
    pub fn state(self) -> f32 {
        match self {
            Heart::None => 0.0,
            Heart::Liked => 1.0,
            Heart::Disliked => 2.0,
        }
    }

    /// The word the tree dump and the audits print. Stable: a dump is compared.
    pub fn name(self) -> &'static str {
        match self {
            Heart::None => "none",
            Heart::Liked => "liked",
            Heart::Disliked => "disliked",
        }
    }
}

/// The family marks of the moods screen, in the design's *second* face.
///
/// How many family marks there are: [`Mark::index`] runs `0..MARK_COUNT`, and the effect stage's
/// block has exactly that many numbers.
pub const MARK_COUNT: u8 = 7;

/// The first family mark's mode in the effect stage (`bg.frag`). Kept beside the enum because this
/// crate has no dependencies and cannot read `ui::shader::modes`; the host's `tests/shader_modes`
/// proves the two agree. A mark's mode is this plus its [`Mark::index`].
pub const MARK_MODE_BASE: f32 = 6.0;

/// Seven shapes the effect stage draws as line art — the design's own words for them: sunrise over
/// the sea, campfire on stones, night, forest pond, climbing ivy, stone arch, astral harp. A plugin
/// does not draw a curve: it names the mark, and the frame owns the strokes, the antialiasing and
/// the 24-unit box. Like [`Heart`], this is a design token rather than a glyph, which is why a mark
/// survives a font change and the palette audit can see its ink.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    /// The positive end: the sun coming up out of the water.
    Bright,
    /// Heat and motion: a campfire on stones.
    Energy,
    /// The quiet end: the forest pond, with the moon over it.
    Calm,
    /// The cinematic and the sad: the night, its low moon and its hills.
    Dark,
    /// The romantic end: climbing ivy.
    Love,
    /// The work-day vocabulary: a stone arch.
    Work,
    /// The musical mood: the astral harp.
    Music,
}

impl Mark {
    /// The mode the effect stage branches on: [`MARK_MODE_BASE`] plus the index. One number per
    /// mark, and the index is the enum's order, so the two lists cannot drift without a test
    /// failing.
    pub fn mode(self) -> f32 {
        MARK_MODE_BASE + self.index() as f32
    }

    /// Where the mark sits in the family order — also its mode's offset.
    pub fn index(self) -> u8 {
        match self {
            Mark::Bright => 0,
            Mark::Energy => 1,
            Mark::Calm => 2,
            Mark::Dark => 3,
            Mark::Love => 4,
            Mark::Work => 5,
            Mark::Music => 6,
        }
    }

    /// The word the tree dump prints. Stable: a dump is compared.
    pub fn name(self) -> &'static str {
        match self {
            Mark::Bright => "bright",
            Mark::Energy => "energy",
            Mark::Calm => "calm",
            Mark::Dark => "dark",
            Mark::Love => "love",
            Mark::Work => "work",
            Mark::Music => "music",
        }
    }
}

/// One primitive a plugin asked for, in slot-local logical units.
///
/// Deliberately a closed set. A plugin does not hand the runtime a draw list it built, it names a
/// quad or a line of text; the runtime owns the batching, the device-pixel snapping, the glyph atlas
/// and the scissor. That is what makes "no plugin can corrupt the frame" a property of the types
/// rather than a promise in a comment.
#[derive(Clone, Debug, PartialEq)]
pub enum Op {
    Rect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        /// Corner radius in logical units; `0` is a plain rectangle. A dot is `w / 2` and a chip a
        /// few units — the frame clamps the radius to half the shorter side, so an over-round
        /// request is a pill and never a broken shape.
        radius: f32,
        color: [f32; 4],
    },
    Text {
        text: String,
        x: f32,
        y: f32,
        /// The box the line is aligned inside, starting at `x`. `0` means "to the slot's edge":
        /// the historical behaviour, which is what a caption in a column wants.
        w: f32,
        size: f32,
        color: [f32; 4],
        /// The ink the line's **separator glyphs** wear, when it asks for a second one: the marks
        /// in [`SEPARATORS`] are painted in this colour and the rest of the line stays `color`.
        /// `None` is one ink for the whole string, which is what every line did before this.
        ///
        /// The split is the runtime's: it measures the fitted line once and lays each run out at the
        /// advance the shaper gave it, so a mark in another ink still does not hand a plugin a
        /// font — and a separator truncation removed is a separator nobody paints.
        sep: Option<[f32; 4]>,
        align: Align,
        /// The angle the line is set at, clockwise radians around the layout origin `(x, y)`.
        /// `0` is the horizontal line every caption used before this existed; a column header in
        /// a matrix is set at `-π/2`, which turns the label up the page and lets the column be as
        /// narrow as one line instead of as wide as the whole name.
        angle: f32,
        /// The line is the **listener's own data**, not the interface's words: a track's tag, a
        /// clock, a file name, the literal text of a format the owner configured. The runtime
        /// paints it verbatim and never asks the catalogue — the same answer a document gives with
        /// `data="true"`, and what keeps a song's tags out of the translation gate.
        ///
        /// `false` is the ordinary caption: the runtime translates it at the slot, so a plugin
        /// keeps writing its vocabulary in the interface's source language; the host owns the
        /// translation catalog.
        data: bool,
        /// The line is a **link and the hand is on it**: the host paints the toolkit's link marks
        /// under it — the haze, the halo and the accent rule — from the geometry it measured, so a
        /// plugin that paints its own words does not have to re-derive the cap band and the
        /// baseline the renderer will use.
        ///
        /// `false` is a word at rest: a link at rest keeps the accent ink and the still frame (the
        /// marks are the reader's reward for arriving, not a permanent button on every door), and a
        /// caption that is not a link at all keeps them too.
        link: bool,
    },
    /// A spectrogram: `width` × `height` 8-bit levels, one byte per cell, laid out row-major from
    /// the top, first cell of a row at the left.
    ///
    /// The runtime paints it as a picture and knows nothing about the axes: whether a row is a moment
    /// or a frequency is the plugin's business, and the plugin that draws a scale along its sides
    /// has to lay the picture out to match it (the `spectroscope` plugin turns its history a quarter
    /// for exactly this reason).
    ///
    /// This is the one op that carries pixels instead of geometry, and it has to: a waterfall is a
    /// picture of a measurement over time, and drawing it as rectangles would cost a rectangle per
    /// cell — tens of thousands of them, against a per-frame contract of a hundred and twenty-eight
    /// primitives. The runtime draws it as one quad and one texture, and the ramp is the four colours
    /// the plugin asked for, so the palette audit still sees named colours and not a bitmap.
    ///
    /// The image is capped at [`WATERFALL_MAX_PIXELS`]; a bigger one is refused and counted as
    /// dropped, because an op that can carry 4 MB is an op that can stall a frame.
    Waterfall {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        width: u32,
        height: u32,
        /// The level for a cell, row-major from the top row (the oldest) to the bottom (the newest).
        ///
        /// Shared, so an instrument that keeps a picture (a whole-track spectrogram, a cached EQ
        /// plot) hands over its own buffer instead of a megabyte of copy per frame.
        levels: Arc<Vec<u8>>,
        /// The picture's identity: the same number means the same pixels, and the renderer may
        /// skip both the bytes and the upload. Zero means "a new picture every frame" — a live
        /// waterfall — and the runtime compares the pixels instead.
        stamp: u64,
        /// The scale, from the quietest level to the loudest: four stops, interpolated per pixel.
        ramp: [[f32; 4]; 4],
    },
    /// One vote mark, in the slot's own units. The runtime paints it as one analytic heart through
    /// the effect shader: a glyph would need a fallback face, a shaped run and a second primitive
    /// for the column's rule, and the three states would still be three unrelated drawings.
    ///
    /// The box is the mark's square; the shader draws inside it and the slot still clips the
    /// result. There is no texture, no font and no animation — the ink is the snapped theme token
    /// in `color`, and [`Heart`] is the whole state.
    Heart {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        state: Heart,
        color: [f32; 4],
    },
    /// A keyed picture, at a box in the slot. One picture, and the runtime owns it: the plugin names
    /// the key the frame's own image table knows, and the runtime draws it through the same texture
    /// array the frame's rows use. A plugin cannot decode, upload or paint a bitmap of its own —
    /// the picture is the frame's — but a bar that shows the record beside the track is the same
    /// sleeve the rest of the frame shows, not a second read of the file.
    ///
    /// The key is opaque here on purpose: whether it names an album, a file or a portrait is the
    /// app's grammar, and the app's asset pass is what resolves it. `color` is the plate under a
    /// picture that has not arrived (or a track without one), so the palette audit sees a named
    /// token and the row has a shape before its picture does.
    Image {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        key: String,
        color: [f32; 4],
    },
    /// One family mark, in the slot's own units: the box is the design's 24-unit square, the ink is
    /// the family's token, and the shape is the frame's — see [`Mark`]. One primitive, not a path a
    /// plugin composed: the stage draws the strokes, so a mark costs a quad and no geometry.
    Mark {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        mark: Mark,
        color: [f32; 4],
    },
}

/// The most cells one waterfall may carry: 4096 × 1024 is a whole-track spectrogram at the bar's
/// own width and the full-size viewer's own height, and exactly four megabytes.
///
/// The cap used to be 512 × 256 because a picture was copied per frame and a four-megabyte op was
/// a stall waiting to happen. A cached picture now travels by reference and by `Op::Waterfall`'s
/// stamp, so its size costs one upload per track, not one per frame — and the picture is a
/// measurement whose height is also its FFT size, so cutting it is not a smaller picture but a
/// coarser one.
pub const WATERFALL_MAX_PIXELS: u32 = 4096 * 1024;

/// The glyphs a caption uses to join facts rather than spell them: the interpunct, the em dash and
/// the slash.
///
/// [`Op::Text`] carries a second ink for exactly these: `FLAC · 16/44.1 · 0:00 / 7:57` reads as two
/// answers joined by marks, and `Artist — Title` as two names. The set is the frame's vocabulary
/// rather than a plugin's guess — a separator is decoration, and which punctuation counts as one is
/// a design decision the palette already makes — so a plugin that wants the marks in another colour
/// asks once instead of slicing its own string.
pub const SEPARATORS: &str = "·—/";

impl Op {
    /// The colour it asked for, so the runtime can snap it to a theme token before painting.
    pub fn color(&self) -> [f32; 4] {
        match self {
            Op::Rect { color, .. }
            | Op::Text { color, .. }
            | Op::Heart { color, .. }
            | Op::Image { color, .. }
            | Op::Mark { color, .. } => *color,
            // A waterfall's colours are its ramp, and the ramp is checked as a whole by the
            // palette audit: the first stop is the token a caption would sit on.
            Op::Waterfall { ramp, .. } => ramp[0],
        }
    }
}

/// How many primitives one plugin may push per frame. A plugin that draws a hundred rows is a
/// plugin that should have been a pane; the cap makes "unbounded geometry" a number in the
/// contract instead of something to watch for in review.
///
/// The number clears the instruments it is there to bound: the analyser's LED look is ten
/// segments for each of the reference's 64 bars (640), and the wave's fill-plus-stroke is two
/// per bar. A cap below that silently truncates the ladder at whatever column the budget runs
/// out on — the `led` look drew thirteen of its twenty-four columns for exactly this reason.
pub const OP_BUDGET: u32 = 1024;

/// Which surface of the frame a plugin paints into.
///
/// Five, and the runtime measures every rectangle: the column beside the cover, the bar at the foot,
/// one line *in* that bar, the body band a key opens, and the whole frame an overlay holds. The two
/// screen shapes differ in what they cover, not in how they are measured: a [`Layer::Body`] screen
/// keeps the strip and the footer, an [`Layer::Overlay`] takes everything.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layer {
    /// A block in the now-playing column, stacked with the others above the cover's facts.
    Column,
    /// A strip at the foot of the frame, above nothing, full width. This is where a status bar
    /// lives: `height()` is what it takes out of the body, and its ops are painted into the
    /// footer rather than into the column.
    Bottom,
    /// The body band, while the plugin says it is open. A *screen*, not a tab: it takes the band
    /// the finder takes (`F`) — the strip and the footer stay where they are — it has no chip in
    /// the strip and no view of its own to switch to, and the runtime keeps the way in (the binding
    /// that calls `toggle_named`) and the way out (`esc`). With the contract's `Permission::Keys`
    /// the plugin has the keyboard while it is open, the way the finder does.
    Body,
    /// One line of text in the status bar at the foot of the frame.
    ///
    /// The plugin paints nothing itself: the runtime asks the contract's `Plugin::status` every frame
    /// and the bar owns the ink, the size and the place — the same division as everywhere else in
    /// this contract. A status line is a *fact*, so the bar keeps it whole or drops it whole, and
    /// two plugins cannot fill one slot: a line names the slot it fills, and the first plugin in
    /// load order that answers for it wins. The grant behind it is `Permission::Status`; a plugin
    /// that declares this layer without it is refused at load.
    Status,
    /// The whole frame, over everything, while the plugin says it is open. This is a *screen*, not
    /// a block: the clock, a stats panel, anything that replaces the picture for a moment. The
    /// plugin gets the frame's size, the frame clock and — with the contract's `Permission::Keys` —
    /// the keys while it is up; the runtime keeps the way in (`ctrl+t` for the clock) and the way out
    /// (`esc` reaches the plugin first).
    Overlay,
    /// A headless helper process: no painted box, but the runtime still calls its frame every
    /// frame so it can exchange state and commands with its sidecar. A service contributes no
    /// height and its ops (if it has the draw grant) are discarded.
    Service,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_family_is_one_contiguous_block_and_every_mark_has_its_own_number() {
        let marks = [
            Mark::Bright,
            Mark::Energy,
            Mark::Calm,
            Mark::Dark,
            Mark::Love,
            Mark::Work,
            Mark::Music,
        ];
        assert_eq!(marks.len(), usize::from(MARK_COUNT));
        let mut names = Vec::new();
        for (index, mark) in marks.iter().enumerate() {
            assert_eq!(usize::from(mark.index()), index, "{mark:?}");
            assert_eq!(mark.mode(), MARK_MODE_BASE + index as f32, "{mark:?}");
            names.push(mark.name());
        }
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), usize::from(MARK_COUNT), "a mark repeats a name");
    }
}
