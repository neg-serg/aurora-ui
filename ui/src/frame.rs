// SPDX-License-Identifier: MPL-2.0
//! The frame's trees, kept for the pointer.
//!
//! A frame is several documents — the panes, the chrome, the overlays — and each is built, laid out
//! and painted on its own. Painting does not need them afterwards, but the pointer does: a click is
//! a point in the frame, and the answer to "what is under it" is the last node, in paint order,
//! whose rectangle contains the point. That is exactly what [`crate::events::hit_test`] walks, so
//! the frame keeps its trees in the order they were painted and asks them backwards.
//!
//! Why a registry rather than a return value: `draw_ui` draws twenty surfaces, and threading a
//! `&mut Vec<Tree>` through every call site is the kind of plumbing that a test cannot see. The
//! registry is bounded by the frame (cleared at the start of each one) and is the same shape the
//! frame already uses for its other bookkeeping (`image_keys`
//! here).

use std::cell::RefCell;
use std::rc::Rc;

use crate::tree::{Node, NodePath, Rect, Tree};

thread_local! {
    /// The trees of the frame being drawn, in paint order. Shared by `Rc` so a frame keeps the
    /// tree it painted without deep-cloning every node on every pane.
    static FRAME: RefCell<Vec<(String, Rc<Tree>)>> = const { RefCell::new(Vec::new()) };
}

/// Start a new frame: everything recorded before belongs to the previous one.
pub fn begin() {
    FRAME.with(|frame| frame.borrow_mut().clear());
}

/// Record a tree painted in this frame, under the name that names it in the code (`queue`, `wall`).
/// This convenience clones the tree; the draw path shares an `Rc` via [`record_owned`].
pub fn record(name: &str, tree: &Tree) {
    record_owned(name, Rc::new(tree.clone()));
}

/// Record an already-shared tree without cloning its nodes.
pub fn record_owned(name: &str, tree: Rc<Tree>) {
    FRAME.with(|frame| frame.borrow_mut().push((name.to_string(), tree)));
}

/// How many trees the frame holds. A frame that paints nothing records nothing.
pub fn len() -> usize {
    FRAME.with(|frame| frame.borrow().len())
}

/// What is under the point, and in which surface.
///
/// The walk is backwards through the frame because the last thing painted is on top: an overlay
/// recorded after a pane must win over the pane's rows underneath it.
pub fn hit(x: f32, y: f32) -> Option<(String, NodePath)> {
    FRAME.with(|frame| {
        let frame = frame.borrow();
        for (name, tree) in frame.iter().rev() {
            if let Some(node) = crate::events::hit_test(tree, x, y) {
                return Some((name.clone(), node.path.clone()));
            }
        }
        None
    })
}

/// The topmost node **the caller acts on**, walking the frame back to front.
///
/// `hit` returns the topmost node, full stop — and every pane records a tree, several of them
/// frame-sized, so the topmost node is often a container nobody acts on (the card's root, the gains
/// strip's column). A caller that wants a *target* has to keep asking: this walks the same order and
/// returns the first node its `map` answers for, with the node's own box.
///
/// That is the rule the seek bar needed: the bar is under the card and the strip, and asking
/// "topmost node, then does it have an action?" reached the card and stopped.
pub fn hit_with<T>(x: f32, y: f32, mut map: impl FnMut(&str, &Node) -> Option<T>) -> Option<T> {
    FRAME.with(|frame| {
        let frame = frame.borrow();
        for (name, tree) in frame.iter().rev() {
            if let Some(node) = crate::events::hit_test(tree, x, y) {
                if let Some(answer) = map(name, node) {
                    return Some(answer);
                }
            }
        }
        None
    })
}

/// The recorded tree for a surface, for tests and for a caller that wants the node itself.
pub fn find(surface: &str) -> Option<Rc<Tree>> {
    FRAME.with(|frame| {
        frame
            .borrow()
            .iter()
            .rev()
            .find(|(name, _)| name == surface)
            .map(|(_, tree)| Rc::clone(tree))
    })
}

/// The frame's dump: every tree it painted, in paint order, one JSONL document.
///
/// A frame is several documents, and each used to write `AURORA_TREE_DUMP` itself — so the last
/// pane to draw overwrote the rest, and a check that asked for a queue row could find a settings row
/// instead. The frame writes once, at the end, and every surface's nodes are in it.
pub fn dump() -> String {
    dump_with(|_, _| None)
}

/// The same dump, with the pointer's box published on the nodes that have one.
///
/// `hit` is the host's rule (see [`crate::tree::Tree::dump_jsonl_prefixed_with`]): the runtime
/// owns the document and the host owns the finger, so a dump of the frame under a hand is a dump of
/// the boxes that hand could actually press. A caller that does not care passes a rule that never
/// answers, and gets the dump this function always produced.
pub fn dump_with(mut hit: impl FnMut(&str, &Node) -> Option<crate::tree::Rect>) -> String {
    FRAME.with(|frame| {
        let frame = frame.borrow();
        let mut out = String::new();
        for (surface, tree) in frame.iter() {
            // Prefixed by the surface, because the trees share node names: `title` is in the queue's
            // header, the picker's and the card's, and a dump without the prefix is a list of
            // ambiguous paths — which is exactly why the old single-pane dump could not be checked.
            out.push_str(&tree.dump_jsonl_prefixed_with(surface, &mut |node| hit(surface, node)));
        }
        out
    })
}

/// Every picture key the trees of this frame are *showing*, in paint order, without duplicates.
///
/// The counterpart of [`crate::wants::wants`]: that pass names the keys the frame is *missing*, this
/// one names the keys the frame is *showing* — the same visibility walk
/// (`wants::for_each_visible`), so "what is asked for" and "what is checked to be in hand" cannot
/// disagree about which rows are on screen. The image table's LRU needs this half: a picture a row
/// is painting must stay resident while another list fills the array with new ones (a finder walking
/// the library asks for a page of fresh places every frame), and an `<image>` node exists for every
/// row the binding chose to show, picture in hand or not — which is exactly the part `wants` never
/// sees.
///
/// `viewport` is the frame's own box in logical units. A frame is bounded (a window of rows a list,
/// a shelf of cells), so a walk here is cheap, and the dedupe is a linear scan of a few dozen keys
/// rather than a set nobody would ever measure.
pub fn image_keys(viewport: crate::tree::Rect) -> Vec<String> {
    use std::collections::HashSet;
    let mut out: Vec<String> = Vec::new();
    FRAME.with(|frame| {
        let frame = frame.borrow();
        let mut seen: HashSet<String> = HashSet::new();
        for (_, tree) in frame.iter() {
            crate::wants::for_each_visible(tree, viewport, |node| {
                if let Some(key) = node
                    .props
                    .image
                    .as_ref()
                    .map(|image| &image.key)
                    .filter(|key| !key.is_empty())
                {
                    if !seen.contains(key) {
                        seen.insert(key.clone());
                        out.push(key.clone());
                    }
                }
            });
        }
    });
    out
}

/// The node under the point inside one surface, if the surface exists this frame.
pub fn node_in(surface: &str, x: f32, y: f32) -> Option<Node> {
    let tree = find(surface)?;
    crate::events::hit_test(&tree, x, y).cloned()
}

/// One scroll bar a surface painted: the list it is about, and the two numbers its thumb was
/// drawn from.
///
/// The bar's own node is the *thumb* ([`crate::layout`] seats it from the list's box), so the
/// bar alone cannot answer "where would a hand's fraction land": the travel is the list's rect.
/// Both live in the same tree, and this is the pair — the numbers the plate was drawn with, so a
/// press and a picture cannot disagree about where the bar is.
#[derive(Clone, Debug, PartialEq)]
pub struct BarHit {
    /// The surface that painted it (`playlist`, `library`, `finder`, `facet`, …).
    pub surface: String,
    /// The rect of the list the bar names: its right edge is the bar's column, its height the
    /// travel.
    pub track: Rect,
    /// How much of the content is on screen (0..1): the thumb's share of the track.
    pub share: f32,
    /// Where the visible part starts along the travel that is left (0..1).
    pub pos: f32,
}

/// Every bar the frame painted, in paint order (the last one is on top).
///
/// A bar names its list by collection (`bar="rows"` and `<list scroll="rows">` are the two halves
/// of one claim), and the tree a document built holds both: this walks each recorded surface once
/// for the lists and once for the bars. A bar whose list is not in its own surface answers
/// nothing — a bar is seated against a list in the same document, and one that found none would be
/// a document bug rather than a pointer one.
pub fn bars() -> Vec<BarHit> {
    FRAME.with(|frame| {
        let mut out = Vec::new();
        for (surface, tree) in frame.borrow().iter() {
            let mut lists: std::collections::HashMap<&str, Rect> = std::collections::HashMap::new();
            for node in tree.walk() {
                if let Some(collection) = node.props.scroll.as_deref() {
                    lists.insert(collection, node.rect);
                }
            }
            for node in tree.walk() {
                let Some(bar) = node.props.bar.as_ref() else {
                    continue;
                };
                let Some(track) = lists.get(bar.collection.as_str()) else {
                    continue;
                };
                out.push(BarHit {
                    surface: surface.clone(),
                    track: *track,
                    share: bar.share,
                    pos: bar.pos,
                });
            }
        }
        out
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::{Kind, Rect};

    fn pane(rect: Rect) -> Node {
        let mut node = Node::new(NodePath::root(), Kind::Pane);
        node.rect = rect;
        node.style.surface = Some("panel");
        node
    }

    fn row(path: &str, rect: Rect) -> Node {
        let mut node = Node::new(NodePath::new(path), Kind::Row);
        node.rect = rect;
        node
    }

    #[test]
    fn a_frame_records_its_trees_and_the_topmost_wins() {
        begin();
        assert_eq!(len(), 0);
        assert!(hit(10.0, 10.0).is_none());
        let mut back = pane(Rect::new(0.0, 0.0, 100.0, 100.0));
        back.push(row("back.row", Rect::new(0.0, 0.0, 100.0, 20.0)));
        record("back", &Tree::new(back));
        assert_eq!(len(), 1);
        assert_eq!(
            hit(5.0, 5.0).map(|(surface, path)| (surface, path.as_str().to_string())),
            Some(("back".to_string(), "back.row".to_string()))
        );
        // A surface recorded later is painted later, so it is on top.
        let mut front = pane(Rect::new(0.0, 0.0, 50.0, 50.0));
        front.push(row("front.row", Rect::new(0.0, 0.0, 50.0, 10.0)));
        record("front", &Tree::new(front));
        assert_eq!(len(), 2);
        assert_eq!(
            hit(5.0, 5.0).map(|(surface, _)| surface),
            Some("front".to_string())
        );
        assert_eq!(
            hit(80.0, 80.0).map(|(surface, _)| surface),
            Some("back".to_string())
        );
        assert!(hit(500.0, 500.0).is_none());
        // A new frame forgets the last one.
        begin();
        assert_eq!(len(), 0);
        assert!(hit(5.0, 5.0).is_none());
    }

    #[test]
    fn hit_with_keeps_asking_until_a_surface_answers() {
        begin();
        let mut seek = pane(Rect::new(0.0, 90.0, 100.0, 10.0));
        seek.push(row("seek.bar", Rect::new(0.0, 90.0, 100.0, 10.0)));
        record("seek", &Tree::new(seek));
        // The card is painted over the bar and is the topmost hit; the caller only acts on the
        // seek surface, so `hit` alone would stop at the card.
        let mut card = pane(Rect::new(0.0, 0.0, 100.0, 100.0));
        card.push(row("card.body", Rect::new(0.0, 0.0, 100.0, 100.0)));
        record("card", &Tree::new(card));
        assert_eq!(
            hit(5.0, 95.0).map(|(_, path)| path.as_str().to_string()),
            Some("card.body".to_string())
        );
        let answer = hit_with(5.0, 95.0, |surface, node| {
            (surface == "seek").then(|| (node.path.as_str().to_string(), node.rect))
        });
        assert_eq!(
            answer,
            Some(("seek.bar".to_string(), Rect::new(0.0, 90.0, 100.0, 10.0)))
        );
        // A surface that answers nothing returns nothing.
        assert!(hit_with(5.0, 95.0, |_, _| None::<()>).is_none());
        assert!(find("card").is_some());
        assert!(find("missing").is_none());
        let node = node_in("card", 5.0, 95.0).expect("a node");
        assert_eq!(node.path.as_str(), "card.body");
        assert!(node_in("missing", 0.0, 0.0).is_none());
    }

    /// The dump's `hit` is the caller's rule, not a second geometry: a host publishes the box its
    /// pointer resolves and a reader gets it on the same line as the drawn rect.
    #[test]
    fn a_dump_publishes_the_pointer_box_a_host_answers() {
        begin();
        let mut surface = pane(Rect::new(0.0, 0.0, 100.0, 100.0));
        surface.push(row("mark", Rect::new(10.0, 10.0, 18.0, 18.0)));
        record("test", &Tree::new(surface));
        let out = dump_with(|surface, _node| (surface == "test").then(|| Rect::new(1.0, 2.0, 44.0, 44.0)));
        assert!(
            out.contains("\"hit\":[1.00,2.00,44.00,44.00]"),
            "the pointer's box is on the node's line: {out}"
        );
        // A caller that does not care gets the old dump back, unchanged.
        assert!(!dump().contains("\"hit\""));
    }

    #[test]
    fn the_frame_dump_names_every_surface() {
        begin();
        let mut queue = pane(Rect::new(0.0, 0.0, 100.0, 100.0));
        queue.push(row("rows", Rect::new(0.0, 0.0, 100.0, 10.0)));
        record("queue", &Tree::new(queue));
        let mut card = pane(Rect::new(0.0, 0.0, 100.0, 50.0));
        card.push(row("rows", Rect::new(0.0, 0.0, 100.0, 10.0)));
        record("card", &Tree::new(card));
        let dump = dump();
        // Every path of a surface carries its prefix, the root included — `queue.` is the root,
        // so a consumer can name a whole surface by its prefix.
        assert!(dump.contains("\"path\":\"queue.\""), "{dump}");
        assert!(dump.contains("\"path\":\"queue.rows\""), "{dump}");
        assert!(dump.contains("\"path\":\"card.rows\""), "{dump}");
        let lines = dump.lines().count();
        assert_eq!(lines, 4, "two trees of two nodes: {}", dump);
    }

    #[test]
    fn the_frame_names_the_pictures_it_is_showing() {
        begin();
        let mut one = pane(Rect::new(0.0, 0.0, 100.0, 100.0));
        let mut visible = row("a", Rect::new(0.0, 0.0, 100.0, 10.0));
        visible.props.image = Some(crate::tree::Image {
            key: "image:a".to_string(),
            ready: false,
        });
        let mut hidden = row("b", Rect::new(0.0, 20.0, 100.0, 10.0));
        hidden.props.image = Some(crate::tree::Image {
            key: "image:b".to_string(),
            ready: false,
        });
        hidden.state.hidden = true;
        one.children = vec![visible, hidden];
        record("one", &Tree::new(one));
        // A key another surface is also painting is not repeated.
        let mut two = pane(Rect::new(0.0, 0.0, 100.0, 100.0));
        let mut again = row("c", Rect::new(0.0, 40.0, 100.0, 10.0));
        again.props.image = Some(crate::tree::Image {
            key: "image:a".to_string(),
            ready: true,
        });
        two.children = vec![again];
        record("two", &Tree::new(two));
        assert_eq!(
            image_keys(Rect::new(0.0, 0.0, 100.0, 100.0)),
            vec!["image:a".to_string()]
        );
        // A viewport that shows nothing names nothing.
        assert!(image_keys(Rect::new(500.0, 500.0, 10.0, 10.0)).is_empty());
    }
}
