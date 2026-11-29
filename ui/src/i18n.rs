// SPDX-License-Identifier: MPL-2.0
//! The interface's language: the one place the toolkit asks for words it did not write.
//!
//! A toolkit ships mechanics, not a catalog. Two questions need a language — what a document's
//! literals say, and which way a line the document did not place itself reads — and both go through
//! this module. A host installs the answers once (`install`) from its own catalog; the player's
//! frame does it before the first document is built, so a pane built by any host speaks the
//! reader's language.
//!
//! A consumer that installs nothing gets every literal exactly as written and a left-to-right
//! frame. That is the deliberate default: a library that refused to draw without a catalog would
//! be a library with a language, and the interface's words are the app's.

use std::borrow::Cow;
use std::sync::OnceLock;

/// A literal in the host's words.
pub type Translate = fn(&str) -> String;
/// Whether the host's interface reads right to left.
pub type Rtl = fn() -> bool;

struct Language {
    translate: Translate,
    rtl: Rtl,
}

static LANGUAGE: OnceLock<Language> = OnceLock::new();

/// Install the host's words. Called once, by the host that owns the catalog; a second call is a
/// no-op, because two catalogs in one process would be two interfaces.
pub fn install(translate: Translate, rtl: Rtl) {
    let _ = LANGUAGE.set(Language { translate, rtl });
}

/// A document literal in the host's words, or the literal itself when no host installed any.
pub fn translate(text: &str) -> Cow<'_, str> {
    match LANGUAGE.get() {
        Some(language) => Cow::Owned((language.translate)(text)),
        None => Cow::Borrowed(text),
    }
}

/// Whether the interface reads right to left. `false` until a host says otherwise.
pub fn rtl() -> bool {
    LANGUAGE.get().is_some_and(|language| (language.rtl)())
}
