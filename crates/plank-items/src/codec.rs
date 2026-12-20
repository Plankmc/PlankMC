//! Persistent codecs: the [`Codec`] trait, its primitive implementations, the record helpers and
//! the [`record!`](crate::record) macro.
//!
//! A [`Codec`] is a type's *persistent* schema (vanilla `Codec`): one implementation serves NBT,
//! JSON and hashing through [`Ops`]. Range checks run on both encode and decode, like vanilla's
//! validated codecs, so a value that could not be saved is also refused when it arrives.

use std::fmt;
use std::sync::Arc;

use plank_types::Identifier;

use crate::ops::{Number, Ops};

/// Why a value could not be encoded or decoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    message: String,
    kind: ErrorKind,
}

/// The broad class of an [`Error`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// The data is malformed or out of range.
    Invalid,
    /// The data is valid for vanilla but uses something Plank does not model yet; callers keep
    /// such data raw where they can (D19).
    Unsupported,
    /// The value cannot be encoded into this target (a raw value into the hash target).
    Unhashable,
}

impl Error {
    /// Malformed or out-of-range data.
    pub fn invalid(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            kind: ErrorKind::Invalid,
        }
    }

    /// Valid data Plank does not model.
    pub fn unsupported(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            kind: ErrorKind::Unsupported,
        }
    }

    /// A raw value that cannot be hashed.
    pub fn unhashable() -> Self {
        Self {
            message: "raw value cannot be hashed".into(),
            kind: ErrorKind::Unhashable,
        }
    }

    /// The class of this error.
    pub const fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// The message.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Prefixes the message with the field or element where the error happened.
    #[must_use]
    pub fn at(mut self, location: impl fmt::Display) -> Self {
        self.message = format!("{location}: {}", self.message);
        self
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

/// Shorthand for codec results.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// A persistent schema: encodes into and decodes from any [`Ops`] target.
pub trait Codec: Sized {
    /// Encodes the value.
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value>;
    /// Decodes a value.
    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self>;
}

/// A validation hook run by [`record!`](crate::record) types after decoding and before
/// encoding. Most records have no constraints and use the default.
pub trait Validate {
    /// Checks the value's invariants (vanilla range codecs).
    fn validate(&self) -> Result<()> {
        Ok(())
    }
}

// =============================================================================================
// Primitives
// =============================================================================================

fn expected(what: &str) -> Error {
    Error::invalid(format!("expected {what}"))
}

/// Reads a number of any type.
pub fn number<O: Ops>(ops: &O, value: &O::Value) -> Result<Number> {
    ops.get_number(value).ok_or_else(|| expected("a number"))
}

impl Codec for bool {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        Ok(ops.create_bool(*self))
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        ops.get_bool(value).ok_or_else(|| expected("a boolean"))
    }
}

macro_rules! numeric_codec {
    ($($ty:ty => $create:ident, $read:ident;)*) => {$(
        impl Codec for $ty {
            fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
                Ok(ops.$create(*self))
            }

            fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
                Ok(number(ops, value)?.$read())
            }
        }
    )*};
}

numeric_codec! {
    i8 => create_byte, as_i8;
    i16 => create_short, as_i16;
    i32 => create_int, as_i32;
    i64 => create_long, as_i64;
    f32 => create_float, as_f32;
    f64 => create_double, as_f64;
}

/// `ExtraCodecs.UNSIGNED_BYTE`: an int in `0..=255` stored as a byte (so it is a byte on disk
/// and in hashes). Decoding reads any number's low byte as unsigned; encoding refuses values
/// above 255.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnsignedByte(pub i32);

impl Codec for UnsignedByte {
    #[allow(clippy::cast_possible_truncation)] // Java `Integer.byteValue()`
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        if self.0 > 255 {
            return Err(Error::invalid(format!(
                "Unsigned byte was too large: {} > 255",
                self.0
            )));
        }
        Ok(ops.create_byte(self.0 as i8))
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        Ok(Self(i32::from(number(ops, value)?.as_i8().cast_unsigned())))
    }
}

impl Codec for String {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        Ok(ops.create_string(self))
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        ops.get_string(value)
            .map(str::to_owned)
            .ok_or_else(|| expected("a string"))
    }
}

impl Codec for Identifier {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        Ok(ops.create_string(self.as_str()))
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        let text = ops
            .get_string(value)
            .ok_or_else(|| expected("an identifier"))?;
        Identifier::parse(text).map_err(|e| Error::invalid(e.to_string()))
    }
}

/// `listOf()`: a list in order.
impl<T: Codec> Codec for Vec<T> {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        let items = self
            .iter()
            .enumerate()
            .map(|(i, item)| item.encode(ops).map_err(|e| e.at(format_args!("[{i}]"))))
            .collect::<Result<Vec<_>>>()?;
        Ok(ops.create_list(items))
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        let items = ops.get_list(value).ok_or_else(|| expected("a list"))?;
        items
            .iter()
            .enumerate()
            .map(|(i, item)| T::decode(ops, item).map_err(|e| e.at(format_args!("[{i}]"))))
            .collect()
    }
}

impl<T: Codec> Codec for Arc<T> {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        (**self).encode(ops)
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        T::decode(ops, value).map(Arc::new)
    }
}

impl<T: Codec> Codec for Box<T> {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        (**self).encode(ops)
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        T::decode(ops, value).map(Box::new)
    }
}

/// `Unit.CODEC`: an empty map; decoding accepts any map.
impl Codec for () {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        Ok(ops.create_empty_map())
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        ops.get_map(value)
            .map(|_| ())
            .ok_or_else(|| expected("a map"))
    }
}

/// Decodes a list and checks its size (vanilla `sizeLimitedListOf` / `listOf(min, max)`).
pub fn sized_list<O: Ops, T: Codec>(
    ops: &O,
    value: &O::Value,
    min: usize,
    max: usize,
) -> Result<Vec<T>> {
    let list = Vec::<T>::decode(ops, value)?;
    check_list_size(list.len(), min, max)?;
    Ok(list)
}

/// Checks a list size against `min..=max`.
pub fn check_list_size(len: usize, min: usize, max: usize) -> Result<()> {
    if len < min || len > max {
        return Err(Error::invalid(format!(
            "list of {len} elements, expected {min}..={max}"
        )));
    }
    Ok(())
}

/// Checks `min <= value <= max` (vanilla `intRange`).
pub fn check_int(value: i32, min: i32, max: i32) -> Result<()> {
    if value < min || value > max {
        return Err(Error::invalid(format!(
            "value {value} outside of range [{min}:{max}]"
        )));
    }
    Ok(())
}

/// Checks `min <= value <= max` (vanilla `floatRange`; NaN fails).
pub fn check_float(value: f32, min: f32, max: f32) -> Result<()> {
    if !(value >= min && value <= max) {
        return Err(Error::invalid(format!(
            "value {value} outside of range [{min}:{max}]"
        )));
    }
    Ok(())
}

/// Checks `value > 0` (vanilla `POSITIVE_FLOAT`; NaN fails).
pub fn check_positive_float(value: f32) -> Result<()> {
    if !(value > 0.0 && value <= f32::MAX) {
        return Err(Error::invalid(format!("value must be positive: {value}")));
    }
    Ok(())
}

/// A color written as an int, also read from a `[r, g, b]` float list (vanilla
/// `RGB_COLOR_CODEC`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rgb(pub i32);

/// Packs float channels like vanilla `ARGB.colorFromFloat` (each channel `floor(c * 255)`).
#[allow(clippy::cast_possible_truncation)] // channels are clamped to 0..=255 by the caller's data
fn channel(value: f32) -> i32 {
    (value * 255.0).floor() as i32 & 0xFF
}

impl Codec for Rgb {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        Ok(ops.create_int(self.0))
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        if let Some(n) = ops.get_number(value) {
            return Ok(Self(n.as_i32()));
        }
        let channels = Vec::<f32>::decode(ops, value)?;
        let [r, g, b] = channels[..] else {
            return Err(expected("an int or three floats"));
        };
        Ok(Self(
            0xFF << 24 | channel(r) << 16 | channel(g) << 8 | channel(b),
        ))
    }
}

// =============================================================================================
// Records
// =============================================================================================

/// Builds a record: fields are added in schema order, absent optional fields are skipped.
pub struct MapWriter<'o, O: Ops> {
    ops: &'o O,
    entries: Vec<(String, O::Value)>,
}

impl<'o, O: Ops> MapWriter<'o, O> {
    /// An empty record.
    pub fn new(ops: &'o O) -> Self {
        Self {
            ops,
            entries: Vec::new(),
        }
    }

    /// A required field (`fieldOf`).
    pub fn req<T: Codec>(&mut self, key: &str, value: &T) -> Result<()> {
        let encoded = value.encode(self.ops).map_err(|e| e.at(key))?;
        self.entries.push((key.to_owned(), encoded));
        Ok(())
    }

    /// An optional field (`optionalFieldOf(key)`): written when present.
    pub fn opt<T: Codec>(&mut self, key: &str, value: &Option<T>) -> Result<()> {
        if let Some(value) = value {
            self.req(key, value)?;
        }
        Ok(())
    }

    /// An optional field with a default (`optionalFieldOf(key, default)`): written when it
    /// differs from the default.
    pub fn def<T: Codec + PartialEq>(&mut self, key: &str, value: &T, default: &T) -> Result<()> {
        if value != default {
            self.req(key, value)?;
        }
        Ok(())
    }

    /// A field that is always written even when it equals its default
    /// (`optionalAlwaysPresentFieldOf`).
    pub fn always<T: Codec>(&mut self, key: &str, value: &T) -> Result<()> {
        self.req(key, value)
    }

    /// The ops this writer encodes with.
    pub fn ops(&self) -> &'o O {
        self.ops
    }

    /// Adds an already encoded entry.
    pub fn raw(&mut self, key: &str, value: O::Value) {
        self.entries.push((key.to_owned(), value));
    }

    /// The finished record.
    pub fn finish(self) -> O::Value {
        self.ops.create_map(self.entries)
    }
}

/// Reads a record's fields.
pub struct MapReader<'a, 'o, O: Ops> {
    ops: &'o O,
    entries: Vec<(&'a str, &'a O::Value)>,
}

impl<'a, 'o, O: Ops> MapReader<'a, 'o, O> {
    /// Opens a map value.
    pub fn new(ops: &'o O, value: &'a O::Value) -> Result<Self> {
        let entries = ops.get_map(value).ok_or_else(|| expected("a map"))?;
        Ok(Self { ops, entries })
    }

    /// The raw value of a field. With duplicate keys (possible in JSON input only) the last
    /// one wins.
    pub fn get(&self, key: &str) -> Option<&'a O::Value> {
        self.entries
            .iter()
            .rev()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| *v)
    }

    /// Whether the map has a field.
    pub fn has(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    /// The entries in stored order.
    pub fn entries(&self) -> &[(&'a str, &'a O::Value)] {
        &self.entries
    }

    /// The ops this reader decodes with.
    pub fn ops(&self) -> &'o O {
        self.ops
    }

    /// A required field.
    pub fn req<T: Codec>(&self, key: &str) -> Result<T> {
        let value = self
            .get(key)
            .ok_or_else(|| Error::invalid(format!("no key {key}")))?;
        T::decode(self.ops, value).map_err(|e| e.at(key))
    }

    /// An optional field: absent is `None`; present but invalid is an error.
    pub fn opt<T: Codec>(&self, key: &str) -> Result<Option<T>> {
        self.get(key)
            .map(|value| T::decode(self.ops, value).map_err(|e| e.at(key)))
            .transpose()
    }

    /// An optional field with a default.
    pub fn def<T: Codec>(&self, key: &str, default: T) -> Result<T> {
        Ok(self.opt(key)?.unwrap_or(default))
    }

    /// A lenient optional field (`lenientOptionalFieldOf`): invalid values read as absent.
    pub fn lenient<T: Codec>(&self, key: &str) -> Option<T> {
        self.get(key)
            .and_then(|value| T::decode(self.ops, value).ok())
    }
}

/// The 26.3 default of a versioned optional field (`vdef`): `Some(default)` in 26.3 (the
/// field's `optionalFieldOf(key, default)`) and `None` in 26.4 (`optionalFieldOf(key)`).
pub fn versioned_default<T>(default_26_3: T) -> Option<T> {
    (plank_data::game_data::current() == plank_data::GameVersion::V26_3).then_some(default_26_3)
}

/// What `vdef` writes: absent stays absent, and 26.3 also omits a value equal to its default.
pub fn versioned_default_write<T: Clone + PartialEq>(value: &Option<T>, default: &T) -> Option<T> {
    match value {
        None => None,
        Some(value)
            if plank_data::game_data::current() == plank_data::GameVersion::V26_3
                && value == default =>
        {
            None
        }
        Some(value) => Some(value.clone()),
    }
}

/// Whether the running version has a field that only 26.4 added (`v264`): 26.4 and newer do,
/// older versions neither read nor write it.
pub fn has_26_4_field() -> bool {
    plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4)
}

/// Declares a record type with a persistent [`Codec`] built from its fields (vanilla
/// `RecordCodecBuilder`).
///
/// Each field is `name: Type => mode "key"`, where `mode` is
///
/// * `req` — required (`fieldOf`);
/// * `opt` — the field type is `Option<T>`, absent when `None` (`optionalFieldOf(key)`);
/// * `def` followed by `= default` — omitted when equal to the default
///   (`optionalFieldOf(key, default)`);
/// * `vdef` followed by `= default` — like `def` in 26.3 but `opt` in 26.4: the field type is
///   `Option<T>`, a missing field is the default in 26.3 and `None` in 26.4, and 26.3 omits a
///   value equal to the default;
/// * `v264` followed by `= default` — a field 26.4 added: in 26.4 like `def`, in 26.3 never
///   written and read as the default (the older codec does not know the key);
/// * `always` followed by `= default` — read with a default, always written
///   (`optionalAlwaysPresentFieldOf`).
///
/// An optional `check = path;` after the fields names a `fn(&Self) -> codec::Result<()>` run
/// after decoding and before encoding (range checks). The type derives `Debug`, `Clone` and
/// `PartialEq`; equality is structural like Java's record `equals` (floats compare with `==`,
/// so a NaN field never equals itself: vanilla compares float bits).
#[macro_export]
macro_rules! record {
    (
        $(#[$meta:meta])*
        $vis:vis struct $name:ident {
            $(
                $(#[$fmeta:meta])*
                $fvis:vis $field:ident : $ty:ty => $mode:ident $key:literal $(= $default:expr)?
            ),* $(,)?
        }
        $(check = $check:path;)?
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq)]
        $vis struct $name {
            $( $(#[$fmeta])* $fvis $field: $ty, )*
        }

        impl $crate::codec::Codec for $name {
            fn encode<O: $crate::ops::Ops>(
                &self,
                ops: &O,
            ) -> $crate::codec::Result<O::Value> {
                $( $check(self)?; )?
                let mut writer = $crate::codec::MapWriter::new(ops);
                $( $crate::record!(@write writer, self.$field, $mode, $key $(, $default)?); )*
                Ok(writer.finish())
            }

            fn decode<O: $crate::ops::Ops>(
                ops: &O,
                value: &O::Value,
            ) -> $crate::codec::Result<Self> {
                let reader = $crate::codec::MapReader::new(ops, value)?;
                let decoded = Self {
                    $( $field: $crate::record!(@read reader, $mode, $key $(, $default)?), )*
                };
                $( $check(&decoded)?; )?
                Ok(decoded)
            }
        }
    };
    (@write $w:ident, $value:expr, req, $key:literal) => { $w.req($key, &$value)? };
    (@write $w:ident, $value:expr, opt, $key:literal) => { $w.opt($key, &$value)? };
    (@write $w:ident, $value:expr, def, $key:literal, $default:expr) => {
        $w.def($key, &$value, &$default)?
    };
    (@write $w:ident, $value:expr, vdef, $key:literal, $default:expr) => {
        $w.opt($key, &$crate::codec::versioned_default_write(&$value, &$default))?
    };
    (@write $w:ident, $value:expr, v264, $key:literal, $default:expr) => {
        if $crate::codec::has_26_4_field() {
            $w.def($key, &$value, &$default)?
        }
    };
    (@write $w:ident, $value:expr, always, $key:literal, $default:expr) => {
        $w.always($key, &$value)?
    };
    (@read $r:ident, req, $key:literal) => { $r.req($key)? };
    (@read $r:ident, opt, $key:literal) => { $r.opt($key)? };
    (@read $r:ident, def, $key:literal, $default:expr) => { $r.def($key, $default)? };
    (@read $r:ident, vdef, $key:literal, $default:expr) => {
        $r.opt($key)?.or_else(|| $crate::codec::versioned_default($default))
    };
    (@read $r:ident, v264, $key:literal, $default:expr) => {
        if $crate::codec::has_26_4_field() {
            $r.def($key, $default)?
        } else {
            $default
        }
    };
    (@read $r:ident, always, $key:literal, $default:expr) => { $r.def($key, $default)? };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::{JsonOps, NbtOps};
    use plank_nbt::Tag;
    use serde_json::json;

    fn check_sample(sample: &Sample) -> Result<()> {
        check_int(sample.count, 1, 99)
    }

    record! {
        /// A test record.
        struct Sample {
            name: String => req "name",
            note: Option<String> => opt "note",
            count: i32 => def "count" = 1,
            flag: bool => always "flag" = false,
        }
        check = check_sample;
    }

    #[test]
    fn record_round_trips_and_omits_defaults() {
        let sample = Sample {
            name: "a".into(),
            note: None,
            count: 1,
            flag: false,
        };
        let json = sample.encode(&JsonOps).unwrap_or_default();
        assert_eq!(json, json!({"name": "a", "flag": false}));
        assert_eq!(Sample::decode(&JsonOps, &json).ok(), Some(sample.clone()));
        let nbt = sample.encode(&NbtOps).unwrap_or(Tag::Byte(0));
        assert_eq!(Sample::decode(&NbtOps, &nbt).ok(), Some(sample));
    }

    #[test]
    fn record_checks_ranges_and_reports_paths() {
        let error = Sample::decode(&JsonOps, &json!({"name": "a", "count": 100}))
            .err()
            .map(|e| e.to_string());
        assert_eq!(error.as_deref(), Some("value 100 outside of range [1:99]"));
        let error = Sample::decode(&JsonOps, &json!({"name": 3}))
            .err()
            .map(|e| e.to_string());
        assert_eq!(error.as_deref(), Some("name: expected a string"));
        assert!(Sample::decode(&JsonOps, &json!({})).is_err());
    }

    #[test]
    fn rgb_reads_floats() {
        assert_eq!(Rgb::decode(&JsonOps, &json!(255)).ok(), Some(Rgb(255)));
        assert_eq!(
            Rgb::decode(&JsonOps, &json!([1.0, 0.0, 0.0])).ok(),
            Some(Rgb(0xFFFF_0000_u32.cast_signed()))
        );
    }
}
