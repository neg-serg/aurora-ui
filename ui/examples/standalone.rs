// SPDX-License-Identifier: MPL-2.0
//! A consumer that is not the player: one document, one binding, one frame, no model.
//!
//!     cargo run -p ui --example standalone
//!
//! It builds the tree from markup, measures and lays it out in a pane, collects the asset keys the
//! frame is still missing, renders the frame into a `DrawList` and prints what came out. Nothing in
//! the document names an album: `MapBind` answers the paths it declares, and `Props::image` carries
//! an opaque key the app would resolve.

use ui::build::MapBind;
use ui::doc::Doc;
use ui::render::{render, Look};
use ui::scene::DrawList;
use ui::text::Fonts;
use ui::theme::DEFAULT;
use ui::tree::Rect;

const DOCUMENT: &str = r#"
<pane surface="panel">
  <header id="title" text="Standalone" />
  <row each="rows" as="row" id="row" direction="row" gap="row_gap" height="row_h">
    <image id="art" image="row.image" image-ready="row.ready" width="image_tile"
           height="image_tile" />
    <label id="name" text="row.name" face="ui-medium" />
  </row>
</pane>
"#;

fn main() {
    let doc = Doc {
        name: "standalone",
        source: DOCUMENT,
    };
    // The two rows: one picture already in hand, one the frame will have to ask for.
    let bind = MapBind::new().with_collection(
        "rows",
        vec![
            vec![
                ("image", "file:/music/one.flac"),
                ("ready", "true"),
                ("name", "One"),
            ],
            vec![
                ("image", "album:Artist\u{1f}Two"),
                ("ready", "false"),
                ("name", "Two"),
            ],
        ],
    );

    let mut fonts = Fonts::new();
    // Parse → build against the binding → measure the labels the document did not size.
    let mut tree = doc.tree(&bind, &mut fonts).expect("the document builds");
    // Lay it out in a pane and move it into place.
    let pane = Rect::new(0.0, 0.0, 480.0, 240.0);
    doc.frame(&mut tree, pane, 1.0).expect("the frame lays out");

    // What the frame is showing that the owner does not have yet: opaque keys, tree order.
    let wants = ui::wants::wants(&tree, pane);

    // The paint: the tree, the fonts, the tokens, and a look with no pictures and no opacity.
    let mut list = DrawList::default();
    let pass = render(&tree, &mut fonts, &mut list, &DEFAULT, &Look::flat(0.0));

    println!(
        "{} node(s), {} painted, {} asset(s) wanted",
        tree.walk().len(),
        pass.nodes_painted(),
        wants.len()
    );
    for want in &wants {
        println!("  want {}", want.escape_debug());
    }
    println!(
        "{} vertex(es) in {} batch(es)",
        list.vertices.len(),
        list.batches.len()
    );
}
