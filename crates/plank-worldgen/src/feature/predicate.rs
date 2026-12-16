//! Typed block predicates used by features and placement modifiers.

use serde_json::{Map, Value};

use plank_data::physics::{self, SupportType};
use plank_game::world::Direction;
use plank_types::BlockPos;

use super::blockset::{BlockSet, FluidSet, FluidStatePredicate};
use super::level::FeatureLevel;
use super::provider::{HeightContext, ProviderError, VerticalAnchor};

/// Relative block coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Offset {
    /// X offset.
    pub x: i32,
    /// Y offset.
    pub y: i32,
    /// Z offset.
    pub z: i32,
}

impl Offset {
    /// `pos` moved by this offset.
    pub const fn apply(self, pos: BlockPos) -> BlockPos {
        BlockPos::new(pos.x + self.x, pos.y + self.y, pos.z + self.z)
    }
}

/// A compiled block predicate.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum BlockPredicate {
    /// Always passes.
    True,
    /// Every nested predicate must pass.
    AllOf(Vec<BlockPredicate>),
    /// Any nested predicate may pass.
    AnyOf(Vec<BlockPredicate>),
    /// Negates a nested predicate.
    Not(Box<BlockPredicate>),
    /// Block belongs to a block tag.
    MatchingBlockTag { tag: BlockSet, offset: Offset },
    /// Block is one of the listed blocks.
    MatchingBlocks { blocks: BlockSet, offset: Offset },
    /// Fluid is one of the listed fluids and its state matches the optional predicate.
    MatchingFluids {
        fluids: FluidSet,
        state: FluidStatePredicate,
        offset: Offset,
    },
    /// Block has a sturdy face.
    HasSturdyFace {
        direction: Direction,
        offset: Offset,
    },
    /// Block state is solid.
    Solid(Offset),
    /// State would survive at the position.
    WouldSurvive { state: u16, offset: Offset },
    /// Position is replaceable.
    Replaceable(Offset),
    /// Offset position remains inside build bounds.
    InsideWorldBounds(Offset),
    /// Position is between two vertical anchors.
    HeightRange {
        min: VerticalAnchor,
        max: VerticalAnchor,
        offset: Offset,
    },
    /// Position is below a heightmap column (26.4).
    BelowHeightmap {
        heightmap: plank_world::HeightmapKind,
        offset: Offset,
    },
    /// Every point in a relative volume must match.
    VolumeMatch {
        min: Offset,
        max: Offset,
        predicate: Box<BlockPredicate>,
    },
}

/// A direction by its serialized name.
pub fn direction(name: &str) -> Option<Direction> {
    Some(match name {
        "down" => Direction::Down,
        "up" => Direction::Up,
        "north" => Direction::North,
        "south" => Direction::South,
        "west" => Direction::West,
        "east" => Direction::East,
        _ => return None,
    })
}

impl BlockPredicate {
    /// Decodes a predicate.
    pub fn decode(value: &Value) -> Result<Self, ProviderError> {
        let object = object(value)?;
        let offset = || offset_field(object, "offset", Offset { x: 0, y: 0, z: 0 });
        match string(object, "type")? {
            "minecraft:true" => Ok(Self::True),
            "minecraft:all_of" => Ok(Self::AllOf(predicates(object, "predicates")?)),
            "minecraft:any_of" => Ok(Self::AnyOf(predicates(object, "predicates")?)),
            "minecraft:not" => Ok(Self::Not(Box::new(Self::decode(field(
                object,
                "predicate",
            )?)?))),
            "minecraft:matching_block_tag" => Ok(Self::MatchingBlockTag {
                tag: BlockSet::tag(string(object, "tag")?)?,
                offset: offset()?,
            }),
            "minecraft:matching_blocks" => Ok(Self::MatchingBlocks {
                blocks: BlockSet::decode(field(object, "blocks")?)?,
                offset: offset()?,
            }),
            "minecraft:matching_fluids" => Ok(Self::MatchingFluids {
                fluids: FluidSet::decode(field(object, "fluids")?)?,
                state: FluidStatePredicate::decode(object.get("state"))?,
                offset: offset()?,
            }),
            "minecraft:has_sturdy_face" => Ok(Self::HasSturdyFace {
                direction: direction(string(object, "direction")?)
                    .ok_or_else(|| provider_error("unknown direction"))?,
                offset: offset()?,
            }),
            "minecraft:solid" => Ok(Self::Solid(offset()?)),
            "minecraft:would_survive" => Ok(Self::WouldSurvive {
                state: super::provider::block_state(field(object, "state")?)
                    .ok_or_else(|| provider_error("invalid would_survive state"))?,
                offset: offset()?,
            }),
            "minecraft:replaceable" => Ok(Self::Replaceable(offset()?)),
            "minecraft:inside_world_bounds" => Ok(Self::InsideWorldBounds(offset()?)),
            "minecraft:height_range" => Ok(Self::HeightRange {
                min: anchor(field(object, "min_inclusive")?)?,
                max: anchor(field(object, "max_inclusive")?)?,
                offset: offset()?,
            }),
            "minecraft:below_heightmap" => {
                let name = string(object, "heightmap")?;
                let heightmap = plank_world::HeightmapKind::from_nbt_name(name)
                    .ok_or_else(|| provider_error(format!("unknown heightmap '{name}'")))?;
                Ok(Self::BelowHeightmap {
                    heightmap,
                    offset: offset()?,
                })
            }
            "minecraft:volume_match" => Ok(Self::VolumeMatch {
                min: offset_field(object, "min", Offset { x: 0, y: 0, z: 0 })?,
                max: offset_field(object, "max", Offset { x: 0, y: 0, z: 0 })?,
                predicate: Box::new(Self::decode(field(object, "match")?)?),
            }),
            kind => Err(provider_error(format!(
                "unsupported block predicate '{kind}'"
            ))),
        }
    }

    /// `test(level, pos)`.
    pub fn test(&self, level: &FeatureLevel<'_>, pos: BlockPos) -> bool {
        match self {
            Self::True => true,
            Self::AllOf(predicates) => predicates.iter().all(|p| p.test(level, pos)),
            Self::AnyOf(predicates) => predicates.iter().any(|p| p.test(level, pos)),
            Self::Not(predicate) => !predicate.test(level, pos),
            Self::MatchingBlockTag { tag, offset } => tag.contains(level.block(offset.apply(pos))),
            Self::MatchingBlocks { blocks, offset } => {
                blocks.contains(level.block(offset.apply(pos)))
            }
            Self::MatchingFluids {
                fluids,
                state,
                offset,
            } => {
                let block = level.block(offset.apply(pos));
                fluids.contains_state(block) && state.matches(block)
            }
            Self::HasSturdyFace { direction, offset } => {
                physics::state(level.block(offset.apply(pos)))
                    .is_some_and(|state| state.is_face_sturdy(*direction, SupportType::Full))
            }
            Self::Solid(offset) => {
                physics::state(level.block(offset.apply(pos))).is_some_and(|state| state.solid)
            }
            Self::WouldSurvive { state, offset } => level.can_survive(*state, offset.apply(pos)),
            Self::Replaceable(offset) => is_replaceable(level.block(offset.apply(pos))),
            Self::InsideWorldBounds(offset) => !level.is_outside_build_height(offset.apply(pos).y),
            Self::HeightRange { min, max, offset } => {
                let context = HeightContext {
                    min_y: level.min_y(),
                    height: level.height(),
                    sea_level: level.sea_level(),
                };
                let y = offset.apply(pos).y;
                y >= min.resolve(context) && y <= max.resolve(context)
            }
            Self::BelowHeightmap { heightmap, offset } => {
                let at = offset.apply(pos);
                at.y < level.height_at(*heightmap, at.x, at.z)
            }
            Self::VolumeMatch {
                min,
                max,
                predicate,
            } => {
                for x in min.x..=max.x {
                    for z in min.z..=max.z {
                        for y in min.y..=max.y {
                            let at = BlockPos::new(pos.x + x, pos.y + y, pos.z + z);
                            if !predicate.test(level, at) {
                                return false;
                            }
                        }
                    }
                }
                true
            }
        }
    }
}

/// `BlockState.canBeReplaced()`: the block's `replaceable` property.
pub fn is_replaceable(state: u16) -> bool {
    physics::block_of_state(state).is_some_and(|block| block.replaceable)
}

fn predicates(
    object: &Map<String, Value>,
    name: &str,
) -> Result<Vec<BlockPredicate>, ProviderError> {
    field(object, name)?
        .as_array()
        .ok_or_else(|| provider_error(format!("predicate field '{name}' must be an array")))?
        .iter()
        .map(BlockPredicate::decode)
        .collect()
}

fn offset_field(
    object: &Map<String, Value>,
    name: &str,
    default: Offset,
) -> Result<Offset, ProviderError> {
    let Some(value) = object.get(name) else {
        return Ok(default);
    };
    let values = value
        .as_array()
        .filter(|values| values.len() == 3)
        .ok_or_else(|| provider_error(format!("predicate field '{name}' must be a triple")))?;
    Ok(Offset {
        x: value_i32(&values[0])?,
        y: value_i32(&values[1])?,
        z: value_i32(&values[2])?,
    })
}

fn anchor(value: &Value) -> Result<VerticalAnchor, ProviderError> {
    let object = object(value)?;
    for (name, constructor) in [
        (
            "absolute",
            VerticalAnchor::Absolute as fn(i32) -> VerticalAnchor,
        ),
        ("above_bottom", VerticalAnchor::AboveBottom),
        ("below_top", VerticalAnchor::BelowTop),
        ("relative_to_sea_level", VerticalAnchor::RelativeToSeaLevel),
    ] {
        if let Some(value) = object.get(name) {
            return Ok(constructor(value_i32(value)?));
        }
    }
    Err(provider_error("unknown vertical anchor"))
}

fn object(value: &Value) -> Result<&Map<String, Value>, ProviderError> {
    value
        .as_object()
        .ok_or_else(|| provider_error("expected predicate object"))
}

fn field<'a>(object: &'a Map<String, Value>, name: &str) -> Result<&'a Value, ProviderError> {
    object
        .get(name)
        .ok_or_else(|| provider_error(format!("missing predicate field '{name}'")))
}

fn string<'a>(object: &'a Map<String, Value>, name: &str) -> Result<&'a str, ProviderError> {
    field(object, name)?
        .as_str()
        .ok_or_else(|| provider_error(format!("predicate field '{name}' must be a string")))
}

fn value_i32(value: &Value) -> Result<i32, ProviderError> {
    value
        .as_i64()
        .and_then(|value| i32::try_from(value).ok())
        .ok_or_else(|| provider_error("expected 32-bit integer"))
}

fn provider_error(message: impl Into<String>) -> ProviderError {
    super::provider::provider_error(message)
}
