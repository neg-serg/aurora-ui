// SPDX-License-Identifier: MPL-2.0
//! The tree itself: nodes, paths, and the rules that keep them honest.

use std::fmt;

use crate::json;

/// A node's identity inside the frame: `queue`, `queue.row[3]`, `queue.row[3].title`.
///
/// Built once, when the node is created, from the parent's path and the child's own name. The
/// square-bracketed form is for repeated children (`row[3]`), so two siblings never collide and a
/// reader can tell a collection from a single child.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodePath(String);

impl NodePath {
    /// The root path. Every tree has exactly one node with this path.
    pub fn root() -> NodePath {
        NodePath(String::new())
    }

    pub fn new(path: impl Into<String>) -> NodePath {
        NodePath(path.into())
    }

    /// A child called `name`.
    ///
    /// The name is a path *segment*: it must not contain `.` or `[`, because those are the path's own
    /// syntax and a name that contains them makes every later lookup ambiguous.
    pub fn child(&self, name: &str) -> NodePath {
        let mut out = String::with_capacity(self.0.len() + 1 + name.len());
        if !self.0.is_empty() {
            out.push_str(&self.0);
            out.push('.');
        }
        out.push_str(name);
        NodePath(out)
    }

    /// The `index`-th child of a repeated element: `self.row` becomes `self.row[3]`.
    pub fn indexed(&self, name: &str, index: usize) -> NodePath {
        use std::fmt::Write as _;
        let mut out = String::with_capacity(self.0.len() + 1 + name.len() + 8);
        if !self.0.is_empty() {
            out.push_str(&self.0);
            out.push('.');
        }
        out.push_str(name);
        let _ = write!(out, "[{index}]");
        NodePath(out)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_root(&self) -> bool {
        self.0.is_empty()
    }

    /// The last segment — for a human reading a failure, not for identity.
    pub fn leaf(&self) -> &str {
        match self.0.rsplit('.').next() {
            Some(leaf) => leaf,
            None => "",
        }
    }
}

impl fmt::Display for NodePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.is_empty() {
            f.write_str("<root>")
        } else {
            f.write_str(&self.0)
        }
    }
}

/// What a node is. A closed set on purpose: a check can enumerate it, and adding a kind is a
/// deliberate act with a renderer arm behind it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A surface that carries other elements: the queue, the library, the now-playing column.
    Pane,
    /// A strip of text that names what a pane or an overlay holds.
    Header,
    /// A repeated list of [`Kind::Row`]s.
    List,
    /// One list row. Its children are the columns of that row.
    Row,
    /// A run of shaped text.
    Label,
    /// A rectangle a plugin painted into, or the slot it was given.
    Slot,
    /// A spectrogram a plugin measured: an 8-bit picture of levels over time, drawn as one quad
    /// through the plugin's own ramp. Its payload lives in [`Props::waterfall`].
    Waterfall,
    /// The frame's single picture — the now-playing art, uploaded once and drawn wherever it is
    /// asked for. Separate from `Image` because the source is different: one texture for the frame
    /// versus an atlas layer per key.
    Picture,
    /// A keyed picture the renderer uploads: the layer comes from the frame through the `Images`
    /// table it supplies.
    Image,
    /// A single symbol glyph — the caret, the folder and the note a list row leads with. Its own kind
    /// because it is neither text (no string to fit, no line to lay out) nor a plate.
    Icon,
    /// A vote mark: an analytic heart the effect shader draws, with the state in
    /// [`Props::heart`] and the ink in `style.ink`. Its own kind so the palette audit and the
    /// tree dump see a named mark rather than an effect quad with numbers.
    Heart,
    /// A family mark: the moods screen's second face, seven line shapes the effect stage draws in
    /// `bg.frag`. Named in [`Props::family_mark`], inked by `style.ink` — the same division as the
    /// heart, because a plugin that composed its own path would be a second drawing language.
    FamilyMark,
}

impl Kind {
    /// The word the dumps print. Stable: a dump is compared, so this spelling is part of a contract.
    pub fn name(self) -> &'static str {
        match self {
            Kind::Pane => "pane",
            Kind::Header => "header",
            Kind::List => "list",
            Kind::Row => "row",
            Kind::Label => "label",
            Kind::Slot => "slot",
            Kind::Waterfall => "waterfall",
            Kind::Icon => "icon",
            Kind::Heart => "heart",
            Kind::FamilyMark => "family-mark",
            Kind::Image => "image",
            Kind::Picture => "picture",
        }
    }
}

/// How a label copes with a box that is too small for its string.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Fit {
    /// Draw it as it comes.
    #[default]
    None,
    /// Cut the end and place an ellipsis there.
    End,
    /// Cut the middle — for lists where the shared prefix carries no information.
    Middle,
    /// Cut the head and lead with an ellipsis — for a path, where the tail is the distinguishing
    /// half (`…/2016 - Rust & Bone` next to `…/2016 - Rust & Bone II`).
    Start,
    /// Do not cut at all: slide the whole line inside the box once its reader has left it alone,
    /// so a word under the cursor can be finished instead of ellipsised (`crate::marquee`). The
    /// clock is the label's `slide`: the seconds the keys have been quiet. A line that fits, or one
    /// whose `slide` is zero, is drawn exactly where it stands.
    Marquee,
}

impl Fit {
    pub fn name(self) -> &'static str {
        match self {
            Fit::None => "none",
            Fit::End => "end",
            Fit::Middle => "middle",
            Fit::Start => "start",
            Fit::Marquee => "marquee",
        }
    }
}

/// Where a label sits in its box when the text is narrower than it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Align {
    #[default]
    Start,
    /// The middle of the box — where an overlay's lines live.
    Middle,
    End,
}

impl Align {
    pub fn name(self) -> &'static str {
        match self {
            Align::Start => "start",
            Align::Middle => "middle",
            Align::End => "end",
        }
    }
}

/// How a mark's ink is placed vertically. A document says `anchor="cap" | "box" | "none"`, and the
/// renderer reads the answer off the node ([`Props::anchor`]) instead of parsing it back out of a
/// string — it is a property of the node, not a fact smuggled through a text binding.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Anchor {
    /// The cap band of the line of type the mark stands beside — the line the eye reads, which a mark
    /// centred in its own box misses by a few units.
    Cap,
    /// The mark's own box: the default, and the right rule for a rail or a playing bar, which are
    /// placed against their plate and not against a line of type.
    #[default]
    Box,
    /// No optical rule at all: a glyph sits in the middle of its em box and `glyph_dy` is the escape
    /// hatch, for a mark whose placement is genuinely its own.
    None,
}

impl Anchor {
    /// The word the dumps print and the attribute takes. Stable: a dump is compared.
    pub fn name(self) -> &'static str {
        match self {
            Anchor::Cap => "cap",
            Anchor::Box => "box",
            Anchor::None => "none",
        }
    }

    /// The attribute's three words, for the builder; `None` names nothing a document may say.
    pub fn parse(value: &str) -> Option<Anchor> {
        match value {
            "cap" => Some(Anchor::Cap),
            "box" => Some(Anchor::Box),
            "none" => Some(Anchor::None),
            _ => None,
        }
    }
}

/// What a `bar="<collection>"` node draws: the two numbers a scroll bar is made of.
///
/// The markup names a collection, the build asks the model for
/// [`Bind::list_metrics`](crate::build::Bind::list_metrics) and writes them here, and the
/// **layout** turns them into a thumb — see `layout::seat_bars`. Nothing in a document says where a
/// bar lives or how tall a grab is: the track is the rect of the list the bar names (its right edge
/// less `GEOM.bar_inset`, `GEOM.bar_w` wide, as tall as the list), and the thumb inside it is the
/// engine's arithmetic.
#[derive(Clone, Debug, PartialEq)]
pub struct Bar {
    /// The collection the bar is about — the same name a `<list scroll="…">` in this document
    /// carries, which is what `build` checks before the tree is handed on.
    pub collection: String,
    /// How much of the content is on screen (0..1): the thumb's height as a fraction of the track.
    pub share: f32,
    /// Where the visible part starts along the travel that is left (0..1).
    pub pos: f32,
}

/// A picture a node stands for: the key its owner resolves it by, and whether it is in hand.
///
/// The key is opaque to the toolkit — an album's sleeve, a file's art, a folder's picture — and the
/// frame's image table is what turns it into a texture layer. `ready` is the document's own answer
/// to "is that picture in hand": a false one is what the asset pass reports to the owner.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Image {
    pub key: String,
    pub ready: bool,
}

/// What a node says.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Props {
    /// The string a label shows. For a row, the model path it was bound to (`row.title`), which the
    /// dump prints instead of a copy of the text — the dump is compared, and text changes with the
    /// fixture, not with the layout.
    pub text: String,
    /// The binding this node was built from, when it came from markup.
    pub bind: Option<String>,
    /// The block whose slot this node stands in, by the name its owner gave it (`analyser`, `like`,
    /// …). A host's pointer mapping reads it to know what a block *is* without holding the stage
    /// that ran it: the phone composes the same frame with no plugins linked, and a slot a future
    /// host supplies must still answer its own menu.
    pub slot: Option<String>,
    /// The word the block links under, when its owner declared one.
    ///
    /// This is the mark, not the declaration: a host — or a mapping that only sees the tree, like
    /// the touch finger's — reads it to know a block is a link before asking the stage what the
    /// link does. `None` is a plain block: a rectangle that paints and means nothing.
    pub link: Option<String>,
    pub fit: Fit,
    pub align: Align,
    /// Whether `align` is the RTL mirror rather than the document's own word.
    ///
    /// A right-to-left host turns a label's default `Start` into `End` so the line reads from the
    /// other edge (`build`), and that is a *paint* decision: the box still sizes to its glyphs. The
    /// measure pass has to know the difference, because an `align="end"` a document wrote wants the
    /// parent's width to end its line inside — the mirror does not. Only the builder that performed
    /// the mirror sets this; a node made by hand defaults to the pre-RTL rule.
    pub align_mirrored: bool,
    /// The ink a label paints its **separator glyphs** in, when it asked for a second one: a token
    /// name from the same vocabulary `style.ink` uses. `None` is one ink for the whole line; the
    /// renderer splits the fitted string on [`crate::canvas::SEPARATORS`] only when this is set, so
    /// a line that never asked is painted exactly as it always was.
    pub sep_ink: Option<&'static str>,
    /// Whether this run's **leading zeros are its pad**: a number set in a fixed gutter pads itself
    /// to the column's width (`07`), and the zero that does the padding says where the column is,
    /// not what the row holds. The renderer paints that prefix at [`crate::theme::PAD_WEIGHT`] of
    /// the label's own ink — the same hue one step down — so the significant digits stay the
    /// brightest thing in the gutter and a one-digit row still lines up with a two-digit one.
    ///
    /// The rule is the editor's and the shell's, in their own words: the neovim status line pads a
    /// tab width to two digits and paints the leading zero in `line_zero` (`heirline`'s `×04`), and
    /// pleamar's bar dims the net readout's leading zeros to `textDisabled`
    /// (`NetClusterCapsule::_dimLeadingZeros`). Both keep the column rigid and the number legible;
    /// neither invents a second colour — each takes a step down from the ink it already uses.
    pub pad_zeros: bool,
    /// How far the label is turned, in radians clockwise around its baseline origin. Zero is the
    /// frame's horizontal type; a plugin's matrix header is the first label set up the page, and
    /// the renderer owns the rotation exactly as it owns the face.
    pub angle: f32,
    /// The face name (`ui-regular`, `mono`, …) a label is set in.
    pub face: Option<&'static str>,
    /// Whether this run is set **one weight louder than the frame**: the document's
    /// `weight="bold"`. The frame has one weight by the owner's own order (`text::FRAME_WEIGHT`,
    /// `weight="bold"`. The frame has one weight by the owner's own order (`text::FRAME_WEIGHT`);
    /// this is the named exception, a register a document may lift above the
    /// because a face names a *role*, not a loudness.
    pub bold: bool,
    /// The glyph an `Icon` paints (`▸`, `♪`, …). One char, so a node cannot smuggle a string into a
    /// column that is measured as one symbol.
    pub icon: Option<char>,
    /// The picture this node stands for: the key its owner resolves (an album, a file, whatever the
    /// frame's image table answers) and whether the picture is already in hand. `None` is a node
    /// with no picture; a picture whose `ready` is false is one the frame still wants.
    pub image: Option<Image>,
    /// An asset key this node asks its owner for when it is **visible** — opaque to the toolkit,
    /// which only collects the keys a frame is missing and hands them out. The app decodes them.
    pub want: Option<String>,
    /// Whether a centred run is left unsnapped. The frame's rule is to snap — a stack of centred
    /// lines that sways by half a pixel looks broken — and the one exception is a monogram inside a
    /// sleeve, which the old wall centres at whatever fraction the cell gives it.
    pub no_round: bool,
    /// The node's own number, from `shader-arg="row.index"`: a shader that draws *data* rather than
    /// a field reads it, and the one that does is the seven-segment readout (`shader="vfd"`), which
    /// prints the row's track number instead of a font printing it. The slot it arrives in is the
    /// effect's `scale`, which every other mode uses for its frequency.
    pub shader_arg: Option<f32>,
    /// The type size a label is set at, in points. `None` means the body size; a document that draws a
    /// caption says `size="caption"`, which the builder resolves against `theme::TYPE`.
    pub size: Option<f32>,
    /// Horizontal and vertical nudges for a text run inside its box, in logical units. Typographic,
    /// not layout: the box is placed by the tree, the line is nudged by the type it is set in.
    pub text_dx: Option<f32>,
    pub text_dy: Option<f32>,
    /// How long this line has been left alone, in seconds, for a `fit="marquee"` label: the
    /// marquee's clock, read by [`crate::marquee::offset`]. `None` and `0.0` both mean "at the
    /// head", which is what every line that is not under the cursor answers.
    pub slide: Option<f32>,
    /// Where the typing caret goes, as a byte offset into the label's own `text`. `None` means the
    /// label shows no caret. The renderer measures the prefix and paints a bar there: a caret
    /// character in the string would advance the line, and a value whose tail shifts while the
    /// cursor walks looks like it is sliding under the pointer.
    pub caret: Option<usize>,
    /// The type size an `Icon` glyph is set at. `None` means "as tall as the column allows", which
    /// is a layout decision; a document that needs the old, smaller symbol says so instead.
    pub glyph_size: Option<f32>,
    /// A vertical nudge for a glyph inside its column, in logical units. Typographic, not layout: an
    /// icon is placed by the row and nudged by the type it sits with.
    pub glyph_dy: Option<f32>,
    /// Where this mark's ink sits vertically, when the document said — `None` means it said nothing,
    /// and then the mark gets [`Anchor::Box`] (`render::Anchor::of` is the one place that decides it).
    ///
    /// `Option` rather than a plain `Anchor` defaulted to `Box` because the dump is compared and
    /// An optical audit asks whether a mark was *translated*, not only where it landed: a
    /// declared `box` and an untouched mark draw the same pixels and answer different questions, and
    /// only the field can still tell them apart once the `@anchor=` string is gone.
    pub anchor: Option<Anchor>,
    /// The picture a `Waterfall` node paints, and the four stops of its ramp.
    pub waterfall: Option<crate::scene::Waterfall>,
    /// The vote a `Heart` node draws: `None` is not voted, [`crate::canvas::Heart::Liked`] a
    /// filled heart, [`crate::canvas::Heart::Disliked`] a cracked one. The ink is `style.ink`,
    /// snapped from the plugin's colour like every other named token.
    pub heart: Option<crate::canvas::Heart>,
    /// The family mark a `FamilyMark` node draws: the seven shapes the moods screen's second face
    /// is made of. The ink is `style.ink`, snapped from the plugin's colour like every other mark.
    pub family_mark: Option<crate::canvas::Mark>,
    /// A drawn mark instead of a glyph: `folder` is the two rounded rects a directory row leads with.
    /// Shapes rather than a symbol because the mark is part of the design's language, not a character
    /// that happens to be in the font.
    pub mark: Option<&'static str>,
    /// The scroll bar this node draws, when the markup said `bar="…"`: the model's two numbers, with
    /// the geometry left to the layout — and the layout's first question is where the *list* is, so
    /// the column is derived and never authored. `None` means the node is not a bar.
    pub bar: Option<Bar>,
    /// The collection a `<list scroll="…">` shows a window over. Kept as a name, not as a number: it
    /// is the document's claim about *which* list this is, which is what a `bar` is checked against.
    pub scroll: Option<String>,
    /// An `<image>` drawn as a projected face rather than an axis-aligned tile: the carousel's four
    /// corners and the picture sub-rectangle each of them shows.
    ///
    /// It is a property of the node and not a second element because nothing else about the node
    /// changes: it is still a sleeve at a box, still asks the model for its picture by key, and is
    /// still what the pointer hits. Only the shape of the quad differs, and that is the renderer's
    /// one branch.
    pub quad: Option<crate::scene::Projected>,
}

/// A small sample of what a setting does, painted inside a node's box by the renderer.
///
/// A button's word names its variant; a name does not say what the variant will look like, and a
/// row of words is a row the reader has to try. The sample is the one picture a document cannot
/// carry: a skin's colours are the *target* theme's (its ground is not a token of the frame that
/// draws the button), and the rest are shapes measured from the variant the button names. The
/// renderer paints it, like the key cap, because it is a fact about the node's box rather than a
/// second tree.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Preview {
    /// A skin: its own ground, a line of its own ink, and its accent along the foot. Three colours
    /// because those are what a chip's name cannot say — `neg`, `day` and `vivid` would otherwise
    /// be three words on the same plate.
    Swatch {
        ground: [f32; 4],
        text: [f32; 4],
        accent: [f32; 4],
    },
    /// A list style: three rows whose thickness is the style's own pitch (`0` compact, `1` large).
    Rows { pitch: f32 },
    /// The foot's key line, in its three answers: always (the line holds), auto (it fades), or
    /// hide (there is no line at all).
    Hint { shown: bool, fade: bool },
    /// A list row with its picture, or without one.
    Picture { shown: bool },
    /// The tabs across the top or down the side.
    Rail { side: bool },
    /// A level meter: its bands in colour, or one tone.
    Levels { colour: bool },
    /// A language's flag: three horizontal bands of colour, top to bottom.
    ///
    /// The one sample that draws neither the frame's tokens nor a skin's: a flag is a language's
    /// own identity, and its colours are the data `i18n::flag` carries. The renderer cannot
    /// draw colour emoji, so the bands are what a flag is here.
    Flag { bands: [[f32; 4]; 3] },
}

/// The theme tokens a node paints with, by name. Names, never numbers: a number here would be the
/// first step back to magic arithmetic, and the palette audit has nothing to audit.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Style {
    /// The class the markup named (`title`, `micro`, `mono`, …) — one table in `theme.rs` says what
    /// it means.
    pub class: Option<&'static str>,
    /// Ink token name (`text`, `text_dim`, `accent`, …).
    pub ink: Option<&'static str>,
    /// Surface token name for a node that paints a plate.
    pub surface: Option<&'static str>,
    /// Whether this node's subtree is clipped to its own box. A list that can scroll is the reason
    /// this exists: the alternative is arithmetic in the loader, and arithmetic is what let a row
    /// paint past its pane in the first place.
    pub clip: bool,
    /// Whether this run is a **key**: a small rounded plate is painted under its glyphs, sized to
    /// the text rather than to the column it sits in. A bare `⌃d` among sentences reads as
    /// punctuation; a cap reads as a key, and the cap lives in the renderer because only it has the
    /// measured advance.
    pub key: bool,
    /// Whether this run is a **hint line**: keys and words separated by ` · `, and every key gets
    /// the cap [`Style::key`] gets. The line stays one string to bind and one run to paint; the
    /// renderer walks the segments for the caps and the text lands where it measured them.
    pub keys: bool,
    /// A surface *recipe* rather than a colour: `panel` is the overlay panel — a 1 px border ring,
    /// the panel face inside it, and a 1 px highlight along the top edge. Both overlays share it, so
    /// it lives in one place instead of in every document that draws a dialog.
    pub frame: Option<&'static str>,
    /// Multiplier on the *second* colour's alpha, for a gradient whose foot is a whisper of the hue
    /// rather than the hue itself.
    pub alpha2: Option<f32>,
    /// A drop shadow under the node's plate: the value is the shadow's `y` offset, which is what
    /// the overlays' panels want (a dialog that floats, not a card that sits). The blur and the
    /// weight are the frame's, not the document's, because a second shadow recipe is a second look.
    pub shadow: Option<f32>,
    /// The shadow's blur, in logical pixels: a floating dialog spreads wide, a suggestion list sits
    /// close to the thing it belongs to. The weight is the frame's in both cases.
    pub shadow_blur: Option<f32>,
    /// How far the shadow's box grows beyond the plate, above and below: a popup's shadow hangs a
    /// little lower than it rises, and the two are separate numbers because a blur is not symmetric.
    pub shadow_spread: Option<(f32, f32)>,
    /// Multiplier on the surface's alpha. Not a distance and not a colour: a scrim is "the ground,
    /// but heavier", and the weight is the one number that belongs to the drawing.
    pub alpha: Option<f32>,
    /// The second colour of a vertical gradient, when the plate is not flat. A chip's wash and the
    /// logo's ribbons are the two places the design allows one; everywhere else a surface is one tone.
    pub surface2: Option<&'static str>,
    /// A **computed** fill, when the colour is a number rather than a theme token.
    ///
    /// Exactly one consumer: the plate's analyser, whose bars are a gradient along the row
    /// (`base` → `end` by bar index) that the shell's preset defines as data, not as a token. Everything
    /// else in this file names a token, and that is the rule; this field exists because copying the
    /// shell's neon gradient exactly means holding 43 distinct colours, and a token table with 43 entries
    /// would be a table nobody could read.
    pub rgb: Option<[f32; 4]>,
    /// A **sample** of what the node's setting does, painted inside its box: the settings screen's
    /// buttons carry one so a variant is a picture before it is a choice (see [`Preview`]).
    pub preview: Option<Preview>,
    /// A corner radius in logical pixels, for a shape whose roundness is computed rather than styled: a
    /// bar's is half its own *width* (`radius: width / 2` in the shell), which no class can express
    /// because every class rounds by height.
    pub radius: Option<f32>,
    /// Procedural shaders painted over this node's plate, in markup order — the document's
    /// `shader="plasma"`, or a stack (`shader="tunnel+plasma"`), which is one full-plate pass per
    /// name, each blending over the last. Fixed-size and `Copy` like the grid template: a style is
    /// copied all over the tree, and the ceiling is the design's, not an allocation's.
    pub shaders: crate::shader::Stack,
}

/// The transient facts a render and a hit test consult, so neither derives them again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct State {
    /// Not painted and not hit-testable, but still in the tree (and still in the dump, with its rect)
    /// — a state a check can assert instead of "the element is absent".
    pub hidden: bool,
    pub playing: bool,
    pub selected: bool,
    pub hovered: bool,
    /// Whether the keyboard can focus this node.
    pub focusable: bool,
    /// Whether this run is a **link**: the words a press acts on.
    ///
    /// Unlike [`State::hovered`] this is the document's own claim about the text, not the pointer's
    /// answer, so a run can be a door without being the door under the hand: the renderer lights a
    /// linked run when [`State::hovered`] or [`State::lit`] is set on it, and lights nothing for a
    /// run that is neither.
    pub link: bool,
    /// The linked run is lit by its **host** rather than by the pointer: the same marks
    /// [`State::hovered`] paints, decided by whoever built the tree.
    ///
    /// A document's word takes its marks from the hit test — the pointer is over the label, so
    /// `hovered` is set on it. A **plugin** paints its words through `canvas::Op::Text`, and the
    /// host is the one that knows which of them the hand is on (the bar's own link boxes), so it
    /// sets `lit` and the marks are painted from the geometry the renderer measured — the cap band
    /// and the baseline — instead of a second copy of that arithmetic inside the plugin. `lit` is
    /// the marks and not "the pointer is here": the node's plate stays off, because a plugin's
    /// word has no row under it to wash.
    pub lit: bool,
}

/// A grid: the container's column template.
///
/// The key table is why this exists. Its two columns were arithmetic in the binding — `key_w`, `act_w`, `gutter` and
/// three margins between them — repeated for every cell, so the alignment was a claim rather than a fact. A template
/// says "these columns, this air" once and the engine keeps the claim.
///
/// Eight tracks as a fixed array: `LayoutSpec` is `Copy` and copied all over the tree, so a `Vec` here would make every
/// node an allocation. A table wider than eight columns is not a table this app has.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GridSpec {
    /// Column widths in order; `None` is "one fraction of what is left".
    pub columns: [Option<f32>; 8],
    /// How many of `columns` are in use.
    pub len: u8,
    /// Air between columns.
    pub column_gap: f32,
}

impl Default for GridSpec {
    fn default() -> Self {
        GridSpec {
            columns: [None; 8],
            len: 0,
            column_gap: 0.0,
        }
    }
}

impl GridSpec {
    pub fn tracks(&self) -> &[Option<f32>] {
        &self.columns[..self.len as usize]
    }
}

/// How a node wants to be measured. Layout reads this; nothing else does.
///
/// Distances are plain logical units and come from `theme::GEOM` at the call site — the *markup*
/// names tokens, the engine works in numbers, and this type is the boundary between the two.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct LayoutSpec {
    /// `Some` when this node is a grid container rather than a flex one.
    pub grid: Option<GridSpec>,
    /// Where this node sits in its parent's grid: the 1-based column, and how many columns it spans.
    pub col: Option<(u16, u16)>,
    /// The 1-based row, when a child has to be placed explicitly. `None` lets the engine place it in order.
    pub row_index: Option<u16>,
    /// A fixed width, or `None` to let the parent decide.
    pub width: Option<f32>,
    /// An upper bound on the width, or `None` for no cap. The measure pass writes a label's own
    /// glyph width into `width`, and a measured label wider than the row it sits in would keep
    /// that width (`flex_shrink` is 0 for an authored size) and paint past the pane. A cap is the
    /// one thing a word can be told that its own glyphs cannot say.
    pub max_width: Option<f32>,
    /// A fixed height, or `None` to let the parent decide.
    pub height: Option<f32>,
    /// How much of the free space this node takes along the parent's main axis.
    pub grow: f32,
    /// Children stacked along this axis.
    pub direction: Direction,
    /// Space inside the node, all four sides.
    pub pad: Option<f32>,
    /// Space between children along the main axis.
    pub gap: Option<f32>,
    /// Whether this node is taken out of the flow: it is placed by its `top`/`left` offsets against
    /// the parent's box, and contributes nothing to the parent's size. A pane whose parts sit at fixed
    /// offsets — a header block with an overlapping breadcrumb, a panel over a scrim — cannot say that
    /// in a flow, and faking it with negative margins is how a layout becomes folklore.
    pub absolute: bool,
    /// How the children sit along the main axis when they do not fill it: `end` pushes them to the far
    /// edge (a row of chips on the right), `start` is the default.
    pub justify: Option<Align>,
    /// Space above this node — a top margin, which is how a pane places a label at a fixed height.
    pub top: Option<f32>,
    /// Space *before* this node along its parent's main axis — a left margin, which is what an indent
    /// is. A number, not a token: an indent comes from the data (a tree depth), and pretending
    /// otherwise would put a token per level into `GEOM`.
    pub before: Option<f32>,
    /// Space after this node along its parent's main axis — the "air" a column keeps from its
    /// neighbour, and the one number a row's title must not forget.
    pub after: Option<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Direction {
    #[default]
    Row,
    Column,
}

impl LayoutSpec {
    /// A row of fixed height that grows to its parent's width.
    pub fn row(height: f32) -> LayoutSpec {
        LayoutSpec {
            height: Some(height),
            direction: Direction::Row,
            ..LayoutSpec::default()
        }
    }

    /// A column that grows to fill.
    pub fn column() -> LayoutSpec {
        LayoutSpec {
            direction: Direction::Column,
            grow: 1.0,
            ..LayoutSpec::default()
        }
    }

    pub fn height(mut self, height: f32) -> LayoutSpec {
        self.height = Some(height);
        self
    }

    pub fn width(mut self, width: f32) -> LayoutSpec {
        self.width = Some(width);
        self
    }

    pub fn grow(mut self, grow: f32) -> LayoutSpec {
        self.grow = grow;
        self
    }

    pub fn gap(mut self, gap: f32) -> LayoutSpec {
        self.gap = Some(gap);
        self
    }

    pub fn pad(mut self, pad: f32) -> LayoutSpec {
        self.pad = Some(pad);
        self
    }

    pub fn before(mut self, before: f32) -> LayoutSpec {
        self.before = Some(before);
        self
    }

    pub fn after(mut self, after: f32) -> LayoutSpec {
        self.after = Some(after);
        self
    }
}

/// A rectangle in logical units. Layout fills it; nothing else writes it.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    /// Whether `other` lies inside this rect within a tolerance, in logical units.
    pub fn contains_rect(&self, other: Rect, slack: f32) -> bool {
        other.x >= self.x - slack
            && other.y >= self.y - slack
            && other.right() <= self.right() + slack
            && other.bottom() <= self.bottom() + slack
    }

    /// Whether a point is inside, edges included.
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x <= self.right() && y >= self.y && y <= self.bottom()
    }

    /// Whether the rect has any area at all. A zero-area node is laid out but invisible, which is a
    /// legal state (an empty pane) and never an error.
    pub fn is_empty(&self) -> bool {
        self.w <= 0.0 || self.h <= 0.0
    }
}

/// One element.
#[derive(Clone, Debug)]
pub struct Node {
    pub path: NodePath,
    pub kind: Kind,
    pub props: Props,
    pub style: Style,
    pub state: State,
    /// How the node is measured. Defaults to a row with no fixed size and no grow.
    pub layout: LayoutSpec,
    /// Filled by layout, zero until then.
    pub rect: Rect,
    /// The same box before snapping — what glyphs and pictures are placed from. See the field's own
    /// note in `layout`, which fills both.
    pub rect_exact: Rect,
    pub children: Vec<Node>,
}

impl Node {
    pub fn new(path: NodePath, kind: Kind) -> Node {
        Node {
            path,
            kind,
            props: Props::default(),
            style: Style::default(),
            state: State::default(),
            layout: LayoutSpec::default(),
            rect: Rect::default(),
            rect_exact: Rect::default(),
            children: Vec::new(),
        }
    }

    // Builders take `&mut self` and hand the node back, so a nested chain reads top to bottom:
    // `row.child("title", Kind::Label).with_text(t).with_ink("text")`.
    pub fn with_text(&mut self, text: impl Into<String>) -> &mut Node {
        self.props.text = text.into();
        self
    }

    pub fn with_ink(&mut self, ink: &'static str) -> &mut Node {
        self.style.ink = Some(ink);
        self
    }

    /// Append a child, taking its path from this node.
    pub fn push(&mut self, child: Node) -> &mut Node {
        self.children.push(child);
        self
    }

    /// A child at `name`, created with this node's path as its parent.
    pub fn child(&mut self, name: &str, kind: Kind) -> &mut Node {
        let path = self.path.child(name);
        self.children.push(Node::new(path, kind));
        self.children.last_mut().expect("just pushed")
    }

    /// The `index`-th repeated child at `name` (`row[3]`).
    pub fn indexed(&mut self, name: &str, index: usize, kind: Kind) -> &mut Node {
        let path = self.path.indexed(name, index);
        self.children.push(Node::new(path, kind));
        self.children.last_mut().expect("just pushed")
    }
}

/// Why a tree could not be built. Returned, never panicked: markup a user wrote must fail with a
/// line, not a backtrace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BuildError {
    /// Two nodes claim the same path. The second one is the offender.
    DuplicatePath(String),
    /// A child claims a path that is not under its parent's.
    ForeignChild { parent: String, child: String },
    /// A kind that may not carry children (a label with children would paint text over a node).
    BarrenChild {
        parent: String,
        child_kind: &'static str,
    },
}

impl fmt::Display for BuildError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BuildError::DuplicatePath(path) => {
                write!(f, "two nodes claim the path `{path}`")
            }
            BuildError::ForeignChild { parent, child } => {
                write!(f, "`{child}` is not a child of `{parent}`")
            }
            BuildError::BarrenChild { parent, child_kind } => {
                write!(f, "a `{child_kind}` cannot have children (in `{parent}`)")
            }
        }
    }
}

impl std::error::Error for BuildError {}

/// The frame, as a tree.
#[derive(Clone, Debug)]
pub struct Tree {
    pub root: Node,
}

impl Tree {
    pub fn new(root: Node) -> Tree {
        Tree { root }
    }

    /// A tree with a single root node of `Kind::Pane` at the root path.
    pub fn bare() -> Tree {
        Tree::new(Node::new(NodePath::root(), Kind::Pane))
    }

    /// Every node, depth first, in paint order (a parent before its children).
    pub fn walk(&self) -> Vec<&Node> {
        let mut out = Vec::new();
        fn visit<'a>(node: &'a Node, out: &mut Vec<&'a Node>) {
            out.push(node);
            for child in &node.children {
                visit(child, out);
            }
        }
        visit(&self.root, &mut out);
        out
    }

    /// Apply `f` to every node, depth first, in paint order. Layout writes rects through this.
    ///
    /// A callback rather than a `Vec<&mut Node>`: collecting mutable references to a tree is the
    /// one thing Rust will not let you do safely, and a version that pretends to would need
    /// `unsafe`. The callback is enough for every caller in this crate (layout, hit test, style
    /// resolution) and keeps the borrow rules where they belong.
    pub fn for_each_mut(&mut self, f: &mut impl FnMut(&mut Node)) {
        fn visit(node: &mut Node, f: &mut impl FnMut(&mut Node)) {
            f(node);
            for child in node.children.iter_mut() {
                visit(child, f);
            }
        }
        visit(&mut self.root, f);
    }

    /// Mirror every box inside `area` around the area's vertical centre line.
    ///
    /// Right-to-left document geometry is the same document read from the other edge: the boxes
    /// keep their widths and their vertical places and swap the side they start from. The caller
    /// runs this after layout and before paint/record, so the painted boxes, the hit table and the
    /// dump all see the mirrored tree. A second call returns the original geometry.
    pub fn mirror_in(&mut self, area: Rect) {
        let right = area.x + area.w;
        self.for_each_mut(&mut |node| {
            node.rect.x = right - (node.rect.x - area.x) - node.rect.w;
        });
    }

    pub fn len(&self) -> usize {
        self.walk().len()
    }

    pub fn is_empty(&self) -> bool {
        self.root.children.is_empty()
            && self.root.kind == Kind::Pane
            && self.root.path.is_root()
            && self.root.props.text.is_empty()
    }

    /// The node at `path`, if it exists. A direct depth-first walk avoids allocating the whole
    /// node list just to look one node up.
    pub fn find(&self, path: &str) -> Option<&Node> {
        fn visit<'a>(node: &'a Node, path: &str) -> Option<&'a Node> {
            if node.path.as_str() == path {
                return Some(node);
            }
            for child in &node.children {
                if let Some(found) = visit(child, path) {
                    return Some(found);
                }
            }
            None
        }
        visit(&self.root, path)
    }

    pub fn find_mut(&mut self, path: &str) -> Option<&mut Node> {
        fn visit<'a>(node: &'a mut Node, path: &str) -> Option<&'a mut Node> {
            if node.path.as_str() == path {
                return Some(node);
            }
            for child in node.children.iter_mut() {
                if let Some(found) = visit(child, path) {
                    return Some(found);
                }
            }
            None
        }
        visit(&mut self.root, path)
    }

    /// Check the invariants a tree must hold before anything else may use it:
    /// unique paths, children under their parent, and no children under a label.
    pub fn validate(&self) -> Result<(), BuildError> {
        use std::collections::HashSet;
        let mut seen: HashSet<&str> = HashSet::new();
        let mut problem = None;
        fn visit<'a>(node: &'a Node, seen: &mut HashSet<&'a str>, problem: &mut Option<BuildError>) {
            if problem.is_some() {
                return;
            }
            if !seen.insert(node.path.as_str()) {
                *problem = Some(BuildError::DuplicatePath(node.path.as_str().to_string()));
                return;
            }
            if !node.children.is_empty() && node.kind == Kind::Label {
                *problem = Some(BuildError::BarrenChild {
                    parent: node.path.as_str().to_string(),
                    child_kind: node.kind.name(),
                });
                return;
            }
            for child in &node.children {
                let prefix = node.path.as_str();
                let child_path = child.path.as_str();
                if !prefix.is_empty() {
                    // The child has to continue the parent's path with the path syntax's own
                    // separator (`.` for a name, `[` for an index). A bare `starts_with` accepted
                    // a sibling named `rowboat` under `row`, which a document can produce.
                    let next = child_path.as_bytes().get(prefix.len()).copied();
                    if !child_path.starts_with(prefix) || !matches!(next, Some(b'.' | b'[')) {
                        *problem = Some(BuildError::ForeignChild {
                            parent: prefix.to_string(),
                            child: child_path.to_string(),
                        });
                        return;
                    }
                }
                visit(child, seen, problem);
            }
        }
        visit(&self.root, &mut seen, &mut problem);
        match problem {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    /// The tree as JSON Lines, one object per node, **sorted by path**, with `prefix` put in
    /// front of every path.
    ///
    /// Sorted, not in paint order: this dump is compared between runs, and paint order changes for
    /// legitimate reasons (layering) that must not read as geometry drift. Each line carries the
    /// path, the kind, the rect, the style tokens, the text, whether the label fitted its box, and
    /// the `anchor` a mark declared for its ink (its own key — never a string in `bind`).
    ///
    /// A frame is several documents and they share node names — `title`, `rows`, `art` exist in more
    /// than one — so a dump of the whole frame needs the surface in the path or a checker cannot tell
    /// the queue's `rows` from the library's. That is what `prefix` is for; the dump of one pane
    /// passes `""`.
    pub fn dump_jsonl_prefixed(&self, prefix: &str) -> String {
        self.dump_jsonl_prefixed_with(prefix, &mut |_node| None)
    }

    /// The same dump, with the pointer's answer published on every node that has one.
    ///
    /// The frame draws an 18-unit heart and a 24-unit chip, and a finger grows the *hit* box around
    /// that ink to the touch floor. The growth used to live only in a resolver, so a tree dump could
    /// show an 18-unit mark while the pointer answered a 44-unit box — a claim only a unit test
    /// could check. `hit` is the box actually used, in the same units as `x/y/w/h`, and `None` is
    /// "this node is drawn but not aimed at" (a container, a label, a separator).
    ///
    /// The rule belongs to the host's input handling: the tree knows the ink and the caller supplies
    /// the pointer box, so a markup-only build can still dump a tree without inventing a touch
    /// vocabulary it does not have.
    pub fn dump_jsonl_prefixed_with(
        &self,
        prefix: &str,
        hit: &mut dyn FnMut(&Node) -> Option<Rect>,
    ) -> String {
        let mut nodes: Vec<&Node> = self.walk();
        nodes.sort_by(|a, b| a.path.cmp(&b.path));
        let mut out = String::new();
        for node in nodes {
            let mut j = json::Obj::new();
            let path = if prefix.is_empty() {
                node.path.as_str().to_string()
            } else {
                format!("{prefix}.{}", node.path.as_str())
            };
            j.str("path", &path)
                .str("kind", node.kind.name())
                .num("x", format!("{:.2}", node.rect.x))
                .num("y", format!("{:.2}", node.rect.y))
                .num("w", format!("{:.2}", node.rect.w))
                .num("h", format!("{:.2}", node.rect.h));
            // The pointer's box, when the node is aimed at and it is not simply the drawn rect: a
            // heart's 44-unit slab, a chip's grown box, a rail lane. Rules that only round the box
            // (a settings row is already the touch floor) still carry it, because "the row you can
            // press" is the thing a scene wants to read and `h=44` alone does not say that.
            if let Some(box_) = hit(node) {
                j.raw(
                    "hit",
                    &format!("[{:.2},{:.2},{:.2},{:.2}]", box_.x, box_.y, box_.w, box_.h),
                );
            }
            if node.layout.absolute {
                // A node placed by its own `left`/`top` is not a child of a flow, and the audit's
                // flow rules (flush or centred) are questions it was never asked: a wall's cell sits
                // at the grid's origin because the grid says so.
                j.bool("absolute", true);
            }
            if let Some(class) = node.style.class {
                j.str("class", class);
            }
            if let Some(ink) = node.style.ink {
                j.str("ink", ink);
            }
            // A vote mark's state, by the word the shader and the plugin share: the painted dump
            // has to answer "which heart is this" without a screenshot.
            if let Some(heart) = node.props.heart {
                j.str("heart", heart.name());
            }
            // A family mark's shape, by the word the shader and the plugin share.
            if let Some(mark) = node.props.family_mark {
                j.str("mark", mark.name());
            }
            if let Some(surface) = node.style.surface {
                j.str("surface", surface);
            }
            if !node.props.text.is_empty() {
                j.str("text", &node.props.text);
            }
            // The second ink, by its token name: a dump that printed "the dash is #367cb0" would
            // answer a question the palette answers, and the audit's vocabulary is names.
            if let Some(sep) = node.props.sep_ink {
                j.str("sep", sep);
            }
            // The pad is the run's shape, not its ink, so the dump says it with a word: a scene
            // can tell a padded number from a plain one without reading the pixels, and a test can
            // assert that a gutter asked for it at all.
            if node.props.pad_zeros {
                j.bool("pad", true);
            }
            if let Some(bind) = node.props.bind.as_deref() {
                j.str("bind", bind);
            }
            // The block a slot belongs to, by name: a scene can say "this band is the analyser"
            // without knowing where the column happened to place it.
            if let Some(slot) = node.props.slot.as_deref() {
                j.str("slot", slot);
            }
            // The window, as the document declares it: which collection a list shows and which one a
            // bar indicates. Names, because that is what the markup says — a dump that printed the
            // thumb's pixels would answer a question the layout already answers.
            if let Some(scroll) = node.props.scroll.as_deref() {
                j.str("scroll", scroll);
            }
            if let Some(bar) = node.props.bar.as_ref() {
                j.str("bar", &bar.collection);
            }
            // A mark's vertical placement gets a key of its own: it is a property of the node, and
            // the dump lets an optical audit read which marks asked for the cap band.
            if let Some(anchor) = node.props.anchor {
                j.str("anchor", anchor.name());
            }
            if let Some(face) = node.props.face {
                j.str("face", face);
            }
            // The one register a document may lift above the frame's own weight. Written only when
            // it is set, so a tree of frame-weight runs dumps exactly the bytes it always did.
            if node.props.bold {
                j.bool("bold", true);
            }
            if node.props.fit != Fit::None {
                j.str("fit", node.props.fit.name());
            }
            if node.props.align != Align::Start {
                j.str("align", node.props.align.name());
            }
            if let Some(caret) = node.props.caret {
                j.num("caret", format!("{caret}"));
            }
            // The procedural passes this node paints, by the names a document wrote, and the
            // number a pass that draws data reads. The audit needs the first to know a label is a
            // readout rather than a word, and the second to know a zero there is the playing row's
            // deliberate blank.
            if !node.style.shaders.is_empty() {
                let names: Vec<&str> = node.style.shaders.iter().map(|shader| shader.name()).collect();
                j.str("shader", &names.join("+"));
            }
            if let Some(arg) = node.props.shader_arg {
                j.num("shader-arg", format!("{arg}"));
            }
            if let Some(image) = &node.props.waterfall {
                // The picture's identity, not its pixels: every level, the size and the ramp are
                // folded in, so a scene compares two runs by this number and a moved curve is a
                // different key.
                j.num("image", format!("{}", waterfall_digest(image)));
                j.num("iw", format!("{}", image.width));
                j.num("ih", format!("{}", image.height));
            }
            for (name, on) in [
                ("hidden", node.state.hidden),
                ("playing", node.state.playing),
                ("selected", node.state.selected),
                ("hovered", node.state.hovered),
                ("focusable", node.state.focusable),
                ("link", node.state.link),
                ("lit", node.state.lit),
            ] {
                if on {
                    j.bool(name, true);
                }
            }
            out.push_str(&j.finish());
            out.push('\n');
        }
        out
    }
}

/// Fold bytes into an FNV-1a digest. A function, not a closure: the borrow a closure keeps on the
/// accumulator outlives the last call on some compilers, and this digest has no such question.
fn fold_digest(hash: &mut u64, bytes: &[u8]) {
    for byte in bytes {
        *hash ^= *byte as u64;
        *hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
}

/// A stable, cheap digest of a waterfall: the scene dump's identity for a picture whose pixels are
/// too many to print. FNV-1a over the levels, the size and the ramp bits.
fn waterfall_digest(image: &crate::scene::Waterfall) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    fold_digest(&mut hash, &image.width.to_le_bytes());
    fold_digest(&mut hash, &image.height.to_le_bytes());
    fold_digest(&mut hash, image.levels.as_slice());
    fold_digest(&mut hash, &[u8::from(image.transparent)]);
    fold_digest(&mut hash, &image.stamp.to_le_bytes());
    for stop in &image.ramp {
        for channel in stop {
            fold_digest(&mut hash, &channel.to_bits().to_le_bytes());
        }
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pane_at(path: &str) -> Node {
        Node::new(NodePath::new(path), Kind::Pane)
    }

    fn label_at(path: &str) -> Node {
        Node::new(NodePath::new(path), Kind::Label)
    }

    #[test]
    fn a_path_names_its_segments() {
        assert!(NodePath::root().is_root());
        assert_eq!(NodePath::root().leaf(), "");
        assert_eq!(NodePath::root().to_string(), "<root>");
        let path = NodePath::root().child("queue").indexed("row", 3);
        assert_eq!(path.as_str(), "queue.row[3]");
        assert_eq!(path.leaf(), "row[3]");
        assert!(!path.is_root());
        assert_eq!(path.child("title").as_str(), "queue.row[3].title");
    }

    #[test]
    fn a_rect_knows_its_edges_and_its_content() {
        let rect = Rect::new(10.0, 20.0, 100.0, 50.0);
        assert_eq!((rect.right(), rect.bottom()), (110.0, 70.0));
        assert!(rect.contains(10.0, 20.0), "the top-left edge is inside");
        assert!(rect.contains(110.0, 70.0), "the bottom-right edge is inside");
        assert!(!rect.contains(9.9, 20.0));
        assert!(rect.contains_rect(Rect::new(20.0, 30.0, 10.0, 10.0), 0.0));
        assert!(!rect.contains_rect(Rect::new(20.0, 30.0, 200.0, 10.0), 0.0));
        // The slack is a tolerance in logical units.
        assert!(rect.contains_rect(Rect::new(20.0, 30.0, 91.0, 10.0), 1.0));
        assert!(!rect.is_empty());
        assert!(Rect::new(0.0, 0.0, 0.0, 10.0).is_empty());
        assert!(Rect::new(0.0, 0.0, 10.0, 0.0).is_empty());
    }

    #[test]
    fn the_anchor_words_parse_and_name_themselves() {
        for (word, anchor) in [("cap", Anchor::Cap), ("box", Anchor::Box), ("none", Anchor::None)] {
            assert_eq!(Anchor::parse(word), Some(anchor));
            assert_eq!(anchor.name(), word);
        }
        assert_eq!(Anchor::parse("middle"), None);
        assert_eq!(Anchor::parse(""), None);
    }

    #[test]
    fn a_tree_reports_its_own_invariants() {
        let mut root = pane_at("");
        let mut row = Node::new(NodePath::root().child("row"), Kind::Row);
        row.push(label_at("row.title"));
        root.push(row);
        let tree = Tree::new(root);
        assert_eq!(tree.validate(), Ok(()));
        assert_eq!(tree.len(), 3);
        assert!(!tree.is_empty());
        assert_eq!(tree.find("row.title").map(|node| node.path.leaf()), Some("title"));
        assert!(tree.find("row.missing").is_none());
        // The walk is depth first, parent before child.
        let paths: Vec<&str> = tree.walk().iter().map(|node| node.path.as_str()).collect();
        assert_eq!(paths, vec!["", "row", "row.title"]);
        assert!(Tree::bare().is_empty());
    }

    #[test]
    fn a_duplicate_a_bare_child_and_a_foreign_child_are_refused() {
        // Duplicate paths.
        let mut root = pane_at("");
        root.push(label_at("a"));
        root.push(label_at("a"));
        assert_eq!(
            Tree::new(root).validate(),
            Err(BuildError::DuplicatePath("a".to_string()))
        );
        // A label may not carry children.
        let mut root = pane_at("");
        let mut label = label_at("a");
        label.push(pane_at("a.b"));
        root.push(label);
        assert!(
            matches!(Tree::new(root).validate(), Err(BuildError::BarrenChild { .. })),
            "a label cannot be a container"
        );
        // `rowboat` merely starts with `row`: the path separator has to follow.
        let mut root = pane_at("");
        let mut row = Node::new(NodePath::new("row"), Kind::Row);
        row.push(label_at("rowboat"));
        root.push(row);
        assert_eq!(
            Tree::new(root).validate(),
            Err(BuildError::ForeignChild {
                parent: "row".to_string(),
                child: "rowboat".to_string()
            })
        );
        // The legitimate spellings still pass: a dotted child and an indexed one.
        let mut root = pane_at("");
        let mut row = Node::new(NodePath::new("row"), Kind::Row);
        row.push(label_at("row.title"));
        row.push(label_at("row[2]"));
        root.push(row);
        assert_eq!(Tree::new(root).validate(), Ok(()));
    }

    #[test]
    fn mirroring_swaps_the_boxes_and_twice_restores_them() {
        let area = Rect::new(100.0, 0.0, 400.0, 100.0);
        let mut root = pane_at("");
        root.rect = area;
        let mut label = label_at("label");
        label.rect = Rect::new(120.0, 10.0, 60.0, 20.0);
        root.push(label);
        let mut tree = Tree::new(root);
        tree.mirror_in(area);
        let label = tree.find("label").expect("the label");
        assert_eq!(label.rect, Rect::new(420.0, 10.0, 60.0, 20.0));
        tree.mirror_in(area);
        let label = tree.find("label").expect("the label");
        assert_eq!(label.rect, Rect::new(120.0, 10.0, 60.0, 20.0));
    }
}
