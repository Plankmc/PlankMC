//! Decoding the dense-grid template data of `plank_data::worldgen::structure_template` (the
//! format is documented at the top of `xtask/src/templates.rs`) into a [`Template`]: one block
//! list per palette in vanilla's placement order, the block entity NBT and the entity infos.
//!
//! Vanilla's `StructureTemplate.load` reads every palette against the same block list and
//! sorts each palette on its own (full blocks, then the other blocks, then the blocks with
//! NBT; each by y, x, z), so the order can differ between the palettes of a shipwreck. A
//! block whose state index is past the end of a palette is air (`SimplePalette.stateFor`).

use std::collections::BTreeMap;
use std::sync::OnceLock;

use serde_json::Value;

use plank_nbt::{Compound, Tag};
use plank_types::BlockPos;

use super::entities::EntityInfo;
use super::{BlockInfo, Template};
use crate::feature::provider::block_state;
use crate::feature::{FeatureError, invalid};

/// The characters of a template grid cell: printable ASCII without `"` and `\`; the first
/// means "no block".
const GRID_ALPHABET: &[u8] =
    b" !#$%&'()*+,-./0123456789:;<=>?@ABCDEFGHIJKLMNOPQRSTUVWXYZ[]^_`abcdefghijklmnopqrstuvwxyz{|}~";

/// The value of one grid character (`None` for a character outside the alphabet).
fn digit(byte: u8) -> Option<usize> {
    static TABLE: OnceLock<[u8; 256]> = OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let mut table = [u8::MAX; 256];
        for (index, &byte) in GRID_ALPHABET.iter().enumerate() {
            table[usize::from(byte)] = u8::try_from(index).unwrap_or(u8::MAX);
        }
        table
    });
    let value = table[usize::from(byte)];
    (value != u8::MAX).then_some(usize::from(value))
}

fn triple(value: &Value) -> Option<(i32, i32, i32)> {
    let values = value.as_array()?;
    let get = |index: usize| -> Option<i32> {
        values
            .get(index)?
            .as_i64()
            .and_then(|v| i32::try_from(v).ok())
    };
    Some((get(0)?, get(1)?, get(2)?))
}

/// Decodes one template entry (`{"missing": true}` is the empty template vanilla creates for an
/// id the jar does not hold).
pub(super) fn decode(value: &Value) -> Result<Template, FeatureError> {
    if value.get("missing").and_then(Value::as_bool) == Some(true) {
        return Ok(Template::empty());
    }
    let size = value
        .get("size")
        .and_then(triple)
        .ok_or_else(|| invalid("template without size"))?;
    let palettes = value
        .get("palettes")
        .and_then(Value::as_array)
        .filter(|palettes| !palettes.is_empty())
        .ok_or_else(|| invalid("template without palettes"))?
        .iter()
        .map(|palette| {
            palette
                .as_array()
                .ok_or_else(|| invalid("template palettes must be lists"))?
                .iter()
                .map(|entry| block_state(entry).ok_or_else(|| invalid("invalid palette state")))
                .collect::<Result<Vec<u16>, _>>()
        })
        .collect::<Result<Vec<_>, _>>()?;
    let grid = value
        .get("grid")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("template without grid"))?
        .as_bytes();
    let (sx, sy, sz) = usize::try_from(size.0)
        .ok()
        .zip(usize::try_from(size.1).ok())
        .zip(usize::try_from(size.2).ok())
        .map(|((x, y), z)| (x, y, z))
        .ok_or_else(|| invalid("negative template size"))?;
    let cells = sx * sy * sz;
    let width = match grid.len().checked_div(cells) {
        Some(width @ (1 | 2)) if grid.len() == cells * width => width,
        None if grid.is_empty() => 1,
        _ => return Err(invalid("template grid does not match its size")),
    };
    let mut nbt: BTreeMap<(i32, i32, i32), Compound> = BTreeMap::new();
    for entry in value
        .get("block_entities")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice)
    {
        let pos = triple(entry).ok_or_else(|| invalid("invalid block entity position"))?;
        let compound = entry
            .get(3)
            .ok_or_else(|| invalid("block entity without nbt"))
            .and_then(typed_compound)?;
        nbt.insert(pos, compound);
    }
    // The cells holding a block, with their palette index, in grid order.
    let mut indices: Vec<((i32, i32, i32), usize)> = Vec::new();
    for y in 0..sy {
        for z in 0..sz {
            for x in 0..sx {
                let cell = (y * sz + z) * sx + x;
                let code = grid[cell * width..(cell + 1) * width]
                    .iter()
                    .try_fold(0usize, |acc, &byte| {
                        Some(acc * GRID_ALPHABET.len() + digit(byte)?)
                    })
                    .ok_or_else(|| invalid("invalid template grid cell"))?;
                if let Some(index) = code.checked_sub(1) {
                    let pos = (
                        i32::try_from(x).unwrap_or(0),
                        i32::try_from(y).unwrap_or(0),
                        i32::try_from(z).unwrap_or(0),
                    );
                    indices.push((pos, index));
                }
            }
        }
    }
    let palettes = palettes
        .iter()
        .map(|palette| {
            let blocks = indices.iter().map(|&(pos, index)| BlockInfo {
                pos: BlockPos::new(pos.0, pos.1, pos.2),
                state: palette.get(index).copied().unwrap_or(0),
                nbt: nbt.get(&pos).cloned(),
            });
            sorted(blocks)
        })
        .collect();
    let entities = value
        .get("entities")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .map(decode_entity)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Template::new(size, palettes, entities))
}

/// One file block before palette sorting: its position, palette index and block entity
/// NBT.
type RawBlock = ((i32, i32, i32), i32, Option<Compound>);

/// Decodes a structure template file's NBT (`StructureTemplate.load`): the size list, one
/// palette per `palettes` entry (or the single `palette`), the block list against each
/// palette, and the entity infos. A block whose state index is past its palette is air; a
/// palette state whose block is unknown is air.
pub(super) fn decode_nbt(tag: &Compound) -> Template {
    let triple = |key: &str| -> (i32, i32, i32) {
        let ints = |index: usize| {
            tag.list(key)
                .and_then(|list| list.get(index))
                .and_then(Tag::to_int)
                .unwrap_or(0)
        };
        (ints(0), ints(1), ints(2))
    };
    let size = triple("size");
    let blocks = tag.list("blocks").unwrap_or(&[]);
    let palette_states = |states: &[Tag]| -> Vec<u16> {
        states
            .iter()
            .map(|state| match state {
                Tag::Compound(state) => read_block_state(state),
                _ => 0,
            })
            .collect()
    };
    let palettes: Vec<Vec<u16>> = match tag.list("palettes") {
        Some(lists) => lists
            .iter()
            .map(|palette| match palette {
                Tag::List(states) => palette_states(states),
                _ => Vec::new(),
            })
            .collect(),
        None => vec![palette_states(tag.list("palette").unwrap_or(&[]))],
    };
    let infos: Vec<RawBlock> = blocks
        .iter()
        .filter_map(|block| match block {
            Tag::Compound(block) => {
                let pos = |index: usize| {
                    block
                        .list("pos")
                        .and_then(|list| list.get(index))
                        .and_then(Tag::to_int)
                        .unwrap_or(0)
                };
                Some((
                    (pos(0), pos(1), pos(2)),
                    block.int("state").unwrap_or(0),
                    block.compound("nbt").cloned(),
                ))
            }
            _ => None,
        })
        .collect();
    let palettes = palettes
        .iter()
        .map(|palette| {
            sorted(infos.iter().map(|&(pos, index, ref nbt)| {
                BlockInfo {
                    pos: BlockPos::new(pos.0, pos.1, pos.2),
                    state: usize::try_from(index)
                        .ok()
                        .and_then(|index| palette.get(index).copied())
                        .unwrap_or(0),
                    nbt: nbt.clone(),
                }
            }))
        })
        .collect();
    let entities = tag
        .list("entities")
        .unwrap_or(&[])
        .iter()
        .filter_map(|entity| match entity {
            Tag::Compound(entity) => {
                let nbt = entity.compound("nbt")?.clone();
                let doubles = |index: usize| {
                    entity
                        .list("pos")
                        .and_then(|list| list.get(index))
                        .and_then(Tag::to_double)
                        .unwrap_or(0.0)
                };
                let ints = |index: usize| {
                    entity
                        .list("blockPos")
                        .and_then(|list| list.get(index))
                        .and_then(Tag::to_int)
                        .unwrap_or(0)
                };
                Some(EntityInfo {
                    pos: (doubles(0), doubles(1), doubles(2)),
                    block_pos: BlockPos::new(ints(0), ints(1), ints(2)),
                    nbt,
                })
            }
            _ => None,
        })
        .collect();
    Template::new(size, palettes, entities)
}

/// `NbtUtils.readBlockState`: the block the `id` names (air when it is missing or unknown),
/// with its `properties` applied where they name a real property value.
fn read_block_state(tag: &Compound) -> u16 {
    let Some(id) = tag.string("id") else {
        return 0;
    };
    let Some(mut state) = plank_data::blocks::default_state(id) else {
        return 0;
    };
    if let Some(properties) = tag.compound("properties") {
        for (key, value) in properties.iter() {
            if let Some(value) = value.as_str() {
                state = crate::feature::provider::with_property(state, key, value);
            }
        }
    }
    state
}

/// `buildInfoList`: full blocks, then the other blocks, then the blocks with NBT; each sorted
/// by y, x, z.
fn sorted(blocks: impl Iterator<Item = BlockInfo>) -> Vec<BlockInfo> {
    let mut full = Vec::new();
    let mut other = Vec::new();
    let mut with_nbt = Vec::new();
    for block in blocks {
        if block.nbt.is_some() {
            with_nbt.push(block);
        } else if is_full_block(block.state) {
            full.push(block);
        } else {
            other.push(block);
        }
    }
    for list in [&mut full, &mut other, &mut with_nbt] {
        list.sort_by_key(|block| (block.pos.y, block.pos.x, block.pos.z));
    }
    full.extend(other);
    full.extend(with_nbt);
    full
}

/// `!hasDynamicShape() && isCollisionShapeFullBlock`.
fn is_full_block(state: u16) -> bool {
    plank_data::physics::state(state)
        .is_some_and(|physics| physics.dynamic == 0 && physics.full_collision)
}

fn decode_entity(value: &Value) -> Result<EntityInfo, FeatureError> {
    let pos = value
        .get("pos")
        .and_then(Value::as_array)
        .filter(|pos| pos.len() == 3)
        .ok_or_else(|| invalid("template entity without pos"))?
        .iter()
        .map(|component| match typed(component)? {
            Tag::Double(value) => Ok(value),
            other => other
                .to_double()
                .ok_or_else(|| invalid("template entity pos must be numeric")),
        })
        .collect::<Result<Vec<f64>, _>>()?;
    let block_pos = value
        .get("block_pos")
        .and_then(triple)
        .ok_or_else(|| invalid("template entity without block_pos"))?;
    let nbt = value
        .get("nbt")
        .ok_or_else(|| invalid("template entity without nbt"))
        .and_then(typed_compound)?;
    Ok(EntityInfo {
        pos: (pos[0], pos[1], pos[2]),
        block_pos: BlockPos::new(block_pos.0, block_pos.1, block_pos.2),
        nbt,
    })
}

/// Decodes a typed NBT compound (see [`typed`]).
pub(crate) fn typed_compound(value: &Value) -> Result<Compound, FeatureError> {
    match typed(value)? {
        Tag::Compound(compound) => Ok(compound),
        _ => Err(invalid("expected an NBT compound")),
    }
}

/// Decodes typed NBT: objects are compounds, strings strings, integers ints, other numbers
/// doubles and arrays lists; `{"@b": n}`, `{"@s": n}`, `{"@l": n}`, `{"@f": x}`, `{"@B": [..]}`,
/// `{"@I": [..]}` and `{"@L": [..]}` are bytes, shorts, longs, floats and byte, int and long
/// arrays.
#[allow(
    clippy::cast_possible_truncation,
    reason = "a float is stored as the shortest decimal that reads back to it"
)]
pub(crate) fn typed(value: &Value) -> Result<Tag, FeatureError> {
    let integer = |value: &Value| value.as_i64().ok_or_else(|| invalid("expected an integer"));
    let integers = |value: &Value| -> Result<Vec<i64>, FeatureError> {
        value
            .as_array()
            .ok_or_else(|| invalid("expected an array"))?
            .iter()
            .map(integer)
            .collect()
    };
    let narrow = |value: i64| -> Result<i32, FeatureError> {
        i32::try_from(value).map_err(|_| invalid("integer out of range"))
    };
    Ok(match value {
        Value::Object(map) => {
            if map.len() == 1
                && let Some((key, inner)) = map.iter().next()
                && key.starts_with('@')
            {
                return Ok(match key.as_str() {
                    "@b" => Tag::Byte(
                        i8::try_from(integer(inner)?).map_err(|_| invalid("byte out of range"))?,
                    ),
                    "@s" => Tag::Short(
                        i16::try_from(integer(inner)?)
                            .map_err(|_| invalid("short out of range"))?,
                    ),
                    "@l" => Tag::Long(integer(inner)?),
                    "@f" => {
                        Tag::Float(inner.as_f64().ok_or_else(|| invalid("expected a float"))? as f32)
                    }
                    "@B" => Tag::ByteArray(
                        integers(inner)?
                            .into_iter()
                            .map(|v| i8::try_from(v).map_err(|_| invalid("byte out of range")))
                            .collect::<Result<_, _>>()?,
                    ),
                    "@I" => Tag::IntArray(
                        integers(inner)?
                            .into_iter()
                            .map(narrow)
                            .collect::<Result<_, _>>()?,
                    ),
                    "@L" => Tag::LongArray(integers(inner)?),
                    _ => return Err(invalid(format!("unknown NBT type wrapper {key}"))),
                });
            }
            let mut compound = Compound::new();
            for (key, inner) in map {
                compound.insert(key.clone(), typed(inner)?);
            }
            Tag::Compound(compound)
        }
        Value::Array(items) => Tag::List(items.iter().map(typed).collect::<Result<_, _>>()?),
        Value::String(text) => Tag::String(text.clone()),
        Value::Number(number) => match number.as_i64() {
            Some(value) => match i32::try_from(value) {
                Ok(value) => Tag::Int(value),
                Err(_) => Tag::Long(value),
            },
            None => Tag::Double(
                number
                    .as_f64()
                    .ok_or_else(|| invalid("invalid NBT number"))?,
            ),
        },
        Value::Bool(flag) => Tag::Byte(i8::from(*flag)),
        Value::Null => return Err(invalid("null in NBT data")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::structure::template::BlockInfo;

    fn ints(values: [i32; 3]) -> Tag {
        Tag::List(values.iter().map(|v| Tag::Int(*v)).collect())
    }

    #[test]
    fn decode_nbt_reads_a_template_file() {
        // The file format: size, one palette, blocks against it, entities. The placement
        // order is full blocks, then the others, then the ones with NBT (each y, x, z);
        // a state index past the palette is air.
        let stairs = Compound::new().with("id", "minecraft:oak_stairs").with(
            "properties",
            Compound::new()
                .with("facing", "east")
                .with("half", "bottom")
                .with("shape", "straight")
                .with("waterlogged", "false"),
        );
        let chest = Compound::new().with("id", "minecraft:chest");
        let tag = Compound::new()
            .with("size", ints([3, 1, 1]))
            .with(
                "palette",
                Tag::List(vec![
                    Tag::Compound(Compound::new().with("id", "minecraft:stone")),
                    Tag::Compound(stairs),
                    Tag::Compound(chest),
                ]),
            )
            .with(
                "blocks",
                Tag::List(vec![
                    Tag::Compound(
                        Compound::new()
                            .with("pos", ints([2, 0, 0]))
                            .with("state", 2)
                            .with("nbt", Compound::new().with("id", "minecraft:chest")),
                    ),
                    Tag::Compound(
                        Compound::new()
                            .with("pos", ints([0, 0, 0]))
                            .with("state", 0),
                    ),
                    Tag::Compound(
                        Compound::new()
                            .with("pos", ints([1, 0, 0]))
                            .with("state", 1),
                    ),
                    Tag::Compound(
                        Compound::new()
                            .with("pos", ints([9, 9, 9]))
                            .with("state", 9),
                    ),
                ]),
            )
            .with(
                "entities",
                Tag::List(vec![Tag::Compound(
                    Compound::new()
                        .with(
                            "pos",
                            Tag::List(vec![Tag::Double(0.5), Tag::Double(0.0), Tag::Double(0.5)]),
                        )
                        .with("blockPos", ints([0, 0, 0]))
                        .with("nbt", Compound::new().with("id", "minecraft:armor_stand")),
                )]),
            )
            .with("DataVersion", 5023);
        let template = decode_nbt(&tag);
        assert_eq!(template.raw_size(), (3, 1, 1));
        assert_eq!(template.palette_count(), 1);
        let blocks: Vec<BlockInfo> = template.palettes[0].clone();
        assert_eq!(blocks.len(), 4);
        let positions: Vec<(i32, i32, i32)> =
            blocks.iter().map(|b| (b.pos.x, b.pos.y, b.pos.z)).collect();
        // Stone (full) first, then stairs and the out-of-range air by position, chest
        // (with NBT) last.
        assert_eq!(positions, [(0, 0, 0), (1, 0, 0), (9, 9, 9), (2, 0, 0)]);
        assert_eq!(
            blocks[3].nbt.as_ref().unwrap().string("id"),
            Some("minecraft:chest")
        );
        assert_eq!(blocks[2].state, 0, "an out-of-range index is air");
        assert_eq!(template.entities.len(), 1);
        assert_eq!(template.entities[0].pos, (0.5, 0.0, 0.5));
    }

    #[test]
    fn typed_nbt_keeps_the_wrapped_types() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let value: Value = serde_json::from_str(
            r#"{"a":{"@b":1},"b":{"@s":-2},"c":3,"d":{"@l":-4},"e":{"@f":0.1},"f":1.5,
                "g":{"@B":[1,2]},"h":{"@I":[3]},"i":{"@L":[5]},"j":["x"],"k":{"l":{}},"m":2.0}"#,
        )
        .unwrap();
        let compound = typed_compound(&value).unwrap();
        assert_eq!(compound.get("a"), Some(&Tag::Byte(1)));
        assert_eq!(compound.get("b"), Some(&Tag::Short(-2)));
        assert_eq!(compound.get("c"), Some(&Tag::Int(3)));
        assert_eq!(compound.get("d"), Some(&Tag::Long(-4)));
        assert_eq!(compound.get("e"), Some(&Tag::Float(0.1)));
        assert_eq!(compound.get("f"), Some(&Tag::Double(1.5)));
        assert_eq!(compound.get("g"), Some(&Tag::ByteArray(vec![1, 2])));
        assert_eq!(compound.get("h"), Some(&Tag::IntArray(vec![3])));
        assert_eq!(compound.get("i"), Some(&Tag::LongArray(vec![5])));
        assert_eq!(
            compound.get("j"),
            Some(&Tag::List(vec![Tag::String("x".into())]))
        );
        assert_eq!(
            compound.get("k"),
            Some(&Tag::Compound(Compound::new().with("l", Compound::new())))
        );
        assert_eq!(compound.get("m"), Some(&Tag::Double(2.0)));
    }
}
