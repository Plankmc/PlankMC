//! NBT-shaped components: `custom_data`, `bucket_entity_data`, typed entity and block entity
//! data, `bees`, and the persistent-only map, recipe, loot and lock components.

use std::collections::BTreeMap;
use std::marker::PhantomData;

use plank_nbt::{Compound, Tag};
use plank_types::Identifier;

use crate::codec::{Codec, Error, MapReader, MapWriter, Result};
use crate::ops::{NbtOps, Ops};
use crate::raw::{nbt_to, to_nbt};
use crate::record;
use crate::registry::{MapDecorationTypes, Ref, RegistryKind};
use crate::wire::{Reader, Same, VarInt, Wire, Writer};
use crate::wire_record;

/// A compound tag (vanilla `CustomData`): written as the compound itself in any format (an NBT
/// byte stays a byte when hashed); also read from an SNBT string.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CustomData(pub Compound);

/// Decodes `CustomData.COMPOUND_TAG_CODEC`: a map converted to NBT, or an SNBT string.
pub fn decode_compound<O: Ops>(ops: &O, value: &O::Value) -> Result<Compound> {
    if let Some(text) = ops.get_string(value) {
        return match plank_nbt::snbt::parse(text) {
            Ok(Tag::Compound(c)) => Ok(c),
            Ok(_) => Err(Error::invalid("SNBT is not a compound")),
            Err(e) => Err(Error::invalid(format!("bad SNBT: {e}"))),
        };
    }
    match to_nbt(ops, value)? {
        Some(Tag::Compound(c)) => Ok(c),
        _ => Err(Error::invalid("not a compound tag")),
    }
}

/// Encodes a compound into any target (vanilla `CompoundTag.CODEC` via `convertTo`).
pub fn encode_compound<O: Ops>(ops: &O, compound: &Compound) -> O::Value {
    nbt_to(ops, &Tag::Compound(compound.clone()))
}

impl Codec for CustomData {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        Ok(encode_compound(ops, &self.0))
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        decode_compound(ops, value).map(Self)
    }
}

/// `COMPOUND_TAG` on the wire.
impl Wire for CustomData {
    fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        w.nbt(&Tag::Compound(self.0.clone()))
    }

    fn read(r: &mut Reader<'_>) -> Result<Self> {
        r.compound().map(Self)
    }
}

/// Entity or block entity data with its type (vanilla `TypedEntityData`): on disk the compound
/// with an `id` key; on the wire the type id and the compound without `id`.
pub struct TypedData<R> {
    /// The entity or block entity type (network id in registry `R`).
    pub kind: Ref<R>,
    /// The data without the `id` key.
    pub tag: Compound,
    marker: PhantomData<R>,
}

impl<R: RegistryKind> TypedData<R> {
    /// Typed data; an `id` key in `tag` is dropped.
    pub fn new(kind: Ref<R>, mut tag: Compound) -> Self {
        tag.remove("id");
        Self {
            kind,
            tag,
            marker: PhantomData,
        }
    }
}

impl<R> Clone for TypedData<R> {
    fn clone(&self) -> Self {
        Self {
            kind: self.kind,
            tag: self.tag.clone(),
            marker: PhantomData,
        }
    }
}

impl<R> PartialEq for TypedData<R> {
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind && self.tag == other.tag
    }
}

impl<R: RegistryKind> std::fmt::Debug for TypedData<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?} {:?}", self.kind, self.tag)
    }
}

impl<R: RegistryKind> Codec for TypedData<R> {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        let mut tag = self.tag.clone();
        tag.insert("id", Tag::String(self.kind.name().to_owned()));
        Ok(encode_compound(ops, &tag))
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        let mut tag = decode_compound(ops, value)?;
        let id = tag
            .remove("id")
            .ok_or_else(|| Error::invalid("expected 'id' field"))?;
        let kind = Ref::<R>::decode(&NbtOps, &id).map_err(|e| e.at("id"))?;
        crate::strict::clean(&mut tag);
        Ok(Self::new(kind, tag))
    }
}

impl<R: RegistryKind> Wire for TypedData<R> {
    fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        self.kind.write(w)?;
        w.nbt(&Tag::Compound(self.tag.clone()))
    }

    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let kind = Ref::read(r)?;
        let mut tag = r.compound()?;
        crate::strict::clean(&mut tag);
        Ok(Self::new(kind, tag))
    }
}

record! {
    /// A bee inside a beehive item (`bees` entries).
    pub struct BeeOccupant {
        /// The bee entity.
        pub entity_data: TypedData<crate::registry::EntityTypes> => req "entity_data",
        /// Ticks spent in the hive.
        pub ticks_in_hive: i32 => req "ticks_in_hive",
        /// Minimum ticks before leaving.
        pub min_ticks_in_hive: i32 => req "min_ticks_in_hive",
    }
}
wire_record!(BeeOccupant {
    entity_data: Same,
    ticks_in_hive: VarInt,
    min_ticks_in_hive: VarInt
});

record! {
    /// One map decoration.
    pub struct MapDecoration {
        /// The decoration type.
        pub kind: Ref<MapDecorationTypes> => req "type",
        /// X.
        pub x: f64 => req "x",
        /// Z.
        pub z: f64 => req "z",
        /// Rotation.
        pub rotation: f32 => req "rotation",
    }
}

/// `map_decorations`: named decorations (persistent only; network NBT on the wire).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MapDecorations {
    /// Name → decoration.
    pub decorations: BTreeMap<String, MapDecoration>,
}

impl Codec for MapDecorations {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        let mut w = MapWriter::new(ops);
        for (key, decoration) in &self.decorations {
            w.req(key, decoration)?;
        }
        Ok(w.finish())
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        let r = MapReader::new(ops, value)?;
        let mut decorations = BTreeMap::new();
        for (key, value) in r.entries() {
            decorations.insert(
                (*key).to_owned(),
                MapDecoration::decode(ops, value).map_err(|e| e.at(key))?,
            );
        }
        Ok(Self { decorations })
    }
}

/// `debug_stick_state`: the property the debug stick edits per block (persistent only).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DebugStickState {
    /// Block id → property name.
    pub properties: BTreeMap<Ref<crate::registry::Blocks>, String>,
}

impl Codec for DebugStickState {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        let mut w = MapWriter::new(ops);
        for (block, property) in &self.properties {
            w.raw(block.name(), ops.create_string(property));
        }
        Ok(w.finish())
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        let r = MapReader::new(ops, value)?;
        let mut properties = BTreeMap::new();
        for (key, value) in r.entries() {
            let block = Ref::<crate::registry::Blocks>::from_name_in_version(key)
                .ok_or_else(|| Error::invalid(format!("unknown block {key}")))?;
            let property = String::decode(ops, value).map_err(|e| e.at(key))?;
            let known = plank_data::blocks::block(block.name())
                .is_some_and(|b| b.properties.iter().any(|p| p.name == property));
            if !known {
                return Err(Error::invalid(format!(
                    "no property on {} with name: {property}",
                    block.name()
                )));
            }
            properties.insert(block, property);
        }
        Ok(Self { properties })
    }
}

record! {
    /// `container_loot`: a loot table rolled when the container is placed and opened
    /// (persistent only).
    pub struct ContainerLoot {
        /// The loot table key.
        pub loot_table: Identifier => req "loot_table",
        /// The seed (0 picks a random one).
        pub seed: i64 => def "seed" = 0,
    }
}

/// Encodes a persistent-only value as its network NBT (vanilla `fromCodecWithRegistries`).
pub fn write_as_nbt<T: Codec>(value: &T, w: &mut Writer<'_>) -> Result<()> {
    w.nbt(&value.encode(&NbtOps)?)
}

/// Decodes a persistent-only value from network NBT.
pub fn read_as_nbt<T: Codec>(r: &mut Reader<'_>) -> Result<T> {
    r.nested(|r| {
        let tag = r.nbt()?.ok_or_else(|| Error::invalid("empty NBT value"))?;
        T::decode(&NbtOps, &tag)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hash::HashOps;
    use crate::ops::JsonOps;
    use crate::registry::EntityTypes;
    use serde_json::json;

    #[test]
    fn typed_data_moves_the_id() {
        let value = json!({"id": "minecraft:wandering_trader"});
        let data = TypedData::<EntityTypes>::decode(&JsonOps, &value);
        assert!(data.is_ok());
        let data = data.unwrap_or_else(|_| unreachable!());
        assert!(data.tag.is_empty());
        assert_eq!(data.encode(&JsonOps).ok(), Some(value));
        let mut out = Vec::new();
        assert!(data.write(&mut Writer::new(&mut out)).is_ok());
        assert_eq!(
            TypedData::<EntityTypes>::read(&mut Reader::new(&out)).ok(),
            Some(data)
        );
        assert!(TypedData::<EntityTypes>::decode(&JsonOps, &json!({})).is_err());
    }

    #[test]
    fn custom_data_hashes_bytes_as_bytes_and_reads_snbt() {
        let data = CustomData::decode(
            &NbtOps,
            &Tag::Compound(Compound::new().with("a", Tag::Byte(1))),
        );
        let hash = data.ok().and_then(|d| d.encode(&HashOps).ok());
        let ops = HashOps;
        assert_eq!(
            hash,
            Some(ops.create_map(vec![("a".into(), ops.create_byte(1))]))
        );
        let snbt = CustomData::decode(&JsonOps, &json!("{a:1b}"));
        assert_eq!(
            snbt.ok().map(|d| d.0),
            Some(Compound::new().with("a", Tag::Byte(1)))
        );
    }

    #[test]
    fn debug_stick_checks_properties() {
        assert!(
            DebugStickState::decode(&JsonOps, &json!({"minecraft:oak_stairs": "facing"})).is_ok()
        );
        assert!(DebugStickState::decode(&JsonOps, &json!({"minecraft:stone": "facing"})).is_err());
    }
}
