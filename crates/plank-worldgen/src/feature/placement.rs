//! Typed placed-feature modifiers.

use serde_json::{Map, Value};

use super::predicate::BlockPredicate;
use super::provider::{HeightProvider, IntProvider, ProviderError, provider_error};

/// A fixed block position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Position {
    /// X coordinate.
    pub x: i32,
    /// Y coordinate.
    pub y: i32,
    /// Z coordinate.
    pub z: i32,
}

/// A compiled placement modifier.
#[derive(Debug, Clone, PartialEq)]
#[allow(missing_docs)]
pub enum PlacementModifier {
    /// Keep only origins whose biome registered the placed feature.
    Biome,
    /// Repeat by a sampled count.
    Count(IntProvider),
    /// Repeat on each matching surface layer.
    CountOnEveryLayer(i32),
    /// Randomize X/Z within a chunk.
    InSquare,
    /// Move to a heightmap.
    Heightmap(String),
    /// Sample a height provider.
    HeightRange(HeightProvider),
    /// Offset each coordinate by an integer provider.
    Offset {
        x: IntProvider,
        y: IntProvider,
        z: IntProvider,
    },
    /// Keep one in `chance` candidates.
    RarityFilter(i32),
    /// Keep a floating-point random chance.
    RandomChance(f32),
    /// Filter with a block predicate.
    BlockPredicateFilter(BlockPredicate),
    /// Scan in one direction until a target predicate matches.
    EnvironmentScan {
        direction: String,
        max_steps: i32,
        allowed: BlockPredicate,
        target: BlockPredicate,
    },
    /// Fixed absolute positions.
    FixedPlacement(Vec<Position>),
    /// Noise-selected count.
    NoiseBasedCount {
        ratio: i32,
        factor: f64,
        offset: f64,
    },
    /// Threshold-selected count.
    NoiseThresholdCount { level: f64, below: i32, above: i32 },
    /// Compare origin Y with a surface heightmap.
    SurfaceRelativeThreshold {
        heightmap: String,
        min: i32,
        max: i32,
    },
    /// Reject columns whose surface water depth exceeds this value.
    SurfaceWaterDepth(i32),
    /// Inline cuboid spread used by composite features.
    Cuboid {
        xz_size: IntProvider,
        y_size: IntProvider,
        include_edges: bool,
        include_interior: bool,
    },
    /// Inline uniform choice between placement branches.
    RandomlySelected(Vec<PlacementModifier>),
}

impl PlacementModifier {
    /// Decodes one placement modifier.
    pub fn decode(value: &Value) -> Result<Self, ProviderError> {
        let object = object(value)?;
        match string(object, "type")? {
            "minecraft:biome" => Ok(Self::Biome),
            "minecraft:count" => Ok(Self::Count(IntProvider::decode(field(object, "count")?)?)),
            "minecraft:count_on_every_layer" => {
                Ok(Self::CountOnEveryLayer(integer(object, "count")?))
            }
            "minecraft:in_square" => Ok(Self::InSquare),
            "minecraft:heightmap" => Ok(Self::Heightmap(string(object, "heightmap")?.to_owned())),
            "minecraft:height_range" => Ok(Self::HeightRange(HeightProvider::decode(field(
                object, "height",
            )?)?)),
            "minecraft:offset" => Ok(Self::Offset {
                x: IntProvider::decode(field(object, "x")?)?,
                y: IntProvider::decode(field(object, "y")?)?,
                z: IntProvider::decode(field(object, "z")?)?,
            }),
            "minecraft:rarity_filter" => Ok(Self::RarityFilter(integer(object, "chance")?)),
            "minecraft:random_chance" => Ok(Self::RandomChance(float(object, "chance")?)),
            "minecraft:block_predicate_filter" => Ok(Self::BlockPredicateFilter(
                BlockPredicate::decode(field(object, "predicate")?)?,
            )),
            "minecraft:environment_scan" => Ok(Self::EnvironmentScan {
                direction: string(object, "direction_of_search")?.to_owned(),
                max_steps: integer(object, "max_steps")?,
                allowed: object
                    .get("allowed_search_condition")
                    .map_or(Ok(BlockPredicate::True), BlockPredicate::decode)?,
                target: BlockPredicate::decode(field(object, "target_condition")?)?,
            }),
            "minecraft:fixed_placement" => Ok(Self::FixedPlacement(
                array(object, "positions")?
                    .iter()
                    .map(position)
                    .collect::<Result<_, _>>()?,
            )),
            "minecraft:noise_based_count" => Ok(Self::NoiseBasedCount {
                ratio: integer(object, "noise_to_count_ratio")?,
                factor: number(object, "noise_factor")?,
                offset: optional_number(object, "noise_offset", 0.0)?,
            }),
            "minecraft:noise_threshold_count" => Ok(Self::NoiseThresholdCount {
                level: number(object, "noise_level")?,
                below: integer(object, "below_noise")?,
                above: integer(object, "above_noise")?,
            }),
            "minecraft:surface_relative_threshold_filter" => Ok(Self::SurfaceRelativeThreshold {
                heightmap: string(object, "heightmap")?.to_owned(),
                min: optional_integer(object, "min_inclusive", i32::MIN)?,
                max: optional_integer(object, "max_inclusive", i32::MAX)?,
            }),
            "minecraft:surface_water_depth_filter" => {
                Ok(Self::SurfaceWaterDepth(integer(object, "max_water_depth")?))
            }
            "minecraft:cuboid" => Ok(Self::Cuboid {
                xz_size: IntProvider::decode(field(object, "xz_size")?)?,
                y_size: IntProvider::decode(field(object, "y_size")?)?,
                include_edges: boolean(object, "include_edges")?,
                include_interior: boolean(object, "include_interior")?,
            }),
            "minecraft:randomly_selected" => Ok(Self::RandomlySelected(
                array(object, "placements")?
                    .iter()
                    .map(Self::decode)
                    .collect::<Result<_, _>>()?,
            )),
            kind => Err(provider_error(format!(
                "unsupported placement modifier '{kind}'"
            ))),
        }
    }

    /// Registry identifier of this modifier.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Biome => "minecraft:biome",
            Self::Count(_) => "minecraft:count",
            Self::CountOnEveryLayer(_) => "minecraft:count_on_every_layer",
            Self::InSquare => "minecraft:in_square",
            Self::Heightmap(_) => "minecraft:heightmap",
            Self::HeightRange(_) => "minecraft:height_range",
            Self::Offset { .. } => "minecraft:offset",
            Self::RarityFilter(_) => "minecraft:rarity_filter",
            Self::RandomChance(_) => "minecraft:random_chance",
            Self::BlockPredicateFilter(_) => "minecraft:block_predicate_filter",
            Self::EnvironmentScan { .. } => "minecraft:environment_scan",
            Self::FixedPlacement(_) => "minecraft:fixed_placement",
            Self::NoiseBasedCount { .. } => "minecraft:noise_based_count",
            Self::NoiseThresholdCount { .. } => "minecraft:noise_threshold_count",
            Self::SurfaceRelativeThreshold { .. } => "minecraft:surface_relative_threshold_filter",
            Self::SurfaceWaterDepth(_) => "minecraft:surface_water_depth_filter",
            Self::Cuboid { .. } => "minecraft:cuboid",
            Self::RandomlySelected(_) => "minecraft:randomly_selected",
        }
    }
}

fn position(value: &Value) -> Result<Position, ProviderError> {
    let values = value
        .as_array()
        .filter(|values| values.len() == 3)
        .ok_or_else(|| provider_error("fixed position must be a coordinate triple"))?;
    Ok(Position {
        x: value_i32(&values[0])?,
        y: value_i32(&values[1])?,
        z: value_i32(&values[2])?,
    })
}

fn object(value: &Value) -> Result<&Map<String, Value>, ProviderError> {
    value
        .as_object()
        .ok_or_else(|| provider_error("expected placement object"))
}

fn field<'a>(object: &'a Map<String, Value>, name: &str) -> Result<&'a Value, ProviderError> {
    object
        .get(name)
        .ok_or_else(|| provider_error(format!("missing placement field '{name}'")))
}

fn array<'a>(object: &'a Map<String, Value>, name: &str) -> Result<&'a [Value], ProviderError> {
    field(object, name)?
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| provider_error(format!("placement field '{name}' must be an array")))
}

fn string<'a>(object: &'a Map<String, Value>, name: &str) -> Result<&'a str, ProviderError> {
    field(object, name)?
        .as_str()
        .ok_or_else(|| provider_error(format!("placement field '{name}' must be a string")))
}

fn value_i32(value: &Value) -> Result<i32, ProviderError> {
    value
        .as_i64()
        .and_then(|value| i32::try_from(value).ok())
        .ok_or_else(|| provider_error("expected 32-bit integer"))
}

fn integer(object: &Map<String, Value>, name: &str) -> Result<i32, ProviderError> {
    value_i32(field(object, name)?)
}

fn optional_integer(
    object: &Map<String, Value>,
    name: &str,
    default: i32,
) -> Result<i32, ProviderError> {
    object.get(name).map_or(Ok(default), value_i32)
}

fn number(object: &Map<String, Value>, name: &str) -> Result<f64, ProviderError> {
    field(object, name)?
        .as_f64()
        .ok_or_else(|| provider_error(format!("placement field '{name}' must be a number")))
}

fn optional_number(
    object: &Map<String, Value>,
    name: &str,
    default: f64,
) -> Result<f64, ProviderError> {
    object.get(name).map_or(Ok(default), |value| {
        value
            .as_f64()
            .ok_or_else(|| provider_error(format!("placement field '{name}' must be a number")))
    })
}

fn boolean(object: &Map<String, Value>, name: &str) -> Result<bool, ProviderError> {
    field(object, name)?
        .as_bool()
        .ok_or_else(|| provider_error(format!("placement field '{name}' must be a boolean")))
}

#[allow(clippy::cast_possible_truncation)]
fn float(object: &Map<String, Value>, name: &str) -> Result<f32, ProviderError> {
    number(object, name).map(|value| value as f32)
}
