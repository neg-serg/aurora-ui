// SPDX-License-Identifier: MPL-2.0
//! Layout: every node gets a rect, and every edge lands on a whole device pixel.
//!
//! The tree says *what* an element is; this module says *where* it is. Two rules shape the whole
//! file:
//!
//! 1. **The algorithm is taffy's, the boundary is ours.** Flexbox is written and tested elsewhere
//!    (`taffy 0.15`); what taffy must not decide is how a number becomes
//!    a pixel. Every rect it produces is snapped through [`snap`] before anything reads it, because
//!    the renderer draws hairlines and shares edges between neighbours — a fractional layout is how
//!    a 1 px border becomes a 2 px grey smear at 1.25 device scale.
//!
//! 2. **No node carries its own snapping.** Snapping lives here, once, after the whole tree is laid
//!    out. A leaf that rounded its own numbers would make two neighbours disagree about their shared
//!    edge by a pixel and nobody could tell which one was right.
//!
//! The alternative implementation in [`mod@reference`] is not dead code: it is the hand arithmetic the
//! app used before the tree, kept so the wrapper can be tested against it — and so a disagreement
//! names which side is wrong instead of being absorbed as rounding.

use taffy::geometry::MinMax;
use taffy::prelude::*;
use taffy::{AvailableSpace, TaffyTree};

use crate::theme::GEOM;
use crate::tree::{Align, Direction, LayoutSpec, Node, Rect, Tree};

/// Snap one coordinate to whole device pixels.
///
/// A logical unit is `scale` device pixels; rounding in device space and dividing back is what makes
/// a rect land on the same pixel grid the shader will sample, at 1x, at 1.25x and at 2x.
///
/// Snapping is what ships, unconditionally: it used to be switchable from outside the library
/// during the round that proved the tree against the hand-drawn path, and a switch that can turn a
/// *gate* green without touching the code is worse than no switch at all.
pub fn snap(value: f32, scale: f32) -> f32 {
    if scale <= 0.0 {
        return value;
    }
    (value * scale).round() / scale
}

fn snap_rect(rect: Rect, scale: f32) -> Rect {
    // The right and bottom edges are snapped from their own coordinates, not from `x + w`, so a box
    // that was 0.4 px wide does not become 0 px wide by accident; `w` is then recomputed from the
    // snapped edges and stays non-negative.
    let x = snap(rect.x, scale);
    let y = snap(rect.y, scale);
    let right = snap(rect.x + rect.w, scale);
    let bottom = snap(rect.y + rect.h, scale);
    Rect {
        x,
        y,
        w: (right - x).max(0.0),
        h: (bottom - y).max(0.0),
    }
}

fn dimension(value: Option<f32>) -> Dimension {
    match value {
        Some(v) => length(v),
        None => auto(),
    }
}

/// The same for a max size, whose taffy type is the `auto`-capable one: `None` is "no cap", not a
/// zero.
fn max_dimension(value: Option<f32>) -> LengthPercentageAuto {
    match value {
        Some(v) => LengthPercentageAuto::length(v),
        None => LengthPercentageAuto::auto(),
    }
}

/// One grid track. A fixed track is `minmax(px, px)` **on purpose**: `Single(length(px))` is not the same thing —
/// its minimum stays `auto`, so the content is allowed to shrink a "fixed" column, which is exactly how the first
/// attempt at the key table came out 31 px wide instead of 318.
fn grid_track(track: Option<f32>) -> TrackSizingFunction {
    match track {
        Some(px) => MinMax {
            min: MinTrackSizingFunction::from_length(px),
            max: MaxTrackSizingFunction::from_length(px),
        },
        None => MinMax {
            min: MinTrackSizingFunction::AUTO,
            max: MaxTrackSizingFunction::from_fr(1.0),
        },
    }
}

fn ta_style(spec: &LayoutSpec) -> Style {
    if let Some(grid) = spec.grid {
        // A grid container: the template is the document's claim and taffy keeps it. The flex properties stay at their
        // defaults — a node is one or the other, and mixing the two is how a layout becomes folklore.
        return Style {
            display: Display::Grid,
            // Cells fill their track on both axes: a grid item's default is `stretch`, but saying it means a document
            // never has to, and the first version here left it implicit and got content-sized cells in fixed tracks.
            align_items: AlignItems::STRETCH,
            justify_items: AlignItems::STRETCH,
            grid_template_columns: grid
                .tracks()
                .iter()
                .map(|track| GridTemplateComponent::Single(grid_track(*track)))
                .collect(),
            gap: taffy::Size {
                width: length(grid.column_gap),
                height: zero(),
            },
            size: Size {
                width: dimension(spec.width),
                height: dimension(spec.height),
            },
            max_size: Size {
                width: max_dimension(spec.max_width),
                height: max_dimension(None),
            },
            flex_grow: spec.grow,
            flex_shrink: if spec.width.is_some() || spec.height.is_some() {
                0.0
            } else {
                1.0
            },
            padding: match spec.pad {
                Some(p) => taffy::Rect {
                    left: length(p),
                    right: length(p),
                    top: length(p),
                    bottom: length(p),
                },
                None => taffy::Rect {
                    left: zero(),
                    right: zero(),
                    top: zero(),
                    bottom: zero(),
                },
            },
            ..Default::default()
        };
    }
    Style {
        size: Size {
            width: dimension(spec.width),
            height: dimension(spec.height),
        },
        // The cap the measure pass cannot express: a measured label writes its glyphs' width into
        // `width`, and a word longer than its row asks taffy for more room than the row has.
        max_size: Size {
            width: max_dimension(spec.max_width),
            height: max_dimension(None),
        },
        flex_grow: spec.grow,
        // An authored size is not a suggestion: a node that declares a width or a height keeps it,
        // and a container that is too small clips or overflows instead of quietly shrinking the
        // rows inside it. The alternative is what the library's viewport did — 15 rows of 52 inside
        // a 698 px box came out 46 px each, and every text baseline moved with them.
        flex_shrink: if spec.width.is_some() || spec.height.is_some() {
            0.0
        } else {
            1.0
        },
        flex_direction: match spec.direction {
            Direction::Row => FlexDirection::Row,
            Direction::Column => FlexDirection::Column,
        },
        padding: match spec.pad {
            Some(p) => taffy::Rect {
                left: length(p),
                right: length(p),
                top: length(p),
                bottom: length(p),
            },
            None => taffy::Rect {
                left: zero(),
                right: zero(),
                top: zero(),
                bottom: zero(),
            },
        },
        gap: taffy::Size {
            width: match spec.gap {
                Some(g) => length(g),
                None => zero(),
            },
            height: match spec.gap {
                Some(g) => length(g),
                None => zero(),
            },
        },
        margin: taffy::Rect {
            left: match spec.before {
                Some(b) => length(b),
                None => zero(),
            },
            // The "air" a node keeps after itself, expressed as a margin so taffy reserves the space
            // from the parent's total instead of the parent having to subtract it by hand.
            right: match spec.after {
                Some(a) => length(a),
                None => zero(),
            },
            top: match spec.top {
                Some(t) => length(t),
                None => zero(),
            },
            bottom: zero(),
        },
        // Children always stretch across the parent's cross axis. A label has no intrinsic size —
        // the tree does not measure text (that is the renderer's job, with the shaper) — so centring
        // it would give it a zero-height box. Stretched, it gets its row's height and the renderer
        // puts the glyphs on the baseline inside it.
        position: if spec.absolute {
            taffy::Position::Absolute
        } else {
            taffy::Position::Relative
        },
        justify_content: match spec.justify {
            Some(Align::End) => JustifyContent::FLEX_END,
            Some(Align::Middle) => JustifyContent::CENTER,
            Some(Align::Start) => JustifyContent::FLEX_START,
            None => JustifyContent::FLEX_START,
        },
        align_items: AlignItems::STRETCH,
        // A child of a grid says where it sits; a child of a flex row says nothing and these stay empty.
        grid_column: match spec.col {
            Some((start, span)) => Line {
                start: GridPlacement::from_line_index(start as i16),
                end: GridPlacement::from_span(span),
            },
            None => Line::default(),
        },
        grid_row: match spec.row_index {
            Some(row) => Line {
                start: GridPlacement::from_line_index(row as i16),
                end: GridPlacement::from_span(1),
            },
            None => Line::default(),
        },
        ..Default::default()
    }
}

/// Lay the tree out inside `extent` (logical units), snapping to `scale` device pixels per unit.
///
/// The root's rect is the whole extent. Every child gets its rect from the parent, so a node that
/// A taffy graph that survives between frames, keyed by the surface's name.
///
/// The first version built a whole `TaffyTree` per call — 29 times a frame, one per pane — and threw it away. That is
/// not only allocation: it makes every layout a full recompute, and it makes the ids meaningless across frames, so
/// nothing can be invalidated incrementally.
///
/// Now each surface owns an engine. A frame *syncs* the rebuilt tree into it: a node whose path is known and
/// whose style has not changed keeps its id and its cache; a node whose style changed is `mark_dirty`; a node that
/// disappeared is removed with its subtree. The rule of thumb is that the document is rebuilt every frame but almost
/// nothing in it changes, which is exactly the case incremental layout is for.
#[derive(Default)]
struct Engine {
    engine: TaffyTree<()>,
    nodes: std::collections::HashMap<crate::tree::NodePath, Slot>,
    epoch: u64,
    /// The root style last sent to taffy; an unchanged frame must not dirty the root subtree.
    root_style: Option<Style>,
}

/// One path's standing in the engine: its id, the style the style-cache saw last, and the children it was given.
struct Slot {
    id: NodeId,
    style: Style,
    children: Vec<crate::tree::NodePath>,
    seen: u64,
}

thread_local! {
    /// One engine per surface: `Doc::frame` passes the document's own name, so the queue, the wall
    /// and the settings screen keep their graph and their ids between frames. The first cut keyed
    /// this by the tree's root path, which every document builds as `<root>` — one engine for all
    /// of them, pruned to one pane on every call, so nothing incremental ever survived a frame.
    static ENGINES: std::cell::RefCell<
        std::collections::HashMap<String, Engine>,
    > = std::cell::RefCell::new(std::collections::HashMap::new());
}

/// Lay the tree out inside `extent` (logical units), snapping to `scale` device pixels per unit.
///
/// The root's rect is the whole extent. Every child gets its rect from the parent, so a node that
/// overhangs is a layout bug and not a rendering one.
pub fn layout(tree: &mut Tree, extent: (f32, f32), scale: f32) -> Result<(), LayoutProblem> {
    layout_as("", tree, extent, scale)
}

/// [`layout`] in the engine named `key`.
///
/// The key is the surface's own name — `Doc::frame` passes `Doc::name` — because a frame lays out a
/// fixed order of panes on one thread and a pane's tree is rebuilt from its document every frame.
/// The name is what keeps each document's graph, ids and dirty flags apart; the tree's root path
/// cannot, because every document builds it as `<root>`.
pub fn layout_as(key: &str, tree: &mut Tree, extent: (f32, f32), scale: f32) -> Result<(), LayoutProblem> {
    let scale = if scale > 0.0 { scale } else { 1.0 };
    ENGINES.with(|map| {
        let mut engines = map.borrow_mut();
        let engine = match engines.get_mut(key) {
            Some(engine) => engine,
            None => engines.entry(key.to_string()).or_default(),
        };
        let Engine {
            engine,
            nodes,
            epoch,
            root_style,
        } = engine;
        *epoch = epoch.wrapping_add(1);
        let current = *epoch;
        let root = sync(engine, nodes, &tree.root, None, current)?;
        // Remove what the frame no longer has: the paths present this frame are exactly the ones
        // synced with the current epoch, and a stale node left in the graph would keep taking part
        // in the layout of a tree it is not in.
        prune(engine, nodes, current);
        lay(engine, root, tree, extent, scale, root_style)
    })
}

#[cfg(test)]
fn engine_keys() -> Vec<String> {
    ENGINES.with(|map| map.borrow().keys().cloned().collect())
}

/// The pass itself: the root's box, the compute, and the write-back. Split out so the engine borrow stays in one place.
fn lay(
    engine: &mut TaffyTree<()>,
    root: NodeId,
    tree: &mut Tree,
    extent: (f32, f32),
    scale: f32,
    root_style_cache: &mut Option<Style>,
) -> Result<(), LayoutProblem> {
    // The frame *is* the root's box, whatever the root asked for: a column with no fixed size lays
    // out to zero, and a zero root makes every child zero too — a bug that would look like "nothing
    // renders" rather than like a layout mistake.
    let mut root_style = ta_style(&tree.root.layout);
    root_style.size = Size {
        width: length(extent.0.max(0.0)),
        height: length(extent.1.max(0.0)),
    };
    if root_style_cache.as_ref() != Some(&root_style) {
        engine
            .set_style(root, root_style.clone())
            .map_err(|e| LayoutProblem(format!("the root's style was refused: {e:?}")))?;
        *root_style_cache = Some(root_style);
    }
    // taffy rounds to whole *logical* units by default. That is wrong for us: at 1.25x and 2x a
    // device pixel is a fraction of a logical unit, so rounding here would forbid half-pixel
    // positions and then our own snap would have nothing left to do. Keep taffy fractional; the
    // device grid is applied once, in `snap_rect`.
    engine.disable_rounding();
    let available = Size {
        width: AvailableSpace::Definite(extent.0.max(0.0)),
        height: AvailableSpace::Definite(extent.1.max(0.0)),
    };
    engine
        .compute_layout(root, available)
        .map_err(|e| LayoutProblem(format!("the layout did not compute: {e:?}")))?;
    let ctx = Ctx { engine, scale };
    ctx.write(root, &mut tree.root, false, 0.0, 0.0)?;
    // Last, because a bar's column is its list's rect and the list may be written after the bar:
    // a document may author the bar above the list it belongs to.
    seat_bars(&mut tree.root, scale);
    Ok(())
}

/// Make the engine's graph match `node`, reusing ids: create what is new, mark what changed, and record the children.
fn sync(
    engine: &mut TaffyTree<()>,
    nodes: &mut std::collections::HashMap<crate::tree::NodePath, Slot>,
    node: &Node,
    parent: Option<NodeId>,
    epoch: u64,
) -> Result<NodeId, LayoutProblem> {
    let style = ta_style(&node.layout);
    // The id first, so the borrow of `nodes` ends before the children are walked.
    let (id, changed) = match nodes.get_mut(&node.path) {
        Some(slot) => {
            let id = slot.id;
            let changed = slot.style != style;
            slot.seen = epoch;
            (id, changed)
        }
        None => {
            let id = engine
                .new_leaf(style.clone())
                .map_err(|e| LayoutProblem(format!("a node was refused: {e:?}")))?;
            nodes.insert(
                node.path.clone(),
                Slot {
                    id,
                    style: style.clone(),
                    children: Vec::new(),
                    seen: epoch,
                },
            );
            (id, false)
        }
    };
    if changed {
        // The only invalidation taffy needs: a changed style, marked so the cache recomputes this subtree.
        engine
            .set_style(id, style.clone())
            .map_err(|e| LayoutProblem(format!("a style was refused: {e:?}")))?;
        if let Some(slot) = nodes.get_mut(&node.path) {
            slot.style = style;
        }
    }
    let _ = parent;
    let mut ids = Vec::with_capacity(node.children.len());
    for child in &node.children {
        ids.push(sync(engine, nodes, child, Some(id), epoch)?);
    }
    let stale = nodes.get(&node.path).is_some_and(|slot| {
        slot.children.len() != node.children.len()
            || slot
                .children
                .iter()
                .zip(&node.children)
                .any(|(path, child)| path.as_str() != child.path.as_str())
    });
    if stale {
        engine
            .set_children(id, &ids)
            .map_err(|e| LayoutProblem(format!("children were refused: {e:?}")))?;
        if let Some(slot) = nodes.get_mut(&node.path) {
            slot.children.clear();
            slot.children
                .extend(node.children.iter().map(|child| child.path.clone()));
        }
    }
    Ok(id)
}

/// Drop the paths this frame did not visit, so a subtree removed from the document stops counting.
fn prune(
    engine: &mut TaffyTree<()>,
    nodes: &mut std::collections::HashMap<crate::tree::NodePath, Slot>,
    epoch: u64,
) {
    let dead: Vec<crate::tree::NodePath> = nodes
        .iter()
        .filter(|(_, slot)| slot.seen != epoch)
        .map(|(path, _)| path.clone())
        .collect();
    for path in dead {
        if let Some(slot) = nodes.remove(&path) {
            let _ = engine.remove(slot.id);
        }
    }
}

/// What went wrong, said in a sentence: shown by the pane that asked, never swallowed.
///
/// A layout that does not compute used to leave every node with the rects of the previous frame — a frame that looks
/// frozen rather than broken, which is the worst failure mode a frame can have.
#[derive(Debug, Clone)]
pub struct LayoutProblem(pub String);

impl std::fmt::Display for LayoutProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for LayoutProblem {}

/// One layout pass's two constants: the engine and the device scale. Nine arguments became three plus two.
struct Ctx<'a> {
    engine: &'a TaffyTree<()>,
    scale: f32,
}

impl Ctx<'_> {
    /// Walk the tree and taffy's layout in lockstep, writing snapped absolute rects.
    fn write(
        &self,
        id: NodeId,
        node: &mut Node,
        centred_parent: bool,
        parent_exact_x: f32,
        parent_exact_y: f32,
    ) -> Result<(), LayoutProblem> {
        let laid = self
            .engine
            .layout(id)
            .map_err(|e| LayoutProblem(format!("a node has no computed box: {e:?}")))?;
        let scale = self.scale;
        // A child of a centred block starts where the leftover space splits — and half a pixel there is
        // what makes a stack of centred lines look like it is swaying. The frame's own centred blocks
        // round that edge to a whole logical unit, so the same rule lives here rather than in every
        // document that centres something.
        let centred = centred_parent;
        let relative = Rect {
            x: laid.location.x,
            y: if centred {
                laid.location.y.round()
            } else {
                laid.location.y
            },
            w: laid.size.width,
            h: laid.size.height,
        };
        // A bar takes no column from its own box: its column is its list's, and that is written by
        // `seat_bars` once the whole tree has rects — a bar may be authored above the list it names,
        // so the box taffy gave it here is only what keeps it out of the flow. Nothing in a document
        // says where a bar lives or how tall a grab is.
        // Two boxes from one solution: the snapped one plates are drawn on, and the exact one glyphs and
        // pictures are placed from. They differ by less than half a device pixel and that is the point —
        // a surface has an edge to keep crisp, a letterform does not.
        // The exact box is derived from the parent's *exact* origin, not its snapped one: a child of a
        // node that sits on a fraction of a pixel is off that fraction too, and inheriting the parent's
        // snapped origin would quietly round it away.
        let exact = Rect {
            x: parent_exact_x + relative.x,
            y: parent_exact_y + relative.y,
            w: relative.w,
            h: relative.h,
        };
        node.rect_exact = exact;
        node.rect = snap_rect(exact, scale);
        let (own_exact_x, own_exact_y) = (exact.x, exact.y);
        // Children are placed from this node's **exact** origin, not its snapped one: a child of a node that sits on
        // a fraction of a pixel is off that fraction too, and inheriting the snapped origin would quietly round the
        // fraction away — which is how a column of snaps turns into a one-pixel drift down a list.
        let mut index = 0;
        for child in node.children.iter_mut() {
            let child_id = child_id(self.engine, id, index);
            if let Some(child_id) = child_id {
                let centred = matches!(
                    node.layout.justify,
                    Some(crate::tree::Align::Middle) | Some(crate::tree::Align::End)
                );
                self.write(child_id, child, centred, own_exact_x, own_exact_y)?;
            }
            index += 1;
        }
        Ok(())
    }
}

fn child_id(engine: &TaffyTree<()>, parent: NodeId, index: usize) -> Option<NodeId> {
    engine.children(parent).ok()?.get(index).copied()
}

/// The smallest grab a bar draws, as a share of its track: a list of sixteen thousand tracks still
/// shows something to hold on to, and the number is the one the four bindings each carried.
pub const MIN_GRAB: f32 = 0.05;

/// The thumb inside the track's column: as tall as the visible share of the list and as far down as
/// the camera has gone along what is left of the travel.
///
/// `track` is the column `seat_bars` derived from the list's rect — the column, not the grab — so
/// the engine says where the bar lives and how much of it the grab fills. `share` and `pos` come from
/// the model already in 0..1; they are clamped here anyway, because a bar that ran off its own column
/// would be a model bug drawn as a layout one.
fn thumb(track: Rect, bar: &crate::tree::Bar) -> Rect {
    let share = bar.share.clamp(MIN_GRAB, 1.0);
    let h = track.h * share;
    Rect {
        y: track.y + bar.pos.clamp(0.0, 1.0) * (track.h - h).max(0.0),
        h,
        ..track
    }
}

/// The `pos` a hand at `y` names inside a bar's `track`: the thumb's **centre** is put under the
/// finger, which is what makes a drag read as holding the list where the hand is, and the ends are
/// the list's ends rather than a miss.
///
/// The same arithmetic `thumb` draws with, so the plate under the hand and the position the hand
/// asks for cannot disagree: a bar whose grab used a different share would jump the list by the
/// difference every time it was touched.
pub fn bar_pos_at(track: Rect, share: f32, y: f32) -> f32 {
    let h = track.h * share.clamp(MIN_GRAB, 1.0);
    let travel = (track.h - h).max(0.0);
    if travel <= 0.0 {
        return 0.0;
    }
    ((y - track.y - h * 0.5) / travel).clamp(0.0, 1.0)
}

/// Give every bar the column of the list it names.
///
/// A `bar="<collection>"` node is placed **against its list**, not by the document: the left edge is
/// the list's right edge less `GEOM.bar_inset`, the width is `GEOM.bar_w`, and the top and the
/// height are the list's own. A document that still authors
/// `left`/`top`/`width`/`height` on a bar says nothing: this pass overwrites them.
///
/// The list is found by the collection name, not by the path: `bar="rows"` and `<list scroll="rows">`
/// are the two halves of one claim, and `build` has already refused a bar that names a list this
/// document does not have (`build::check_bars`).
fn seat_bars(node: &mut Node, scale: f32) {
    // The names are owned because the map outlives the immutable walk that fills it: the second
    // pass needs `&mut Node`, and a `&str` borrowed from a node would still be alive then. One short
    // string per list per frame — measured against a tree walk, it is nothing.
    let mut lists: std::collections::HashMap<String, Rect> = std::collections::HashMap::new();
    collect_lists(node, &mut lists);
    if lists.is_empty() {
        return;
    }
    seat(node, &lists, scale);
}

fn collect_lists(node: &Node, lists: &mut std::collections::HashMap<String, Rect>) {
    if let Some(collection) = node.props.scroll.as_deref() {
        // The *exact* rect: the column is derived from the list's own box, and snapping it here and
        // then snapping the result again would round twice for no reason.
        lists.insert(collection.to_string(), node.rect_exact);
    }
    for child in &node.children {
        collect_lists(child, lists);
    }
}

fn seat(node: &mut Node, lists: &std::collections::HashMap<String, Rect>, scale: f32) {
    if let Some(bar) = node.props.bar.as_ref() {
        if let Some(list) = lists.get(bar.collection.as_str()) {
            let track = Rect {
                x: list.x + list.w - GEOM.bar_inset,
                y: list.y,
                w: GEOM.bar_w,
                h: list.h,
            };
            // The node's own rect *is* the grab: a bar paints one plate, and where inside the column
            // it goes is the model's `share`/`pos` read through `thumb`. A bar has no children (it is
            // a plate), so nothing below it has to be moved out of the box it was authored with.
            node.rect_exact = thumb(track, bar);
            node.rect = snap_rect(node.rect_exact, scale);
        }
    }
    for child in node.children.iter_mut() {
        seat(child, lists, scale);
    }
}

/// Move every rect by `(dx, dy)` — what a pane does when its tree was laid out in its own origin and
/// then placed in the frame. Snapping is *not* redone: the offsets are whole device pixels by
/// construction (a pane's origin comes from the same grid), and re-snapping here would move a child
/// off the edge its parent already snapped to.
pub fn translate(tree: &mut Tree, dx: f32, dy: f32) {
    tree.for_each_mut(&mut |node| {
        node.rect.x += dx;
        node.rect.y += dy;
        node.rect_exact.x += dx;
        node.rect_exact.y += dy;
        // A projected face's corners are authored in the same space as its node — the pane's own
        // origin — so they travel with it. Anything else would need the renderer to know the pane's
        // position, which is exactly the arithmetic the tree exists to hold.
        if let Some(face) = node.props.quad.as_mut() {
            for corner in &mut face.corners {
                corner[0] += dx;
                corner[1] += dy;
            }
        }
    });
}

/// The hand arithmetic a host application used before the tree, kept as the reference the wrapper
/// is tested against.
///
/// It is deliberately the *old* code, including the original defect: the title column is
/// `reference::title_box`, which subtracts the duration width but not the air beside it nor the
/// row inset, and therefore overlaps the duration column by 18 px at 1440. The test that compares
/// the two implementations asserts the numbers *and* asserts the disagreement, so that the day
/// somebody "fixes" the reference by widening the wrapper's tolerance, the failure says which side
/// changed.
pub mod reference {
    use super::*;

    /// The queue row, as the original host code computed it: pane inset + gutter + gap for the
    /// text column, the duration column right-aligned with 12 px of air, and a title box that forgot
    /// both.
    pub struct QueueRow {
        pub row: Rect,
        pub text: Rect,
        pub dur: Rect,
    }

    pub fn queue_row(
        pane_x: f32,
        pane_w: f32,
        row_inset: f32,
        gutter: f32,
        gap: f32,
        air: f32,
        dur_w: f32,
        row_h: f32,
    ) -> QueueRow {
        let text_x = pane_x + row_inset + gutter + gap;
        QueueRow {
            row: Rect::new(
                pane_x + row_inset,
                0.0,
                (pane_w - row_inset * 2.0).max(0.0),
                row_h,
            ),
            text: Rect::new(text_x, 0.0, pane_w - (text_x - pane_x) - dur_w, row_h),
            dur: Rect::new(pane_x + pane_w - row_inset - air - dur_w, 0.0, dur_w, row_h),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::{Bar, Kind, NodePath};

    fn node(path: &str, kind: Kind) -> Node {
        Node::new(NodePath::new(path), kind)
    }

    #[test]
    fn a_coordinate_lands_on_the_device_grid() {
        assert_eq!(snap(10.4, 1.0), 10.0);
        assert_eq!(snap(10.6, 1.0), 11.0);
        assert!((snap(9.6, 1.25) - 9.6).abs() < 1e-5, "12 device pixels exactly");
        assert!(
            (snap(10.2, 1.25) - 10.4).abs() < 1e-5,
            "12.75 device -> 13 -> 10.4"
        );
        // Zero or negative scale is no grid at all.
        assert_eq!(snap(3.3, 0.0), 3.3);
        assert_eq!(snap(-3.3, -1.0), -3.3);
    }

    #[test]
    fn a_column_stacks_its_rows_and_every_edge_lands_on_the_grid() {
        let mut root = node("", Kind::Pane);
        root.layout = LayoutSpec::column();
        root.rect = Rect::new(0.0, 0.0, 300.0, 200.0);
        let mut first = node("a", Kind::Row);
        first.layout = LayoutSpec::row(50.0);
        let mut second = node("b", Kind::Row);
        second.layout = LayoutSpec::row(30.0);
        root.children = vec![first, second];
        let mut tree = Tree::new(root);
        layout(&mut tree, (300.0, 200.0), 1.0).expect("layout");
        assert_eq!(tree.find("a").expect("a").rect, Rect::new(0.0, 0.0, 300.0, 50.0));
        assert_eq!(tree.find("b").expect("b").rect, Rect::new(0.0, 50.0, 300.0, 30.0));
        // At 1.25x a device pixel is a fraction of a logical unit, and every edge is on that grid.
        layout(&mut tree, (300.0, 200.0), 1.25).expect("layout");
        for node in tree.walk() {
            for value in [node.rect.x, node.rect.y, node.rect.right(), node.rect.bottom()] {
                let device = value * 1.25;
                assert!(
                    (device - device.round()).abs() < 1e-3,
                    "{value} is off the 1.25x grid"
                );
            }
        }
    }

    #[test]
    fn translate_moves_both_rects_without_resnapping() {
        let mut root = node("", Kind::Pane);
        root.rect = Rect::new(0.0, 0.0, 100.0, 100.0);
        let mut row = node("a", Kind::Row);
        row.rect = Rect::new(0.0, 0.0, 10.0, 10.0);
        row.rect_exact = Rect::new(0.4, 0.6, 10.0, 10.0);
        root.children = vec![row];
        let mut tree = Tree::new(root);
        translate(&mut tree, 5.0, 7.0);
        let row = tree.find("a").expect("a");
        assert_eq!(row.rect, Rect::new(5.0, 7.0, 10.0, 10.0));
        assert_eq!(row.rect_exact, Rect::new(5.4, 7.6, 10.0, 10.0));
    }

    #[test]
    fn the_thumb_is_the_share_of_the_track_at_the_camera() {
        let track = Rect::new(10.0, 20.0, 4.0, 100.0);
        let bar = |share: f32, pos: f32| Bar {
            collection: "rows".to_string(),
            share,
            pos,
        };
        assert_eq!(thumb(track, &bar(0.5, 0.0)), Rect::new(10.0, 20.0, 4.0, 50.0));
        assert_eq!(thumb(track, &bar(0.5, 1.0)), Rect::new(10.0, 70.0, 4.0, 50.0));
        // The share never falls below the minimum grab; the camera is clamped to 0..1.
        let tiny = thumb(track, &bar(0.0, 0.5));
        assert!((tiny.h - 100.0 * MIN_GRAB).abs() < 1e-6, "{}", tiny.h);
        assert_eq!(thumb(track, &bar(0.5, 2.0)), thumb(track, &bar(0.5, 1.0)));
        assert_eq!(thumb(track, &bar(0.5, -1.0)), thumb(track, &bar(0.5, 0.0)));
    }

    #[test]
    fn the_hand_arithmetic_keeps_its_documented_overlap() {
        let row = reference::queue_row(0.0, 1440.0, 6.0, 20.0, 8.0, 12.0, 60.0, 52.0);
        assert_eq!(row.row, Rect::new(6.0, 0.0, 1428.0, 52.0));
        assert_eq!(row.text.x, 34.0);
        assert_eq!(row.text.w, 1440.0 - 34.0 - 60.0);
        assert_eq!(row.dur, Rect::new(1362.0, 0.0, 60.0, 52.0));
        // The title box forgot the air and the inset: at 1440 it overlaps the duration column by
        // their sum. The reference is the *old* code, and this is the original defect.
        assert_eq!(row.text.right() - row.dur.x, 18.0);
    }

    /// Two surfaces do not share a graph: the key is the document's name, not the root path every
    /// document builds as `<root>`.
    #[test]
    fn two_surfaces_keep_their_own_engine() {
        let mut first = node("", Kind::Pane);
        first.layout = LayoutSpec::column();
        let mut first = Tree::new(first);
        let mut second = node("", Kind::Pane);
        second.layout = LayoutSpec::column();
        let mut second = Tree::new(second);
        layout_as("surface-one", &mut first, (100.0, 100.0), 1.0).expect("the first surface");
        layout_as("surface-two", &mut second, (100.0, 100.0), 1.0).expect("the second surface");
        let keys = engine_keys();
        assert!(keys.iter().any(|key| key == "surface-one"), "{keys:?}");
        assert!(keys.iter().any(|key| key == "surface-two"), "{keys:?}");
    }
}
