//! Gson-compatible pretty printing of the admin lists.
//!
//! Vanilla writes the lists with a Gson instance in pretty-printing mode and its defaults:
//! two-space indentation, `"key": value`, HTML-safe string escaping, null properties left
//! out, an empty array written as `[]` and no trailing newline. Plank writes byte-identical
//! files for the same entries in the same order.

use std::fmt::Write as _;

/// One property value of an entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Field {
    /// A JSON string.
    Str(String),
    /// A JSON integer.
    Int(i64),
    /// A JSON boolean.
    Bool(bool),
}

/// One entry: its properties in write order. Null properties are simply not listed.
pub(crate) type Object = Vec<(&'static str, Field)>;

/// The array of `objects`, as Gson's pretty printer writes it.
pub(crate) fn pretty_array(objects: &[Object]) -> String {
    if objects.is_empty() {
        return "[]".to_owned();
    }
    let mut out = String::from("[\n");
    for (i, object) in objects.iter().enumerate() {
        if i > 0 {
            out.push_str(",\n");
        }
        if object.is_empty() {
            out.push_str("  {}");
            continue;
        }
        out.push_str("  {\n");
        for (j, (key, value)) in object.iter().enumerate() {
            if j > 0 {
                out.push_str(",\n");
            }
            out.push_str("    ");
            write_string(&mut out, key);
            out.push_str(": ");
            match value {
                Field::Str(text) => write_string(&mut out, text),
                Field::Int(n) => {
                    let _ = write!(out, "{n}");
                }
                Field::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            }
        }
        out.push_str("\n  }");
    }
    out.push_str("\n]");
    out
}

/// Writes `text` as a JSON string with Gson's default (HTML-safe) escaping.
fn write_string(out: &mut String, text: &str) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\u{c}' => out.push_str("\\f"),
            // Gson's HTML-safe set and the two JavaScript line separators.
            '<' | '>' | '&' | '=' | '\'' | '\u{2028}' | '\u{2029}' => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c if u32::from(c) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_array_is_two_bytes() {
        assert_eq!(pretty_array(&[]), "[]");
    }

    #[test]
    fn objects_are_indented_like_gson() {
        let objects = vec![
            vec![
                ("name", Field::Str("a".into())),
                ("level", Field::Int(4)),
                ("flag", Field::Bool(false)),
            ],
            vec![("name", Field::Str("b".into()))],
        ];
        assert_eq!(
            pretty_array(&objects),
            "[\n  {\n    \"name\": \"a\",\n    \"level\": 4,\n    \"flag\": false\n  },\n  {\n    \
             \"name\": \"b\"\n  }\n]"
        );
    }

    #[test]
    fn strings_use_html_safe_escapes() {
        let mut out = String::new();
        write_string(&mut out, "a\"b\\c\n<x>&='\u{1}\u{2028}é");
        assert_eq!(
            out,
            "\"a\\\"b\\\\c\\n\\u003cx\\u003e\\u0026\\u003d\\u0027\\u0001\\u2028é\""
        );
    }
}
