//! The brain codec (M11a design §3.4 BR, A6.7): `Brain:{memories:{<key>:{value:...,
//! ttl:<long>}}}`.
//!
//! Writing: every memory with a value and a codec, keyed `minecraft:<name>`, in registry
//! order (design D15; vanilla's order is a hash order, so suites compare the keys as a set),
//! with `ttl` only for an expiring value. A goal mob writes `{memories:{}}`.
//!
//! Reading: an unknown key, a memory without a codec, a missing `value` or a value its codec
//! refuses fails the whole read and leaves the brain as it was. Otherwise every value goes
//! through the normal setter: unregistered memories are dropped, the time to live is kept. A
//! malformed `ttl` reads as none (vanilla's lenient field).

use plank_nbt::{Compound, Tag};

use super::Brain;
use super::memory::{MemoryCodec, MemoryId, MemoryValue};

/// The `Brain` compound of `brain` (`None`, a goal mob: `{memories:{}}`).
pub fn encode(brain: Option<&Brain>) -> Compound {
    let mut memories = Compound::new();
    if let Some(brain) = brain {
        for (memory, value, ttl) in brain.memories.iter() {
            let Some(tag) = encode_value(memory.codec(), value) else {
                continue;
            };
            let mut entry = Compound::new();
            entry.insert("value", tag);
            if let Some(ttl) = ttl {
                entry.insert("ttl", Tag::Long(ttl));
            }
            memories.insert(format!("minecraft:{}", memory.name()), entry);
        }
    }
    Compound::new().with("memories", memories)
}

/// The tag of `value` under `codec`; `None` when it is not saved.
fn encode_value(codec: MemoryCodec, value: &MemoryValue) -> Option<Tag> {
    Some(match (codec, value) {
        (MemoryCodec::Bool, MemoryValue::Bool(v)) => Tag::from(*v),
        (MemoryCodec::Int, MemoryValue::Int(v)) => Tag::Int(*v),
        (MemoryCodec::Long, MemoryValue::Long(v)) => Tag::Long(*v),
        (MemoryCodec::Unit, _) => Tag::Compound(Compound::new()),
        (MemoryCodec::Uuid, MemoryValue::Uuid(uuid)) => crate::entity::item::uuid_tag(*uuid),
        (MemoryCodec::BlockPos, MemoryValue::Pos(pos)) => Tag::IntArray(vec![pos.x, pos.y, pos.z]),
        (MemoryCodec::GlobalPos, MemoryValue::GlobalPos { dimension, pos }) => Tag::Compound(
            Compound::new()
                .with("dimension", Tag::String(dimension.clone()))
                .with("pos", Tag::IntArray(vec![pos.x, pos.y, pos.z])),
        ),
        (MemoryCodec::GlobalPositions, MemoryValue::GlobalPositions(list)) => Tag::List(
            list.iter()
                .map(|(dimension, pos)| {
                    Tag::Compound(
                        Compound::new()
                            .with("dimension", Tag::String(dimension.clone()))
                            .with("pos", Tag::IntArray(vec![pos.x, pos.y, pos.z])),
                    )
                })
                .collect(),
        ),
        _ => return None,
    })
}

/// Reads the `Brain` compound `nbt` into `brain`; whether it was read (on `false` the brain
/// is unchanged).
pub fn decode(nbt: &Compound, brain: &mut Brain) -> bool {
    let Some(memories) = nbt.compound("memories") else {
        return false;
    };
    let mut values = Vec::with_capacity(memories.len());
    for (key, tag) in memories.iter() {
        let Some(memory) = MemoryId::from_key(key) else {
            return false;
        };
        let Some(entry) = tag.as_compound() else {
            return false;
        };
        let Some(value) = entry.get("value") else {
            return false;
        };
        let value = match memory.codec() {
            MemoryCodec::Transient => return false,
            MemoryCodec::Bool => match value.to_bool() {
                Some(v) => MemoryValue::Bool(v),
                None => return false,
            },
            MemoryCodec::Int => match value.to_int() {
                Some(v) => MemoryValue::Int(v),
                None => return false,
            },
            MemoryCodec::Long => match value.to_long() {
                Some(v) => MemoryValue::Long(v),
                None => return false,
            },
            MemoryCodec::Unit => match value {
                Tag::Compound(_) => MemoryValue::Bool(true),
                _ => return false,
            },
            MemoryCodec::Uuid => match value {
                Tag::IntArray(parts) if parts.len() == 4 => {
                    MemoryValue::Uuid(parts.iter().fold(0u128, |acc, part| {
                        (acc << 32) | u128::from(part.cast_unsigned())
                    }))
                }
                _ => return false,
            },
            MemoryCodec::GlobalPos => match read_global_pos(value) {
                Some(value) => value,
                None => return false,
            },
            MemoryCodec::GlobalPositions => match value {
                Tag::List(items) => {
                    let mut list = Vec::with_capacity(items.len());
                    for item in items {
                        match read_global_pos(item) {
                            Some(MemoryValue::GlobalPos { dimension, pos }) => {
                                list.push((dimension, pos));
                            }
                            _ => return false,
                        }
                    }
                    MemoryValue::GlobalPositions(list)
                }
                _ => return false,
            },
            MemoryCodec::BlockPos => match value {
                Tag::IntArray(parts) => match parts[..] {
                    [x, y, z] => MemoryValue::Pos(plank_types::BlockPos::new(x, y, z)),
                    _ => return false,
                },
                _ => return false,
            },
        };
        let ttl = entry.get("ttl").and_then(Tag::to_long);
        values.push((memory, value, ttl));
    }
    for (memory, value, ttl) in values {
        match ttl {
            Some(ttl) => brain.memories.set_with_expiry(memory, value, ttl),
            None => brain.memories.set(memory, value),
        }
    }
    true
}

/// `GlobalPos.CODEC`: `{dimension:"<key>", pos:[I; x, y, z]}`.
fn read_global_pos(tag: &Tag) -> Option<MemoryValue> {
    let compound = tag.as_compound()?;
    let dimension = compound.string("dimension")?.to_owned();
    match compound.int_array("pos")? {
        [x, y, z] => Some(MemoryValue::GlobalPos {
            dimension,
            pos: plank_types::BlockPos::new(*x, *y, *z),
        }),
        _ => None,
    }
}
