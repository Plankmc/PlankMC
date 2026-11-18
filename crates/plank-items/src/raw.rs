//! Schema-less values: [`Dyn`], a tree that any [`Ops`] value converts into and back.
//!
//! Used where Plank keeps data it does not model:
//!
//! * the default values of component types whose schema lands in a later wave (W2-E), so the
//!   defaults of every item still decode and re-encode to JSON (see [`crate::components`]);
//! * text components using features Plank's text model lacks (keybinds, scores, fonts, ...);
//! * the `lock` item predicate.
//!
//! A [`Dyn`] remembers the types of the format it came from (an NBT byte stays a byte, a JSON
//! boolean stays a boolean), so converting back to the same format is exact. It cannot be
//! hashed: the hash depends on the schema (an NBT byte may be a boolean), so encoding a `Dyn`
//! into a target that [`Ops::requires_typed`] fails with [`Error::unhashable`].

use std::borrow::Cow;

use plank_nbt::Tag;

use crate::codec::{Codec, Error, Result};
use crate::ops::{Number, Ops, View};

/// A schema-less value.
#[derive(Debug, Clone, PartialEq)]
#[allow(missing_docs)] // one variant per value kind of the ops model
pub enum Dyn {
    Empty,
    Bool(bool),
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    String(String),
    List(Vec<Dyn>),
    Map(Vec<(String, Dyn)>),
    ByteArray(Vec<i8>),
    IntArray(Vec<i32>),
    LongArray(Vec<i64>),
}

impl Dyn {
    /// Reads any value of `ops` (vanilla `Dynamic.convert`).
    pub fn read<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        Ok(match ops.view(value) {
            View::Empty => Self::Empty,
            View::Bool(b) => Self::Bool(b),
            View::Number(n) => match n {
                Number::Byte(v) => Self::Byte(v),
                Number::Short(v) => Self::Short(v),
                Number::Int(v) => Self::Int(v),
                Number::Long(v) => Self::Long(v),
                Number::Float(v) => Self::Float(v),
                Number::Double(v) => Self::Double(v),
            },
            View::String(s) => Self::String(s.to_owned()),
            View::List(items) => Self::List(
                items
                    .iter()
                    .map(|item| Self::read(ops, item))
                    .collect::<Result<_>>()?,
            ),
            View::Map(entries) => Self::Map(
                entries
                    .into_iter()
                    .map(|(k, v)| Ok((k.to_owned(), Self::read(ops, v)?)))
                    .collect::<Result<_>>()?,
            ),
            View::ByteArray(a) => Self::ByteArray(a.to_vec()),
            View::IntArray(a) => Self::IntArray(a.to_vec()),
            View::LongArray(a) => Self::LongArray(a.to_vec()),
            View::Unsupported => return Err(Error::invalid("value cannot be read")),
        })
    }

    /// Writes the value into `ops`. Fails for targets that need a schema (hashing).
    pub fn write<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        if ops.requires_typed() {
            return Err(Error::unhashable());
        }
        self.write_unchecked(ops)
    }

    fn write_unchecked<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        Ok(match self {
            // An empty value inside a structure has no representation; vanilla drops it.
            Self::Empty => ops.create_empty_map(),
            Self::Bool(b) => ops.create_bool(*b),
            Self::Byte(v) => ops.create_byte(*v),
            Self::Short(v) => ops.create_short(*v),
            Self::Int(v) => ops.create_int(*v),
            Self::Long(v) => ops.create_long(*v),
            Self::Float(v) => ops.create_float(*v),
            Self::Double(v) => ops.create_double(*v),
            Self::String(s) => ops.create_string(s),
            Self::List(items) => ops.create_list(
                items
                    .iter()
                    .map(|item| item.write_unchecked(ops))
                    .collect::<Result<_>>()?,
            ),
            Self::Map(entries) => ops.create_map(
                entries
                    .iter()
                    .map(|(k, v)| Ok((k.clone(), v.write_unchecked(ops)?)))
                    .collect::<Result<_>>()?,
            ),
            Self::ByteArray(a) => ops.create_byte_array(a.clone()),
            Self::IntArray(a) => ops.create_int_array(a.clone()),
            Self::LongArray(a) => ops.create_long_array(a.clone()),
        })
    }

    /// The NBT form.
    pub fn to_nbt(&self) -> Result<Tag> {
        self.write(&crate::ops::NbtOps)
    }
}

impl Codec for Dyn {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        self.write(ops)
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        Self::read(ops, value)
    }
}

/// Converts NBT into any target the way vanilla's `NbtOps.convertTo` does: every tag maps to its
/// own kind (a byte stays a byte, arrays stay arrays). This is the *typed* form of NBT-shaped
/// components such as `custom_data`, so it is valid for hashing too.
pub fn nbt_to<O: Ops>(ops: &O, tag: &Tag) -> O::Value {
    match tag {
        Tag::Byte(v) => ops.create_byte(*v),
        Tag::Short(v) => ops.create_short(*v),
        Tag::Int(v) => ops.create_int(*v),
        Tag::Long(v) => ops.create_long(*v),
        Tag::Float(v) => ops.create_float(*v),
        Tag::Double(v) => ops.create_double(*v),
        Tag::String(s) => ops.create_string(s),
        Tag::List(items) => ops.create_list(items.iter().map(|t| nbt_to(ops, t)).collect()),
        Tag::Compound(c) => ops.create_map(
            c.iter()
                .map(|(k, v)| (k.to_owned(), nbt_to(ops, v)))
                .collect(),
        ),
        Tag::ByteArray(a) => ops.create_byte_array(a.clone()),
        Tag::IntArray(a) => ops.create_int_array(a.clone()),
        Tag::LongArray(a) => ops.create_long_array(a.clone()),
    }
}

/// Converts any value into NBT (vanilla `convertTo(NbtOps)`): JSON booleans become bytes,
/// integers ints (or longs), other numbers doubles; `null` inside a structure is dropped.
pub fn to_nbt<O: Ops>(ops: &O, value: &O::Value) -> Result<Option<Tag>> {
    Ok(Some(match ops.view(value) {
        View::Empty => return Ok(None),
        View::Bool(b) => Tag::Byte(i8::from(b)),
        View::Number(n) => match n {
            Number::Byte(v) => Tag::Byte(v),
            Number::Short(v) => Tag::Short(v),
            Number::Int(v) => Tag::Int(v),
            Number::Long(v) => Tag::Long(v),
            Number::Float(v) => Tag::Float(v),
            Number::Double(v) => Tag::Double(v),
        },
        View::String(s) => Tag::String(s.to_owned()),
        View::List(items) => {
            let mut tags = Vec::with_capacity(items.len());
            for item in &items {
                if let Some(tag) = to_nbt(ops, item)? {
                    tags.push(tag);
                }
            }
            Tag::List(tags)
        }
        View::Map(entries) => {
            let mut compound = plank_nbt::Compound::new();
            for (key, value) in entries {
                if let Some(tag) = to_nbt(ops, value)? {
                    compound.insert(key, tag);
                }
            }
            Tag::Compound(compound)
        }
        View::ByteArray(a) => Tag::ByteArray(a.to_vec()),
        View::IntArray(a) => Tag::IntArray(a.to_vec()),
        View::LongArray(a) => Tag::LongArray(a.to_vec()),
        View::Unsupported => return Err(Error::invalid("value cannot be read")),
    }))
}

/// A borrowed or owned list element, as returned by [`Ops::get_list`].
pub type Element<'a, V> = Cow<'a, V>;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hash::HashOps;
    use crate::ops::{JsonOps, NbtOps};
    use serde_json::json;

    #[test]
    fn dyn_round_trips_json_and_nbt_exactly() {
        let json = json!({"a": [1, 2.5, "x"], "b": true, "c": {}});
        let value = Dyn::read(&JsonOps, &json).unwrap_or(Dyn::Empty);
        assert_eq!(value.write(&JsonOps).ok(), Some(json));

        let nbt = Tag::Compound(
            plank_nbt::Compound::new()
                .with("b", Tag::Byte(1))
                .with("i", Tag::IntArray(vec![1, 2])),
        );
        let value = Dyn::read(&NbtOps, &nbt).unwrap_or(Dyn::Empty);
        assert_eq!(value.write(&NbtOps).ok(), Some(nbt));
        assert!(value.write(&HashOps).is_err());
    }
}
