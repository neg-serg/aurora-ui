// SPDX-License-Identifier: MPL-2.0
//! A minimal JSON writer: one flat object of scalars, plus escaping.
//!
//! The state dump is the contract the end-to-end suite asserts on, and it used to be a sentence
//! (`token=… view=… pl='…' out0='a|b|c'`) parsed on the other side by a regex. A sentence needs a
//! quoting rule for every value that can contain a space — so a playlist called `ktl 2` and a
//! filter that is one space long were both "handled" by the reader rather than by the writer —
//! and every new key was a new chance for the two sides to disagree about the grammar.
//!
//! One object per dump moves that job to the side that owns the names: the app writes an object,
//! the test reads a name. Nothing here knows what a state dump is; it is a string builder with
//! escaping rules and no dependencies.

/// A JSON object under construction. Keys are written in insertion order, which keeps a dump
/// readable and a diff between two dumps meaningful.
pub struct Obj {
    buf: String,
    first: bool,
}

impl Default for Obj {
    fn default() -> Self {
        Self::new()
    }
}

impl Obj {
    pub fn new() -> Obj {
        Obj {
            buf: String::from("{"),
            first: true,
        }
    }

    fn key(&mut self, key: &str) {
        if !self.first {
            self.buf.push(',');
        }
        self.first = false;
        escape_into(&mut self.buf, key);
        self.buf.push(':');
    }

    /// A string value. Quotes, backslashes and control characters are escaped; everything else,
    /// Cyrillic included, is written as UTF-8, because a dump is read by a human when it fails.
    pub fn str(&mut self, key: &str, value: &str) -> &mut Obj {
        self.key(key);
        escape_into(&mut self.buf, value);
        self
    }

    /// A number, written with `Display` so a caller can decide the precision (`{:.2}` for a zoom
    /// multiplier). `NaN` and infinities are not JSON, so they are written as `null` rather than
    /// producing a line the reader cannot parse.
    pub fn num(&mut self, key: &str, value: impl std::fmt::Display) -> &mut Obj {
        self.key(key);
        let mut text = value.to_string();
        if !text.bytes().all(|b| b.is_ascii_digit() || b"-+.eE".contains(&b)) {
            text = String::from("null");
        }
        self.buf.push_str(&text);
        self
    }

    /// `true` / `false`, as JSON spells them. A dump is not a shell script: the reader compares
    /// with a language that has booleans, so 0/1 here would be a second spelling to remember.
    pub fn bool(&mut self, key: &str, value: bool) -> &mut Obj {
        self.key(key);
        self.buf.push_str(if value { "true" } else { "false" });
        self
    }

    /// A value already written as JSON — a nested object, for callers that group their keys.
    pub fn raw(&mut self, key: &str, json: &str) -> &mut Obj {
        self.key(key);
        self.buf.push_str(json);
        self
    }

    pub fn finish(mut self) -> String {
        self.buf.push('}');
        self.buf
    }
}

/// Escape `value` into `out` as a JSON string literal, quotes included.
fn escape_into(out: &mut String, value: &str) {
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_escape_quotes_backslashes_and_controls() {
        let mut obj = Obj::new();
        obj.str("k", "a\"b\\c\n\r\t\u{1}")
            .bool("b", true)
            .num("n", 1.5)
            .num("bad", f32::NAN);
        assert_eq!(
            obj.finish(),
            "{\"k\":\"a\\\"b\\\\c\\n\\r\\t\\u0001\",\"b\":true,\"n\":1.5,\"bad\":null}"
        );
    }

    #[test]
    fn non_ascii_keys_and_values_stay_utf8_and_the_order_is_the_insertion_order() {
        let mut obj = Obj::new();
        obj.str("clé", "Café").num("a", 1).raw("nested", "{\"x\":1}");
        assert_eq!(obj.finish(), "{\"clé\":\"Café\",\"a\":1,\"nested\":{\"x\":1}}");
        // A number that is not a JSON number (a formatted NaN, an infinity, a sentence) is null.
        let mut obj = Obj::new();
        obj.num("a", f32::NAN).num("b", f32::INFINITY).num("c", "abc");
        assert_eq!(obj.finish(), "{\"a\":null,\"b\":null,\"c\":null}");
    }
}
