// SPDX-License-Identifier: MPL-2.0
//! Build a tree from markup.
//!
//! The markup says *which* elements exist and what they read; the model says what the values are at
//! this instant. This module is the join: it walks [`crate::xml::Element`]s, resolves the bindings through
//! [`Bind`], and produces a [`Tree`] with `class`/`ink`/`surface` names and `GEOM` distances already
//! attached — or a [`BuildError`] that names the node and the attribute.
//!
//! Three deliberate limits, each because the alternative is a template language:
//!
//! * **`bind` paths are lookups, not expressions.** A value is `row.title` or `settings.section`,
//!   optionally with a ternary (`playing ? text : text_dim`). Anything more belongs in the model.
//! * **`if` is a flag, not a condition tree.** `<label if="playing" …>` appears when the flag is true,
//!   and disappears (rather than being hidden) when it is not — a hidden node keeps a rect, an absent
//!   one never had one.
//! * **`each` repeats one element per item of a collection**, with `as` naming the scope: children
//!   inside it read `row.title` and get the value for that index. No nesting of `each` inside `each`
//!   beyond one level for now — when a pane needs it, it is added with a test that shows the shape.
//!
//! Distances in markup are **token names** (`gap="row_gap"`), resolved against [`crate::theme::GEOM`].
//! A bare number is refused: the "one pitch" lesson was that a number written in two places drifts.

use crate::theme::GEOM;
use crate::tree::{Anchor, Bar, BuildError, Fit, Kind, LayoutSpec, Node, NodePath, Tree};
use crate::xml::{Element, Pos};

/// What the markup may ask the model.
///
/// Small on purpose: every method is a question a pane actually asks, and each one is easy to fake in
/// a test. A `Bind` that cannot answer returns `None`, which the builder turns into a *build error*
/// when the attribute is required — never into a silent empty string.
pub trait Bind {
    /// A text value by path: `row.title`, `queue.header`.
    fn text(&self, path: &str) -> Option<String>;
    /// A flag by path: `playing`, `selected`.
    fn flag(&self, path: &str) -> Option<bool>;
    /// How many items a collection has, for `each`.
    fn count(&self, path: &str) -> usize;
    /// A text value inside a repeated scope: `each="rows" as="row"` makes `row.title` resolve at
    /// `index` of `rows`.
    fn scoped_text(&self, scope: &str, index: usize, path: &str) -> Option<String>;
    /// A flag inside a repeated scope.
    fn scoped_flag(&self, _scope: &str, _index: usize, _path: &str) -> Option<bool> {
        None
    }
    /// A **sample** by path: the mini picture a settings button shows of its variant.
    ///
    /// Typed, like [`Bind::quad`], because the colours are the *target* theme's and the shape is
    /// the variant's — neither is a string a document could author.
    fn preview(&self, _path: &str) -> Option<crate::tree::Preview> {
        None
    }
    /// A sample inside a repeated scope: the settings buttons are one flat collection, so the
    /// sample of each button is indexed like its word.
    fn scoped_preview(&self, _scope: &str, _index: usize, _path: &str) -> Option<crate::tree::Preview> {
        None
    }
    /// A **number** by path: a distance the model measured, a pane's own width, a camera's position.
    ///
    /// This is the one numeric channel. Every other number in this file used to be
    /// formatted into a `String` by the binding and parsed back here — harmless while every format is
    /// `{}`, and wrong the day one of them says `{:.2}`, because a thumb is a fraction and a fraction
    /// that has been through a format has lost its tail. A geometry attribute tries this first and
    /// falls back to the text path, so a binding that publishes only text keeps working.
    fn number(&self, _path: &str) -> Option<f32> {
        None
    }
    /// A **waterfall** by path: the picture a document paints (a spectrum, an EQ response).
    ///
    /// The payload is pixels, so it is the one channel that hands back an image instead of a value;
    /// the element names the path and the binding builds the picture, the way `text=` names a string.
    fn waterfall(&self, _path: &str) -> Option<crate::scene::Waterfall> {
        None
    }
    /// A **projected face** by path: the four corners, reciprocal depths and cover sub-rectangle a
    /// carousel's `<cover quad="…">` paints.
    ///
    /// Geometry is the one thing a document cannot author here — the corners come from a 3D
    /// projection whose camera is the binding's (the pane's width, the card's place in the fan) —
    /// so the channel is typed, like `waterfall`, rather than a string parsed back into numbers.
    fn quad(&self, _path: &str) -> Option<crate::scene::Projected> {
        None
    }
    /// A projected face inside a repeated scope: the same channel as [`Bind::quad`], for an element
    /// under `each="cells"`.
    fn scoped_quad(&self, _scope: &str, _index: usize, _path: &str) -> Option<crate::scene::Projected> {
        None
    }
    /// One list's window this frame, for `scroll="<collection>"` on a list and `bar="<collection>"`
    /// on the bar beside it. `None` means the model knows no such list, which the builder reports as
    /// a `BuildProblem` — a bar with no numbers is a bar that silently draws nothing.
    fn list_metrics(&self, _collection: &str) -> Option<ListMetrics> {
        None
    }

    /// Whether the scroll bar for `collection` is on screen this frame. A bar is a transient
    /// answer — shown while the list is being moved — so a list that has settled draws none.
    fn bar_visible(&self, _collection: &str) -> bool {
        true
    }

    /// A geometry token this binding's own layout publishes. The toolkit's `GEOM` answers its base
    /// tokens (air, row pitches, radii, the hairline, the touch floor) first; this is what a
    /// document may name beyond them (a top bar's height, a tab chip's offsets). `None` is "not
    /// mine", and a token neither side answers is a build error — never a zero.
    fn geom(&self, _name: &str) -> Option<f32> {
        None
    }
}

/// One list's window, as the *engine* needs it: the two numbers a bar is drawn from, and how far the
/// list's rows are pulled up.
///
/// The rest of what a list knows stays in the model: `each` and `count` already answer how many rows
/// to build, and the pitch is what the binding multiplies the fraction by before it gets here — rows
/// are the model's unit, logical units are the engine's, and the conversion happens once, where the
/// camera is read.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct ListMetrics {
    /// How much of the list is on screen, 0..1: the thumb's height as a fraction of its track.
    /// `share >= 1.0` means the content fits, and then a bar has nothing to say and is absent.
    pub share: f32,
    /// Where the visible part starts along the travel that is left, 0..1.
    pub pos: f32,
    /// How far the first row is pulled up, in logical units: positive moves the rows up, which is
    /// what a camera between two rows does (`ListWindow::dy`, in pixels).
    pub offset: f32,
}

/// A `Bind` over plain maps — the test double, and the shape a real one takes.
#[derive(Clone, Debug, Default)]
pub struct MapBind {
    pub texts: std::collections::HashMap<String, String>,
    pub flags: std::collections::HashMap<String, bool>,
    pub numbers: std::collections::HashMap<String, f32>,
    pub metrics: std::collections::HashMap<String, ListMetrics>,
    pub collections: std::collections::HashMap<String, Vec<std::collections::HashMap<String, String>>>,
}

impl MapBind {
    pub fn new() -> MapBind {
        MapBind::default()
    }

    pub fn with_text(mut self, path: &str, value: &str) -> MapBind {
        self.texts.insert(path.to_string(), value.to_string());
        self
    }

    pub fn with_flag(mut self, path: &str, value: bool) -> MapBind {
        self.flags.insert(path.to_string(), value);
        self
    }

    pub fn with_number(mut self, path: &str, value: f32) -> MapBind {
        self.numbers.insert(path.to_string(), value);
        self
    }

    /// A collection with a window: `bar="rows"` and `scroll="rows"` both read this entry.
    pub fn with_metrics(mut self, collection: &str, metrics: ListMetrics) -> MapBind {
        self.metrics.insert(collection.to_string(), metrics);
        self
    }

    pub fn with_collection(mut self, path: &str, rows: Vec<Vec<(&str, &str)>>) -> MapBind {
        let items = rows
            .into_iter()
            .map(|pairs| {
                pairs
                    .into_iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect()
            })
            .collect();
        self.collections.insert(path.to_string(), items);
        self
    }
}

impl Bind for MapBind {
    fn text(&self, path: &str) -> Option<String> {
        self.texts.get(path).cloned()
    }

    fn flag(&self, path: &str) -> Option<bool> {
        self.flags.get(path).copied()
    }

    fn count(&self, path: &str) -> usize {
        self.collections.get(path).map(|v| v.len()).unwrap_or(0)
    }

    fn scoped_text(&self, scope: &str, index: usize, path: &str) -> Option<String> {
        let collection = self.collections.get(scope)?;
        let item = collection.get(index)?;
        // A scoped path is written `row.title` while the item map holds `title`; the prefix is the
        // `as` name, which may differ from the collection's path (`each="rows" as="row"`).
        let key = match path.split_once('.') {
            Some((_, rest)) => rest,
            None => path,
        };
        item.get(key).cloned()
    }

    fn scoped_flag(&self, scope: &str, index: usize, path: &str) -> Option<bool> {
        let value = self.scoped_text(scope, index, path)?;
        Some(matches!(value.as_str(), "true" | "1" | "playing" | "selected"))
    }

    fn number(&self, path: &str) -> Option<f32> {
        self.numbers.get(path).copied()
    }

    fn list_metrics(&self, collection: &str) -> Option<ListMetrics> {
        self.metrics.get(collection).copied()
    }
}

/// A problem with the markup, with the node and the position that caused it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildProblem {
    pub message: String,
    pub pos: Pos,
}

impl std::fmt::Display for BuildProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.pos, self.message)
    }
}

impl std::error::Error for BuildProblem {}

/// A geometry token by name: the toolkit's own table first, then the binding's chrome table.
///
/// `None` means the markup named something neither publishes, which is a build error: a distance
/// is never a bare number and never an invented token.
fn geom_token(name: &str, bind: &dyn Bind) -> Option<f32> {
    Some(match name {
        "pad" => GEOM.pad,
        "gap" => GEOM.gap,
        "pane_gap" => GEOM.pane_gap,
        "row_h" => GEOM.row_h,
        "row_h_compact" => GEOM.row_h_compact,
        "row_h_dense" => GEOM.row_h_dense,
        "image_tile" => GEOM.image_tile,
        "image_tile_dense" => GEOM.image_tile_dense,
        "radius_sm" => GEOM.radius_sm,
        "radius_md" => GEOM.radius_md,
        "radius_lg" => GEOM.radius_lg,
        "radius_pill" => GEOM.radius_pill,
        "radius_art" => GEOM.radius_art,
        "line" => GEOM.line,
        "row_inset" => GEOM.row_inset,
        "row_gap" => GEOM.row_gap,
        "rail_w" => GEOM.rail_w,
        "gutter" => GEOM.gutter,
        "stack" => GEOM.stack,
        "inner" => GEOM.inner,
        "bar_w" => GEOM.bar_w,
        "bar_inset" => GEOM.bar_inset,
        "tap_min" => GEOM.tap_min,
        "hairline" => GEOM.line,
        "band" => GEOM.line * 3.0,
        _ => return bind.geom(name),
    })
}

/// The element vocabulary: the markup names the kind, and a name outside this table is a build
/// error. Public so a host application's checks can walk its shipped documents and ask this table
/// whether every element they name is one this crate knows.
pub fn kind_of(name: &str) -> Option<Kind> {
    Some(match name {
        "pane" => Kind::Pane,
        "header" => Kind::Header,
        "list" => Kind::List,
        "waterfall" => Kind::Waterfall,
        "icon" => Kind::Icon,
        "picture" => Kind::Picture,
        // The frame's one picture is `picture`; a keyed picture is `image` — any layer the frame
        // can name, which is what a wall of albums needs.
        "image" => Kind::Image,
        "row" | "label" | "slot" => match name {
            "row" => Kind::Row,
            "label" => Kind::Label,
            _ => Kind::Slot,
        },
        _ => return None,
    })
}

fn face_of(name: &str) -> Option<&'static str> {
    Some(match name {
        "ui-regular" => "ui-regular",
        "ui-medium" => "ui-medium",
        "ui-semibold" => "ui-semibold",
        "mono" => "mono",
        "mono-medium" => "mono-medium",
        "symbols" => "symbols",
        _ => return None,
    })
}

fn fit_of(name: &str) -> Option<Fit> {
    Some(match name {
        "none" => Fit::None,
        "end" => Fit::End,
        "middle" => Fit::Middle,
        "start" => Fit::Start,
        "marquee" => Fit::Marquee,
        _ => return None,
    })
}

/// Resolve a value that may be a literal, a path, or the ternary `flag ? a : b`.
fn resolve(value: &str, bind: &dyn Bind, scope: Option<(&str, &str, usize)>) -> Option<String> {
    let value = value.trim();
    if let Some((flag, branches)) = value.split_once('?') {
        let (yes, no) = branches.split_once(':')?;
        let on = flag.trim();
        let on = match scope {
            Some((collection, _, index)) => bind.scoped_flag(collection, index, on),
            None => bind.flag(on),
        }?;
        return resolve(if on { yes } else { no }, bind, scope);
    }
    match scope {
        Some((collection, _, index)) => match bind.scoped_text(collection, index, value) {
            Some(text) => Some(text),
            None => bind.text(value),
        },
        None => bind.text(value),
    }
}

/// Resolve a *token name*: a literal (`text`), a ternary over literals (`playing ? accent : text`),
/// or a model-provided name. Never a colour and never a number — the audit needs names.
fn resolve_token(
    value: &str,
    bind: &dyn Bind,
    scope: Option<(&str, &str, usize)>,
    attr: &str,
) -> Result<&'static str, BuildProblem> {
    let value = value.trim();
    let chosen = if let Some((condition, branches)) = value.split_once('?') {
        let (yes, no) = branches.split_once(':').ok_or_else(|| BuildProblem {
            message: format!("`{attr}=\"{value}\"`: a ternary needs `? yes : no`"),
            pos: Pos::default(),
        })?;
        match flag(condition.trim(), bind, scope) {
            Some(true) => yes.trim().to_string(),
            Some(false) => no.trim().to_string(),
            None => {
                return Err(BuildProblem {
                    message: format!("`{attr}=\"{value}\"`: `{}` is not a flag", condition.trim()),
                    pos: Pos::default(),
                })
            }
        }
    } else if is_token(&value, attr) {
        value.to_string()
    } else {
        resolve(value, bind, scope).ok_or_else(|| BuildProblem {
            message: format!("`{attr}=\"{value}\"` is neither a theme token nor a binding"),
            pos: Pos::default(),
        })?
    };
    let token = static_token(&chosen, attr).ok_or_else(|| BuildProblem {
        message: format!("`{attr}=\"{chosen}\"` is not a theme token"),
        pos: Pos::default(),
    })?;
    Ok(token)
}

/// The static token a name resolves to, when the theme knows it.
fn static_token(name: &str, attr: &str) -> Option<&'static str> {
    if attr == "surface" && name == "none" {
        return Some("none");
    }
    crate::theme::Theme::TOKENS
        .iter()
        .copied()
        .find(|token| *token == name)
        .or_else(|| {
            crate::theme::Theme::DERIVED
                .iter()
                .copied()
                .find(|token| *token == name)
        })
}

/// Whether a name is a colour the theme can answer: a settable token, or one of the hues it derives
/// from the palette (a tab's identity colour). `none` is a third answer, and only for a surface: a
/// node that is a plate only in some states — a tab under the pointer — says so, and the renderer
/// already reads `none` as "no plate".
fn is_token(name: &str, attr: &str) -> bool {
    static_token(name, attr).is_some()
}

/// Intern a class name for its process lifetime. The tree's style fields borrow `'static` names;
/// a markup class is a fixed token, so each distinct name is leaked once instead of once per node
/// per frame. (Color tokens and marks resolve to static literals and do not come through here.)
fn intern_class(text: &str) -> &'static str {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static NAMES: OnceLock<Mutex<HashMap<String, &'static str>>> = OnceLock::new();
    let names = NAMES.get_or_init(|| Mutex::new(HashMap::new()));
    let mut names = names.lock().unwrap_or_else(|poison| poison.into_inner());
    if let Some(existing) = names.get(text) {
        return *existing;
    }
    let leaked: &'static str = Box::leak(text.to_string().into_boxed_str());
    names.insert(text.to_string(), leaked);
    leaked
}

/// The static spelling of a mark name, if it is one the renderer knows.
fn known_mark(name: &str) -> Option<&'static str> {
    Some(match name {
        "folder" => "folder",
        "note" => "note",
        "folder-small" => "folder-small",
        "note-small" => "note-small",
        "speaker-on" => "speaker-on",
        "speaker-off" => "speaker-off",
        "caret" => "caret",
        "dot" => "dot",
        "rail" => "rail",
        "rail-playing" => "rail-playing",
        "rail-cursor" => "rail-cursor",
        "bars" => "bars",
        "aurora" => "aurora",
        "switch-on" => "switch-on",
        "switch-off" => "switch-off",
        "tab-list" => "tab-list",
        "tab-artists" => "tab-artists",
        "tab-albums" => "tab-albums",
        "tab-playlists" => "tab-playlists",
        "tab-search" => "tab-search",
        "tab-tag" => "tab-tag",
        "tab-settings" => "tab-settings",
        "transport-prev" => "transport-prev",
        "transport-play" => "transport-play",
        "transport-pause" => "transport-pause",
        "transport-next" => "transport-next",
        _ => return None,
    })
}

fn flag(value: &str, bind: &dyn Bind, scope: Option<(&str, &str, usize)>) -> Option<bool> {
    match scope {
        Some((collection, _, index)) => match bind.scoped_flag(collection, index, value) {
            Some(on) => Some(on),
            None => bind.flag(value),
        },
        None => bind.flag(value),
    }
}

/// A *number* the model publishes: `bind.number` first, then the text path it has always used.
///
/// Two channels in one function because the change is a move, not a rewrite: a path that answers
/// `number` never becomes a `String`, and a path that only answers `text` (a scoped one — `row.dy`,
/// `row.indent` — which needs a row index the trait does not carry for numbers) is parsed as before.
fn number_of(value: &str, bind: &dyn Bind, scope: Option<(&str, &str, usize)>) -> Option<f32> {
    if let Some(number) = bind.number(value.trim()) {
        return Some(number);
    }
    resolve(value, bind, scope).and_then(|v| v.parse::<f32>().ok())
}

/// Turn one element into one node, given the parent's path.
fn build_node(
    element: &Element,
    parent: &NodePath,
    index: Option<usize>,
    bind: &dyn Bind,
    scope: Option<(&str, &str, usize)>,
) -> Result<Node, BuildProblem> {
    build_at(element, parent, index, bind, scope, false)
}

#[allow(clippy::too_many_arguments)]
fn build_at(
    element: &Element,
    parent: &NodePath,
    index: Option<usize>,
    bind: &dyn Bind,
    scope: Option<(&str, &str, usize)>,
    is_root: bool,
) -> Result<Node, BuildProblem> {
    let kind = kind_of(&element.name).ok_or_else(|| BuildProblem {
        message: format!("`{}` is not an element this build knows", element.name),
        pos: element.pos,
    })?;

    // `if` is a flag: a false one makes the element absent, not hidden.
    if let Some(condition) = element.attr("if") {
        match flag(condition, bind, scope) {
            Some(true) => {}
            Some(false) => {
                // Signalled by the caller; handled there so an absent element never enters the tree.
                return Err(BuildProblem {
                    message: String::from("\u{0}absent"),
                    pos: element.pos,
                });
            }
            None => {
                return Err(BuildProblem {
                    message: format!("`if=\"{condition}\"` is not a flag the model knows"),
                    pos: element.attr_pos("if").unwrap_or(element.pos),
                })
            }
        }
    }

    let name = match element.attr("id") {
        Some(id) => id.to_string(),
        None => element.name.clone(),
    };
    // The document element *is* the frame: it takes the root path, so the paths of everything under
    // it read `rows.row[0].lines.title` and not `root.rows.row[0].lines.title`.
    let path = if is_root {
        NodePath::root()
    } else {
        match index {
            Some(index) => parent.indexed(&name, index),
            None => parent.child(&name),
        }
    };
    let mut node = Node::new(path.clone(), kind);

    // A waterfall's payload is pixels, not a value: the element names the binding path and the
    // binding hands the picture over.
    if matches!(kind, Kind::Waterfall) {
        let image_path = element.attr("image").ok_or_else(|| BuildProblem {
            message: "a `waterfall` needs `image=\"path\"`".to_string(),
            pos: element.pos,
        })?;
        let image = bind.waterfall(image_path.trim()).ok_or_else(|| BuildProblem {
            message: format!("`image=\"{image_path}\"` did not resolve to a picture"),
            pos: element.attr_pos("image").unwrap_or(element.pos),
        })?;
        node.props.waterfall = Some(image);
    }

    // Style: names only, and a name that is not a token is an error.
    if let Some(class) = element.attr("class") {
        node.style.class = Some(intern_class(class));
    }
    // `key="true"`: the run is a chord, and the renderer caps it. A flag and not a class, because
    // it is a fact about the text — the cap needs the measured advance — not about the surface.
    if element.attr("key") == Some("true") {
        node.style.key = true;
    }
    // `keys` is the same fact for a whole hint line: every key at the head of a `key — words`
    // segment wears the cap. `true` is the line whose every segment is a key; a flag path is the
    // one that also carries a sentence (`settings.hint` prints the skin's note on one row and the
    // keys on the next), so one label does not have to mean one thing on every row.
    if let Some(keys) = element.attr("keys") {
        match keys {
            "true" => node.style.keys = true,
            "false" => {}
            path => match flag(path, bind, scope) {
                Some(on) => node.style.keys = on,
                None => {
                    return Err(BuildProblem {
                        message: format!("`keys=\"{path}\"` is not a flag the model knows"),
                        pos: element.attr_pos("keys").unwrap_or(element.pos),
                    })
                }
            },
        }
    }
    // A setting's sample: `preview="choice.preview"` is a typed channel, because the picture has
    // colours a token cannot name (a skin's own palette) and a shape measured from the variant.
    if let Some(path) = element.attr("preview") {
        let found = scope
            .and_then(|(collection, _, index)| bind.scoped_preview(collection, index, path))
            .or_else(|| bind.preview(path));
        match found {
            Some(preview) => node.style.preview = Some(preview),
            None => {
                return Err(BuildProblem {
                    message: format!("`preview=\"{path}\"` is not a sample the model knows"),
                    pos: element.attr_pos("preview").unwrap_or(element.pos),
                })
            }
        }
    }
    if let Some(stack) = element.attr("shader") {
        // A name, or names joined by `+` for a stack. An unknown name is an error and not a
        // silently blank plate: a shader is the node's whole picture, and a typo that painted
        // nothing would look like a skin that lost its wallpaper.
        for name in stack.split('+') {
            let shader = crate::shader::parse(name).map_err(|message| BuildProblem {
                message,
                pos: element.attr_pos("shader").unwrap_or(element.pos),
            })?;
            if !node.style.shaders.push(shader) {
                return Err(BuildProblem {
                    message: format!(
                        "`shader=\"{stack}\"` is more than {} passes",
                        crate::shader::Stack::CAP
                    ),
                    pos: element.attr_pos("shader").unwrap_or(element.pos),
                });
            }
        }
    }
    if let Some(arg) = element.attr("shader-arg") {
        // A number the shader draws: `row.index` for the readout. A GEOM token, a number the model
        // answers, or a literal — the same three the other geometric attributes take.
        let value = number_of(arg, bind, scope).ok_or_else(|| BuildProblem {
            message: format!("`shader-arg=\"{arg}\"` did not resolve to a number"),
            pos: element.attr_pos("shader-arg").unwrap_or(element.pos),
        })?;
        node.props.shader_arg = Some(value);
    }
    if let Some(raw) = element.attr("image") {
        let key = resolve(raw, bind, scope).unwrap_or_else(|| raw.to_string());
        node.props.image = Some(crate::tree::Image { key, ready: false });
    }
    if let Some(flag) = element.attr("image-ready") {
        // A literal, or a flag the model answers: `image-ready="cell.has_cover"` is a fact about a
        // cell, and asking it as a *flag* is what lets a document hand the cell's own answer over.
        let ready = match flag {
            "true" => true,
            "false" => false,
            other => match scope {
                Some((collection, _, index)) => {
                    bind.scoped_flag(collection, index, other)
                        .ok_or_else(|| BuildProblem {
                            message: format!("`image-ready=\"{other}\"` is not a flag the model knows"),
                            pos: element.attr_pos("image-ready").unwrap_or(element.pos),
                        })?
                }
                None => bind.flag(other).ok_or_else(|| BuildProblem {
                    message: format!("`image-ready=\"{other}\"` is not a flag the model knows"),
                    pos: element.attr_pos("image-ready").unwrap_or(element.pos),
                })?,
            },
        };
        if let Some(image) = &mut node.props.image {
            image.ready = ready;
        }
    }
    if let Some(raw) = element.attr("want") {
        // The one asset key a node asks its owner for when it is visible: opaque here, decoded by
        // the app. An empty answer is a node with nothing to ask.
        let value = resolve(raw, bind, scope).unwrap_or_else(|| raw.to_string());
        if !value.is_empty() {
            node.props.want = Some(value);
        }
    }
    // A projected face: only a keyed picture can be one, and the binding must answer it — a carousel
    // whose camera the model does not know would otherwise draw a flat tile where a case belongs.
    if let Some(path) = element.attr("quad") {
        if kind != Kind::Image {
            return Err(BuildProblem {
                message: format!(
                    "`quad=\"{path}\"` is an image's attribute; this is a {}",
                    kind.name()
                ),
                pos: element.attr_pos("quad").unwrap_or(element.pos),
            });
        }
        let face = match scope {
            Some((collection, _, index)) => bind.scoped_quad(collection, index, path),
            None => bind.quad(path),
        }
        .ok_or_else(|| BuildProblem {
            message: format!("`quad=\"{path}\"` is not a projection the model knows"),
            pos: element.attr_pos("quad").unwrap_or(element.pos),
        })?;
        node.props.quad = Some(face);
    }
    if let Some(round) = element.attr("round") {
        node.props.no_round = match round {
            "true" => false,
            "false" => true,
            other => {
                return Err(BuildProblem {
                    message: format!("`round=\"{other}\"` is not true/false"),
                    pos: element.attr_pos("round").unwrap_or(element.pos),
                })
            }
        };
    }
    if let Some(clip) = element.attr("clip") {
        node.style.clip = match clip {
            "true" => true,
            "false" => false,
            other => flag(other, bind, scope).ok_or_else(|| BuildProblem {
                message: format!("`clip=\"{other}\"` is not a flag"),
                pos: element.attr_pos("clip").unwrap_or(element.pos),
            })?,
        };
    }
    if let Some(frame) = element.attr("frame") {
        node.style.frame = Some(match frame {
            "panel" => "panel",
            // A button: one hairline ring in the node's own `surface` token and nothing inside it.
            // The panel recipe fills its box with the panel face; this one does not fill at all, so
            // a row of verbs reads as controls on the surface rather than as slabs competing with
            // the picture above them.
            "outline" => "outline",
            other => {
                return Err(BuildProblem {
                    message: format!("`frame=\"{other}\"` is not a frame recipe this build knows"),
                    pos: element.attr_pos("frame").unwrap_or(element.pos),
                })
            }
        });
    }
    for (attr, slot) in [("alpha", 0u8), ("alpha2", 1u8)] {
        if let Some(alpha) = element.attr(attr) {
            // A name on the opacity ladder first (`alpha="panel"`), then a value the model supplies
            // — the settings scrim fades with the overlay's `reveal`, which only the app knows —
            // then a plain number for a document outside the tree. The ladder is asked first so a
            // model path that happened to share a step's name could not shadow it.
            let resolved = crate::theme::alpha(alpha)
                .map(|step| step.to_string())
                .or_else(|| resolve(alpha, bind, scope))
                .unwrap_or_else(|| alpha.to_string());
            let parsed: f32 = resolved.parse().map_err(|_| BuildProblem {
                message: format!("`{attr}=\"{alpha}\"` is neither an opacity name nor a number"),
                pos: element.attr_pos(attr).unwrap_or(element.pos),
            })?;
            if slot == 0 {
                node.style.alpha = Some(parsed);
            } else {
                node.style.alpha2 = Some(parsed);
            }
        }
    }
    if let Some(offset) = element.attr("shadow") {
        // The plate's drop shadow, `y` offset only: a dialog floats, and the blur and the weight
        // belong to the frame rather than to every document that draws a panel.
        let offset = &resolve(offset, bind, scope).unwrap_or_else(|| offset.to_string());
        // `shadow="name"` reads one row of `theme::elevation`; numeric forms stay for a document
        // outside the tree, and the named step is the one the frame's own surfaces use.
        let mut parts = offset.split_whitespace();
        let first = parts.next().unwrap_or("0");
        if let Some(level) = crate::theme::elevation(first) {
            node.style.shadow = Some(level[0]);
            node.style.shadow_blur = Some(level[1]);
            node.style.shadow_spread = Some((level[2], level[3]));
        } else {
            node.style.shadow = Some(first.parse().map_err(|_| BuildProblem {
                message: format!("`shadow=\"{offset}\"` is not a number or an elevation name"),
                pos: element.attr_pos("shadow").unwrap_or(element.pos),
            })?);
            if let Some(blur) = parts.next() {
                node.style.shadow_blur = Some(blur.parse().map_err(|_| BuildProblem {
                    message: format!("`shadow=\"{offset}\"`: the blur is not a number"),
                    pos: element.attr_pos("shadow").unwrap_or(element.pos),
                })?);
            }
            let up = parts.next().and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0);
            let down = parts.next().and_then(|v| v.parse::<f32>().ok()).unwrap_or(up);
            node.style.shadow_spread = Some((up, down));
        }
    }
    if let Some(ink) = element.attr("ink") {
        node.style.ink = Some(resolve_token(ink, bind, scope, "ink").map_err(|mut p| {
            p.pos = element.attr_pos("ink").unwrap_or(element.pos);
            p
        })?);
    }
    // The **second ink** of a label that joins facts with marks: the `—`, `·` and `/` between its
    // words are painted in this token and the rest of the line in `ink`
    // (`ui::render::separator_runs`). It is the plugin captions' rule (`Op::Text::sep`) reaching
    // the documents, so a row can set `Title — Artist` with the dash in the accent without
    // slicing its own string. A label that names no `sep` paints one ink exactly as before.
    if let Some(sep) = element.attr("sep") {
        node.props.sep_ink = Some(resolve_token(sep, bind, scope, "sep").map_err(|mut p| {
            p.pos = element.attr_pos("sep").unwrap_or(element.pos);
            p
        })?);
    }
    if let Some(surface2) = element.attr("surface2") {
        node.style.surface2 = Some(resolve_token(surface2, bind, scope, "surface2").map_err(|mut p| {
            p.pos = element.attr_pos("surface2").unwrap_or(element.pos);
            p
        })?);
    }
    if let Some(surface) = element.attr("surface") {
        node.style.surface = Some(resolve_token(surface, bind, scope, "surface").map_err(|mut p| {
            p.pos = element.attr_pos("surface").unwrap_or(element.pos);
            p
        })?);
    }

    // Props. The resolved text is the interface's word unless the *document* says the bound value
    // is the reader's data (`data="true"` next to the binding), so the translation happens here —
    // once for every label in every pane — and a longer word is measured by the layout that follows
    // rather than by the document. The declaration sits on the binding's own line: a pane cannot be
    // the one place that forgets it, and a new binding is one attribute away from correct.
    if let Some(text) = element.attr("text") {
        let mut value = resolve(text, bind, scope).unwrap_or_else(|| text.to_string());
        if element.attr("data") != Some("true") {
            value = crate::i18n::translate(&value).into_owned();
        }
        node.props.text = value;
        node.props.bind = Some(text.to_string());
    } else if !element.text.is_empty() {
        node.props.text = crate::i18n::translate(&element.text).into_owned();
    }
    if let Some(fit) = element.attr("fit") {
        node.props.fit = fit_of(fit).ok_or_else(|| BuildProblem {
            message: format!("`fit=\"{fit}\"` is not none/end/middle/start"),
            pos: element.attr_pos("fit").unwrap_or(element.pos),
        })?;
    }
    if let Some(caret) = element.attr("caret") {
        if let Some(index) = resolve(caret, bind, scope).and_then(|text| text.trim().parse::<usize>().ok()) {
            node.props.caret = Some(index);
        }
    }
    // What a run's leading zeros are, in the one word the document needs: `zeros="pad"` says
    // those zeros are the column's width rather than the row's value, and the painter takes the
    // step down for them. A word and not a number, because the weight is the theme's
    // (`theme::PAD_WEIGHT`): a document that named it would be a second copy of the ink ladder.
    //
    // `zeros` and not `pad`, which this language already reads as a layout inset (`pad="pad"`).
    if let Some(zeros) = element.attr("zeros") {
        node.props.pad_zeros = match zeros {
            "pad" => true,
            other => {
                return Err(BuildProblem {
                    message: format!("`zeros=\"{other}\"` is not pad"),
                    pos: element.attr_pos("zeros").unwrap_or(element.pos),
                })
            }
        };
    }
    if let Some(align) = element.attr("align") {
        node.props.align = match align {
            "start" => crate::tree::Align::Start,
            "middle" | "center" => crate::tree::Align::Middle,
            "end" => crate::tree::Align::End,
            other => {
                return Err(BuildProblem {
                    message: format!("`align=\"{other}\"` is not start/middle/end"),
                    pos: element.attr_pos("align").unwrap_or(element.pos),
                })
            }
        };
    }
    // A language that reads right to left starts a line it did not place itself at the right edge:
    // the default `Start` becomes `End`, and nothing else in the layout moves. An `align=` in the
    // document is the document's own decision — `align="start"` included — so the mirror is only
    // for the default, and it records itself (`align_mirrored`) so the measure pass keeps sizing the
    // box to its glyphs: `End` here paints the line from the right edge, it does not ask for a
    // parent-wide block. `Fit` is not mirrored: a right-to-left run ends at the left, so the logical
    // tail an end fit already gives up is the correct end; where its ellipsis is then painted is
    // `ui::render::end_fit`'s business.
    if element.attr("align").is_none()
        && crate::i18n::rtl()
        && matches!(node.kind, Kind::Label | Kind::Header)
    {
        node.props.align = crate::tree::Align::End;
        node.props.align_mirrored = true;
    }
    if let Some(mark) = element.attr("mark") {
        // A literal name first — `mark="folder"` is the mark itself — and only a value that is not one
        // of them is looked up in the model (`mark="row.mark"`), the same order `ink` uses.
        let resolved = if known_mark(mark).is_some() {
            mark.to_string()
        } else {
            resolve(mark, bind, scope).unwrap_or_else(|| mark.to_string())
        };
        node.props.mark = Some(known_mark(&resolved).ok_or_else(|| BuildProblem {
            message: format!("`mark=\"{resolved}\"` is not one of the marks this build knows"),
            pos: element.attr_pos("mark").unwrap_or(element.pos),
        })?);
    }
    if let Some(size) = element.attr("size") {
        node.props.size = Some(match size {
            "display" => crate::theme::TYPE.display,
            "title" => crate::theme::TYPE.title,
            "heading" => crate::theme::TYPE.heading,
            "body" => crate::theme::TYPE.body,
            "label" => crate::theme::TYPE.label,
            "caption" => crate::theme::TYPE.caption,
            "micro" => crate::theme::TYPE.micro,
            // A scale name, or a size the model supplies: a monogram is as big as its cell, and
            // the cell is arithmetic the document does not do.
            other => match number_of(other, bind, scope) {
                Some(size) => size,
                None => {
                    return Err(BuildProblem {
                        message: format!("`size=\"{other}\"` is not a type scale name or a number"),
                        pos: element.attr_pos("size").unwrap_or(element.pos),
                    })
                }
            },
        });
    }
    for (attr, slot) in [("text_dx", 0u8), ("text_dy", 1u8)] {
        if let Some(value) = element.attr(attr) {
            // A number, or one the model supplies: an overlay's line offset follows from the text it
            // measured, so it arrives from the binding like the heights do.
            // A GEOM token (`row_inset`), a number, or one the model supplies — a nudge is sometimes
            // the theme's own distance and sometimes a measured offset, and both are legitimate.
            let resolved = geom_token(value, bind)
                .or_else(|| number_of(value, bind, scope).or_else(|| value.trim().parse::<f32>().ok()));
            let parsed = resolved.ok_or_else(|| BuildProblem {
                message: format!("`{attr}=\"{value}\"` is neither a GEOM token nor a number"),
                pos: element.attr_pos(attr).unwrap_or(element.pos),
            })?;
            if slot == 0 {
                node.props.text_dx = Some(parsed);
            } else {
                node.props.text_dy = Some(parsed);
            }
        }
    }
    // The marquee's clock: the seconds the keys have been quiet, which is the only number the
    // renderer cannot derive (it measures the travel; the caller owns the time).
    if let Some(value) = element.attr("slide") {
        let resolved = number_of(value, bind, scope).or_else(|| value.trim().parse::<f32>().ok());
        node.props.slide = Some(resolved.ok_or_else(|| BuildProblem {
            message: format!("`slide=\"{value}\"` is not a number"),
            pos: element.attr_pos("slide").unwrap_or(element.pos),
        })?);
    }
    if let Some(size) = element.attr("glyph_size") {
        node.props.glyph_size = Some(size.parse().map_err(|_| BuildProblem {
            message: format!("`glyph_size=\"{size}\"` is not a number"),
            pos: element.attr_pos("glyph_size").unwrap_or(element.pos),
        })?);
    }
    if let Some(dy) = element.attr("glyph_dy") {
        node.props.glyph_dy = Some(dy.parse().map_err(|_| BuildProblem {
            message: format!("`glyph_dy=\"{dy}\"` is not a number"),
            pos: element.attr_pos("glyph_dy").unwrap_or(element.pos),
        })?);
    }
    if let Some(anchor) = element.attr("anchor") {
        // Where a mark's ink sits vertically: `cap` on the cap band of the text beside it, `box` in
        // its own box (the default, so every mark that has not been retranslated keeps its
        // placement), `none` for no optical rule at all. An icon is the only node with an ink of its
        // own to place, and a label that said `anchor` would be asking for a different rule than the
        // one its box already applies.
        if node.kind != Kind::Icon {
            return Err(BuildProblem {
                message: format!(
                    "`anchor=\"{anchor}\"` is a mark's attribute; this is a {}",
                    node.kind.name()
                ),
                pos: element.attr_pos("anchor").unwrap_or(element.pos),
            });
        }
        let anchor = Anchor::parse(anchor).ok_or_else(|| BuildProblem {
            message: format!("`anchor=\"{anchor}\"` is not cap/box/none"),
            pos: element.attr_pos("anchor").unwrap_or(element.pos),
        })?;
        // Written where it belongs: a field beside `glyph_dy` that the renderer reads
        // (`render::Anchor::of`), so the dump prints `"anchor":"cap"` and nothing has to know that
        // a string in `bind` ever stood in for it.
        node.props.anchor = Some(anchor);
    }
    if let Some(icon) = element.attr("icon") {
        // A binding first: `icon="row.icon"` names a glyph the model picks (a folder or a note), and
        // only a value the model does not know is read as the literal glyph itself.
        let icon = resolve(icon, bind, scope).unwrap_or_else(|| icon.to_string());
        let mut chars = icon.chars();
        let glyph = chars.next().ok_or_else(|| BuildProblem {
            message: "`icon=\"\"` needs one glyph".to_string(),
            pos: element.attr_pos("icon").unwrap_or(element.pos),
        })?;
        if chars.next().is_some() {
            return Err(BuildProblem {
                message: format!("`icon=\"{icon}\"` is more than one glyph"),
                pos: element.attr_pos("icon").unwrap_or(element.pos),
            });
        }
        node.props.icon = Some(glyph);
    }
    if let Some(face) = element.attr("face") {
        // A literal face name, or one the model supplies: a picker's row is set a weight heavier
        // while the cursor is on it, and the cursor is a fact about the model, not the document.
        let face = resolve(face, bind, scope).unwrap_or_else(|| face.to_string());
        node.props.face = Some(face_of(&face).ok_or_else(|| BuildProblem {
            message: format!("`face=\"{face}\"` is not a known face"),
            pos: element.attr_pos("face").unwrap_or(element.pos),
        })?);
    }
    if let Some(weight) = element.attr("weight") {
        // The frame has one weight (`text::FRAME_WEIGHT`) and this is the one named way a document
        // may lift a run above it: `weight="bold"` is a register, exactly like an ink, and
        // `weight="frame"` says the frame's own — the two are spelled here so a reader of the
        // document never has to know which of them is the default. A weight belongs to a line of
        // type: a mark is the symbol face, whose outline `frame_weight` leaves alone, and a pane or
        // a list would be asking for something no glyph of it exists to answer.
        if !matches!(node.kind, Kind::Label | Kind::Header) {
            return Err(BuildProblem {
                message: format!(
                    "`weight=\"{weight}\"` is a line of type's attribute; this is a {}",
                    node.kind.name()
                ),
                pos: element.attr_pos("weight").unwrap_or(element.pos),
            });
        }
        node.props.bold = match weight {
            "bold" => true,
            "frame" => false,
            other => {
                return Err(BuildProblem {
                    message: format!("`weight=\"{other}\"` is not frame/bold"),
                    pos: element.attr_pos("weight").unwrap_or(element.pos),
                })
            }
        };
    }

    // Flags: one attribute per field, and a match instead of a table of raw pointers. The table
    // was this crate's only `unsafe` (the state is five booleans; the pointer bought nothing but
    // an exception to the no-platform/no-`unsafe` rule the crate is otherwise held to).
    for attr in ["hover", "playing", "selected", "hidden", "focusable", "link"] {
        let Some(value) = element.attr(attr) else {
            continue;
        };
        let on = match value {
            "true" => true,
            "false" => false,
            other => flag(other, bind, scope).ok_or_else(|| BuildProblem {
                message: format!("`{attr}=\"{other}\"` is not a flag"),
                pos: element.attr_pos(attr).unwrap_or(element.pos),
            })?,
        };
        // `hover` is the pointer's answer, not the row's own: a document asks its binding whether
        // this row is the one under the hand, and the renderer paints the pointer's own wash —
        // distinct from `selection`, which the keys own, and weaker than it by design.
        match attr {
            "hover" => node.state.hovered = on,
            "playing" => node.state.playing = on,
            "selected" => node.state.selected = on,
            "hidden" => node.state.hidden = on,
            // `link` is the document's claim about the words, not the pointer's: the card's values
            // are links and its album is not, and only the run that says so wears the affordance.
            "link" => node.state.link = on,
            _ => node.state.focusable = on,
        }
    }

    // Layout: token names only.
    let mut layout = LayoutSpec::default();
    for attr in ["gap", "pad", "after", "left", "top", "column_gap"] {
        if let Some(raw) = element.attr(attr) {
            // A token, or a value the model supplies: an indent is data (`left="row.indent"`), and a
            // literal number stays refused so markup cannot grow a second copy of `GEOM`.
            let value = match geom_token(raw, bind) {
                Some(value) => value,
                None => match number_of(raw, bind, scope) {
                    Some(value) => value,
                    None => {
                        return Err(BuildProblem {
                            message: format!("`{attr}=\"{raw}\"` is neither a GEOM token nor a number"),
                            pos: element.attr_pos(attr).unwrap_or(element.pos),
                        })
                    }
                },
            };
            match attr {
                "gap" => layout.gap = Some(value),
                "pad" => layout.pad = Some(value),
                "after" => layout.after = Some(value),
                "left" => layout.before = Some(value),
                "top" => layout.top = Some(value),
                _ => {}
            }
        }
    }
    // A grid container: `display="grid"` and the track list, which the model supplies as numbers — a template is a
    // function of measured text (`key_w`, `act_w`), not a token per column.
    if element.attr("display") == Some("grid") {
        let mut grid = crate::tree::GridSpec::default();
        if let Some(raw) = element.attr("columns") {
            let list = resolve(raw, bind, scope).ok_or_else(|| BuildProblem {
                message: format!("`columns=\"{raw}\"` is not a binding the model answers"),
                pos: element.attr_pos("columns").unwrap_or(element.pos),
            })?;
            for part in list.split(',') {
                let part = part.trim();
                if part.is_empty() {
                    continue;
                }
                if grid.len as usize >= grid.columns.len() {
                    return Err(BuildProblem {
                        message: "a grid template has at most eight columns".to_string(),
                        pos: element.attr_pos("columns").unwrap_or(element.pos),
                    });
                }
                let track = if part == "*" {
                    None
                } else {
                    Some(part.parse::<f32>().map_err(|_| BuildProblem {
                        message: format!("`columns` wants numbers or `*`, got `{part}`"),
                        pos: element.attr_pos("columns").unwrap_or(element.pos),
                    })?)
                };
                grid.columns[grid.len as usize] = track;
                grid.len += 1;
            }
        }
        layout.grid = Some(grid);
    }
    // The grid's air, read after the template: an attribute passes the loop above long before `layout.grid` exists, so
    // the gap belongs to the same block that builds the template.
    if let (Some(grid), Some(raw)) = (layout.grid.as_mut(), element.attr("column_gap")) {
        if let Some(value) = geom_token(raw, bind).or_else(|| number_of(raw, bind, scope)) {
            grid.column_gap = value;
        }
    }
    // Where a child sits in its parent's grid: the one-based column, and after a slash its span.
    if let Some(raw) = element.attr("col") {
        let (start, span) = match raw.split_once('/') {
            Some((start, span)) => (
                start.trim().parse::<u16>().unwrap_or(1),
                span.trim().parse::<u16>().unwrap_or(1),
            ),
            None => (raw.trim().parse::<u16>().unwrap_or(1), 1),
        };
        layout.col = Some((start, span));
    }
    for (attr, set) in [("width", 0u8), ("height", 1), ("max-width", 2)] {
        if let Some(raw) = element.attr(attr) {
            // A token, or a number the model supplies — an overlay's line height is the app's rule
            // (1.32 of the size), not a distance in `GEOM`, so it arrives from the binding.
            let value = match geom_token(raw, bind) {
                Some(value) => value,
                None => match number_of(raw, bind, scope) {
                    Some(value) => value,
                    None => {
                        return Err(BuildProblem {
                            message: format!("`{attr}=\"{raw}\"` is neither a GEOM token nor a number"),
                            pos: element.attr_pos(attr).unwrap_or(element.pos),
                        })
                    }
                },
            };
            match set {
                0 => layout.width = Some(value),
                1 => layout.height = Some(value),
                _ => layout.max_width = Some(value),
            }
        }
    }
    if let Some(absolute) = element.attr("absolute") {
        layout.absolute = match absolute {
            "true" => true,
            "false" => false,
            other => flag(other, bind, scope).ok_or_else(|| BuildProblem {
                message: format!("`absolute=\"{other}\"` is not a flag"),
                pos: element.attr_pos("absolute").unwrap_or(element.pos),
            })?,
        };
    }
    if let Some(justify) = element.attr("justify") {
        layout.justify = Some(match justify {
            "start" => crate::tree::Align::Start,
            "middle" | "center" => crate::tree::Align::Middle,
            "end" => crate::tree::Align::End,
            other => {
                return Err(BuildProblem {
                    message: format!("`justify=\"{other}\"` is not start/middle/end"),
                    pos: element.attr_pos("justify").unwrap_or(element.pos),
                })
            }
        });
    }
    if let Some(direction) = element.attr("direction") {
        layout.direction = match direction {
            "row" => crate::tree::Direction::Row,
            "column" => crate::tree::Direction::Column,
            other => {
                return Err(BuildProblem {
                    message: format!("`direction=\"{other}\"` is not row/column"),
                    pos: element.attr_pos("direction").unwrap_or(element.pos),
                })
            }
        };
    }
    if let Some(grow) = element.attr("grow") {
        layout.grow = grow.parse().map_err(|_| BuildProblem {
            message: format!("`grow=\"{grow}\"` is not a number"),
            pos: element.attr_pos("grow").unwrap_or(element.pos),
        })?;
    }
    node.layout = layout;

    // The window over a list, and the bar that shows it. Both ask the model for the same metrics,
    // and neither leaves a coordinate in the document: a `scroll` list's rows are pulled up by the
    // camera's fraction here, and a `bar` node's grab is sized and placed by the layout — its
    // *column* is the rect of the list it names, written by `layout::seat_bars` once every node has
    // one. That is why a bar authors no `left`/`top`/`width`/`height`: if one still carries them,
    // the layout overwrites them, and the number that was meant to say where the bar lives has
    // stopped saying anything.
    let mut pull = 0.0;
    if let Some(collection) = element.attr("scroll") {
        let collection = collection.trim();
        if kind != Kind::List {
            return Err(BuildProblem {
                message: format!(
                    "`scroll=\"{collection}\"` is a list's attribute; this is a {}",
                    kind.name()
                ),
                pos: element.attr_pos("scroll").unwrap_or(element.pos),
            });
        }
        let metrics = bind.list_metrics(collection).ok_or_else(|| BuildProblem {
            message: format!("`scroll=\"{collection}\"` names no list the model has a window over"),
            pos: element.attr_pos("scroll").unwrap_or(element.pos),
        })?;
        // The camera's fraction, in logical units: the part of a row the window sits between.
        pull = metrics.offset;
        node.props.scroll = Some(collection.to_string());
    }
    if let Some(collection) = element.attr("bar") {
        let collection = collection.trim();
        if kind != Kind::Pane {
            return Err(BuildProblem {
                message: format!(
                    "`bar=\"{collection}\"` is a plate's attribute; this is a {}",
                    kind.name()
                ),
                pos: element.attr_pos("bar").unwrap_or(element.pos),
            });
        }
        if !layout.absolute {
            // A bar is placed against the track, and the track is its list's rect — a bar in the flow
            // would leave its neighbours placed against a height the grab no longer has.
            return Err(BuildProblem {
                message: format!(
                    "`bar=\"{collection}\"` is placed against the track, so it needs `absolute=\"true\"`"
                ),
                pos: element.attr_pos("bar").unwrap_or(element.pos),
            });
        }
        let metrics = bind.list_metrics(collection).ok_or_else(|| BuildProblem {
            message: format!("`bar=\"{collection}\"` names no list the model has a window over"),
            pos: element.attr_pos("bar").unwrap_or(element.pos),
        })?;
        if !bind.bar_visible(collection) {
            return Err(BuildProblem {
                message: String::from("\u{0}absent"),
                pos: element.pos,
            });
        }
        // The content fits, so there is nothing to indicate: the bar is *absent*, the way a false
        // `if` makes an element absent — never a zero-height plate some later pass has to skip.
        if !(metrics.share < 1.0) {
            return Err(BuildProblem {
                message: String::from("\u{0}absent"),
                pos: element.pos,
            });
        }
        node.props.bar = Some(Bar {
            collection: collection.to_string(),
            share: metrics.share,
            pos: metrics.pos,
        });
    }

    // Children, including `each`.
    for child in &element.children {
        if let Some(collection) = child.attr("each") {
            let scope_name = child.attr("as").ok_or_else(|| BuildProblem {
                message: format!("`each=\"{collection}\"` needs `as=\"…\"`"),
                pos: child.pos,
            })?;
            let count = bind.count(collection);
            for index in 0..count {
                match build_node(
                    child,
                    &path,
                    Some(index),
                    bind,
                    Some((collection, scope_name, index)),
                ) {
                    Ok(built) => node.children.push(built),
                    Err(problem) if problem.message.starts_with('\u{0}') => continue,
                    Err(problem) => return Err(problem),
                }
            }
            continue;
        }
        match build_node(child, &path, None, bind, scope) {
            Ok(built) => node.children.push(built),
            // `if` said no: the element is absent.
            Err(problem) if problem.message.starts_with('\u{0}') => continue,
            Err(problem) => return Err(problem),
        }
    }

    // The camera's fraction, applied where the rows are: `top` is a margin, and in a column margins
    // accumulate — so the pull lands **once**, on the first row, or it would be multiplied by the
    // row count. A list whose rows are taken out of the flow places each row by itself, and then
    // every row carries it (the wall's grid).
    if pull != 0.0 {
        let absolute = node
            .children
            .first()
            .map(|row| row.layout.absolute)
            .unwrap_or(false);
        for (index, row) in node.children.iter_mut().enumerate() {
            if absolute || index == 0 {
                row.layout.top = Some(row.layout.top.unwrap_or(0.0) - pull);
            }
        }
    }

    Ok(node)
}

/// Build a tree from a parsed document.
pub fn build(document: &Element, bind: &dyn Bind) -> Result<Tree, BuildProblem> {
    let root = build_at(document, &NodePath::root(), None, bind, None, true)?;
    let tree = Tree::new(root);
    check_bars(&tree).map_err(|message| BuildProblem {
        message,
        pos: document.pos,
    })?;
    tree.validate().map_err(|err: BuildError| BuildProblem {
        message: err.to_string(),
        pos: document.pos,
    })?;
    Ok(tree)
}

/// A bar has to be the bar **of a list in the same document**: `bar="rows"` answers "which list is
/// this a window over" only when a `<list scroll="rows">` is there to answer it.
///
/// The check runs here, once, rather than where the element is built, because a bar may be written
/// above the list it belongs to, and a single pass has not seen the list yet.
fn check_bars(tree: &Tree) -> Result<(), String> {
    let nodes = tree.walk();
    let lists: Vec<&str> = nodes
        .iter()
        .filter_map(|node| node.props.scroll.as_deref())
        .collect();
    for node in &nodes {
        let Some(bar) = node.props.bar.as_ref() else {
            continue;
        };
        if !lists.contains(&bar.collection.as_str()) {
            return Err(format!(
                "`bar=\"{}\"` names no list: this document has no `<list scroll=\"{}\">`",
                bar.collection, bar.collection
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xml;

    fn parse(source: &str) -> Element {
        xml::parse(source).unwrap_or_else(|err| panic!("{err}"))
    }

    #[test]
    fn a_document_builds_into_a_tree_with_bound_text_and_tokens() {
        let document = parse(
            r#"<pane id="frame"><row id="r" gap="row_gap"><label text="a.b" ink="text"/><label id="lit">literal</label></row></pane>"#,
        );
        let bind = MapBind::new().with_text("a.b", "Hello");
        let tree = build(&document, &bind).expect("a tree");
        assert_eq!(tree.root.kind, Kind::Pane);
        assert_eq!(tree.root.path.as_str(), "", "the document element is the frame");
        let row = &tree.root.children[0];
        assert_eq!(row.path.as_str(), "r", "an id names the node");
        assert_eq!(row.kind, Kind::Row);
        assert_eq!(row.layout.gap, Some(GEOM.row_gap), "a token, not a number");
        assert_eq!(row.children[0].props.text, "Hello");
        assert_eq!(row.children[0].style.ink, Some("text"));
        assert_eq!(row.children[1].props.text, "literal", "element text is a literal");
        // A ternary on a flag picks the token, which is the one way a document switches ink.
        let document = parse(r#"<pane><label text="a.b" ink="playing ? text : text_dim"/></pane>"#);
        let bind = MapBind::new()
            .with_text("a.b", "Hello")
            .with_flag("playing", false);
        let tree = build(&document, &bind).expect("a tree");
        assert_eq!(tree.root.children[0].style.ink, Some("text_dim"));
        let bind = MapBind::new()
            .with_text("a.b", "Hello")
            .with_flag("playing", true);
        let tree = build(&document, &bind).expect("a tree");
        assert_eq!(tree.root.children[0].style.ink, Some("text"));
    }

    /// A label can ask to slide instead of being cut: `fit="marquee"` takes the line whole and its
    /// `slide` is the clock — the seconds the reader has left it alone. Both are the document's
    /// declarations, and the number may come from the binding like any other measured value.
    #[test]
    fn a_label_can_ask_for_the_marquee_and_its_clock() {
        let document = parse(r#"<pane><label text="a.b" fit="marquee" slide="row.quiet"/></pane>"#);
        let bind = MapBind::new()
            .with_text("a.b", "a word")
            .with_number("row.quiet", 2.5);
        let tree = build(&document, &bind).expect("a tree");
        let label = &tree.root.children[0];
        assert_eq!(label.props.fit, crate::tree::Fit::Marquee);
        assert_eq!(label.props.slide, Some(2.5));
        // The clock is optional: a label without one stands at the head of its word.
        let document = parse(r#"<pane><label text="a.b" fit="marquee"/></pane>"#);
        let tree = build(&document, &MapBind::new().with_text("a.b", "a word")).expect("a tree");
        assert_eq!(tree.root.children[0].props.slide, None);
    }

    /// A label can name a **second ink** for the marks between its facts: the string is the same
    /// string, and only the pieces the renderer cuts on `SEPARATORS` wear the other token. A name
    /// the palette does not answer is refused where it was written, like any other ink.
    #[test]
    fn a_label_can_ask_for_a_second_ink_for_its_marks() {
        let document = parse(r#"<pane><label text="a.b" ink="text_dim" sep="accent"/></pane>"#);
        let bind = MapBind::new().with_text("a.b", "Artist — Title");
        let tree = build(&document, &bind).expect("a tree");
        let label = &tree.root.children[0];
        assert_eq!(label.style.ink, Some("text_dim"));
        assert_eq!(label.props.sep_ink, Some("accent"));

        let bad = parse(r#"<pane><label text="a.b" sep="nope"/></pane>"#);
        let error = build(&bad, &bind).expect_err("a build problem");
        assert!(error.message.contains("sep"), "{error}");
    }

    /// The frame is set in one weight (`text::FRAME_WEIGHT`), and the one way a document may lift
    /// a line above it is `weight="bold"`. It is a line of type's attribute — a mark is the symbol
    /// face, whose outline the shaper leaves alone — and a word this build does not know is refused
    /// where it was written, like an ink.
    #[test]
    fn a_line_of_type_may_ask_for_one_weight_louder_than_the_frame() {
        let document = parse(
            r#"<pane><label id="louder" text="a.b" weight="bold"/><label id="frame" text="a.b" weight="frame"/></pane>"#,
        );
        let bind = MapBind::new().with_text("a.b", "2014");
        let tree = build(&document, &bind).expect("a tree");
        assert!(tree.root.children[0].props.bold, "the card's register");
        assert!(!tree.root.children[1].props.bold, "the frame's own, spelled");

        let mark = parse(r#"<pane><icon icon="♪" weight="bold"/></pane>"#);
        let error = build(&mark, &bind).expect_err("a mark cannot ask for a weight");
        assert!(error.message.contains("line of type"), "{error}");

        let bad = parse(r#"<pane><label text="a.b" weight="heavy"/></pane>"#);
        let error = build(&bad, &bind).expect_err("not a weight this build knows");
        assert!(error.message.contains("frame/bold"), "{error}");
    }

    #[test]
    fn a_false_flag_makes_the_element_absent_not_hidden() {
        let document = parse(r#"<pane><header text="title" if="playing"/><label text="x"/></pane>"#);
        let bind = MapBind::new().with_flag("playing", false).with_text("x", "x");
        let tree = build(&document, &bind).expect("a tree");
        assert_eq!(
            tree.root.children.len(),
            1,
            "the false header never entered the tree"
        );
        assert_eq!(tree.root.children[0].kind, Kind::Label);
        let bind = MapBind::new().with_flag("playing", true);
        let tree = build(&document, &bind).expect("a tree");
        assert_eq!(tree.root.children[0].kind, Kind::Header);
        // A flag the model does not know is an error, not an absence.
        let bind = MapBind::new();
        let err = build(&document, &bind).expect_err("an unknown flag");
        assert!(err.message.contains("not a flag"), "{err}");
    }

    #[test]
    fn each_repeats_an_element_with_scoped_values() {
        let document = parse(r#"<pane><row each="rows" as="row"><label text="row.title"/></row></pane>"#);
        let bind =
            MapBind::new().with_collection("rows", vec![vec![("title", "one")], vec![("title", "two")]]);
        let tree = build(&document, &bind).expect("a tree");
        let rows = &tree.root.children;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].path.as_str(), "row[0]");
        assert_eq!(rows[0].children[0].props.text, "one");
        assert_eq!(rows[1].children[0].props.text, "two");
        // `each` without `as` is an error: there would be no scope to read.
        let document = parse(r#"<pane><row each="rows"/></pane>"#);
        let err = build(&document, &bind).expect_err("no scope");
        assert!(err.message.contains("needs `as"), "{err}");
    }

    #[test]
    fn the_document_cannot_invent_a_distance() {
        // A bare number is refused when the model does not answer it.
        let err = build(&parse(r#"<pane gap="8"/>"#), &MapBind::new()).expect_err("a number");
        assert!(err.message.contains("GEOM token"), "{err}");
        // A token the theme does not publish is refused too.
        assert!(build(&parse(r#"<pane gap="nope"/>"#), &MapBind::new()).is_err());
        // A number the *model* answers is allowed: an indent is data.
        let bind = MapBind::new().with_number("row.indent", 12.0);
        let tree = build(&parse(r#"<pane gap="row.indent"/>"#), &bind).expect("a tree");
        assert_eq!(tree.root.layout.gap, Some(12.0));
        assert_eq!(geom_token("row_h", &MapBind::new()), Some(GEOM.row_h));
        assert_eq!(geom_token("8", &MapBind::new()), None);
        assert_eq!(geom_token("nope", &MapBind::new()), None);
    }

    #[test]
    fn unknown_elements_tokens_and_sizes_are_errors() {
        assert!(build(&parse("<pane><blink/></pane>"), &MapBind::new()).is_err());
        // An ink that is neither a token nor a binding.
        assert!(build(
            &parse(r#"<pane><label text="x" ink="nope"/></pane>"#),
            &MapBind::new()
        )
        .is_err());
        // A size that is neither a scale name nor a number the model answers.
        assert!(build(
            &parse(r#"<pane><label text="x" size="8"/></pane>"#),
            &MapBind::new()
        )
        .is_err());
        // An icon is one glyph, no more.
        assert!(build(&parse(r#"<pane><icon icon="ab"/></pane>"#), &MapBind::new()).is_err());
        // The position is the attribute's, so the message can point at it.
        let err = build(
            &parse("<pane>\n  <label text=\"x\" fit=\"sideways\"/>\n</pane>"),
            &MapBind::new(),
        )
        .expect_err("a bad fit");
        assert_eq!(err.pos.line, 2);
        assert!(err.message.contains("none/end/middle"), "{err}");
    }

    #[test]
    fn a_bar_is_present_only_over_a_list_that_does_not_fit() {
        let document =
            parse(r#"<pane><list scroll="rows"/><pane id="bar" bar="rows" absolute="true"/></pane>"#);
        let bind = MapBind::new().with_metrics(
            "rows",
            ListMetrics {
                share: 0.5,
                pos: 0.0,
                offset: 0.0,
            },
        );
        let tree = build(&document, &bind).expect("a tree");
        assert!(tree.find("bar").is_some(), "a window with a scroll has its bar");
        // The content fits: the bar is absent, not a zero-height plate.
        let bind = MapBind::new().with_metrics(
            "rows",
            ListMetrics {
                share: 1.0,
                pos: 0.0,
                offset: 0.0,
            },
        );
        let tree = build(&document, &bind).expect("a tree");
        assert!(tree.find("bar").is_none());
        // A bar needs the list it is a window over, wherever the two are written.
        let document = parse(r#"<pane><pane id="bar" bar="rows" absolute="true"/></pane>"#);
        let bind = MapBind::new().with_metrics(
            "rows",
            ListMetrics {
                share: 0.5,
                pos: 0.0,
                offset: 0.0,
            },
        );
        let err = build(&document, &bind).expect_err("no list");
        assert!(err.message.contains("names no list"), "{err}");
    }

    /// A document names an elevation step, not four numbers: the table is the one place the
    /// shadow's offset, blur and spread are written, and the document only says which height.
    #[test]
    fn a_shadow_can_name_an_elevation_step() {
        let document = parse(r#"<pane id="root"><pane id="box" shadow="menu"/></pane>"#);
        let tree = build(&document, &MapBind::new()).expect("a tree");
        let box_ = tree.find("box").expect("the box");
        assert_eq!(box_.style.shadow, Some(2.0));
        assert_eq!(box_.style.shadow_blur, Some(16.0));
        assert_eq!(box_.style.shadow_spread, Some((6.0, 8.0)));
    }

    #[test]
    fn tokens_classes_and_marks_are_interned_across_builds() {
        let document =
            parse(r#"<pane class="probe-class"><label text="a.b" ink="text" mark="folder"/></pane>"#);
        let bind = MapBind::new().with_text("a.b", "v");
        let first = build(&document, &bind).expect("first tree");
        let second = build(&document, &bind).expect("second tree");
        assert!(std::ptr::eq(
            first.root.style.class.unwrap(),
            second.root.style.class.unwrap()
        ));
        assert!(std::ptr::eq(
            first.root.children[0].style.ink.unwrap(),
            second.root.children[0].style.ink.unwrap()
        ));
        let mark = first.root.children[0].props.mark.expect("the mark");
        assert_eq!(mark, "folder");
        assert!(std::ptr::eq(mark, known_mark("folder").unwrap()));
    }
}
