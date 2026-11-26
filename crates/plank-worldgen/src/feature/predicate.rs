//! Typed block predicates used by features and placement modifiers.

use serde_json::{Map, Value};

use super::provider::{ProviderError, VerticalAnchor};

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
    MatchingBlockTag { tag: String, offset: Offset },
    /// Block is one of the listed block ids.
    MatchingBlocks { blocks: Vec<String>, offset: Offset },
    /// Fluid is one of the listed fluid ids.
    MatchingFluids { fluids: Vec<String>, offset: Offset },
    /// Block has a sturdy face.
    HasSturdyFace { direction: String, offset: Offset },
    /// Block state is solid.
    Solid(Offset),
    /// State would survive at the position.
    WouldSurvive { state: Value, offset: Offset },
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
    /// Every point in a relative volume must match.
    VolumeMatch {
        min: Offset,
        max: Offset,
        predicate: Box<BlockPredicate>,
    },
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
                tag: string(object, "tag")?.to_owned(),
                offset: offset()?,
            }),
            "minecraft:matching_blocks" => Ok(Self::MatchingBlocks {
                blocks: strings(field(object, "blocks")?)?,
                offset: offset()?,
            }),
            "minecraft:matching_fluids" => Ok(Self::MatchingFluids {
                fluids: strings(field(object, "fluids")?)?,
                offset: offset()?,
            }),
            "minecraft:has_sturdy_face" => Ok(Self::HasSturdyFace {
                direction: string(object, "direction")?.to_owned(),
                offset: offset()?,
            }),
            "minecraft:solid" => Ok(Self::Solid(offset()?)),
            "minecraft:would_survive" => Ok(Self::WouldSurvive {
                state: field(object, "state")?.clone(),
                offset: offset()?,
            }),
            "minecraft:replaceable" => Ok(Self::Replaceable(offset()?)),
            "minecraft:inside_world_bounds" => Ok(Self::InsideWorldBounds(offset()?)),
            "minecraft:height_range" => Ok(Self::HeightRange {
                min: anchor(field(object, "min_inclusive")?)?,
                max: anchor(field(object, "max_inclusive")?)?,
                offset: offset()?,
            }),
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

fn strings(value: &Value) -> Result<Vec<String>, ProviderError> {
    if let Some(value) = value.as_str() {
        return Ok(vec![value.to_owned()]);
    }
    value
        .as_array()
        .ok_or_else(|| provider_error("expected string or string array"))?
        .iter()
        .map(|value| {
            value
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| provider_error("expected string"))
        })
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
