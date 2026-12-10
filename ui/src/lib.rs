// SPDX-License-Identifier: MPL-2.0
//! The toolkit: a document becomes a tree, the tree becomes a frame.
//!
//! `ui` is the layer over [`scene`]: the markup parser ([`xml`]), the builder that
//! resolves a document's bindings into a [`Tree`](tree::Tree) ([`build`]), the taffy layout
//! ([`layout`]), the hit test ([`events`]), the text stack ([`text`]), the design tokens
//! ([`theme`]) and the renderer that turns the tree into a `DrawList` ([`render`]). One document
//! harness ([`doc`]) spells the five steps every screen is made of, so a screen is markup plus a
//! binding.
//!
//! The crate's charter, and the Cargo graph is what holds it:
//!
//! * it sees `scene` (the frame's value and a backend's contract), `canvas` (the
//!   vocabulary a plugin paints — `Op`, `Layer`, `Heart`, `SEPARATORS`) and the two engines under
//!   it: `cosmic-text` and `taffy`. The interface's words are the host's: it installs them once
//!   through [`i18n::install`], and a consumer that installs none gets the literals as written;
//! * it knows no MPD, no config, no settings, no skin and no pane: [`build::Bind`] is the only
//!   channel from a document to the program that feeds it;
//! * `#![forbid(unsafe_code)]`.
//!
//! The application's screens are not here. A host owns the documents for its screens; a document is
//! data, and the toolkit only knows how to run one. The default palette ([`theme::DEFAULT`]) is the
//! library's own skin; any application-specific skin selection remains the host's responsibility.
//!
//! The one OS-shaped crate in its graph is `memmap2`, pulled by cosmic-text's font database: it
//! reads font files and maps them — not a window, a socket or a subprocess.

#![forbid(unsafe_code)]

// The two module names a drawing module reaches for: `crate::scene` is the draw list and its
// vertices, `crate::canvas` is the vocabulary a plugin paints with. Re-exported as modules so a
// drawing module imports the canvas from the crate that draws it, without a second dependency.
pub use canvas;
pub use scene::scene;

/// `Some(format!("{}", x))`: what a binding answers when a document asks for a number.
///
/// A hundred and sixty-seven of the bindings in the app say exactly that, and the shape hides the
/// one thing worth reading — which number, from which field. `num!` is the same expression with
/// the plumbing out of the way, so a `text()` arm reads as the list of answers it is.
#[macro_export]
macro_rules! num {
    ($value:expr) => {
        Some(format!("{}", $value))
    };
}

pub mod build;
pub mod color;
/// The five steps a pane is made of: parse, build, measure, layout, paint.
pub mod doc;
pub mod events;
pub mod frame;
pub mod fuzzy;
/// The host's language hook: a literal in its words, and which way its lines read.
pub mod i18n;
pub mod json;
pub mod layout;
pub mod marquee;
pub mod measure;
pub mod paint;
pub mod render;
pub mod sections;
pub mod shader;
pub mod text;
pub mod theme;
pub mod tiles;
pub mod tree;
pub mod wants;
pub mod xml;
