//! The ops trait the component schemas are written against, with NBT, JSON and hash
//! implementations.
//!
//! [`Ops`] plays the role of vanilla's `DynamicOps`: a schema ([`crate::codec::Codec`]) builds a
//! value of the target format through the `create_*` methods and reads one back through
//! [`Ops::view`]. Three targets exist:
//!
//! * [`NbtOps`] ([`plank_nbt::Tag`]): disk form and the network NBT of the types without a
//!   dedicated stream codec. Booleans become bytes; reading accepts any numeric tag for any
//!   numeric or boolean field, like vanilla.
//! * [`JsonOps`] ([`serde_json::Value`]): the default components of every item, as the data
//!   generator writes them. Floats are written through Java's `Float.toString` form so that
//!   re-encoding a decoded value reproduces the file.
//! * [`crate::hash::HashOps`] (`u32`): CRC32C hashes, write-only.
//!
//! Map keys are always strings (every codec Plank models uses string keys).

use std::borrow::Cow;

use plank_nbt::{Compound, Tag};
use serde_json::Value;

/// A number read from a value, keeping the type it was stored with (vanilla boxes NBT numbers
/// as `Byte`, `Short`, `Integer`, ... and JSON numbers lazily).
#[derive(Debug, Clone, Copy, PartialEq)]
#[allow(missing_docs)] // one variant per Java number type
pub enum Number {
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
}

// The conversions follow Java's `Number.xxxValue()`: integer narrowing keeps the low bits,
// floating-point to integer truncates toward zero and saturates (NaN gives 0), which is exactly
// Rust's `as`.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_lossless
)]
impl Number {
    /// Java `byteValue()`.
    pub fn as_i8(self) -> i8 {
        self.as_i32() as i8
    }

    /// Java `shortValue()`.
    pub fn as_i16(self) -> i16 {
        self.as_i32() as i16
    }

    /// Java `intValue()`.
    pub fn as_i32(self) -> i32 {
        match self {
            Self::Byte(v) => v as i32,
            Self::Short(v) => v as i32,
            Self::Int(v) => v,
            Self::Long(v) => v as i32,
            Self::Float(v) => v as i32,
            Self::Double(v) => v as i32,
        }
    }

    /// Java `longValue()`.
    pub fn as_i64(self) -> i64 {
        match self {
            Self::Byte(v) => v as i64,
            Self::Short(v) => v as i64,
            Self::Int(v) => v as i64,
            Self::Long(v) => v,
            Self::Float(v) => v as i64,
            Self::Double(v) => v as i64,
        }
    }

    /// Java `floatValue()`.
    pub fn as_f32(self) -> f32 {
        match self {
            Self::Byte(v) => v as f32,
            Self::Short(v) => v as f32,
            Self::Int(v) => v as f32,
            Self::Long(v) => v as f32,
            Self::Float(v) => v,
            Self::Double(v) => v as f32,
        }
    }

    /// Java `doubleValue()`.
    pub fn as_f64(self) -> f64 {
        match self {
            Self::Byte(v) => v as f64,
            Self::Short(v) => v as f64,
            Self::Int(v) => v as f64,
            Self::Long(v) => v as f64,
            Self::Float(v) => v as f64,
            Self::Double(v) => v,
        }
    }
}

/// What a value of some target format is, as seen by a decoder.
#[derive(Debug)]
pub enum View<'a, V: Clone> {
    /// No value (NBT `End`, JSON `null`).
    Empty,
    /// A boolean (JSON only; NBT stores booleans as bytes).
    Bool(bool),
    /// A number.
    Number(Number),
    /// A string.
    String(&'a str),
    /// A list. NBT arrays are not lists here (see the array variants).
    List(Vec<Cow<'a, V>>),
    /// A map with string keys, in stored order.
    Map(Vec<(&'a str, &'a V)>),
    /// A byte array (NBT only).
    ByteArray(&'a [i8]),
    /// An int array (NBT only).
    IntArray(&'a [i32]),
    /// A long array (NBT only).
    LongArray(&'a [i64]),
    /// The target cannot be read (hash ops).
    Unsupported,
}

/// A target format for component schemas (vanilla `DynamicOps`).
pub trait Ops {
    /// A value of this format.
    type Value: Clone;

    /// A boolean.
    fn create_bool(&self, value: bool) -> Self::Value;
    /// A byte.
    fn create_byte(&self, value: i8) -> Self::Value;
    /// A short.
    fn create_short(&self, value: i16) -> Self::Value;
    /// An int.
    fn create_int(&self, value: i32) -> Self::Value;
    /// A long.
    fn create_long(&self, value: i64) -> Self::Value;
    /// A float.
    fn create_float(&self, value: f32) -> Self::Value;
    /// A double.
    fn create_double(&self, value: f64) -> Self::Value;
    /// A string.
    fn create_string(&self, value: &str) -> Self::Value;
    /// A list (vanilla `createList`; NBT keeps it a list even when every element is an int).
    fn create_list(&self, items: Vec<Self::Value>) -> Self::Value;
    /// A map or record with string keys, entries in encoding order.
    fn create_map(&self, entries: Vec<(String, Self::Value)>) -> Self::Value;
    /// A byte array (vanilla `createByteList`).
    fn create_byte_array(&self, values: Vec<i8>) -> Self::Value;
    /// An int array (vanilla `createIntList`, e.g. UUIDs and block positions).
    fn create_int_array(&self, values: Vec<i32>) -> Self::Value;
    /// A long array (vanilla `createLongList`).
    fn create_long_array(&self, values: Vec<i64>) -> Self::Value;

    /// Reads a value.
    fn view<'a>(&self, value: &'a Self::Value) -> View<'a, Self::Value>;

    /// Whether this target keeps distinctions that raw (schema-less) data has lost, so a value
    /// kept raw cannot be encoded into it faithfully. True for hashing only.
    fn requires_typed(&self) -> bool {
        false
    }

    /// `tag` itself, where this format is NBT.
    fn own_nbt(&self, tag: &Tag) -> Option<Self::Value> {
        let _ = tag;
        None
    }

    /// An empty map (vanilla `emptyMap`, also how `Unit` encodes).
    fn create_empty_map(&self) -> Self::Value {
        self.create_map(Vec::new())
    }

    /// Reads a number; booleans are not numbers.
    fn get_number(&self, value: &Self::Value) -> Option<Number> {
        match self.view(value) {
            View::Number(n) => Some(n),
            _ => None,
        }
    }

    /// Reads a boolean: a JSON boolean or any number (non-zero is true), like vanilla.
    fn get_bool(&self, value: &Self::Value) -> Option<bool> {
        match self.view(value) {
            View::Bool(b) => Some(b),
            View::Number(n) => Some(n.as_f64() != 0.0),
            _ => None,
        }
    }

    /// Reads a string.
    fn get_string<'a>(&self, value: &'a Self::Value) -> Option<&'a str> {
        match self.view(value) {
            View::String(s) => Some(s),
            _ => None,
        }
    }

    /// Reads a list; NBT arrays are read as lists of numbers (vanilla `getStream` accepts any
    /// collection tag).
    fn get_list<'a>(&self, value: &'a Self::Value) -> Option<Vec<Cow<'a, Self::Value>>> {
        match self.view(value) {
            View::List(items) => Some(items),
            View::ByteArray(a) => {
                Some(a.iter().map(|&v| Cow::Owned(self.create_byte(v))).collect())
            }
            View::IntArray(a) => Some(a.iter().map(|&v| Cow::Owned(self.create_int(v))).collect()),
            View::LongArray(a) => {
                Some(a.iter().map(|&v| Cow::Owned(self.create_long(v))).collect())
            }
            _ => None,
        }
    }

    /// Reads a map.
    fn get_map<'a>(&self, value: &'a Self::Value) -> Option<Vec<(&'a str, &'a Self::Value)>> {
        match self.view(value) {
            View::Map(entries) => Some(entries),
            _ => None,
        }
    }

    /// Reads an int stream: an int array or a list of numbers (vanilla `getIntStream`).
    fn get_int_array(&self, value: &Self::Value) -> Option<Vec<i32>> {
        match self.view(value) {
            View::IntArray(a) => Some(a.to_vec()),
            View::List(items) => items
                .iter()
                .map(|item| self.get_number(item).map(Number::as_i32))
                .collect(),
            _ => None,
        }
    }
}

// =============================================================================================
// NBT
// =============================================================================================

/// The NBT target ([`plank_nbt::Tag`]).
#[derive(Debug, Clone, Copy, Default)]
pub struct NbtOps;

impl Ops for NbtOps {
    type Value = Tag;

    fn own_nbt(&self, tag: &Tag) -> Option<Tag> {
        Some(tag.clone())
    }

    fn create_bool(&self, value: bool) -> Tag {
        Tag::Byte(i8::from(value))
    }

    fn create_byte(&self, value: i8) -> Tag {
        Tag::Byte(value)
    }

    fn create_short(&self, value: i16) -> Tag {
        Tag::Short(value)
    }

    fn create_int(&self, value: i32) -> Tag {
        Tag::Int(value)
    }

    fn create_long(&self, value: i64) -> Tag {
        Tag::Long(value)
    }

    fn create_float(&self, value: f32) -> Tag {
        Tag::Float(value)
    }

    fn create_double(&self, value: f64) -> Tag {
        Tag::Double(value)
    }

    fn create_string(&self, value: &str) -> Tag {
        Tag::String(value.to_owned())
    }

    fn create_list(&self, items: Vec<Tag>) -> Tag {
        Tag::List(items)
    }

    fn create_map(&self, entries: Vec<(String, Tag)>) -> Tag {
        Tag::Compound(entries.into_iter().collect::<Compound>())
    }

    fn create_byte_array(&self, values: Vec<i8>) -> Tag {
        Tag::ByteArray(values)
    }

    fn create_int_array(&self, values: Vec<i32>) -> Tag {
        Tag::IntArray(values)
    }

    fn create_long_array(&self, values: Vec<i64>) -> Tag {
        Tag::LongArray(values)
    }

    fn view<'a>(&self, value: &'a Tag) -> View<'a, Tag> {
        match value {
            Tag::Byte(v) => View::Number(Number::Byte(*v)),
            Tag::Short(v) => View::Number(Number::Short(*v)),
            Tag::Int(v) => View::Number(Number::Int(*v)),
            Tag::Long(v) => View::Number(Number::Long(*v)),
            Tag::Float(v) => View::Number(Number::Float(*v)),
            Tag::Double(v) => View::Number(Number::Double(*v)),
            Tag::String(s) => View::String(s),
            Tag::List(items) => View::List(items.iter().map(Cow::Borrowed).collect()),
            Tag::Compound(c) => View::Map(c.iter().collect()),
            Tag::ByteArray(a) => View::ByteArray(a),
            Tag::IntArray(a) => View::IntArray(a),
            Tag::LongArray(a) => View::LongArray(a),
        }
    }
}

// =============================================================================================
// JSON
// =============================================================================================

/// The JSON target ([`serde_json::Value`]), as vanilla's `JsonOps` with Gson's number printing.
#[derive(Debug, Clone, Copy, Default)]
pub struct JsonOps;

/// Java's `Float.toString` (or `Double.toString`) form of a finite shortest decimal string as
/// printed by Rust: plain notation in `[1e-3, 1e7)`, scientific (`1.0E7`) otherwise, and always
/// with a fractional part.
fn java_decimal(rust: &str, abs: f64) -> String {
    if abs == 0.0 || (1e-3..1e7).contains(&abs) {
        if rust.contains('.') {
            rust.to_owned()
        } else {
            format!("{rust}.0")
        }
    } else {
        // `rust` comes from `{:e}`: `d[.ddd]e[-]x`.
        let (mantissa, exponent) = rust.split_once('e').unwrap_or((rust, "0"));
        let mantissa = if mantissa.contains('.') {
            mantissa.to_owned()
        } else {
            format!("{mantissa}.0")
        };
        format!("{mantissa}E{exponent}")
    }
}

/// A JSON number from its decimal text, parsed by `serde_json` itself so that values written
/// here compare equal to values parsed from a file.
fn json_number(text: &str) -> Value {
    serde_json::from_str::<Value>(text).unwrap_or(Value::Null)
}

/// Java's `Float.toString` for a finite float.
pub fn java_float_string(value: f32) -> String {
    let abs = f64::from(value.abs());
    if abs == 0.0 || (1e-3..1e7).contains(&abs) {
        java_decimal(&format!("{value}"), abs)
    } else {
        java_decimal(&format!("{value:e}"), abs)
    }
}

/// Java's `Double.toString` for a finite double.
pub fn java_double_string(value: f64) -> String {
    let abs = value.abs();
    if abs == 0.0 || (1e-3..1e7).contains(&abs) {
        java_decimal(&format!("{value}"), abs)
    } else {
        java_decimal(&format!("{value:e}"), abs)
    }
}

impl Ops for JsonOps {
    type Value = Value;

    fn create_bool(&self, value: bool) -> Value {
        Value::Bool(value)
    }

    fn create_byte(&self, value: i8) -> Value {
        Value::from(value)
    }

    fn create_short(&self, value: i16) -> Value {
        Value::from(value)
    }

    fn create_int(&self, value: i32) -> Value {
        Value::from(value)
    }

    fn create_long(&self, value: i64) -> Value {
        Value::from(value)
    }

    fn create_float(&self, value: f32) -> Value {
        if value.is_finite() {
            json_number(&java_float_string(value))
        } else {
            Value::Null
        }
    }

    fn create_double(&self, value: f64) -> Value {
        if value.is_finite() {
            json_number(&java_double_string(value))
        } else {
            Value::Null
        }
    }

    fn create_string(&self, value: &str) -> Value {
        Value::String(value.to_owned())
    }

    fn create_list(&self, items: Vec<Value>) -> Value {
        Value::Array(items)
    }

    fn create_map(&self, entries: Vec<(String, Value)>) -> Value {
        Value::Object(entries.into_iter().collect())
    }

    fn create_byte_array(&self, values: Vec<i8>) -> Value {
        Value::Array(values.into_iter().map(Value::from).collect())
    }

    fn create_int_array(&self, values: Vec<i32>) -> Value {
        Value::Array(values.into_iter().map(Value::from).collect())
    }

    fn create_long_array(&self, values: Vec<i64>) -> Value {
        Value::Array(values.into_iter().map(Value::from).collect())
    }

    fn view<'a>(&self, value: &'a Value) -> View<'a, Value> {
        match value {
            Value::Null => View::Empty,
            Value::Bool(b) => View::Bool(*b),
            Value::Number(n) => View::Number(json_to_number(n)),
            Value::String(s) => View::String(s),
            Value::Array(items) => View::List(items.iter().map(Cow::Borrowed).collect()),
            Value::Object(map) => View::Map(map.iter().map(|(k, v)| (k.as_str(), v)).collect()),
        }
    }
}

/// A JSON number as the narrowest of int, long and double that holds it.
fn json_to_number(n: &serde_json::Number) -> Number {
    if let Some(i) = n.as_i64() {
        return i32::try_from(i).map_or(Number::Long(i), Number::Int);
    }
    if let Some(u) = n.as_u64() {
        return Number::Long(u.cast_signed());
    }
    Number::Double(n.as_f64().unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn java_float_strings() {
        assert_eq!(java_float_string(1.0), "1.0");
        assert_eq!(java_float_string(7.200_000_3), "7.2000003");
        assert_eq!(java_float_string(0.125), "0.125");
        assert_eq!(java_float_string(1.0e7), "1.0E7");
        assert_eq!(java_float_string(1.5e-4), "1.5E-4");
        assert_eq!(java_float_string(0.0), "0.0");
        assert_eq!(java_float_string(-2.5), "-2.5");
        assert_eq!(
            java_double_string(0.100_000_001_490_116_12),
            "0.10000000149011612"
        );
    }

    #[test]
    fn json_floats_compare_equal_to_parsed_files() {
        let parsed: Value = serde_json::from_str("[7.2000003, 1.0, 0.125]").unwrap_or_default();
        let written = JsonOps.create_list(vec![
            JsonOps.create_float(7.200_000_3),
            JsonOps.create_float(1.0),
            JsonOps.create_float(0.125),
        ]);
        assert_eq!(parsed, written);
    }

    #[test]
    fn nbt_reads_numbers_leniently() {
        let ops = NbtOps;
        assert_eq!(ops.get_bool(&Tag::Byte(1)), Some(true));
        assert_eq!(ops.get_bool(&Tag::Int(0)), Some(false));
        assert_eq!(
            ops.get_number(&Tag::Double(2.9)).map(Number::as_i32),
            Some(2)
        );
        assert_eq!(
            ops.get_list(&Tag::IntArray(vec![1, 2])).map(|l| l.len()),
            Some(2)
        );
        assert_eq!(
            ops.get_int_array(&Tag::List(vec![Tag::Int(3)])),
            Some(vec![3])
        );
    }
}
