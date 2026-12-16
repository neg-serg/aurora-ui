// SPDX-License-Identifier: MPL-2.0
//! What a frame is missing: the asset keys its visible nodes would paint if their owner had them.
//!
//! This is a *pure pass between layout and render*: it reads the tree, decides which picture-carrying
//! nodes are actually visible (their own rect ∩ every clipping ancestor ∩ the viewport) and returns
//! the keys the frame does not have yet, in tree order, deduplicated by key. It draws nothing and
//! touches nothing: `render` stays a function of (tree, look), `Look` stays a value, and the binding
//! never has to guess what is on screen.
//!
//! The keys are **opaque** here. The toolkit knows a node carries a picture (`Props::image`, with its
//! `ready` flag) and may carry one asset key it asks for (`Props::want`); what an album or a file is
//! belongs to the app, which decodes the keys it built. That is the line the split draws.

use crate::tree::{Node, Rect, Tree};

/// The asset keys the frame is showing and does not have yet, in tree order, without duplicates.
///
/// A node asks for its picture when the key is non-empty and `ready` is false, and then for its
/// `want` key, if it declared one — the ask a document makes about a node it draws but cannot fill
/// (an artist line whose answer the model still owes). Both are read off the node, so this function
/// is a function of the tree and nothing else.
pub fn wants(tree: &Tree, viewport: Rect) -> Vec<String> {
    use std::collections::HashSet;
    let mut out: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for_each_visible(tree, viewport, |node| {
        if let Some(image) = &node.props.image {
            if !image.ready && !image.key.is_empty() && !seen.contains(&image.key) {
                seen.insert(image.key.clone());
                out.push(image.key.clone());
            }
        }
        if let Some(want) = &node.props.want {
            if !want.is_empty() && !seen.contains(want) {
                seen.insert(want.clone());
                out.push(want.clone());
            }
        }
    });
    out
}

/// Every node the frame is actually showing, in tree order.
///
/// The one definition of "on screen" the asset passes share: a node's own box has to survive the
/// clipping its ancestors declare (`clip="true"`, narrowed by the intersection) and the viewport.
/// [`wants`] asks for the pictures through this walk, and `frame::image_keys` names the keys the
/// frame is showing through the same one — so "what is asked for" and "what is verified to be in
/// hand" cannot disagree about which rows are on screen.
pub fn for_each_visible(tree: &Tree, viewport: Rect, mut f: impl FnMut(&Node)) {
    fn visit(node: &Node, clip: Rect, viewport: Rect, f: &mut impl FnMut(&Node)) {
        if node.state.hidden {
            return;
        }
        // A clipping node bounds its subtree, and the clip only ever narrows: the intersection of
        // what the ancestors allow and what this node allows.
        let clip = if node.style.clip {
            intersect(clip, node.rect)
        } else {
            clip
        };
        let visible = intersect(clip, viewport);
        let rect = node.rect;
        let on_screen = rect.w > 0.0
            && rect.h > 0.0
            && rect.x < visible.x + visible.w
            && rect.x + rect.w > visible.x
            && rect.y < visible.y + visible.h
            && rect.y + rect.h > visible.y;
        if on_screen {
            f(node);
        }
        for child in &node.children {
            visit(child, clip, viewport, f);
        }
    }
    let viewport = intersect(viewport, tree.root.rect);
    visit(&tree.root, viewport, viewport, &mut f);
}

/// The rectangle two rectangles agree on; a disjoint pair gives an empty one.
fn intersect(a: Rect, b: Rect) -> Rect {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    let right = (a.x + a.w).min(b.x + b.w);
    let bottom = (a.y + a.h).min(b.y + b.h);
    Rect {
        x,
        y,
        w: (right - x).max(0.0),
        h: (bottom - y).max(0.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::{Image, Kind, NodePath};

    fn row(path: &str, y: f32) -> Node {
        let mut node = Node::new(NodePath::new(path), Kind::Row);
        node.rect = Rect::new(0.0, y, 100.0, 20.0);
        node
    }

    fn pictured(mut node: Node, key: &str) -> Node {
        node.props.image = Some(Image {
            key: key.to_string(),
            ready: false,
        });
        node
    }

    fn tree(children: Vec<Node>) -> Tree {
        let mut root = Node::new(NodePath::root(), Kind::Pane);
        root.rect = Rect::new(0.0, 0.0, 400.0, 300.0);
        root.children = children;
        Tree::new(root)
    }

    #[test]
    fn a_visible_row_asks_for_its_picture_unless_it_is_ready() {
        let a = pictured(row("a", 0.0), "image:a");
        // A row that already has its picture asks for nothing.
        let mut b = pictured(row("b", 30.0), "image:b");
        b.props.image.as_mut().expect("a picture").ready = true;
        // A hidden row is not on screen.
        let mut c = pictured(row("c", 60.0), "image:c");
        c.state.hidden = true;
        let found = wants(&tree(vec![a, b, c]), Rect::new(0.0, 0.0, 400.0, 300.0));
        assert_eq!(found, vec!["image:a".to_string()]);
    }

    #[test]
    fn a_node_asks_for_its_key_and_for_its_want() {
        let mut cell = pictured(row("cell", 0.0), "album:AA\u{1f}X");
        cell.props.want = Some("artist:X".to_string());
        let mut answered = pictured(row("answered", 30.0), "image:done");
        answered.props.image.as_mut().expect("a picture").ready = true;
        // A want survives a ready picture: it is a different question.
        answered.props.want = Some("artist:Y".to_string());
        let found = wants(&tree(vec![cell, answered]), Rect::new(0.0, 0.0, 400.0, 300.0));
        assert_eq!(
            found,
            vec![
                "album:AA\u{1f}X".to_string(),
                "artist:X".to_string(),
                "artist:Y".to_string(),
            ]
        );
    }

    #[test]
    fn only_what_survives_the_clip_and_the_viewport_is_asked_for_once() {
        let mut list = Node::new(NodePath::new("list"), Kind::List);
        list.rect = Rect::new(0.0, 0.0, 400.0, 100.0);
        list.style.clip = true;
        // Below the list's own clip, although inside the viewport.
        let clipped = pictured(row("clipped", 200.0), "image:clipped");
        // Two rows with one key: the same want, and the first in tree order wins.
        let first = pictured(row("first", 10.0), "image:same");
        let second = pictured(row("second", 40.0), "image:same");
        list.children = vec![clipped, first, second];
        // Past the viewport entirely.
        let outside = pictured(row("outside", 400.0), "image:outside");
        let found = wants(&tree(vec![list, outside]), Rect::new(0.0, 0.0, 400.0, 300.0));
        assert_eq!(found, vec!["image:same".to_string()]);
    }
}
