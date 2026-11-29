// SPDX-License-Identifier: MPL-2.0
//! Tiles: a tab's body as a tree of panes, so a composition is data rather than arithmetic.
//!
//! A tab used to be "one pane edge to edge, plus the right column for the two tabs that had one",
//! and the frame's own formulas decided both (`now_column`, `centre_pane`). The shapes are the same
//! ones here — a single leaf, or a row split whose right side is the now-playing rule — but they
//! are a *tree*, and the frame asks the tree for the boxes instead of doing the division itself.
//!
//! Two things follow from that, and they are the reason for the module:
//!
//! * a leaf is a pane by name, so the same pane can be put on the left, on the right, or stacked
//!   above another one — `:tile` swaps and rotates the split, and the frame draws whatever the tree
//!   places (`queue` on the right of `now` is a tree, not a second code path);
//! * the default trees reproduce the boxes the frame drew before tiles existed, so the change that
//!   introduced this module moved no frame. `Sizing::Frame` is the now-playing column's own rule
//!   (34 % of the *frame* width, clamped to 360–560), kept as a named sizing for exactly that
//!   reason: a generic ratio against the split's own box rounds differently by the two pads.
//!
//! The gap between siblings is `GEOM::pane_gap`, the same air the frame keeps between its two
//! columns, and the frame's own margin (`GEOM::pad`) is the tree's outer inset. A split whose
//! second side resolves to nothing (the now-playing column below 820 logical units) places the
//! second leaf in a zero-width box: the frame skips boxes it cannot draw in, and the first leaf
//! takes the whole row.

use crate::theme::GEOM;
use crate::tree::Rect;

/// Which way a split divides its box: `Row` puts the children side by side, `Column` stacks them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Axis {
    Row,
    Column,
}

/// How much of the split's box the **second** child takes.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Sizing {
    /// The now-playing column's rule: 34 % of the frame's width, clamped to 360–560, and nothing at
    /// all below 820 (the window that cannot hold the two columns drops the art pane, and that rule
    /// is older than this module).
    Frame,
    /// A share of the split's own box, clamped — what a user-made split uses, so two panes on a
    /// narrow window still both have room.
    Clamped { ratio: f32, min: f32, max: f32 },
}

/// One node of a tab's composition.
#[derive(Clone, PartialEq, Debug)]
pub enum Tile {
    /// A pane by name: a tab's id (`queue`, `library`), or a part of one (`now`, `preview`).
    Leaf(String),
    Split(Box<Split>),
}

/// Two tiles and the rule that divides the box between them.
#[derive(Clone, PartialEq, Debug)]
pub struct Split {
    pub axis: Axis,
    pub sizing: Sizing,
    pub first: Tile,
    pub second: Tile,
}

/// One pane's box, in the frame's coordinates, in paint order.
#[derive(Clone, PartialEq, Debug)]
pub struct Placed {
    pub name: String,
    pub rect: Rect,
}

impl Tile {
    /// A pane by name.
    pub fn leaf(name: &str) -> Tile {
        Tile::Leaf(name.to_string())
    }

    /// Two panes side by side, the second sized by `sizing`.
    pub fn row(sizing: Sizing, first: Tile, second: Tile) -> Tile {
        Tile::split(Axis::Row, sizing, first, second)
    }

    /// Two panes stacked, the second sized by `sizing`.
    pub fn column(sizing: Sizing, first: Tile, second: Tile) -> Tile {
        Tile::split(Axis::Column, sizing, first, second)
    }

    fn split(axis: Axis, sizing: Sizing, first: Tile, second: Tile) -> Tile {
        Tile::Split(Box::new(Split {
            axis,
            sizing,
            first,
            second,
        }))
    }

    /// The panes this tree places, in paint order.
    pub fn resolve(&self, frame: Rect) -> Vec<Placed> {
        let mut out = Vec::new();
        self.place(inset(frame), frame.w, &mut out);
        out
    }

    /// The same boxes, with the `pane` leaf's share of its parent split scaled by `factor`.
    ///
    /// This is how the Playlist tab gives the queue the whole width when the now-playing column
    /// has nothing to show: factor `0` collapses the column and its gap, factor `1` is the
    /// ordinary tree (and takes the exact `resolve` path so a resting frame does not move by a
    /// float). The scale is applied to the split that *directly* contains the pane, once — a
    /// nested tree does not compound it — and the sibling takes the room the pane gives up.
    ///
    /// Only the geometry moves. The pane stays in the tree, so `:tile`, focus and the pane's
    /// saved arrangement keep naming the same leaf while it is folded away.
    pub fn resolve_revealed(&self, frame: Rect, pane: &str, factor: f32) -> Vec<Placed> {
        let factor = factor.clamp(0.0, 1.0);
        if factor >= 1.0 || !self.contains(pane) {
            return self.resolve(frame);
        }
        let mut out = Vec::new();
        self.place_revealed(inset(frame), frame.w, pane, factor, true, &mut out);
        out
    }

    fn place(&self, rect: Rect, frame_w: f32, out: &mut Vec<Placed>) {
        match self {
            Tile::Leaf(name) => out.push(Placed {
                name: name.clone(),
                rect,
            }),
            Tile::Split(split) => {
                let (first, second) = split.divide(rect, frame_w);
                split.first.place(first, frame_w, out);
                split.second.place(second, frame_w, out);
            }
        }
    }

    fn place_revealed(
        &self,
        rect: Rect,
        frame_w: f32,
        pane: &str,
        factor: f32,
        apply: bool,
        out: &mut Vec<Placed>,
    ) {
        let Tile::Split(split) = self else {
            if let Tile::Leaf(name) = self {
                out.push(Placed {
                    name: name.clone(),
                    rect,
                });
            }
            return;
        };
        let first_has = split.first.contains(pane);
        let second_has = split.second.contains(pane);
        let (first, second) = if apply && (first_has != second_has) {
            split.divide_revealed(rect, frame_w, first_has, factor)
        } else {
            split.divide(rect, frame_w)
        };
        // The scale was applied at the highest split that contains the pane. Descendants get the
        // ordinary divisions of the (now smaller) box, so a nested pane is still laid out inside
        // its parent rather than multiplied by its depth.
        split
            .first
            .place_revealed(first, frame_w, pane, factor, false, out);
        split
            .second
            .place_revealed(second, frame_w, pane, factor, false, out);
    }

    /// The pane names the tree places, in paint order. The command line and the state dump read
    /// this, so "what is on this tab" is one function and not a walk of the tree at every site.
    pub fn names(&self) -> Vec<&str> {
        let mut out = Vec::new();
        self.collect_names(&mut out);
        out
    }

    fn collect_names<'a>(&'a self, out: &mut Vec<&'a str>) {
        match self {
            Tile::Leaf(name) => out.push(name.as_str()),
            Tile::Split(split) => {
                split.first.collect_names(out);
                split.second.collect_names(out);
            }
        }
    }
}

impl Split {
    /// The same division as [`Split::divide`], with the child that contains `pane` taking
    /// `factor` of its ordinary length and its sibling taking the room it gives up.
    ///
    /// The gap goes with the collapsed side: at factor 0 there is no column to keep it for, and
    /// leaving it would draw an eight-pixel seam that belongs to nothing.
    fn divide_revealed(&self, rect: Rect, frame_w: f32, first_has: bool, factor: f32) -> (Rect, Rect) {
        let (first, second) = self.divide(rect, frame_w);
        let gap = GEOM.pane_gap;
        let long = match self.axis {
            Axis::Row => rect.w,
            Axis::Column => rect.h,
        };
        let target = if first_has { first } else { second };
        let target_len = match self.axis {
            Axis::Row => target.w,
            Axis::Column => target.h,
        } * factor;
        let kept_gap = if target_len > 0.0 { gap } else { 0.0 };
        let other_len = (long - target_len - kept_gap).max(0.0);
        match self.axis {
            Axis::Row => {
                if first_has {
                    (
                        Rect::new(rect.x, rect.y, target_len, rect.h),
                        Rect::new(rect.x + target_len + kept_gap, rect.y, other_len, rect.h),
                    )
                } else {
                    (
                        Rect::new(rect.x, rect.y, other_len, rect.h),
                        Rect::new(rect.x + other_len + kept_gap, rect.y, target_len, rect.h),
                    )
                }
            }
            Axis::Column => {
                if first_has {
                    (
                        Rect::new(rect.x, rect.y, rect.w, target_len),
                        Rect::new(rect.x, rect.y + target_len + kept_gap, rect.w, other_len),
                    )
                } else {
                    (
                        Rect::new(rect.x, rect.y, rect.w, other_len),
                        Rect::new(rect.x, rect.y + other_len + kept_gap, rect.w, target_len),
                    )
                }
            }
        }
    }

    /// The two boxes this split divides `rect` into: the first takes the rest, the second takes
    /// what its sizing asks for, and the gap between them is the frame's pane gap.
    fn divide(&self, rect: Rect, frame_w: f32) -> (Rect, Rect) {
        let gap = GEOM.pane_gap;
        let (long, cross) = match self.axis {
            Axis::Row => (rect.w, rect.h),
            Axis::Column => (rect.h, rect.w),
        };
        let wanted = match (self.axis, self.sizing) {
            // The now-playing rule is about the *window's width*, so it only means anything across
            // a row. A split that a user turned vertical (`:tile axis column`) keeps the same share
            // of its own box instead — 34 % of the height, which is the column read sideways.
            (Axis::Row, Sizing::Frame) => {
                if frame_w >= 820.0 {
                    (frame_w * 0.34).clamp(360.0, 560.0)
                } else {
                    0.0
                }
            }
            (Axis::Column, Sizing::Frame) => (long * 0.34).clamp(160.0, 9000.0),
            (_, Sizing::Clamped { ratio, min, max }) => (long * ratio).clamp(min, max),
        };
        // The second side can never eat the first one's room: a split of two panes that leaves one
        // of them zero wide is not a smaller split, it is a pane drawn outside its box. A side that
        // resolves to nothing takes no gap either — the now-playing column below 820 leaves the
        // first pane the whole row, which is what the frame did before tiles existed.
        let second = wanted.clamp(0.0, (long - gap).max(0.0));
        let first = if second <= 0.0 {
            long
        } else {
            (long - second - gap).max(0.0)
        };
        match self.axis {
            Axis::Row => (
                Rect::new(rect.x, rect.y, first, cross),
                Rect::new(rect.x + first + gap, rect.y, second, cross),
            ),
            Axis::Column => (
                Rect::new(rect.x, rect.y, cross, first),
                Rect::new(rect.x, rect.y + first + gap, cross, second),
            ),
        }
    }
}

/// A direction relative to a pane: where a split puts the new pane, and where a focus step goes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dir {
    Left,
    Right,
    Up,
    Down,
}

impl Dir {
    fn axis(self) -> Axis {
        match self {
            Dir::Left | Dir::Right => Axis::Row,
            Dir::Up | Dir::Down => Axis::Column,
        }
    }

    /// Whether the new pane goes before the old one in the split.
    fn before(self) -> bool {
        matches!(self, Dir::Left | Dir::Up)
    }

    /// The direction a command or a key names: the four words and the four letters a tiling keymap
    /// already uses (`h` left, `j` down, `k` up, `l` right).
    pub fn parse(text: &str) -> Option<Dir> {
        match text {
            "left" | "h" => Some(Dir::Left),
            "right" | "l" => Some(Dir::Right),
            "up" | "k" => Some(Dir::Up),
            "down" | "j" => Some(Dir::Down),
            _ => None,
        }
    }
}

/// The share a user-made split starts at: half, with a floor on both sides so neither pane can be
/// squeezed out of its box by a resize.
pub const USER_SHARE: Sizing = Sizing::Clamped {
    ratio: 0.5,
    min: 160.0,
    max: 9000.0,
};

/// A pane name no pane registry has, used for one instant while two panes trade places.
const SWAP_TEMP: &str = "\u{0}swap";

impl Tile {
    /// The pane a leaf names, when this node is a leaf.
    pub fn leaf_name(&self) -> Option<&str> {
        match self {
            Tile::Leaf(name) => Some(name.as_str()),
            Tile::Split(_) => None,
        }
    }

    /// Whether the tree places `name`.
    pub fn contains(&self, name: &str) -> bool {
        match self {
            Tile::Leaf(leaf) => leaf == name,
            Tile::Split(split) => split.first.contains(name) || split.second.contains(name),
        }
    }

    /// Replace the leaf `name` with `replacement`, keeping its place in the tree.
    pub fn replace_leaf(&mut self, name: &str, replacement: Tile) -> bool {
        match self {
            Tile::Leaf(leaf) => {
                if leaf == name {
                    *self = replacement;
                    true
                } else {
                    false
                }
            }
            Tile::Split(split) => {
                if split.first.contains(name) {
                    split.first.replace_leaf(name, replacement)
                } else if split.second.contains(name) {
                    split.second.replace_leaf(name, replacement)
                } else {
                    false
                }
            }
        }
    }

    /// Split the leaf `name` so that `pane` ends up on the `dir` side of it.
    pub fn split_leaf(&mut self, name: &str, dir: Dir, pane: Tile) -> bool {
        let (first, second) = if dir.before() {
            (pane, Tile::leaf(name))
        } else {
            (Tile::leaf(name), pane)
        };
        self.replace_leaf(name, Tile::split(dir.axis(), USER_SHARE, first, second))
    }

    /// Remove the leaf `name`: its sibling takes the parent's place. A tree of one leaf cannot lose
    /// it — `false` is the answer for the last pane.
    pub fn remove_leaf(&mut self, name: &str) -> bool {
        let Tile::Split(split) = self else {
            return false;
        };
        if split.first.leaf_name() == Some(name) {
            *self = split.second.clone();
            return true;
        }
        if split.second.leaf_name() == Some(name) {
            *self = split.first.clone();
            return true;
        }
        if split.first.contains(name) {
            return split.first.remove_leaf(name);
        }
        if split.second.contains(name) {
            return split.second.remove_leaf(name);
        }
        false
    }

    /// Swap two panes: the boxes stay where they are and the panes trade places.
    pub fn swap_leaves(&mut self, a: &str, b: &str) -> bool {
        if a == b || !self.contains(a) || !self.contains(b) {
            return false;
        }
        self.replace_leaf(a, Tile::leaf(SWAP_TEMP))
            && self.replace_leaf(b, Tile::leaf(a))
            && self.replace_leaf(SWAP_TEMP, Tile::leaf(b))
    }

    /// The two columns of one split trade places, and each keeps the width it had.
    ///
    /// [`swap_leaves`](Self::swap_leaves) trades names and leaves the **boxes** where they were —
    /// right for a pane moved into a hole somebody made for it. Turning a two-column tab around is
    /// the other question: the artist list is a narrow column and the album wall is a wide one
    /// wherever they stand, so the share has to travel with the pane. The share is the *second*
    /// child's and the gap is the seam itself, so mirroring it (`r → 1 − r`) gives each pane back
    /// its own width to within the gap, which moves to the other side of the seam with it.
    ///
    /// `false` when the two names are not the direct children of one split: a flip across a nested
    /// arrangement has no single column pair to turn around, and a guess would move a wall of
    /// boxes instead of two columns.
    pub fn swap_columns(&mut self, a: &str, b: &str) -> bool {
        if a == b {
            return false;
        }
        let Some(split) = self.pair_split(a, b) else {
            return false;
        };
        std::mem::swap(&mut split.first, &mut split.second);
        if let Sizing::Clamped { ratio, min, max } = split.sizing {
            // The bounds stay: a share that has to be clamped to fit is a share the reader set.
            split.sizing = Sizing::Clamped {
                ratio: 1.0 - ratio,
                min,
                max,
            };
        }
        true
    }

    /// The split whose two direct children are `a` and `b`, in either order.
    fn pair_split(&mut self, a: &str, b: &str) -> Option<&mut Split> {
        let Tile::Split(split) = self else {
            return None;
        };
        let pair = (split.first.leaf_name(), split.second.leaf_name());
        if matches!(pair, (Some(x), Some(y)) if (x == a && y == b) || (x == b && y == a)) {
            return Some(split);
        }
        if split.first.contains(a) {
            return split.first.pair_split(a, b);
        }
        if split.second.contains(a) {
            return split.second.pair_split(a, b);
        }
        None
    }

    /// Apply `edit` to the split that directly contains `name` — the one whose share decides that
    /// pane's box. `false` when the tree is that one leaf and there is no split to edit.
    pub fn with_parent_split(&mut self, name: &str, edit: impl FnOnce(&mut Split)) -> bool {
        match self {
            Tile::Split(split) => {
                if split.first.leaf_name() == Some(name) || split.second.leaf_name() == Some(name) {
                    edit(split);
                    true
                } else if split.first.contains(name) {
                    split.first.with_parent_split(name, edit)
                } else if split.second.contains(name) {
                    split.second.with_parent_split(name, edit)
                } else {
                    false
                }
            }
            Tile::Leaf(_) => false,
        }
    }
}

/// The pane whose box stands next to `from` in `dir`, from resolved boxes.
///
/// The rule is geometric and it is the tiling one: a candidate has to be **on the side asked for**
/// (its centre past the focused pane's centre on that axis) and, where possible, share the other
/// axis with it — a pane beside the focus wins over one diagonally across the frame — and the
/// nearest of those wins. That is what a step to the right in a three-column row means.
pub fn neighbour<'a>(placed: &'a [Placed], from: &str, dir: Dir) -> Option<&'a Placed> {
    let here = placed.iter().find(|p| p.name == from)?;
    let (hx, hy) = (here.rect.x + here.rect.w * 0.5, here.rect.y + here.rect.h * 0.5);
    let mut best: Option<(bool, f32, f32, &Placed)> = None;
    for pane in placed {
        if pane.name == from {
            continue;
        }
        let (x, y) = (pane.rect.x + pane.rect.w * 0.5, pane.rect.y + pane.rect.h * 0.5);
        let (past, cross) = match dir {
            Dir::Left if x < hx => (hx - x, (y - hy).abs()),
            Dir::Right if x > hx => (x - hx, (y - hy).abs()),
            Dir::Up if y < hy => (hy - y, (x - hx).abs()),
            Dir::Down if y > hy => (y - hy, (x - hx).abs()),
            _ => continue,
        };
        // Sharing the cross axis is what "the pane beside me" means: a corner neighbour is the
        // fallback, not the first answer.
        let shares = match dir {
            Dir::Left | Dir::Right => {
                pane.rect.y < here.rect.y + here.rect.h && pane.rect.y + pane.rect.h > here.rect.y
            }
            Dir::Up | Dir::Down => {
                pane.rect.x < here.rect.x + here.rect.w && pane.rect.x + pane.rect.w > here.rect.x
            }
        };
        let rank = (!shares, past, cross);
        if best.as_ref().map_or(true, |(s, p, c, _)| rank < (*s, *p, *c)) {
            best = Some((rank.0, rank.1, rank.2, pane));
        }
    }
    best.map(|(_, _, _, pane)| pane)
}

/// The tree as text, and back: the compact form the state file carries.
///
/// ```text
/// (row frame (queue) (now))                       a row, the now-playing rule
/// (col share 0.4 160 9000 (library) (preview))    a column, a share with its bounds
/// ```
///
/// The form is s-expression-small on purpose: the state file is hand-editable, a typo must not
/// move a frame, and one line per tab is what `ui.conf` is for. `from_text` rejects anything it
/// does not fully understand — a half-parsed arrangement is worse than none, because it would
/// load as a frame nobody asked for.
impl Tile {
    pub fn to_text(&self) -> String {
        match self {
            Tile::Leaf(name) => format!("({name})"),
            Tile::Split(split) => {
                let axis = match split.axis {
                    Axis::Row => "row",
                    Axis::Column => "col",
                };
                let sizing = match split.sizing {
                    Sizing::Frame => "frame".to_string(),
                    Sizing::Clamped { ratio, min, max } => format!("share {ratio} {min} {max}"),
                };
                format!(
                    "({axis} {sizing} {} {})",
                    split.first.to_text(),
                    split.second.to_text()
                )
            }
        }
    }

    pub fn from_text(text: &str) -> Option<Tile> {
        let spaced = text.replace('(', " ( ").replace(')', " ) ");
        let tokens: Vec<&str> = spaced.split_whitespace().collect();
        let mut at = 0;
        let tree = parse_tree(&tokens, &mut at)?;
        (at == tokens.len()).then_some(tree)
    }
}

/// A pane name as the text form spells it: the tab ids, the registry names and a plugin's
/// `plugin-x` all fit; anything else is a typo, not a pane.
fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':'))
}

fn parse_tree(tokens: &[&str], at: &mut usize) -> Option<Tile> {
    if tokens.get(*at)? != &"(" {
        return None;
    }
    *at += 1;
    let head = *tokens.get(*at)?;
    if head == "row" || head == "col" {
        let axis = if head == "row" { Axis::Row } else { Axis::Column };
        *at += 1;
        let sizing = match *tokens.get(*at)? {
            "frame" => {
                *at += 1;
                Sizing::Frame
            }
            "share" => {
                let ratio = tokens.get(*at + 1)?.parse().ok()?;
                let min = tokens.get(*at + 2)?.parse().ok()?;
                let max = tokens.get(*at + 3)?.parse().ok()?;
                *at += 4;
                Sizing::Clamped { ratio, min, max }
            }
            _ => return None,
        };
        let first = parse_tree(tokens, at)?;
        let second = parse_tree(tokens, at)?;
        if tokens.get(*at)? != &")" {
            return None;
        }
        *at += 1;
        Some(Tile::Split(Box::new(Split {
            axis,
            sizing,
            first,
            second,
        })))
    } else {
        if !valid_name(head) {
            return None;
        }
        *at += 1;
        if tokens.get(*at)? != &")" {
            return None;
        }
        *at += 1;
        Some(Tile::leaf(head))
    }
}

/// One draggable seam: the split it belongs to, the split's own box (what a ratio is measured
/// against) and the strip the pointer can grab.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Seam {
    /// Pre-order index of the split in the tree — the index `split_mut_by_index` takes. Seams are
    /// produced in that same order, so `seams[i].split == i`.
    pub split: usize,
    pub boxed: Rect,
    pub rect: Rect,
    pub axis: Axis,
    /// The split's pane is folded away this frame: the seam exists in the tree but has no
    /// boundary to grab, so the pointer must not see it.
    pub hidden: bool,
}

/// How wide the grab strip around a seam is, when the gap itself is thinner: a two-pane gap is
/// `pane_gap` (8 px) and the pointer's target is the same air, not less.
const SEAM_GRAB: f32 = 8.0;

/// The frame's box inset by its own margin: the box the panes are laid out in.
fn inset(frame: Rect) -> Rect {
    Rect::new(
        frame.x + GEOM.pad,
        frame.y,
        (frame.w - 2.0 * GEOM.pad).max(0.0),
        frame.h,
    )
}

impl Tile {
    /// The seams of this arrangement, in pre-order. Empty for a tree of one pane.
    pub fn seams(&self, frame: Rect) -> Vec<Seam> {
        let mut out = Vec::new();
        let mut next = 0;
        self.collect_seams(inset(frame), frame.w, &mut next, &mut out);
        out
    }

    fn collect_seams(&self, rect: Rect, frame_w: f32, next: &mut usize, out: &mut Vec<Seam>) {
        let Tile::Split(split) = self else {
            return;
        };
        let index = *next;
        *next += 1;
        let (first, second) = split.divide(rect, frame_w);
        out.push(Seam {
            split: index,
            boxed: rect,
            rect: seam_gap(first, second, split.axis),
            axis: split.axis,
            hidden: false,
        });
        split.first.collect_seams(first, frame_w, next, out);
        split.second.collect_seams(second, frame_w, next, out);
    }

    /// The seams of a tree with one pane revealed by `factor`, in the same pre-order. A seam
    /// whose split was collapsed has `hidden = true`; it keeps its index so a drag still names the
    /// split the user grabbed.
    pub fn seams_revealed(&self, frame: Rect, pane: &str, factor: f32) -> Vec<Seam> {
        let factor = factor.clamp(0.0, 1.0);
        if factor >= 1.0 || !self.contains(pane) {
            return self.seams(frame);
        }
        let mut out = Vec::new();
        let mut next = 0;
        self.collect_seams_revealed(inset(frame), frame.w, &mut next, pane, factor, true, &mut out);
        out
    }

    fn collect_seams_revealed(
        &self,
        rect: Rect,
        frame_w: f32,
        next: &mut usize,
        pane: &str,
        factor: f32,
        apply: bool,
        out: &mut Vec<Seam>,
    ) {
        let Tile::Split(split) = self else {
            return;
        };
        let index = *next;
        *next += 1;
        let first_has = split.first.contains(pane);
        let second_has = split.second.contains(pane);
        let revealed = apply && (first_has != second_has);
        let (first, second) = if revealed {
            split.divide_revealed(rect, frame_w, first_has, factor)
        } else {
            split.divide(rect, frame_w)
        };
        let target_len = if first_has {
            match split.axis {
                Axis::Row => first.w,
                Axis::Column => first.h,
            }
        } else {
            match split.axis {
                Axis::Row => second.w,
                Axis::Column => second.h,
            }
        };
        out.push(Seam {
            split: index,
            boxed: rect,
            rect: seam_gap(first, second, split.axis),
            axis: split.axis,
            hidden: revealed && target_len <= 0.5,
        });
        split
            .first
            .collect_seams_revealed(first, frame_w, next, pane, factor, false, out);
        split
            .second
            .collect_seams_revealed(second, frame_w, next, pane, factor, false, out);
    }

    /// The split with this pre-order index — what a seam drag moves.
    pub fn split_mut_by_index(&mut self, want: usize) -> Option<&mut Split> {
        let mut next = 0;
        self.walk_split(want, &mut next)
    }

    fn walk_split(&mut self, want: usize, next: &mut usize) -> Option<&mut Split> {
        let Tile::Split(split) = self else {
            return None;
        };
        let index = *next;
        *next += 1;
        if index == want {
            return Some(split);
        }
        if let Some(found) = split.first.walk_split(want, next) {
            return Some(found);
        }
        split.second.walk_split(want, next)
    }
}

/// The strip between two sibling boxes that a drag grabs: the gap itself, widened to the pointer's
/// target, centred on the gap and covering the whole cross axis.
fn seam_gap(first: Rect, second: Rect, axis: Axis) -> Rect {
    match axis {
        Axis::Row => {
            let gap = (second.x - (first.x + first.w)).max(0.0);
            let w = gap.max(SEAM_GRAB);
            Rect::new(
                first.x + first.w + gap * 0.5 - w * 0.5,
                first.y,
                w,
                first.h.max(second.h),
            )
        }
        Axis::Column => {
            let gap = (second.y - (first.y + first.h)).max(0.0);
            let h = gap.max(SEAM_GRAB);
            Rect::new(
                first.x,
                first.y + first.h + gap * 0.5 - h * 0.5,
                first.w.max(second.w),
                h,
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(w: f32, h: f32) -> Rect {
        Rect::new(0.0, 0.0, w, h)
    }

    #[test]
    fn a_leaf_fills_the_frame_minus_its_pads() {
        let placed = Tile::leaf("queue").resolve(body(1600.0, 900.0));
        assert_eq!(placed.len(), 1);
        assert_eq!(placed[0].name, "queue");
        assert_eq!(
            placed[0].rect,
            Rect::new(GEOM.pad, 0.0, 1600.0 - 2.0 * GEOM.pad, 900.0)
        );
    }

    #[test]
    fn the_default_row_reproduces_the_pre_tile_columns() {
        // The numbers the frame drew before tiles existed (`now_column` + `centre_pane` at 1600
        // wide): the art pane starts at `w - right - pad` and is `right` wide, the centre spans
        // from `pad` to the pane gap before it.
        for (w, right) in [(1600.0, 544.0), (1920.0, 560.0), (1200.0, 408.0)] {
            let tree = Tile::row(Sizing::Frame, Tile::leaf("queue"), Tile::leaf("now"));
            let placed = tree.resolve(body(w, 900.0));
            assert_eq!(placed.len(), 2, "{w}");
            let (left, right_box) = (&placed[0], &placed[1]);
            assert_eq!(left.name, "queue");
            assert_eq!(right_box.name, "now");
            let expected_right = Rect::new(w - right - GEOM.pad, 0.0, right, 900.0);
            assert_eq!(right_box.rect, expected_right, "{w}");
            let centre_end = w - right - GEOM.pad - GEOM.pane_gap;
            assert_eq!(left.rect.x, GEOM.pad, "{w}");
            assert_eq!(left.rect.x + left.rect.w, centre_end, "{w}");
        }
    }

    #[test]
    fn a_revealed_pane_scales_its_share_and_leaves_no_gap_at_zero() {
        let tree = Tile::row(Sizing::Frame, Tile::leaf("queue"), Tile::leaf("now"));
        // At rest the revealed tree is the ordinary one, byte for byte.
        assert_eq!(
            tree.resolve_revealed(body(1600.0, 900.0), "now", 1.0),
            tree.resolve(body(1600.0, 900.0))
        );
        // Folded away, the queue takes the whole box and the column is a zero-width leaf: the
        // frame skips it, but the tree still names it so `:tile` and focus do not lose it.
        let placed = tree.resolve_revealed(body(1600.0, 900.0), "now", 0.0);
        assert_eq!(placed.len(), 2);
        assert_eq!(placed[0].rect.x, GEOM.pad);
        assert_eq!(placed[0].rect.w, 1600.0 - 2.0 * GEOM.pad);
        assert_eq!(placed[1].rect.w, 0.0);
        // Halfway, the column takes half its resting width and the queue has the rest — plus the
        // gap, which is only kept while there is a column on the other side of it.
        let half = tree.resolve_revealed(body(1600.0, 900.0), "now", 0.5);
        let at_rest = tree.resolve(body(1600.0, 900.0));
        assert!((half[1].rect.w - at_rest[1].rect.w * 0.5).abs() < 0.01);
        assert!((half[0].rect.w + half[1].rect.w + GEOM.pane_gap - (1600.0 - 2.0 * GEOM.pad)).abs() < 0.01);
        // The same rule holds when the user put the column on the left: the shrink is the
        // target child's, not "always the second one".
        let swapped = Tile::row(Sizing::Frame, Tile::leaf("now"), Tile::leaf("queue"));
        let folded = swapped.resolve_revealed(body(1600.0, 900.0), "now", 0.0);
        assert_eq!(folded[0].name, "now");
        assert_eq!(folded[0].rect.w, 0.0);
        assert_eq!(folded[1].name, "queue");
        assert_eq!(folded[1].rect.x, GEOM.pad);
        assert_eq!(folded[1].rect.w, 1600.0 - 2.0 * GEOM.pad);
        // A target that is not in the tree is not a reveal.
        assert_eq!(
            tree.resolve_revealed(body(1600.0, 900.0), "preview", 0.0),
            at_rest
        );
    }

    #[test]
    fn a_hidden_pane_takes_its_seam_out_of_the_pointer_s_reach() {
        let tree = Tile::row(Sizing::Frame, Tile::leaf("queue"), Tile::leaf("now"));
        let open = tree.seams_revealed(body(1600.0, 900.0), "now", 1.0);
        assert_eq!(open.len(), 1);
        assert!(!open[0].hidden, "a resting split is grabbable");
        let closed = tree.seams_revealed(body(1600.0, 900.0), "now", 0.0);
        assert_eq!(closed.len(), 1, "the split keeps its pre-order index");
        assert!(closed[0].hidden, "a folded pane has no boundary to grab");
    }

    #[test]
    fn a_window_too_narrow_for_the_art_pane_drops_it_without_moving_the_other() {
        let tree = Tile::row(Sizing::Frame, Tile::leaf("queue"), Tile::leaf("now"));
        let placed = tree.resolve(body(800.0, 900.0));
        assert_eq!(placed.len(), 2);
        assert_eq!(placed[1].rect.w, 0.0);
        assert_eq!(placed[0].rect.w, 800.0 - 2.0 * GEOM.pad);
    }

    #[test]
    fn a_clamped_split_keeps_both_panes_drawable_and_stacks_by_axis() {
        let tree = Tile::column(
            Sizing::Clamped {
                ratio: 0.5,
                min: 120.0,
                max: 400.0,
            },
            Tile::leaf("queue"),
            Tile::leaf("now"),
        );
        let placed = tree.resolve(body(1600.0, 900.0));
        let (top, bottom) = (&placed[0], &placed[1]);
        assert_eq!(top.rect.y, 0.0);
        assert_eq!(bottom.rect.y, top.rect.h + GEOM.pane_gap);
        assert_eq!(bottom.rect.h, 400.0, "the max, not half the box");
        assert_eq!(top.rect.x, bottom.rect.x);
        assert_eq!(top.rect.w, 1600.0 - 2.0 * GEOM.pad);
        // A split that asks for more than the box has keeps the gap: the first side goes to zero
        // and the second takes what is left of the row.
        let greedy = Tile::row(
            Sizing::Clamped {
                ratio: 1.5,
                min: 0.0,
                max: 9000.0,
            },
            Tile::leaf("queue"),
            Tile::leaf("now"),
        )
        .resolve(body(1600.0, 900.0));
        assert_eq!(greedy[0].rect.w, 0.0);
        assert_eq!(greedy[1].rect.w, 1600.0 - 2.0 * GEOM.pad - GEOM.pane_gap);
    }

    #[test]
    fn a_vertical_split_reads_the_now_playing_rule_as_a_share_of_the_height() {
        // `:tile axis column` on the queue keeps the Frame sizing: across a column there is no
        // window width to measure, so the rule becomes the same share of the split's own box.
        let tree = Tile::column(Sizing::Frame, Tile::leaf("queue"), Tile::leaf("now"));
        let placed = tree.resolve(body(1600.0, 900.0));
        let (top, bottom) = (&placed[0], &placed[1]);
        assert_eq!(bottom.rect.h, (900.0f32 * 0.34).clamp(160.0, 9000.0));
        assert_eq!(top.rect.h + GEOM.pane_gap + bottom.rect.h, 900.0);
        assert_eq!(top.rect.w, 1600.0 - 2.0 * GEOM.pad);
    }

    #[test]
    fn nested_splits_place_four_panes_and_name_them_in_paint_order() {
        let tree = Tile::row(
            Sizing::Clamped {
                ratio: 0.5,
                min: 0.0,
                max: 9000.0,
            },
            Tile::leaf("library"),
            Tile::column(
                Sizing::Clamped {
                    ratio: 0.5,
                    min: 0.0,
                    max: 9000.0,
                },
                Tile::leaf("preview"),
                Tile::leaf("now"),
            ),
        );
        let placed = tree.resolve(body(1600.0, 900.0));
        assert_eq!(
            placed.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
            vec!["library", "preview", "now"]
        );
        assert_eq!(tree.names(), vec!["library", "preview", "now"]);
        let (library, preview, now) = (&placed[0], &placed[1], &placed[2]);
        assert_eq!(library.rect.x + library.rect.w + GEOM.pane_gap, preview.rect.x);
        assert!(preview.rect.y + preview.rect.h < now.rect.y);
        assert_eq!(preview.rect.x, now.rect.x);
        assert_eq!(now.rect.y + now.rect.h, 900.0);
    }
    #[test]
    fn a_split_puts_the_new_pane_on_the_side_asked_for() {
        let mut tree = Tile::row(Sizing::Frame, Tile::leaf("queue"), Tile::leaf("now"));
        assert!(tree.split_leaf("now", Dir::Left, Tile::leaf("preview")));
        assert_eq!(tree.names(), vec!["queue", "preview", "now"]);
        let placed = tree.resolve(body(1600.0, 900.0));
        assert_eq!(placed.len(), 3);
        assert!(placed[1].rect.x < placed[2].rect.x);
        assert!(placed[1].rect.x > placed[0].rect.x);
        // An unknown leaf is refused and changes nothing.
        assert!(!tree.split_leaf("nope", Dir::Right, Tile::leaf("x")));
        assert_eq!(tree.names(), vec!["queue", "preview", "now"]);
    }

    #[test]
    fn removing_a_pane_pulls_its_sibling_up_and_the_last_one_cannot_go() {
        let mut tree = Tile::row(Sizing::Frame, Tile::leaf("queue"), Tile::leaf("now"));
        assert!(tree.remove_leaf("now"));
        assert_eq!(tree.names(), vec!["queue"]);
        assert!(!tree.remove_leaf("queue"), "the last pane stays");
        // Nested: the removed leaf's parent collapses into the sibling.
        let mut nested = Tile::row(
            Sizing::Frame,
            Tile::leaf("library"),
            Tile::column(Sizing::Frame, Tile::leaf("preview"), Tile::leaf("now")),
        );
        assert!(nested.remove_leaf("now"));
        assert_eq!(nested.names(), vec!["library", "preview"]);
    }

    #[test]
    fn swapping_two_panes_keeps_both_and_their_boxes() {
        let mut tree = Tile::row(Sizing::Frame, Tile::leaf("queue"), Tile::leaf("now"));
        let before = tree.clone();
        assert!(tree.swap_leaves("queue", "now"));
        assert_eq!(tree.names(), vec!["now", "queue"]);
        assert!(tree.swap_leaves("queue", "now"));
        assert_eq!(tree, before);
        assert!(!tree.swap_leaves("queue", "queue"));
        assert!(!tree.swap_leaves("queue", "nope"));
    }

    #[test]
    fn turning_two_columns_around_carries_each_width_with_its_pane() {
        // The browse tab: the artist list is the narrow column, the album wall the wide one.
        let mut tree = Tile::row(
            Sizing::Clamped {
                ratio: 0.70,
                min: 300.0,
                max: 9000.0,
            },
            Tile::leaf("artists"),
            Tile::leaf("albums"),
        );
        let before = tree.resolve(body(1600.0, 900.0));
        let artist_w = before[0].rect.w;
        let album_w = before[1].rect.w;
        assert!(album_w > artist_w, "the default: the wall is the wide column");
        assert!(tree.swap_columns("artists", "albums"));
        assert_eq!(tree.names(), vec!["albums", "artists"]);
        let after = tree.resolve(body(1600.0, 900.0));
        assert_eq!(after[0].name, "albums");
        assert_eq!(after[1].name, "artists");
        // Each pane keeps the width it had on the other side of the gap; the gap itself — the
        // seam — is the one thing that does not travel, so the pair can differ from its old
        // widths by exactly the seam.
        assert!((after[0].rect.w - album_w).abs() <= GEOM.pane_gap + 0.01);
        assert!((after[1].rect.w - artist_w).abs() <= GEOM.pane_gap + 0.01);
        assert!((after[0].rect.w + after[1].rect.w + GEOM.pane_gap - (1600.0 - 2.0 * GEOM.pad)).abs() < 0.01);
        // ...and turning them back is the same operation.
        assert!(tree.swap_columns("albums", "artists"));
        assert_eq!(tree.names(), vec!["artists", "albums"]);
        let back = tree.resolve(body(1600.0, 900.0));
        assert!((back[0].rect.w - artist_w).abs() <= GEOM.pane_gap + 0.01);
        assert!(!tree.swap_columns("artists", "nope"));
    }

    #[test]
    fn a_flip_across_a_nested_split_is_refused_rather_than_guessed() {
        // A tab whose split is nested: two list panes share the first column and the third pane
        // is the second — there is no single pair of columns to turn around.
        let mut tree = Tile::row(
            Sizing::Frame,
            Tile::row(
                Sizing::Clamped {
                    ratio: 0.82,
                    min: 160.0,
                    max: 9000.0,
                },
                Tile::leaf("library"),
                Tile::leaf("queue"),
            ),
            Tile::leaf("now"),
        );
        let before = tree.clone();
        assert!(!tree.swap_columns("queue", "now"));
        assert_eq!(tree, before);
        assert!(tree.swap_columns("library", "queue"));
        assert!(!tree.swap_columns("queue", "now"));
    }

    #[test]
    fn the_parent_split_is_the_one_whose_share_decides_the_pane() {
        let mut tree = Tile::row(Sizing::Frame, Tile::leaf("queue"), Tile::leaf("now"));
        assert!(tree.with_parent_split("now", |split| {
            split.sizing = Sizing::Clamped {
                ratio: 0.4,
                min: 0.0,
                max: 9000.0,
            };
            split.axis = Axis::Column;
        }));
        let placed = tree.resolve(body(1600.0, 900.0));
        assert_eq!(placed[1].rect.h, (900.0f32 * 0.4).clamp(0.0, 9000.0));
        assert!(!tree.with_parent_split("nope", |_| panic!("no split holds it")));
        let mut leaf = Tile::leaf("queue");
        assert!(!leaf.with_parent_split("queue", |_| panic!("a leaf has no split")));
    }

    #[test]
    fn a_direction_is_named_by_a_word_or_by_its_letter() {
        assert_eq!(Dir::parse("left"), Some(Dir::Left));
        assert_eq!(Dir::parse("h"), Some(Dir::Left));
        assert_eq!(Dir::parse("down"), Some(Dir::Down));
        assert_eq!(Dir::parse("j"), Some(Dir::Down));
        assert_eq!(Dir::parse("nope"), None);
    }

    #[test]
    fn a_focus_step_goes_to_the_pane_on_that_side() {
        let tree = Tile::row(
            Sizing::Frame,
            Tile::leaf("library"),
            Tile::row(
                Sizing::Clamped {
                    ratio: 0.5,
                    min: 0.0,
                    max: 9000.0,
                },
                Tile::leaf("preview"),
                Tile::leaf("now"),
            ),
        );
        let placed = tree.resolve(body(1600.0, 900.0));
        assert_eq!(
            neighbour(&placed, "library", Dir::Right).map(|p| p.name.as_str()),
            Some("preview")
        );
        assert_eq!(
            neighbour(&placed, "now", Dir::Left).map(|p| p.name.as_str()),
            Some("preview")
        );
        assert_eq!(neighbour(&placed, "library", Dir::Left), None);
        assert_eq!(neighbour(&placed, "nope", Dir::Right), None);
    }

    #[test]
    fn a_tree_survives_the_text_form() {
        let tree = Tile::row(
            Sizing::Frame,
            Tile::leaf("queue"),
            Tile::column(
                Sizing::Clamped {
                    ratio: 0.4,
                    min: 160.0,
                    max: 9000.0,
                },
                Tile::leaf("library"),
                Tile::leaf("now"),
            ),
        );
        let text = tree.to_text();
        assert_eq!(
            text,
            "(row frame (queue) (col share 0.4 160 9000 (library) (now)))"
        );
        assert_eq!(Tile::from_text(&text), Some(tree));
        // The hand-written form a person would edit: whitespace is not a contract.
        assert_eq!(
            Tile::from_text("( row   frame (queue)   (now) )"),
            Some(Tile::row(Sizing::Frame, Tile::leaf("queue"), Tile::leaf("now")))
        );
    }

    #[test]
    fn the_text_form_refuses_a_half_parsed_arrangement() {
        for bad in [
            "",
            "queue",
            "(queue",
            "(queue))",
            "(row frame (queue))",
            "(row frame (queue) (now) extra)",
            "(sideways frame (queue) (now))",
            "(row share x 160 9000 (a) (b))",
            "(row frame (a b) (c))",
            "(row frame () (c))",
        ] {
            assert_eq!(Tile::from_text(bad), None, "{bad:?} parses");
        }
    }

    #[test]
    fn the_seams_are_the_gaps_between_siblings_in_preorder() {
        let tree = Tile::row(Sizing::Frame, Tile::leaf("queue"), Tile::leaf("now"));
        let placed = tree.resolve(body(1600.0, 900.0));
        let seams = tree.seams(body(1600.0, 900.0));
        assert_eq!(seams.len(), 1);
        assert_eq!(seams[0].split, 0);
        assert_eq!(seams[0].axis, Axis::Row);
        // The strip sits between the two boxes, in their common row.
        assert!(seams[0].rect.x >= placed[0].rect.x + placed[0].rect.w - 1.0);
        assert!(seams[0].rect.x + seams[0].rect.w <= placed[1].rect.x + 1.0);
        assert_eq!(seams[0].rect.y, placed[0].rect.y);
        assert_eq!(seams[0].rect.h, placed[0].rect.h);
        // A single pane has no seam to grab.
        assert!(Tile::leaf("queue").seams(body(1600.0, 900.0)).is_empty());
    }

    #[test]
    fn the_seam_index_is_the_split_the_drag_moves() {
        let mut tree = Tile::row(
            Sizing::Frame,
            Tile::leaf("library"),
            Tile::row(
                Sizing::Clamped {
                    ratio: 0.5,
                    min: 0.0,
                    max: 9000.0,
                },
                Tile::leaf("preview"),
                Tile::leaf("now"),
            ),
        );
        // Pre-order: the outer split is 0, the inner one 1.
        let seams = tree.seams(body(1600.0, 900.0));
        assert_eq!(seams.len(), 2);
        assert_eq!(seams[0].split, 0);
        assert_eq!(seams[1].split, 1);
        // Moving the inner split's seam stacks its two panes instead of placing them side by side.
        tree.split_mut_by_index(1).expect("the inner split").axis = Axis::Column;
        let placed = tree.resolve(body(1600.0, 900.0));
        let preview = placed.iter().find(|p| p.name == "preview").expect("preview");
        let now = placed.iter().find(|p| p.name == "now").expect("now");
        assert_eq!(preview.rect.x, now.rect.x);
        assert!(preview.rect.y < now.rect.y);
        assert!(tree.split_mut_by_index(9).is_none());
    }
}
