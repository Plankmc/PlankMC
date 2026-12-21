//! The coloured text component vanilla prints NBT as (`NbtUtils.toPrettyComponent`,
//! `TextComponentTagVisitor` with its rich styling and no indentation).
//!
//! The result is one flat component: an empty text with every piece as a sibling, because the
//! visitor appends each token to a single mutable component. Keys are aqua (quoted when they are
//! not a simple value), string contents green between plain quotes, numbers gold, and the type
//! suffixes (`b`, `s`, `L`, `f`, `d`, ...) red.

use std::fmt::Write as _;

use plank_nbt::{Compound, Tag};
use plank_types::TextComponent;
use plank_types::text::{NamedColor, TextColor};

/// Lists shorter than this wrap their elements (vanilla keeps them inline).
const INLINE_LIST_THRESHOLD: usize = 8;
/// The nesting depth from which a list or compound is folded.
const MAX_DEPTH: usize = 64;
/// The most elements of an array or a wrapped list shown.
const MAX_LENGTH: usize = 128;

/// Vanilla's `SIMPLE_VALUE`: a compound key matching it is written without quotes.
fn is_simple_value(key: &str) -> bool {
    !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'))
}

/// `StringTag.quoteAndEscape` split into `(quote, body)`: double quotes unless the text has a
/// double quote before any single quote; backslashes, the chosen quote and control characters
/// are escaped.
fn quote_and_escape(text: &str) -> (char, String) {
    let mut body = String::with_capacity(text.len());
    let mut quote = None;
    for c in text.chars() {
        match c {
            '\\' => body.push_str("\\\\"),
            '"' | '\'' => {
                let q = *quote.get_or_insert(if c == '"' { '\'' } else { '"' });
                if q == c {
                    body.push('\\');
                }
                body.push(c);
            }
            '\u{8}' => body.push_str("\\b"),
            '\t' => body.push_str("\\t"),
            '\n' => body.push_str("\\n"),
            '\u{c}' => body.push_str("\\f"),
            '\r' => body.push_str("\\r"),
            c if (c as u32) < 0x20 => {
                let _ = write!(body, "\\x{:02X}", c as u32);
            }
            c => body.push(c),
        }
    }
    (quote.unwrap_or('"'), body)
}

/// Java's `String.valueOf` for each tag value (numbers use Java's shortest form).
fn number_text(tag: &Tag) -> String {
    match tag {
        Tag::Byte(v) => v.to_string(),
        Tag::Short(v) => v.to_string(),
        Tag::Int(v) => v.to_string(),
        Tag::Long(v) => v.to_string(),
        Tag::Float(v) => {
            if v.is_finite() {
                plank_items::ops::java_float_string(*v)
            } else if v.is_nan() {
                "NaN".to_owned()
            } else if v.is_sign_negative() {
                "-Infinity".to_owned()
            } else {
                "Infinity".to_owned()
            }
        }
        Tag::Double(v) => {
            if v.is_finite() {
                plank_items::ops::java_double_string(*v)
            } else if v.is_nan() {
                "NaN".to_owned()
            } else if v.is_sign_negative() {
                "-Infinity".to_owned()
            } else {
                "Infinity".to_owned()
            }
        }
        _ => String::new(),
    }
}

/// The type suffix of a number tag, in red.
fn suffix(tag: &Tag) -> Option<&'static str> {
    match tag {
        Tag::Byte(_) => Some("b"),
        Tag::Short(_) => Some("s"),
        Tag::Long(_) => Some("L"),
        Tag::Float(_) => Some("f"),
        Tag::Double(_) => Some("d"),
        _ => None,
    }
}

/// The pieces of one pretty NBT value.
struct Visitor {
    pieces: Vec<TextComponent>,
    /// Vanilla's plain styling: every piece carries no style.
    plain_styling: bool,
}

impl Visitor {
    fn plain(&mut self, text: impl Into<String>) {
        self.pieces.push(TextComponent::text(text));
    }

    fn colored(&mut self, text: impl Into<String>, color: NamedColor) {
        if self.plain_styling {
            self.plain(text);
        } else {
            self.pieces
                .push(TextComponent::text(text).color(TextColor::Named(color)));
        }
    }

    fn visit(&mut self, tag: &Tag, depth: usize) {
        match tag {
            Tag::Byte(_)
            | Tag::Short(_)
            | Tag::Int(_)
            | Tag::Long(_)
            | Tag::Float(_)
            | Tag::Double(_) => {
                self.colored(number_text(tag), NamedColor::Gold);
                if let Some(suffix) = suffix(tag) {
                    self.colored(suffix, NamedColor::Red);
                }
            }
            Tag::String(text) => {
                let (quote, body) = quote_and_escape(text);
                self.plain(quote.to_string());
                self.colored(body, NamedColor::Green);
                self.plain(quote.to_string());
            }
            Tag::ByteArray(values) => {
                self.array(
                    values.iter().map(ToString::to_string),
                    "B",
                    "b",
                    values.len(),
                );
            }
            Tag::IntArray(values) => {
                self.array(
                    values.iter().map(ToString::to_string),
                    "I",
                    "",
                    values.len(),
                );
            }
            Tag::LongArray(values) => {
                self.array(
                    values.iter().map(ToString::to_string),
                    "L",
                    "L",
                    values.len(),
                );
            }
            Tag::List(items) => self.list(items, depth),
            Tag::Compound(compound) => self.compound(compound, depth),
        }
    }

    /// A list: inline unless it wraps (short, with a non-number element).
    fn list(&mut self, items: &[Tag], depth: usize) {
        if items.is_empty() {
            self.plain("[");
            self.plain("]");
            return;
        }
        if depth >= MAX_DEPTH {
            self.plain("[");
            self.colored("<...>", NamedColor::Gray);
            self.plain("]");
            return;
        }
        let wrapped = should_wrap_list_elements(items);
        self.plain("[");
        let shown = if wrapped {
            items.len().min(MAX_LENGTH)
        } else {
            items.len()
        };
        for (index, item) in items.iter().take(shown).enumerate() {
            if wrapped {
                // The entry indentation, empty without indentation.
                self.plain("");
            }
            if index != 0 {
                self.plain(",");
                self.plain(" ");
            }
            self.visit(item, depth + 1);
        }
        if wrapped && items.len() > MAX_LENGTH {
            self.plain("");
            self.colored("<...>", NamedColor::Gray);
        }
        self.plain("]");
    }

    /// A compound in Paper's hash order, every key preceded by the (empty) entry indentation.
    fn compound(&mut self, compound: &Compound, depth: usize) {
        if compound.is_empty() {
            self.plain("{");
            self.plain("}");
            return;
        }
        if depth >= MAX_DEPTH {
            self.plain("{");
            self.colored("<...>", NamedColor::Gray);
            self.plain("}");
            return;
        }
        self.plain("{");
        let entries: Vec<(&str, &Tag)> = compound.iter().collect();
        let entries = paper_order(&entries);
        for (index, (key, value)) in entries.iter().enumerate() {
            self.plain("");
            self.key(key);
            self.plain(":");
            self.plain(" ");
            self.visit(value, depth + 1);
            if index != entries.len() - 1 {
                self.plain(",");
                self.plain(" ");
            }
        }
        self.plain("}");
    }

    /// One array tag: `[<prefix>;` then at most [`MAX_LENGTH`] elements with their suffix.
    fn array(
        &mut self,
        values: impl Iterator<Item = String>,
        prefix: &str,
        suffix: &str,
        length: usize,
    ) {
        self.plain("[");
        self.colored(prefix, NamedColor::Red);
        self.plain(";");
        for (index, value) in values.take(MAX_LENGTH).enumerate() {
            self.plain(" ");
            self.colored(value, NamedColor::Gold);
            if !suffix.is_empty() {
                self.colored(suffix, NamedColor::Red);
            }
            if index != length - 1 {
                self.plain(",");
            }
        }
        if length > MAX_LENGTH {
            self.colored("<...>", NamedColor::Gray);
        }
        self.plain("]");
    }

    fn key(&mut self, key: &str) {
        if is_simple_value(key) {
            self.colored(key, NamedColor::Aqua);
            return;
        }
        let (quote, body) = quote_and_escape(key);
        self.plain(quote.to_string());
        self.colored(body, NamedColor::Aqua);
        self.plain(quote.to_string());
    }
}

/// `TextComponentTagVisitor.shouldWrapListElements`: short lists of numbers stay inline;
/// long lists or lists with a non-number element wrap.
fn should_wrap_list_elements(items: &[Tag]) -> bool {
    if items.len() >= INLINE_LIST_THRESHOLD {
        return false;
    }
    items.iter().any(|item| {
        !matches!(
            item,
            Tag::Byte(_)
                | Tag::Short(_)
                | Tag::Int(_)
                | Tag::Long(_)
                | Tag::Float(_)
                | Tag::Double(_)
        )
    })
}

/// `HashCommon.mix(int)`: the mixing fastutil's hash maps apply to a key's hash.
fn mix32(hash: i32) -> u32 {
    let h = hash.cast_unsigned().wrapping_mul(0x9E37_79B9);
    h ^ (h >> 16)
}

/// The maximum fill of a fastutil table before it rehashes (`n * 0.8`, as whole entries).
fn max_fill(capacity: usize) -> usize {
    capacity * 4 / 5
}

/// Inserts `index` under `keys[index]` into an open-addressing table.
fn insert(table: &mut [Option<usize>], keys: &[&str], index: usize) {
    let mask = table.len() - 1;
    let hash = mix32(plank_brigadier::java::string_hash(keys[index]));
    let mut pos = (hash as usize) & mask;
    while table[pos].is_some() {
        pos = (pos + 1) & mask;
    }
    table[pos] = Some(index);
}

/// The order Paper's `CompoundTag` iterates its keys: a fastutil `Object2ObjectOpenHashMap`
/// (initial expected size 8, load factor 0.8) scanned from the end of its table. This is what
/// the vanilla tag visitor prints (keys unsorted), so the pretty output follows it.
fn paper_order<'a>(entries: &[(&'a str, &'a Tag)]) -> Vec<(&'a str, &'a Tag)> {
    let keys: Vec<&str> = entries.iter().map(|(key, _)| *key).collect();
    let mut table: Vec<Option<usize>> = vec![None; 16];
    for index in 0..keys.len() {
        if index >= max_fill(table.len()) {
            let old = std::mem::take(&mut table);
            table = vec![None; old.len() * 2];
            // A rehash reinserts the old table scanned from its end.
            for &slot in old.iter().rev().flatten() {
                insert(&mut table, &keys, slot);
            }
        }
        insert(&mut table, &keys, index);
    }
    table
        .iter()
        .rev()
        .flatten()
        .map(|&index| entries[index])
        .collect()
}

/// The pretty component of `tag` (`NbtUtils.toPrettyComponent`).
pub fn to_pretty_component(tag: &Tag) -> TextComponent {
    to_component(tag, false)
}

/// [`to_pretty_component`] with vanilla's plain (`plain: true`) or rich styling.
pub fn to_component(tag: &Tag, plain_styling: bool) -> TextComponent {
    let mut visitor = Visitor {
        pieces: Vec::new(),
        plain_styling,
    };
    visitor.visit(tag, 0);
    TextComponent {
        extra: visitor.pieces,
        ..TextComponent::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(component: &TextComponent) -> Vec<String> {
        component
            .extra
            .iter()
            .map(|piece| match &piece.content {
                plank_types::text::Content::Text(text) => text.clone(),
                _ => String::new(),
            })
            .collect()
    }

    #[test]
    fn numbers_keep_java_form_with_colored_suffixes() {
        let component = to_pretty_component(&Tag::Int(5));
        assert_eq!(component.extra.len(), 1);
        assert_eq!(
            component.extra[0].style.color,
            Some(TextColor::Named(NamedColor::Gold))
        );
        let component = to_pretty_component(&Tag::Double(-60.0));
        assert_eq!(texts(&component), ["-60.0", "d"]);
        assert_eq!(
            component.extra[1].style.color,
            Some(TextColor::Named(NamedColor::Red))
        );
    }

    #[test]
    fn compounds_follow_papers_hash_order_and_strings_their_quotes() {
        let compound = Compound::new().with("z", 1).with("id", "minecraft:chest");
        let component = to_pretty_component(&Tag::Compound(compound));
        assert_eq!(
            texts(&component),
            [
                "{",
                "",
                "id",
                ":",
                " ",
                "\"",
                "minecraft:chest",
                "\"",
                ",",
                " ",
                "",
                "z",
                ":",
                " ",
                "1",
                "}"
            ]
        );
    }

    #[test]
    fn arrays_carry_their_prefix_and_suffix() {
        let component = to_pretty_component(&Tag::ByteArray(vec![1, 2]));
        assert_eq!(
            texts(&component),
            ["[", "B", ";", " ", "1", "b", ",", " ", "2", "b", "]"]
        );
    }
}
