// SPDX-License-Identifier: MPL-2.0
//! Give text nodes the size their glyphs need.
//!
//! The tree has no intrinsic sizes: a `Label` is a rectangle, and layout gives it whatever the rules
//! say. That is right for a pane whose geometry comes from the frame, and wrong for an overlay whose
//! panel is *sized by its content* — a settings dialog, a server table, a row of chips. The old code
//! measured with `fonts.measure` at the call site and did the arithmetic by hand; here the measurement
//! happens once, between building and laying out, and the result is written into the node's own spec.
//!
//! Why a separate pass and not a call inside `build`: building is a pure function of markup and the
//! model, and a build that needs a font would be a build a test cannot run. Why not inside `layout`:
//! layout must stay a pure function of the tree (taffy never sees a font), and a measure pass that
//! runs first keeps that true.
//!
//! What it does *not* do: fit, wrap or truncate. `measure` writes the width the text wants; a node
//! that cannot have it (inside a fixed pane) says so with `fit`, and the renderer does the ellipsis.

use crate::text::Fonts;
use crate::theme::TYPE;
use crate::tree::{Kind, Tree};

/// The line height a single line of `size` occupies, in logical units. One number for the whole file:
/// the same 1.2 the theme uses between a body line and the next.
pub fn line_h(size: f32) -> f32 {
    size * 1.2
}

fn face_of(name: Option<&'static str>) -> crate::theme::Face {
    match name {
        Some("mono") => crate::theme::Face::Mono,
        Some("mono-medium") => crate::theme::Face::MonoMedium,
        Some("ui-regular") => crate::theme::Face::UiRegular,
        Some("ui-semibold") => crate::theme::Face::UiSemiBold,
        Some("symbols") => crate::theme::Face::Symbols,
        _ => crate::theme::Face::UiMedium,
    }
}

/// Measure every text node and write the size it needs into its layout spec.
///
/// A node keeps a width the builder gave it — an authored column is not overruled by its content —
/// and a node with `grow` keeps growing: it asked for the leftover, not for its glyphs.
pub fn measure(tree: &mut Tree, fonts: &mut Fonts) {
    tree.for_each_mut(&mut |node| {
        let text_box = matches!(node.kind, Kind::Label | Kind::Header);
        if !text_box {
            return;
        }
        let size = node.props.size.unwrap_or(match node.kind {
            Kind::Header => TYPE.micro,
            _ => TYPE.body,
        });
        if node.layout.height.is_none() {
            node.layout.height = Some(line_h(size));
        }
        // A node that centres or ends its text wants the *parent's* width — the box is the block,
        // the text is placed inside it. Writing its own width would collapse that box to the glyphs
        // and the centring would have nothing to centre in. The one `End` that is not the document's
        // word is the RTL mirror: a line the reader's language reads from the right edge is still a
        // line whose box is its glyphs, and measuring it is what keeps it visible at all.
        let wants_parent_width =
            !matches!(node.props.align, crate::tree::Align::Start) && !node.props.align_mirrored;
        // A cell in a grid fills its **track**, which is a width the document declared as a template. Writing the text's
        // own width here would override the track — which is exactly what made a 318 px column come out 93 px wide on
        // the first run of the key table as a grid.
        let in_grid = node.layout.col.is_some();
        if node.props.text.is_empty()
            || node.layout.width.is_some()
            || node.layout.grow > 0.0
            || wants_parent_width
            || in_grid
        {
            return;
        }
        // The measure pass and the paint pass have to ask the same face for the same line: a run
        // the document set one weight louder is measured in that weight, or a box sized from the
        // frame's advance would be the wrong width for the glyphs that land in it.
        let width = fonts.measure_weighted(&node.props.text, size, face_of(node.props.face), node.props.bold);
        node.layout.width = Some(width);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Face;
    use crate::tree::{Align, Kind, Node, NodePath, Rect, Tree};

    fn label(text: &str) -> Node {
        let mut node = Node::new(NodePath::new("label"), Kind::Label);
        node.props.text = text.to_string();
        node
    }

    fn tree(children: Vec<Node>) -> Tree {
        let mut root = Node::new(NodePath::root(), Kind::Pane);
        root.rect = Rect::new(0.0, 0.0, 400.0, 300.0);
        root.children = children;
        Tree::new(root)
    }

    #[test]
    fn a_label_gets_the_width_its_glyphs_need_and_a_line_height() {
        let mut fonts = Fonts::new();
        let mut tree = tree(vec![label("Hello")]);
        measure(&mut tree, &mut fonts);
        let node = &tree.root.children[0];
        let want = fonts.measure("Hello", TYPE.body, Face::UiMedium);
        assert!(want > 0.0);
        assert_eq!(node.layout.width, Some(want));
        assert_eq!(node.layout.height, Some(line_h(TYPE.body)));
    }

    #[test]
    fn a_header_is_measured_at_the_micro_size() {
        let mut fonts = Fonts::new();
        let mut node = label("QUEUE");
        node.kind = Kind::Header;
        let mut tree = tree(vec![node]);
        measure(&mut tree, &mut fonts);
        let node = &tree.root.children[0];
        assert_eq!(node.layout.height, Some(line_h(TYPE.micro)));
        let want = fonts.measure("QUEUE", TYPE.micro, Face::UiMedium);
        assert_eq!(node.layout.width, Some(want));
    }

    #[test]
    fn an_authored_width_a_growing_node_and_a_centred_line_keep_their_box() {
        // An authored width is not overruled by the content.
        let mut fixed = label("Hello");
        fixed.layout.width = Some(123.0);
        // A growing node asked for the leftover, not for its glyphs.
        let mut grow = label("Hello");
        grow.layout.grow = 1.0;
        // Centred text wants the parent's width: writing its own would collapse the box it
        // centres in.
        let mut centred = label("Hello");
        centred.props.align = Align::Middle;
        // A grid cell fills its track, which the document declared as a template.
        let mut cell = label("Hello");
        cell.layout.col = Some((1, 1));
        // An empty label asks for nothing.
        let empty = label("");
        let mut tree = tree(vec![fixed, grow, centred, cell, empty]);
        let mut fonts = Fonts::new();
        measure(&mut tree, &mut fonts);
        let kids = &tree.root.children;
        assert_eq!(kids[0].layout.width, Some(123.0));
        assert_eq!(kids[1].layout.width, None);
        assert_eq!(kids[2].layout.width, None);
        assert_eq!(kids[3].layout.width, None);
        assert_eq!(kids[4].layout.width, None);
        // Every text box got a line height, measured width or not.
        for kid in kids {
            assert_eq!(kid.layout.height, Some(line_h(TYPE.body)), "{:?}", kid.props.text);
        }
    }

    /// The RTL mirror is a paint rule, not a request for a parent-wide block: `End` written by the
    /// builder for a default line must still be measured, or the line has no box and the frame has
    /// nothing to paint. An `End` the node carries without the mirror is the document's own word and
    /// keeps the old rule (the parent's width), which the test above covers for `Middle`.
    #[test]
    fn a_mirrored_end_is_measured_and_an_authored_one_is_not() {
        let mut mirrored = label("Hello");
        mirrored.props.align = Align::End;
        mirrored.props.align_mirrored = true;
        let mut authored = label("Hello");
        authored.props.align = Align::End;
        let mut tree = tree(vec![mirrored, authored]);
        let mut fonts = Fonts::new();
        measure(&mut tree, &mut fonts);
        let kids = &tree.root.children;
        let want = fonts.measure("Hello", TYPE.body, Face::UiMedium);
        assert_eq!(
            kids[0].layout.width,
            Some(want),
            "the mirrored End was not measured"
        );
        assert_eq!(
            kids[1].layout.width, None,
            "the authored End lost its parent width"
        );
    }
}
