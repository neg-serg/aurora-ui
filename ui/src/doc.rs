// SPDX-License-Identifier: MPL-2.0
//! One document harness: the five steps every pane is made of, written once.
//!
//! A pane is markup plus a binding. The markup is parsed, built against the binding, measured (the
//! labels the document did not size ask the font how wide they are), laid out in the pane's own box,
//! moved into place, recorded for the frame's dump and painted. Twenty modules used to spell those
//! five steps out line by line, which is why a change to any of them had to be made twenty times and
//! why "does the pane record itself under the right name" was a question about twenty strings.
//!
//! Now a pane is a [`Doc`](crate::doc::Doc) — a name and its markup — and the steps are
//! [`build`](crate::doc::Doc::build), [`tree`](crate::doc::Doc::tree), [`frame`](crate::doc::Doc::frame)
//! and [`paint`](crate::doc::Doc::paint), joined for the ordinary case by [`draw`](crate::doc::draw). A pane module is a `DOCUMENT`, a `DOC`, and two wrappers that keep the signature the
//! binary already calls.
//!
//! Three steps are *not* unconditional, which is why they are steps and not one function:
//!
//! * the measure pass — a document whose geometry is fully authored (the library, the preview, the
//!   server table) does not run it, and running it would size labels the document placed itself;
//! * the record — the chrome paints in two moments (over the panes, under them) and records only the
//!   first, so that one frame writes one dump;
//! * the asset asks — the toolkit collects what the laid-out tree is missing (its `wants` pass), and
//!   the app wraps this harness to turn those opaque keys into its own requests. The library knows
//!   that a visible node carries a key it does not have; what that key means is the app's.
//!
//! The error a broken file produces names the file (`ui/<name>.xml: …`), so a parse failure is still
//! a message about a markup file and not about a harness.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Mutex;

use crate::build::{build, Bind, BuildProblem};
use crate::layout::{layout_as, translate};
use crate::render::{render, Look, RenderPass};
use crate::scene::DrawList;
use crate::text::Fonts;
use crate::theme::Theme;
use crate::tree::{Rect, Tree};
use crate::xml::{parse, Element, XmlError};

/// The parsed form of a document, once.
///
/// A `Doc`'s `source` is an `include_str!` constant, so the bytes cannot change while the process
/// runs and the set of documents is fixed. Parsing runs per `build`, and `build` runs per pane per
/// frame — 120 times a second for a document whose text is a compile-time constant. The cache
/// keeps one `Element` per source for the process's life; it is deliberately a leak, bounded by the
/// number of documents, because every frame after the first only borrows it.
fn parsed(source: &'static str) -> Result<&'static Element, XmlError> {
    static CACHE: std::sync::OnceLock<Mutex<HashMap<&'static str, &'static Element>>> =
        std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut cache = cache.lock().unwrap_or_else(|poison| poison.into_inner());
    if let Some(root) = cache.get(source) {
        return Ok(root);
    }
    let root: &'static Element = Box::leak(Box::new(parse(source)?));
    cache.insert(source, root);
    Ok(root)
}

/// One pane's document: what the frame calls it, and the markup it is made of.
///
/// `name` is the surface name a host uses in diagnostics and hit testing. A host should derive it
/// from the document's logical name (for example, `"finder"`), so the two cannot drift.
pub struct Doc {
    pub name: &'static str,
    pub source: &'static str,
}

impl Doc {
    /// Parse the document and build its tree against `bind` — no font is consulted.
    ///
    /// This is the half of the pipeline a pane can run without a `Fonts`: `library`, `preview`,
    /// `playlist`, `server` and `nowplaying` hand their tree to a caller that measures it (or does
    /// not) for itself.
    pub fn build(&self, bind: &dyn Bind) -> Result<Tree, BuildProblem> {
        let document = parsed(self.source).map_err(|err| BuildProblem {
            message: format!("ui/{}.xml: {err}", self.name),
            pos: Default::default(),
        })?;
        // Both halves name the file: a parse failure and a build failure are the same kind of
        // message to the person who wrote the document, and the build half is the common one (an
        // unknown element, a misspelt attribute).
        build(document, bind).map_err(|problem| BuildProblem {
            message: format!("ui/{}.xml: {}", self.name, problem.message),
            pos: problem.pos,
        })
    }

    /// [`build`](Doc::build) plus the measure pass: every text node the document did not size gets the
    /// box its glyphs want.
    pub fn tree(&self, bind: &dyn Bind, fonts: &mut Fonts) -> Result<Tree, BuildProblem> {
        let mut tree = self.build(bind)?;
        crate::measure::measure(&mut tree, fonts);
        Ok(tree)
    }

    /// Lay the tree out in `pane`'s box and move it into place.
    ///
    /// The pane's geometry is authored once, in its own origin: `pane` decides where the pane is and
    /// nothing inside it moves.
    pub fn frame(&self, tree: &mut Tree, pane: Rect, ratio: f32) -> Result<(), BuildProblem> {
        layout_as(self.name, tree, (pane.w, pane.h), ratio).map_err(|problem| BuildProblem {
            message: problem.to_string(),
            pos: Default::default(),
        })?;
        translate(tree, pane.x, pane.y);
        Ok(())
    }

    /// Put the tree in the frame's dump under the document's own name.
    pub fn record(&self, tree: &Tree) {
        crate::frame::record(self.name, tree);
    }

    /// Record the tree and paint it.
    pub fn paint(
        &self,
        tree: &Tree,
        fonts: &mut Fonts,
        list: &mut DrawList,
        th: &Theme,
        look: &Look,
    ) -> RenderPass {
        self.record(tree);
        render(tree, fonts, list, th, look)
    }

    /// Paint a shared tree, recording the same `Rc` instead of cloning the whole tree into the
    /// frame registry.
    pub fn paint_shared(
        &self,
        tree: &Rc<Tree>,
        fonts: &mut Fonts,
        list: &mut DrawList,
        th: &Theme,
        look: &Look,
    ) -> RenderPass {
        crate::frame::record_owned(self.name, Rc::clone(tree));
        render(tree, fonts, list, th, look)
    }
}

/// A whole pane: parse → build → measure → layout → translate → record → render.
#[allow(clippy::too_many_arguments)]
pub fn draw(
    doc: &Doc,
    bind: &dyn Bind,
    fonts: &mut Fonts,
    list: &mut DrawList,
    th: &Theme,
    look: &Look,
    pane: Rect,
    ratio: f32,
) -> Result<RenderPass, BuildProblem> {
    draw_with_tree(doc, bind, fonts, list, th, look, pane, ratio).map(|(painted, _)| painted)
}

/// [`draw`] and the tree it painted.
///
/// The caller that owns the pointer reads its targets off this tree — the rects the dump names —
/// instead of laying the same document out a second time and hoping the two agree. Painting does
/// not move a node, so the boxes are the ones on screen.
#[allow(clippy::too_many_arguments)]
pub fn draw_with_tree(
    doc: &Doc,
    bind: &dyn Bind,
    fonts: &mut Fonts,
    list: &mut DrawList,
    th: &Theme,
    look: &Look,
    pane: Rect,
    ratio: f32,
) -> Result<(RenderPass, Rc<Tree>), BuildProblem> {
    let mut tree = doc.tree(bind, fonts)?;
    doc.frame(&mut tree, pane, ratio)?;
    // A right-to-left document is the same document read from the other edge: lay it out as the
    // left-to-right geometry it describes, then mirror the boxes in their pane before they are
    // painted or recorded. The paint, the hit table and the dump then share one geometry.
    if crate::i18n::rtl() {
        tree.mirror_in(pane);
    }
    let tree = Rc::new(tree);
    Ok((doc.paint_shared(&tree, fonts, list, th, look), tree))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build::MapBind;
    use crate::theme::DEFAULT;

    /// A pane in one line: the harness is what is under test, not any particular document.
    fn doc(name: &'static str) -> Doc {
        Doc {
            name,
            source: r#"<pane><label id="t" text="hello"/></pane>"#,
        }
    }

    #[test]
    fn a_document_is_built_measured_and_moved_into_its_pane() {
        let doc = doc("test");
        // Build alone consults no font.
        let built = doc.build(&MapBind::new()).expect("a tree");
        assert_eq!(built.find("t").expect("the label").props.text, "hello");
        // The measure pass sizes the label the document did not size.
        let mut fonts = Fonts::new();
        let mut tree = doc.tree(&MapBind::new(), &mut fonts).expect("a tree");
        let measured = tree
            .find("t")
            .expect("the label")
            .layout
            .width
            .expect("a measured width");
        assert!(measured > 0.0);
        // The pane is the root's box, and everything under it moves with it.
        let pane = Rect::new(10.0, 20.0, 300.0, 100.0);
        doc.frame(&mut tree, pane, 1.0).expect("a frame");
        assert_eq!(tree.root.rect, pane);
        let label = tree.find("t").expect("the label");
        assert!(
            label.rect.x >= pane.x && label.rect.y >= pane.y,
            "{:?}",
            label.rect
        );
        assert!(label.rect.right() <= pane.right(), "{:?}", label.rect);
    }

    #[test]
    fn a_shader_attribute_paints_its_passes_under_the_plate() {
        crate::frame::begin();
        let stacked = Doc {
            name: "shader",
            source: r#"<pane surface="panel" shader="tunnel+plasma"/>"#,
        };
        let mut fonts = Fonts::new();
        let mut list = DrawList::default();
        let pane = Rect::new(0.0, 0.0, 200.0, 100.0);
        draw(
            &stacked,
            &MapBind::new(),
            &mut fonts,
            &mut list,
            &DEFAULT,
            &Look::flat(0.0),
            pane,
            1.0,
        )
        .expect("a pane");
        // Two effect quads, in the order the markup named them: a stack is passes, each with the
        // mode the table gives its name, not one pass with a list. Both quads share a batch (the
        // list merges neighbouring same-kind primitives), so the modes are read a quad at a time.
        let modes: Vec<f32> = list
            .batches
            .iter()
            .filter(|batch| batch.kind == crate::scene::Kind::Effect)
            .flat_map(|batch| {
                let first = batch.first as usize;
                (first..first + batch.count as usize)
                    .step_by(6)
                    .map(|vertex| list.vertices[vertex].params[0])
            })
            .collect();
        assert_eq!(modes, [1.0, 2.0], "tunnel then plasma");
        // The plate's corner radius rides with the quad: the shader rounds its own silhouette.
        let radius = list
            .batches
            .iter()
            .find(|batch| batch.kind == crate::scene::Kind::Effect)
            .map(|batch| list.vertices[batch.first as usize].params[2])
            .unwrap_or(0.0);
        assert!(radius > 0.0, "a panel's shader is rounded like the panel");

        // A name the build does not have is a build problem that says the vocabulary, not a plate
        // that silently paints nothing.
        let bad = Doc {
            name: "bad-shader",
            source: r#"<pane shader="waterfall"/>"#,
        };
        let err = bad.build(&MapBind::new()).expect_err("a build problem");
        assert!(
            err.message.contains("waterfall") && err.message.contains("plasma"),
            "{err}"
        );
    }

    #[test]
    fn a_broken_document_names_its_file() {
        let bad = Doc {
            name: "broken",
            source: "<pane><nope/></pane>",
        };
        let err = bad.build(&MapBind::new()).expect_err("a build problem");
        assert!(err.message.contains("ui/broken.xml"), "{err}");
        assert!(err.message.contains("nope"), "{err}");
        // A parse failure is the same sentence about the same file.
        let junk = Doc {
            name: "junk",
            source: "<pane>",
        };
        let err = junk.build(&MapBind::new()).expect_err("a parse problem");
        assert!(err.message.contains("ui/junk.xml"), "{err}");
    }

    #[test]
    fn the_harness_records_under_its_own_name_and_paints() {
        crate::frame::begin();
        let doc = doc("surface");
        let mut fonts = Fonts::new();
        let mut list = DrawList::default();
        let mut tree = doc.tree(&MapBind::new(), &mut fonts).expect("a tree");
        doc.frame(&mut tree, Rect::new(0.0, 0.0, 200.0, 100.0), 1.0)
            .expect("a frame");
        let pass = doc.paint(&tree, &mut fonts, &mut list, &DEFAULT, &Look::flat(0.0));
        assert!(pass.nodes_painted() > 0, "the label painted something");
        assert!(!list.vertices.is_empty(), "the paint list is not empty");
        // The frame dump can find it by the document's name, not a string the pane made up.
        let recorded = crate::frame::find("surface").expect("the recorded tree");
        assert!(recorded.find("t").is_some());
    }

    #[test]
    fn draw_asks_for_the_sleeves_the_document_names() {
        crate::frame::begin();
        let doc = Doc {
            name: "image",
            source: r#"<pane><image image="album:Album" want="artist:Album" width="image_tile" height="image_tile"/></pane>"#,
        };
        let mut fonts = Fonts::new();
        let mut list = DrawList::default();
        let pane = Rect::new(0.0, 0.0, 200.0, 100.0);
        let built = doc.build(&MapBind::new()).expect("a tree");
        let node = built.find("image").expect("the picture");
        let image = node.props.image.as_ref().expect("an image");
        assert_eq!(image.key, "album:Album");
        assert!(!image.ready, "the document said nothing about the picture");
        assert_eq!(node.props.want.as_deref(), Some("artist:Album"));
        draw(
            &doc,
            &MapBind::new(),
            &mut fonts,
            &mut list,
            &DEFAULT,
            &Look::flat(0.0),
            pane,
            1.0,
        )
        .expect("a pane");
        assert!(crate::frame::find("image").is_some());
    }
    /// A document's bytes are a compile-time constant, so its parse is done once for the process,
    /// not once per pane per frame: the second caller gets the very same tree.
    #[test]
    fn a_document_is_parsed_once() {
        let source: &'static str = "<root><a/><b/></root>";
        let first = parsed(source).expect("a document");
        let second = parsed(source).expect("a document");
        assert!(std::ptr::eq(first, second));
    }

    /// A broken document is not cached: it stays an error, and it says so on every call (the
    /// builder turns it into a message naming the file).
    #[test]
    fn a_broken_document_stays_an_error() {
        let source: &'static str = "<root><a></root>";
        assert!(parsed(source).is_err());
        assert!(parsed(source).is_err());
    }
}
