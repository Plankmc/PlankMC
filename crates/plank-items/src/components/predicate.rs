//! Adventure-mode block predicates (`can_place_on`, `can_break`).
//!
//! An [`AdventurePredicate`] is a non-empty list of [`BlockPredicate`]s (a single predicate is
//! written bare). Each block predicate may name blocks, block state property matchers, an NBT
//! predicate (written as an SNBT string, see [`to_snbt`]) and component matchers.
//!
//! Component matchers have two parts: exact components (modelled: a component map) and
//! *partial* item sub-predicates (vanilla `DataComponentPredicate`, dozens of types). The
//! partial part is not modelled: a predicate using it decodes as an
//! [`ErrorKind::Unsupported`](crate::codec::ErrorKind) error, so the stack carrying it stays
//! locked (D19).

use std::collections::BTreeMap;
use std::fmt::Write as _;

use plank_nbt::{Compound, Tag};

use crate::codec::{Codec, Error, MapReader, MapWriter, Result};
use crate::components::nbt::decode_compound;
use crate::components::{ComponentType, ComponentValue};
use crate::ops::{Ops, java_double_string, java_float_string};
use crate::registry::{Blocks, HolderSet};
use crate::wire::{MAX_STRING, Reader, Wire, Writer};

// =============================================================================================
// SNBT printing
// =============================================================================================

/// Java's `Float.toString` including the non-finite values.
fn float_text(value: f32) -> String {
    if value.is_nan() {
        "NaN".into()
    } else if value.is_infinite() {
        if value > 0.0 { "Infinity" } else { "-Infinity" }.into()
    } else {
        java_float_string(value)
    }
}

/// Java's `Double.toString` including the non-finite values.
fn double_text(value: f64) -> String {
    if value.is_nan() {
        "NaN".into()
    } else if value.is_infinite() {
        if value > 0.0 { "Infinity" } else { "-Infinity" }.into()
    } else {
        java_double_string(value)
    }
}

/// Vanilla `StringTag.quoteAndEscape`: double quotes unless the text contains a double quote
/// before any single quote; backslashes, the chosen quote and control characters escaped.
fn quote(text: &str, out: &mut String) {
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
    let quote = quote.unwrap_or('"');
    out.push(quote);
    out.push_str(&body);
    out.push(quote);
}

/// Whether a compound key is written without quotes (vanilla `StringTagVisitor`).
fn is_bare_key(key: &str) -> bool {
    let mut chars = key.chars();
    let starts_well = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '.' || c == '_');
    starts_well
        && !key.eq_ignore_ascii_case("true")
        && !key.eq_ignore_ascii_case("false")
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'))
}

fn join<T>(
    out: &mut String,
    items: impl IntoIterator<Item = T>,
    mut each: impl FnMut(&mut String, T),
) {
    for (i, item) in items.into_iter().enumerate() {
        if i != 0 {
            out.push(',');
        }
        each(out, item);
    }
}

fn write_snbt(tag: &Tag, out: &mut String) {
    match tag {
        Tag::Byte(v) => {
            let _ = write!(out, "{v}b");
        }
        Tag::Short(v) => {
            let _ = write!(out, "{v}s");
        }
        Tag::Int(v) => out.push_str(&v.to_string()),
        Tag::Long(v) => {
            let _ = write!(out, "{v}L");
        }
        Tag::Float(v) => {
            out.push_str(&float_text(*v));
            out.push('f');
        }
        Tag::Double(v) => {
            out.push_str(&double_text(*v));
            out.push('d');
        }
        Tag::String(s) => quote(s, out),
        Tag::ByteArray(a) => {
            out.push_str("[B;");
            join(out, a, |out, v| {
                let _ = write!(out, "{v}B");
            });
            out.push(']');
        }
        Tag::IntArray(a) => {
            out.push_str("[I;");
            join(out, a, |out, v| out.push_str(&v.to_string()));
            out.push(']');
        }
        Tag::LongArray(a) => {
            out.push_str("[L;");
            join(out, a, |out, v| {
                let _ = write!(out, "{v}L");
            });
            out.push(']');
        }
        Tag::List(items) => {
            out.push('[');
            join(out, items, |out, item| write_snbt(item, out));
            out.push(']');
        }
        Tag::Compound(c) => write_compound(c, out),
    }
}

fn write_compound(compound: &Compound, out: &mut String) {
    let mut entries: Vec<(&str, &Tag)> = compound.iter().collect();
    // Java `String.compareTo`: UTF-16 code unit order.
    entries.sort_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16()));
    out.push('{');
    join(out, entries, |out, (key, value)| {
        if is_bare_key(key) {
            out.push_str(key);
        } else {
            quote(key, out);
        }
        out.push(':');
        write_snbt(value, out);
    });
    out.push('}');
}

/// The SNBT text vanilla writes for a tag (`Tag.toString`, `StringTagVisitor`): compound keys
/// sorted, numbers with their type suffixes.
pub fn to_snbt(tag: &Tag) -> String {
    let mut out = String::new();
    write_snbt(tag, &mut out);
    out
}

// =============================================================================================
// Block state properties
// =============================================================================================

/// How a block state property is matched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValueMatcher {
    /// The property has exactly this value.
    Exact(String),
    /// The property is within a range (by the property's value order).
    Range {
        /// Lower bound.
        min: Option<String>,
        /// Upper bound.
        max: Option<String>,
    },
}

impl Codec for ValueMatcher {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        match self {
            Self::Exact(value) => Ok(ops.create_string(value)),
            Self::Range { min, max } => {
                let mut w = MapWriter::new(ops);
                w.opt("min", min)?;
                w.opt("max", max)?;
                Ok(w.finish())
            }
        }
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        if let Some(text) = ops.get_string(value) {
            return Ok(Self::Exact(text.to_owned()));
        }
        let r = MapReader::new(ops, value)?;
        Ok(Self::Range {
            min: r.opt("min")?,
            max: r.opt("max")?,
        })
    }
}

impl Wire for ValueMatcher {
    fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        match self {
            Self::Exact(value) => {
                w.bool(true);
                w.string(value, MAX_STRING)
            }
            Self::Range { min, max } => {
                w.bool(false);
                for bound in [min, max] {
                    w.bool(bound.is_some());
                    if let Some(bound) = bound {
                        w.string(bound, MAX_STRING)?;
                    }
                }
                Ok(())
            }
        }
    }

    fn read(r: &mut Reader<'_>) -> Result<Self> {
        if r.bool()? {
            return r.string(MAX_STRING).map(Self::Exact);
        }
        let mut bound = || -> Result<Option<String>> {
            if r.bool()? {
                r.string(MAX_STRING).map(Some)
            } else {
                Ok(None)
            }
        };
        let min = bound()?;
        let max = bound()?;
        Ok(Self::Range { min, max })
    }
}

/// Block state property matchers (vanilla `StatePropertiesPredicate`): a map from property
/// name to matcher, compared as a map.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StateProperties {
    /// Property name → matcher.
    pub properties: BTreeMap<String, ValueMatcher>,
}

impl Codec for StateProperties {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        let entries = self
            .properties
            .iter()
            .map(|(k, v)| Ok((k.clone(), v.encode(ops).map_err(|e| e.at(k))?)))
            .collect::<Result<Vec<_>>>()?;
        Ok(ops.create_map(entries))
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        let r = MapReader::new(ops, value)?;
        let mut properties = BTreeMap::new();
        for (key, value) in r.entries() {
            properties.insert(
                (*key).to_owned(),
                ValueMatcher::decode(ops, value).map_err(|e| e.at(key))?,
            );
        }
        Ok(Self { properties })
    }
}

impl Wire for StateProperties {
    fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        w.length(self.properties.len())?;
        for (name, matcher) in &self.properties {
            w.string(name, MAX_STRING)?;
            matcher.write(w)?;
        }
        Ok(())
    }

    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let n = r.length()?;
        crate::caps::elements(n)?;
        let mut properties = BTreeMap::new();
        for _ in 0..n {
            let name = r.string(MAX_STRING)?;
            properties.insert(name, ValueMatcher::read(r)?);
        }
        Ok(Self { properties })
    }
}

// =============================================================================================
// Block predicates
// =============================================================================================

fn partial_unsupported() -> Error {
    Error::unsupported("item sub-predicates in block predicates are not modelled")
}

/// One block predicate (vanilla `BlockPredicate`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BlockPredicate {
    /// The blocks (any when absent).
    pub blocks: Option<HolderSet<Blocks>>,
    /// Block state matchers.
    pub state: Option<StateProperties>,
    /// The block entity data must contain this compound.
    pub nbt: Option<Compound>,
    /// Exact components the block entity must have, sorted by type (compared as a map).
    pub components: Vec<(ComponentType, ComponentValue)>,
}

fn encode_components<O: Ops>(
    ops: &O,
    components: &[(ComponentType, ComponentValue)],
) -> Result<O::Value> {
    let entries = components
        .iter()
        .map(|(ty, value)| {
            Ok((
                ty.name().to_owned(),
                value.encode(*ty, ops).map_err(|e| e.at(ty))?,
            ))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(ops.create_map(entries))
}

fn decode_components<O: Ops>(
    ops: &O,
    value: &O::Value,
) -> Result<Vec<(ComponentType, ComponentValue)>> {
    let r = MapReader::new(ops, value)?;
    let mut out: Vec<(ComponentType, ComponentValue)> = Vec::new();
    for (key, value) in r.entries() {
        let ty = ComponentType::from_name_in_version(key)
            .ok_or_else(|| Error::invalid(format!("no component with type {key}")))?;
        if ty.is_transient() {
            return Err(Error::invalid(format!(
                "Encountered transient component {ty}"
            )));
        }
        let value = ComponentValue::decode(ty, ops, value).map_err(|e| e.at(ty))?;
        out.retain(|(t, _)| *t != ty);
        out.push((ty, value));
    }
    out.sort_by_key(|(ty, _)| *ty);
    Ok(out)
}

impl Codec for BlockPredicate {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        let mut w = MapWriter::new(ops);
        w.opt("blocks", &self.blocks)?;
        w.opt("state", &self.state)?;
        if let Some(nbt) = &self.nbt {
            w.raw(
                "nbt",
                ops.create_string(&to_snbt(&Tag::Compound(nbt.clone()))),
            );
        }
        if !self.components.is_empty() {
            w.raw("components", encode_components(ops, &self.components)?);
        }
        Ok(w.finish())
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        let r = MapReader::new(ops, value)?;
        if let Some(partial) = r.get("predicates") {
            let entries = ops
                .get_map(partial)
                .ok_or_else(|| Error::invalid("predicates: expected a map"))?;
            if !entries.is_empty() {
                return Err(partial_unsupported());
            }
        }
        Ok(Self {
            blocks: r.opt("blocks")?,
            state: r.opt("state")?,
            nbt: r
                .get("nbt")
                .map(|v| decode_compound(ops, v).map_err(|e| e.at("nbt")))
                .transpose()?,
            components: r
                .get("components")
                .map(|v| decode_components(ops, v).map_err(|e| e.at("components")))
                .transpose()?
                .unwrap_or_default(),
        })
    }
}

impl Wire for BlockPredicate {
    fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        w.bool(self.blocks.is_some());
        if let Some(blocks) = &self.blocks {
            blocks.write(w)?;
        }
        w.bool(self.state.is_some());
        if let Some(state) = &self.state {
            state.write(w)?;
        }
        w.bool(self.nbt.is_some());
        if let Some(nbt) = &self.nbt {
            w.nbt(&Tag::Compound(nbt.clone()))?;
        }
        w.length(self.components.len())?;
        for (ty, value) in &self.components {
            ty.write(w)?;
            value.write_wire(*ty, w).map_err(|e| e.at(ty))?;
        }
        // No partial predicates.
        w.var_int(0);
        Ok(())
    }

    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let blocks = if r.bool()? {
            Some(HolderSet::read(r)?)
        } else {
            None
        };
        let state = if r.bool()? {
            Some(StateProperties::read(r)?)
        } else {
            None
        };
        let nbt = if r.bool()? { Some(r.compound()?) } else { None };
        let n = r.length()?;
        crate::caps::elements(n)?;
        let mut components: Vec<(ComponentType, ComponentValue)> = Vec::new();
        for _ in 0..n {
            let ty = ComponentType::read(r)?;
            let value = r
                .nested(|r| ComponentValue::read_wire(ty, r))
                .map_err(|e| e.at(ty))?;
            components.retain(|(t, _)| *t != ty);
            components.push((ty, value));
        }
        components.sort_by_key(|(ty, _)| *ty);
        let partial = r.length()?;
        if partial > 64 {
            return Err(Error::invalid(format!(
                "{partial} elements exceed the limit of 64"
            )));
        }
        if partial != 0 {
            return Err(partial_unsupported());
        }
        Ok(Self {
            blocks,
            state,
            nbt,
            components,
        })
    }
}

/// `can_place_on` / `can_break`: the blocks the item may be used on in adventure mode (any of
/// the predicates matching).
#[derive(Debug, Clone, PartialEq)]
pub struct AdventurePredicate {
    /// The predicates (never empty on disk).
    pub predicates: Vec<BlockPredicate>,
}

/// `compactListCodec(single, nonEmptyList)`: one predicate is written bare.
impl Codec for AdventurePredicate {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        match self.predicates.as_slice() {
            [] => Err(Error::invalid("List must have contents")),
            [single] => single.encode(ops),
            many => many.to_vec().encode(ops),
        }
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        if ops.get_map(value).is_some() {
            return Ok(Self {
                predicates: vec![BlockPredicate::decode(ops, value)?],
            });
        }
        let predicates = Vec::<BlockPredicate>::decode(ops, value)?;
        if predicates.is_empty() {
            return Err(Error::invalid("List must have contents"));
        }
        Ok(Self { predicates })
    }
}

impl Wire for AdventurePredicate {
    fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        w.length(self.predicates.len())?;
        for predicate in &self.predicates {
            predicate.write(w)?;
        }
        Ok(())
    }

    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let n = r.length()?;
        crate::caps::at_most(n, crate::caps::MAX_ENTRIES, "block predicates")?;
        crate::caps::elements(n)?;
        let mut predicates = Vec::with_capacity(n.min(r.remaining().len()).min(1024));
        for _ in 0..n {
            predicates.push(BlockPredicate::read(r)?);
        }
        Ok(Self { predicates })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::ErrorKind;
    use crate::components::deep::tests::round_trip;
    use crate::ops::JsonOps;
    use serde_json::json;

    #[test]
    fn snbt_matches_vanilla_printing() {
        let tag = Tag::Compound(
            Compound::new()
                .with("b", Tag::Byte(1))
                .with("a", Tag::String("it's".into()))
                .with("true", Tag::Int(2))
                .with("x y", Tag::List(vec![Tag::Float(1.0), Tag::Float(0.5)]))
                .with("arr", Tag::IntArray(vec![1, -2]))
                .with("d", Tag::Double(1.0e7))
                .with("l", Tag::LongArray(vec![3])),
        );
        assert_eq!(
            to_snbt(&tag),
            "{a:\"it's\",arr:[I;1,-2],b:1b,d:1.0E7d,l:[L;3L],\"true\":2,\"x y\":[1.0f,0.5f]}"
        );
        assert_eq!(to_snbt(&Tag::String("say \"hi\"".into())), "'say \"hi\"'");
        assert_eq!(to_snbt(&Tag::String("a\\b\n".into())), "\"a\\\\b\\n\"");
        assert_eq!(to_snbt(&Tag::String("\u{1}".into())), "\"\\x01\"");
        assert_eq!(to_snbt(&Tag::ByteArray(vec![1, 2])), "[B;1B,2B]");
    }

    #[test]
    fn adventure_predicates_round_trip() {
        round_trip::<AdventurePredicate>(&json!({"blocks": "minecraft:stone"}));
        round_trip::<AdventurePredicate>(&json!([
            {"blocks": "#minecraft:logs", "state": {"axis": "y", "age": {"min": "1", "max": "3"}}},
            {"nbt": "{Items:[]}"},
            {"components": {"minecraft:damage": 3}}
        ]));
        // NBT given as a compound is written back as SNBT.
        let compound = AdventurePredicate::decode(&JsonOps, &json!({"nbt": {"a": 1}})).unwrap();
        assert_eq!(
            compound.encode(&JsonOps).ok(),
            Some(json!({"nbt": "{a:1}"}))
        );
        assert!(AdventurePredicate::decode(&JsonOps, &json!([])).is_err());
        let partial = AdventurePredicate::decode(
            &JsonOps,
            &json!({"predicates": {"minecraft:damage": {"durability": 1}}}),
        );
        assert_eq!(
            partial.err().map(|e| e.kind()),
            Some(ErrorKind::Unsupported)
        );
        assert!(AdventurePredicate::decode(&JsonOps, &json!({"predicates": {}})).is_ok());
    }
}
