// SPDX-License-Identifier: MPL-2.0
//! Events against the tree: the pointer can only hit what was rendered.
//!
//! Before the tree, "what is under the pointer" was a second implementation of the layout: a
//! `Vec<HitArea>` pushed next to the draw calls, rebuilt every frame, and kept in sync with the
//! drawing code by hand. Two layouts that must agree are two layouts that will eventually disagree,
//! and nothing could say which one was right.
//!
//! Now there is one: the laid-out tree. A hit test walks it back to front — the last node painted is
//! the first one the pointer meets — and returns the *deepest* node whose rect contains the point.
//! A parent is still reachable, because it is an ancestor of the hit node; a hidden node is not,
//! because it was not painted.
//!
//! Keys are not here on purpose: a key is not a coordinate, and its mapping belongs to the binary
//! (`KeyHint` → action) where the model is. This module answers "which node", and hovers by writing
//! one flag on the tree.

use crate::tree::{Node, NodePath, Rect, Tree};

/// What the pointer did.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pointer {
    Moved { x: f32, y: f32 },
    Pressed { x: f32, y: f32 },
    Released { x: f32, y: f32 },
}

/// The result of one pointer event.
#[derive(Clone, Debug, PartialEq)]
pub struct Outcome {
    /// The deepest node under the pointer, if any. For a press or a release this is the target.
    pub hit: Option<NodePath>,
    /// The nearest ancestor (or the node itself) that declared itself interactive, if any — this is
    /// what a click becomes, so a click on a row's title still addresses the row.
    pub target: Option<NodePath>,
}

impl Outcome {
    pub fn none() -> Outcome {
        Outcome {
            hit: None,
            target: None,
        }
    }
}

/// Whether a node may be hit at all: painted, with area, and not hidden.
fn hittable(node: &Node) -> bool {
    if node.state.hidden || node.rect.is_empty() {
        return false;
    }
    // A bare `pane` is a *layout* box: it paints no plate and reacts to nothing, so it must not
    // swallow a hit meant for what is behind it. This is not a detail — the card's root is a
    // frame-sized bare pane, and while it was hittable every click anywhere in the frame landed on
    // the card and reached neither the seek bar nor the rows under it.
    //
    // A bare `list` is the same kind of box. The settings screen's absolutely placed choices list
    // covers the whole rows band while only its chips are drawn at two positions; with the list
    // hit-testable, every click on a fallback skin row landed on the list and never reached the
    // row. A list with a surface (a plate behind the rows) is visible and therefore takes the
    // pointer, exactly like a pane.
    if matches!(node.kind, crate::tree::Kind::Pane | crate::tree::Kind::List) {
        return node.style.surface.is_some() || node.style.shadow.is_some();
    }
    true
}

/// The deepest node under `(x, y)`, walking back to front so a child wins over its parent.
pub fn hit_test(tree: &Tree, x: f32, y: f32) -> Option<&Node> {
    fn visit<'a>(node: &'a Node, x: f32, y: f32) -> Option<&'a Node> {
        if !node.rect.contains(x, y) || node.state.hidden {
            return None;
        }
        // Children are painted after their parent, so they are asked first.
        for child in node.children.iter().rev() {
            if let Some(hit) = visit(child, x, y) {
                return Some(hit);
            }
        }
        if hittable(node) {
            Some(node)
        } else {
            None
        }
    }
    visit(&tree.root, x, y)
}

/// The nearest ancestor of `path` (itself included) that is `focusable` — the node a click or a key
/// addresses rather than the label it happened to land on.
pub fn interactive(tree: &Tree, path: &NodePath) -> Option<NodePath> {
    fn is_ancestor(candidate: &str, target: &str) -> bool {
        if candidate.is_empty() {
            return true;
        }
        target == candidate
            || target
                .strip_prefix(candidate)
                .is_some_and(|rest| rest.starts_with('.') || rest.starts_with('['))
    }
    fn visit(node: &Node, target: &str, best: &mut Option<NodePath>) {
        if node.state.focusable && is_ancestor(node.path.as_str(), target) {
            *best = Some(node.path.clone());
        }
        for child in &node.children {
            visit(child, target, best);
        }
    }
    let mut best = None;
    visit(&tree.root, path.as_str(), &mut best);
    best
}

/// Handle one pointer event: hover state is written onto the tree, and the outcome names the node.
///
/// Hover is *stored*, not derived: a renderer reads `state.hovered`, so "what is hovered" and "what
/// is painted as hovered" cannot disagree. Exactly one node carries the flag after the call, which is
/// cheaper to assert than to hope for.
pub fn dispatch(tree: &mut Tree, pointer: Pointer) -> Outcome {
    let (x, y) = match pointer {
        Pointer::Moved { x, y } | Pointer::Pressed { x, y } | Pointer::Released { x, y } => (x, y),
    };

    // Clear the previous hover and find the new hit in one traversal; the flag is written on the
    // hit node as it is found, so no second path lookup is needed.
    let mut hit_path = None;
    hover_and_hit(&mut tree.root, x, y, true, &mut hit_path);

    let target = hit_path.as_ref().and_then(|path| interactive(tree, path));
    Outcome {
        hit: hit_path,
        target: match pointer {
            Pointer::Moved { .. } => target,
            Pointer::Pressed { .. } | Pointer::Released { .. } => target,
        },
    }
}

fn hover_and_hit(node: &mut Node, x: f32, y: f32, allow_hit: bool, hovered: &mut Option<NodePath>) -> bool {
    node.state.hovered = false;
    let inside = allow_hit && !node.state.hidden && node.rect.contains(x, y);
    let mut found = false;
    for child in node.children.iter_mut().rev() {
        if hover_and_hit(child, x, y, inside && !found, hovered) {
            found = true;
        }
    }
    if inside && !found && hittable(node) {
        node.state.hovered = true;
        *hovered = Some(node.path.clone());
        return true;
    }
    found
}

/// Whether a rect is under the pointer — exported because tests and the binary both ask.
pub fn contains(rect: Rect, x: f32, y: f32) -> bool {
    rect.contains(x, y)
}

// ---------------------------------------------------------------- the wheel and the drag

/// One wheel step, in logical units: how far the hand has to travel before a list moves by a row.
///
/// Thirty is not the row pitch (52): a wheel notch is a gesture, not a distance, and a trackpad's
/// two-finger swipe is a distance. One number for both, so a flick and a swipe agree about what
/// "one step" means.
pub const WHEEL_STEP: f32 = 30.0;

/// A wheel that survives a trackpad.
///
/// Wayland delivers a swipe as `PixelDelta` in 5–20 px steps, and a list that steps by
/// `(delta / 30) as i32` truncates every one of them to zero: a slow swipe does nothing at all and a
/// fast flick jumps. The remainder is what the hand has already travelled and not yet spent, so it
/// is kept between events and only whole steps are returned.
#[derive(Clone, Copy, Debug, Default)]
pub struct WheelScroll {
    rest_x: f32,
    rest_y: f32,
}

impl WheelScroll {
    /// Feed one event (logical units) and take the whole steps it completed.
    pub fn feed(&mut self, dx: f32, dy: f32) -> (i32, i32) {
        self.rest_x += dx;
        self.rest_y += dy;
        let steps_x = (self.rest_x / WHEEL_STEP).trunc() as i32;
        let steps_y = (self.rest_y / WHEEL_STEP).trunc() as i32;
        self.rest_x -= steps_x as f32 * WHEEL_STEP;
        self.rest_y -= steps_y as f32 * WHEEL_STEP;
        (steps_x, steps_y)
    }

    /// Forget the travel so far — a new gesture does not inherit a fumbled one.
    pub fn reset(&mut self) {
        *self = WheelScroll::default();
    }
}

/// How far the pointer has to travel before a press becomes a drag: below it a click is a click.
pub const DRAG_THRESHOLD: f32 = 4.0;

/// Drag-to-reorder in a list.
///
/// A press remembers the row and where it started; the pointer has to travel [`DRAG_THRESHOLD`]
/// before the drag is armed (so a click still selects), and the release reports *one* move — the row
/// it started on and the row it is over — which is the same `move` the keys send. The cursor follows
/// the dragged row, because a drag that leaves the keyboard on the row it started from is a drag the
/// reader cannot see the result of.
#[derive(Clone, Copy, Debug, Default)]
pub struct Drag {
    from: Option<usize>,
    origin_y: f32,
    armed: bool,
    over: Option<usize>,
}

impl Drag {
    pub fn press(&mut self, row: usize, y: f32) {
        self.from = Some(row);
        self.origin_y = y;
        self.armed = false;
        self.over = None;
    }

    /// The pointer moved: once armed, the row it is over — and nothing at all before that.
    pub fn moved(&mut self, y: f32, row_h: f32) -> Option<usize> {
        let from = self.from?;
        if !self.armed && (y - self.origin_y).abs() < DRAG_THRESHOLD {
            return None;
        }
        self.armed = true;
        let delta = ((y - self.origin_y) / row_h.max(1.0)).round() as i32;
        let to = (from as i32 + delta).max(0) as usize;
        self.over = Some(to);
        Some(to)
    }

    /// The button came up: one move, or nothing when the drag never armed or went nowhere.
    pub fn release(&mut self) -> Option<(usize, usize)> {
        let from = self.from.take()?;
        let armed = self.armed;
        let over = self.over.take();
        self.armed = false;
        match over {
            Some(to) if armed && to != from => Some((from, to)),
            _ => None,
        }
    }

    pub fn armed(&self) -> bool {
        self.armed
    }
}

/// The position a node's path names inside a collection, if it names one.
///
/// This is what turns a hit into a selection: the tree knows *where* the pointer landed
/// (`rows.row[3]`, `rows.cell[7]`, `rows.row[2].index`), and the caller knows what that position
/// means (the third visible queue row, the seventh cell of the wall). Keeping the parse here rather
/// than in the app is what makes it testable without a model.
///
/// The deepest node wins in a hit test, so a path may go on past the row: `rows.row[2].index` is
/// row 2, and the caller does not have to care which child was under the finger.
pub fn row_index(path: &str) -> Option<usize> {
    let mut parts = path.split('.');
    while let Some(part) = parts.next() {
        // `row[N]` and `cell[N]` are the two collections that stand for model rows: a list of rows
        // and the wall's flat list of cells. `tab[N]` is the third: an overlay's section chips are
        // rows of a sort themselves, and without it `("settings", Some(pos)) if path.contains(".tab[")`
        // could never match — a click on a settings tab fell through to the pane behind the scrim.
        // `choice[N]` is the settings tab's flat collection of value buttons: the document places
        // them absolutely, so `choice[2]` is the button the frame drew second, which is exactly
        // the index `settings_buttons` holds. Without it a phone's tap on a chip answered nothing.
        // `field[N]` is the third form of the same thing: the tag editor and the headphones panel
        // draw their rows as `<row id="field">`, so a form's row has no `row[` to parse and the
        // phone's editor answered nothing (found by composing the form and asking for its hits).
        for prefix in ["row[", "cell[", "tab[", "choice[", "field["] {
            if let Some(rest) = part.strip_prefix(prefix) {
                let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
                if !digits.is_empty() {
                    return digits.parse().ok();
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::Kind;

    fn pane(rect: Rect) -> Node {
        let mut node = Node::new(NodePath::root(), Kind::Pane);
        node.rect = rect;
        node
    }

    fn node(path: &str, kind: Kind, rect: Rect) -> Node {
        let mut node = Node::new(NodePath::new(path), kind);
        node.rect = rect;
        node
    }

    fn tree(root: Node) -> Tree {
        Tree::new(root)
    }

    #[test]
    fn a_bare_pane_is_not_hit_but_a_surface_or_a_child_is() {
        // A bare pane is a layout box: it must not swallow the pointer.
        let mut root = pane(Rect::new(0.0, 0.0, 100.0, 100.0));
        assert!(hit_test(&tree(root.clone()), 5.0, 5.0).is_none());
        // A pane that paints a surface takes the pointer.
        root.style.surface = Some("panel");
        assert_eq!(
            hit_test(&tree(root.clone()), 5.0, 5.0).map(|node| node.path.as_str()),
            Some("")
        );
        // A child is hittable even with no fill of its own.
        let mut root = pane(Rect::new(0.0, 0.0, 100.0, 100.0));
        root.push(node("a", Kind::Label, Rect::new(0.0, 0.0, 50.0, 50.0)));
        assert_eq!(
            hit_test(&tree(root), 5.0, 5.0).map(|node| node.path.as_str()),
            Some("a")
        );
        assert!(contains(Rect::new(0.0, 0.0, 10.0, 10.0), 0.0, 0.0));
        assert!(!contains(Rect::new(0.0, 0.0, 10.0, 10.0), 10.1, 0.0));
    }

    #[test]
    fn the_deepest_painted_node_wins_and_hidden_or_empty_ones_do_not() {
        let mut root = pane(Rect::new(0.0, 0.0, 100.0, 100.0));
        root.style.surface = Some("panel");
        let mut hidden = node("rows.row[1]", Kind::Row, Rect::new(0.0, 20.0, 100.0, 20.0));
        hidden.state.hidden = true;
        let empty = node("rows.row[2]", Kind::Row, Rect::new(0.0, 40.0, 0.0, 0.0));
        root.children = vec![
            node("rows.row[0]", Kind::Row, Rect::new(0.0, 0.0, 100.0, 20.0)),
            hidden,
            empty,
        ];
        let tree = tree(root);
        assert_eq!(
            hit_test(&tree, 5.0, 10.0).map(|node| node.path.as_str()),
            Some("rows.row[0]")
        );
        // The hidden row falls through to the pane under it; the empty one is never hit.
        assert_eq!(
            hit_test(&tree, 5.0, 25.0).map(|node| node.path.as_str()),
            Some("")
        );
        assert_eq!(
            hit_test(&tree, 5.0, 45.0).map(|node| node.path.as_str()),
            Some("")
        );
        assert!(hit_test(&tree, 500.0, 500.0).is_none());
    }

    #[test]
    fn a_bare_list_does_not_swallow_the_row_under_it() {
        let mut root = pane(Rect::new(0.0, 0.0, 100.0, 100.0));
        root.style.surface = Some("panel");
        let row = node("rows.row[0]", Kind::Row, Rect::new(0.0, 0.0, 100.0, 20.0));
        // The choices list is painted after the rows and spans the same band; only its chips
        // are drawn, but the bare container used to take every point in it.
        let list = node("choices", Kind::List, Rect::new(0.0, 0.0, 100.0, 20.0));
        root.children = vec![row, list];
        assert_eq!(
            hit_test(&tree(root), 5.0, 5.0).map(|node| node.path.as_str()),
            Some("rows.row[0]")
        );
        // A list with a visible surface is a thing the pointer can hit.
        let mut root = pane(Rect::new(0.0, 0.0, 100.0, 100.0));
        let mut list = node("choices", Kind::List, Rect::new(0.0, 0.0, 100.0, 20.0));
        list.style.surface = Some("choice.wash");
        root.children = vec![list];
        assert_eq!(
            hit_test(&tree(root), 5.0, 5.0).map(|node| node.path.as_str()),
            Some("choices")
        );
    }

    #[test]
    fn interactive_climbs_to_the_focusable_ancestor() {
        let mut root = pane(Rect::new(0.0, 0.0, 100.0, 100.0));
        let mut row = node("rows.row[0]", Kind::Row, Rect::new(0.0, 0.0, 100.0, 20.0));
        row.state.focusable = true;
        row.push(node(
            "rows.row[0].title",
            Kind::Label,
            Rect::new(0.0, 0.0, 100.0, 20.0),
        ));
        root.push(row);
        let tree = tree(root);
        let label = NodePath::new("rows.row[0].title");
        assert_eq!(
            interactive(&tree, &label),
            Some(NodePath::new("rows.row[0]")),
            "a click on the title addresses the row"
        );
        assert_eq!(
            interactive(&tree, &NodePath::new("rows.row[0]")),
            Some(NodePath::new("rows.row[0]"))
        );
        assert_eq!(interactive(&tree, &NodePath::new("missing")), None);
    }

    #[test]
    fn dispatch_stores_the_hover_on_exactly_one_node() {
        let mut root = pane(Rect::new(0.0, 0.0, 100.0, 100.0));
        let mut row = node("rows.row[0]", Kind::Row, Rect::new(0.0, 0.0, 100.0, 20.0));
        row.state.focusable = true;
        root.push(row);
        let mut tree = tree(root);
        let outcome = dispatch(&mut tree, Pointer::Moved { x: 5.0, y: 10.0 });
        assert_eq!(
            outcome.hit.as_ref().map(|path| path.as_str()),
            Some("rows.row[0]")
        );
        assert_eq!(
            outcome.target.as_ref().map(|path| path.as_str()),
            Some("rows.row[0]")
        );
        let hovered: Vec<&str> = tree
            .walk()
            .iter()
            .filter(|node| node.state.hovered)
            .map(|node| node.path.as_str())
            .collect();
        assert_eq!(hovered, vec!["rows.row[0]"], "exactly one node carries it");
        // Out of the tree: no hit, and the old hover is cleared.
        let outcome = dispatch(&mut tree, Pointer::Moved { x: 500.0, y: 500.0 });
        assert_eq!(outcome, Outcome::none());
        assert!(tree.walk().iter().all(|node| !node.state.hovered));
        // A press and a release report the same target.
        for pointer in [
            Pointer::Pressed { x: 5.0, y: 10.0 },
            Pointer::Released { x: 5.0, y: 10.0 },
        ] {
            assert_eq!(
                dispatch(&mut tree, pointer)
                    .target
                    .map(|path| path.as_str().to_string()),
                Some("rows.row[0]".to_string())
            );
        }
    }

    #[test]
    fn the_wheel_spends_only_whole_steps_and_keeps_the_rest() {
        let mut wheel = WheelScroll::default();
        // A trackpad's 10 px steps are not a step until they add up.
        assert_eq!(wheel.feed(0.0, 10.0), (0, 0));
        assert_eq!(wheel.feed(0.0, 10.0), (0, 0));
        assert_eq!(wheel.feed(0.0, 10.0), (0, 1), "a slow swipe reaches one step");
        assert_eq!(wheel.feed(0.0, 75.0), (0, 2), "a fast one takes two and keeps 15");
        assert_eq!(wheel.feed(0.0, -15.0), (0, 0), "the remainder is kept");
        // The axes are independent, and a reset forgets the travel.
        let mut wheel = WheelScroll::default();
        assert_eq!(wheel.feed(-35.0, 0.0), (-1, 0));
        wheel.reset();
        assert_eq!(wheel.feed(29.0, 0.0), (0, 0));
    }

    #[test]
    fn a_drag_arms_after_the_threshold_and_reports_one_move() {
        let mut drag = Drag::default();
        drag.press(3, 100.0);
        assert_eq!(drag.moved(102.0, 20.0), None, "below the threshold it is a click");
        assert!(!drag.armed());
        assert_eq!(drag.moved(105.0, 20.0), Some(3), "armed over its own row");
        assert!(drag.armed());
        assert_eq!(drag.moved(142.0, 20.0), Some(5));
        assert_eq!(drag.release(), Some((3, 5)));
        assert_eq!(drag.release(), None, "one move per drag");
        // A click that never armed sends nothing.
        let mut drag = Drag::default();
        drag.press(3, 100.0);
        assert_eq!(drag.moved(101.0, 20.0), None);
        assert_eq!(drag.release(), None);
        // A drag that ends where it started sends nothing either.
        let mut drag = Drag::default();
        drag.press(3, 100.0);
        assert_eq!(drag.moved(109.0, 20.0), Some(3));
        assert_eq!(drag.release(), None);
        // The target clamps at the top of the list.
        let mut drag = Drag::default();
        drag.press(2, 100.0);
        assert_eq!(drag.moved(0.0, 20.0), Some(0));
        assert_eq!(drag.release(), Some((2, 0)));
    }

    #[test]
    fn a_path_names_the_row_it_contains() {
        assert_eq!(row_index("rows.row[3]"), Some(3));
        assert_eq!(row_index("rows.row[2].title"), Some(2));
        assert_eq!(row_index("wall.cell[7].art"), Some(7));
        assert_eq!(row_index("overlay.tab[1]"), Some(1));
        assert_eq!(row_index("rows.row[12]"), Some(12));
        assert_eq!(row_index("rows.row[x]"), None);
        assert_eq!(row_index("rows.row"), None);
        assert_eq!(row_index(""), None);
    }
}
