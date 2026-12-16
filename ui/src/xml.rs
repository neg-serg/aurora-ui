// SPDX-License-Identifier: MPL-2.0
//! A small XML subset: elements, attributes, text, comments.
//!
//! The markup this project wants is a *skeleton*, not a language: it says which elements exist, what
//! they are called, which model paths they read and which theme tokens they paint with. It has no
//! scripting, no expressions beyond a path and a ternary, and no includes. So the parser is small on
//! purpose — a schema nobody can guess is not customisation, and a general parser would be the only
//! dependency in the crate that exists for markup.
//!
//! What must be right, because markup is edited by hand:
//!
//! * every error carries a **line and column**, and says what was expected;
//! * comments are stripped wherever whitespace is allowed, including inside an element;
//! * text is kept verbatim (Cyrillic, spaces, punctuation) and trimmed only at its edges;
//! * an unclosed or mismatched tag is an error, never a best-effort tree;
//! * an attribute value may contain `<` or `>` — only a `"` ends it.

use std::fmt;

/// Where something is in the source, for an error a human can act on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Pos {
    pub line: usize,
    pub column: usize,
}

impl fmt::Display for Pos {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.line, self.column)
    }
}

/// An element: a name, ordered attributes, text and children.
#[derive(Clone, Debug, PartialEq)]
pub struct Element {
    pub name: String,
    /// Attributes in source order — the dump and the errors read better in the order a human wrote
    /// them, and a duplicate attribute is an error rather than "last one wins".
    pub attrs: Vec<(String, String, Pos)>,
    /// Text directly inside this element, trimmed. Mixed content (text and children interleaved) is
    /// not part of the subset: an element is either a container or a text run.
    pub text: String,
    pub children: Vec<Element>,
    pub pos: Pos,
}

impl Element {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(key, _, _)| key == name)
            .map(|(_, value, _)| value.as_str())
    }

    pub fn attr_pos(&self, name: &str) -> Option<Pos> {
        self.attrs
            .iter()
            .find(|(key, _, _)| key == name)
            .map(|(_, _, pos)| *pos)
    }
}

/// Why a document could not be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum XmlError {
    /// The source ended inside a tag, a comment or an element.
    UnexpectedEnd { expected: String },
    /// A character that cannot start anything here.
    Unexpected { found: char, what: String, pos: Pos },
    /// An element was closed by a tag with another name.
    MismatchedClose {
        expected: String,
        found: String,
        pos: Pos,
    },
    /// The same attribute twice on one element.
    DuplicateAttribute { element: String, attr: String, pos: Pos },
    /// A tag name that is not a name.
    BadName { found: String, pos: Pos },
    /// Markup nested beyond the parser's stack-safe limit.
    TooDeep { pos: Pos },
}

impl fmt::Display for XmlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            XmlError::UnexpectedEnd { expected } => {
                write!(f, "the document ended while expecting {expected}")
            }
            XmlError::Unexpected { found, what, pos } => {
                write!(f, "{pos}: unexpected {found:?} while reading {what}")
            }
            XmlError::MismatchedClose { expected, found, pos } => {
                write!(f, "{pos}: </{found}> closes <{expected}>")
            }
            XmlError::DuplicateAttribute { element, attr, pos } => {
                write!(f, "{pos}: <{element}> sets `{attr}` twice")
            }
            XmlError::BadName { found, pos } => write!(f, "{pos}: {found:?} is not a tag name"),
            XmlError::TooDeep { pos } => {
                write!(f, "{pos}: markup is nested too deeply (limit {MAX_DEPTH})")
            }
        }
    }
}

impl std::error::Error for XmlError {}

/// Deepest markup nesting the recursive parser accepts; a generated or hostile document fails as
/// an error instead of overflowing the stack.
const MAX_DEPTH: usize = 256;

struct Parser<'a> {
    src: &'a [u8],
    at: usize,
    line: usize,
    column: usize,
}

impl<'a> Parser<'a> {
    fn new(src: &'a str) -> Parser<'a> {
        Parser {
            src: src.as_bytes(),
            at: 0,
            line: 1,
            column: 1,
        }
    }

    fn pos(&self) -> Pos {
        Pos {
            line: self.line,
            column: self.column,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.src.get(self.at).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let byte = self.peek()?;
        self.at += 1;
        if byte == b'\n' {
            self.line += 1;
            self.column = 1;
        } else {
            self.column += 1;
        }
        Some(byte)
    }

    fn starts_with(&self, text: &str) -> bool {
        self.src[self.at..].starts_with(text.as_bytes())
    }

    fn skip_past(&mut self, text: &str) -> bool {
        if self.starts_with(text) {
            for _ in 0..text.len() {
                self.bump();
            }
            true
        } else {
            false
        }
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\r' | b'\n')) {
            self.bump();
        }
    }

    /// Whitespace and comments. Comments may appear wherever whitespace may.
    fn skip_trivia(&mut self) -> Result<(), XmlError> {
        loop {
            self.skip_ws();
            if self.starts_with("<!--") {
                self.skip_past("<!--");
                loop {
                    if self.at >= self.src.len() {
                        return Err(XmlError::UnexpectedEnd {
                            expected: "`-->`".to_string(),
                        });
                    }
                    if self.skip_past("-->") {
                        break;
                    }
                    self.bump();
                }
                continue;
            }
            return Ok(());
        }
    }

    fn read_name(&mut self) -> Result<String, XmlError> {
        let start = self.at;
        while matches!(self.peek(), Some(c) if c.is_ascii_alphanumeric() || c == b'_' || c == b'-' || c == b'.' || c == b':')
        {
            self.bump();
        }
        if start == self.at {
            return Err(XmlError::BadName {
                found: self
                    .peek()
                    .map(|c| (c as char).to_string())
                    .unwrap_or_else(|| "<end>".to_string()),
                pos: self.pos(),
            });
        }
        Ok(String::from_utf8_lossy(&self.src[start..self.at]).to_string())
    }

    /// An element starting at a `<` that is not a comment or a close tag.
    fn read_element(&mut self, depth: usize) -> Result<Element, XmlError> {
        if depth > MAX_DEPTH {
            return Err(XmlError::TooDeep { pos: self.pos() });
        }
        let pos = self.pos();
        self.skip_past("<");
        let name = self.read_name()?;
        let mut attrs: Vec<(String, String, Pos)> = Vec::new();
        loop {
            // Trivia, not just whitespace: a comment between two attributes is legal markup and
            // somebody *will* put one there while explaining a value.
            self.skip_trivia()?;
            match self.peek() {
                None => {
                    return Err(XmlError::UnexpectedEnd {
                        expected: format!("`>` closing <{name}>"),
                    })
                }
                Some(b'/') => {
                    self.bump();
                    if !self.skip_past(">") {
                        return Err(XmlError::UnexpectedEnd {
                            expected: format!("`>` after `<{name}/`"),
                        });
                    }
                    return Ok(Element {
                        name,
                        attrs,
                        text: String::new(),
                        children: Vec::new(),
                        pos,
                    });
                }
                Some(b'>') => {
                    self.bump();
                    break;
                }
                Some(_) => {
                    let attr_pos = self.pos();
                    let key = self.read_name()?;
                    self.skip_ws();
                    if !self.skip_past("=") {
                        return Err(XmlError::Unexpected {
                            found: self.peek().map(|c| c as char).unwrap_or('<'),
                            what: format!("`=` after `{key}` in <{name}>"),
                            pos: self.pos(),
                        });
                    }
                    self.skip_ws();
                    let quote = match self.peek() {
                        Some(q @ (b'"' | b'\'')) => q,
                        _ => {
                            return Err(XmlError::Unexpected {
                                found: self.peek().map(|c| c as char).unwrap_or('<'),
                                what: format!("a quoted value for `{key}`"),
                                pos: self.pos(),
                            })
                        }
                    };
                    self.bump();
                    let start = self.at;
                    while self.peek() != Some(quote) {
                        if self.at >= self.src.len() {
                            return Err(XmlError::UnexpectedEnd {
                                expected: format!("the closing quote of `{key}`"),
                            });
                        }
                        self.bump();
                    }
                    let value = String::from_utf8_lossy(&self.src[start..self.at]).to_string();
                    self.bump();
                    if attrs.iter().any(|(k, _, _)| *k == key) {
                        return Err(XmlError::DuplicateAttribute {
                            element: name,
                            attr: key,
                            pos: attr_pos,
                        });
                    }
                    attrs.push((key, value, attr_pos));
                }
            }
        }

        // Content: text and children, until the matching close tag.
        let mut children = Vec::new();
        let mut text = String::new();
        loop {
            // Text up to the next tag, or the end.
            let start = self.at;
            while let Some(byte) = self.peek() {
                if byte == b'<' {
                    break;
                }
                self.bump();
            }
            if start != self.at {
                text.push_str(&String::from_utf8_lossy(&self.src[start..self.at]));
            }
            self.skip_trivia()?;
            match self.peek() {
                None => {
                    return Err(XmlError::UnexpectedEnd {
                        expected: format!("</{name}>"),
                    })
                }
                Some(b'<') if self.starts_with("</") => {
                    let close_pos = self.pos();
                    self.skip_past("</");
                    let closed = self.read_name()?;
                    self.skip_ws();
                    if !self.skip_past(">") {
                        return Err(XmlError::UnexpectedEnd {
                            expected: format!("`>` after `</{closed}`"),
                        });
                    }
                    if closed != name {
                        return Err(XmlError::MismatchedClose {
                            expected: name,
                            found: closed,
                            pos: close_pos,
                        });
                    }
                    break;
                }
                Some(b'<') => {
                    children.push(self.read_element(depth + 1)?);
                }
                // A non-`<` byte after the trivia is **text that followed a comment**:
                // `<a><!--note-->words</a>` is one content, not a parse failure. The next pass of
                // the loop collects it (and always advances, so this cannot spin).
                Some(_) => continue,
            }
        }

        Ok(Element {
            name,
            attrs,
            text: text.trim().to_string(),
            children,
            pos,
        })
    }
}

/// Parse a document whose root element is returned.
///
/// A leading `<?xml …?>` or `<!DOCTYPE …>` line is skipped: markup files are edited by people and by
/// editors, and refusing a declaration would be pedantry with no upside.
pub fn parse(source: &str) -> Result<Element, XmlError> {
    let mut parser = Parser::new(source);
    // Byte-order mark.
    if source.starts_with('\u{feff}') {
        parser.bump();
        parser.bump();
        parser.bump();
    }
    parser.skip_trivia()?;
    for declaration in ["<?xml", "<!DOCTYPE"] {
        if parser.starts_with(declaration) {
            while let Some(byte) = parser.bump() {
                if byte == b'>' {
                    break;
                }
            }
            parser.skip_trivia()?;
        }
    }
    let root = parser.read_element(0)?;
    parser.skip_trivia()?;
    if let Some(byte) = parser.peek() {
        return Err(XmlError::Unexpected {
            found: byte as char,
            what: "the end of the document".to_string(),
            pos: parser.pos(),
        });
    }
    Ok(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elements_attributes_and_text_are_read_in_order() {
        let root =
            parse(r#"<root a="1" b='two'><child>Привет, мир!</child><empty/></root>"#).expect("a document");
        assert_eq!(root.name, "root");
        assert_eq!(root.attr("a"), Some("1"));
        assert_eq!(root.attr("b"), Some("two"), "single quotes are markup too");
        assert_eq!(root.attr("missing"), None);
        assert_eq!(root.children.len(), 2);
        let child = &root.children[0];
        assert_eq!(child.name, "child");
        // Text is verbatim — Cyrillic and punctuation — and trimmed only at its edges.
        assert_eq!(child.text, "Привет, мир!");
        assert!(root.children[1].children.is_empty() && root.children[1].text.is_empty());
        // Attributes keep source order, and their positions are recorded.
        let names: Vec<&str> = root.attrs.iter().map(|(k, _, _)| k.as_str()).collect();
        assert_eq!(names, vec!["a", "b"]);
        assert_eq!(root.attr_pos("a").map(|p| (p.line, p.column)), Some((1, 7)));
    }

    #[test]
    fn text_after_a_comment_is_still_content() {
        // Found by the `markup` fuzz target: a comment in the middle of an element's words left a
        // non-tag byte for the content loop, which called it impossible.
        let root = parse("<a>before<!--a note-->after</a>").expect("it parses");
        assert_eq!(root.text, "beforeafter", "a comment is not the end of the words");
        assert!(root.children.is_empty());
    }

    #[test]
    fn comments_and_declarations_are_trivia() {
        let source = "\u{feff}<?xml version=\"1.0\"?>\n<!DOCTYPE ui>\n<!-- top -->\n<r <!-- between attributes --> a=\"1\"><!-- inside --><child>text</child><!-- before close --></r><!-- after -->";
        let root = parse(source).expect("a document");
        assert_eq!(root.name, "r");
        assert_eq!(root.attr("a"), Some("1"));
        assert_eq!(root.children.len(), 1);
        assert_eq!(root.children[0].text, "text");
    }

    #[test]
    fn an_attribute_value_may_contain_angle_brackets() {
        let root = parse("<r a=\"x<y>z\" b=\"a > b\"/>").expect("a document");
        assert_eq!(root.attr("a"), Some("x<y>z"), "only the quote ends a value");
        assert_eq!(root.attr("b"), Some("a > b"));
    }

    #[test]
    fn errors_carry_the_position_and_say_what_was_expected() {
        // A mismatched close names both tags, on the line it happened.
        let err = parse("<r>\n  <b></c>\n</r>").expect_err("a mismatch");
        match err {
            XmlError::MismatchedClose { expected, found, pos } => {
                assert_eq!(expected, "b");
                assert_eq!(found, "c");
                assert_eq!((pos.line, pos.column), (2, 6));
            }
            other => panic!("{other:?}"),
        }
        // A duplicate attribute is an error, not "last one wins".
        let err = parse(r#"<r a="1" a="2"/>"#).expect_err("a duplicate");
        match err {
            XmlError::DuplicateAttribute { element, attr, pos } => {
                assert_eq!(element, "r");
                assert_eq!(attr, "a");
                assert_eq!((pos.line, pos.column), (1, 10));
            }
            other => panic!("{other:?}"),
        }
        // An unclosed element names the tag it wanted.
        let err = parse("<r><a>").expect_err("unclosed");
        assert!(
            matches!(&err, XmlError::UnexpectedEnd { expected } if expected == "</a>"),
            "{err:?}"
        );
        // Junk after the root is refused rather than ignored.
        let err = parse("<r/>x").expect_err("trailing junk");
        assert!(matches!(&err, XmlError::Unexpected { found: 'x', .. }), "{err:?}");
        // An empty document is a bad name at the start.
        let err = parse("").expect_err("an empty document");
        assert!(matches!(err, XmlError::BadName { .. }), "{err:?}");
    }

    #[test]
    fn nesting_beyond_the_limit_is_an_error_not_a_stack_overflow() {
        let deep = format!(
            "{}x{}",
            "<pane>".repeat(MAX_DEPTH + 10),
            "</pane>".repeat(MAX_DEPTH + 10)
        );
        let err = parse(&deep).expect_err("too deep");
        assert!(matches!(err, XmlError::TooDeep { .. }), "{err:?}");
        let okay = format!("{}x{}", "<pane>".repeat(MAX_DEPTH), "</pane>".repeat(MAX_DEPTH));
        assert!(parse(&okay).is_ok());
    }
}
