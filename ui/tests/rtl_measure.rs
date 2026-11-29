// SPDX-License-Identifier: MPL-2.0
//! The RTL mirror is a paint rule, not a request for a parent-wide box.
//!
//! A right-to-left host turns a label's default `Start` into `End` so the line reads from the other
//! edge, and `measure` must still give the label the width of its glyphs. This is its own test
//! binary because `i18n::install` is process-wide: a unit test that installed an RTL language would
//! be a different interface for every other test in the same process.
//!
//! Regression: with the mirror recorded as an ordinary `End`, the measure pass skipped the label,
//! the layout gave it a zero-width box, and the frame painted nothing — the tab strip, help titles,
//! menu verbs and finder headings vanished in Arabic, Hebrew and Persian.

use ui::build::MapBind;
use ui::doc::Doc;
use ui::text::Fonts;
use ui::tree::{Align, Rect};

const DOCUMENT: &str = r#"
<pane surface="panel">
  <row id="row" direction="row" height="row_h">
    <label id="label" text="Hello" />
  </row>
</pane>
"#;

#[test]
fn a_mirrored_label_is_measured_and_painted() {
    // The host's answer, exactly as the player installs it for Arabic/Hebrew/Persian.
    ui::i18n::install(|text| text.to_string(), || true);
    let doc = Doc {
        name: "rtl_measure",
        source: DOCUMENT,
    };
    let mut fonts = Fonts::new();
    let bind = MapBind::new();
    let mut tree = doc.tree(&bind, &mut fonts).expect("the document builds");
    doc.frame(&mut tree, Rect::new(0.0, 0.0, 400.0, 100.0), 1.0)
        .expect("the frame lays out");
    let label = tree.find("row.label").expect("the label");
    // The builder mirrored the default; the measure pass must have overruled that for sizing.
    assert_eq!(label.props.align, Align::End);
    assert!(label.props.align_mirrored, "the mirror was not recorded");
    assert!(
        label.rect.w > 0.0,
        "the mirrored label has no box: {:?}",
        label.rect
    );
    assert!(
        label.layout.width.is_some(),
        "the mirrored label was skipped by measure"
    );
}
