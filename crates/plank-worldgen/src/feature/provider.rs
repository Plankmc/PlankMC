//! Typed value providers used by configured and placed features.

use std::fmt;

use plank_game::loot::random::RandomSource;
use serde_json::{Map, Value};

use super::predicate::BlockPredicate;
use crate::random::Random;

/// A malformed or unsupported feature provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderError(String);

impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ProviderError {}

/// A weighted value.
#[derive(Debug, Clone, PartialEq)]
pub struct Weighted<T> {
    /// The value selected by this entry.
    pub value: T,
    /// Positive selection weight.
    pub weight: i32,
}

/// A rule-based block-state provider entry.
#[derive(Debug, Clone, PartialEq)]
pub struct StateRule {
    /// Predicate tested at the target position.
    pub predicate: BlockPredicate,
    /// Provider used when the predicate passes.
    pub provider: BlockStateProvider,
}

/// The noise of a noise-based state provider: its `NormalNoise` parameters, instantiated with
/// the provider's seed through a world-generation random over the legacy generator.
#[derive(Clone)]
pub struct StateNoise {
    /// `base_octave`.
    pub first_octave: i32,
    /// `base_amplitude`, then the amplitude modifiers.
    pub amplitudes: Vec<f64>,
    noise: std::sync::Arc<crate::noise::NoiseStack>,
}

impl fmt::Debug for StateNoise {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("StateNoise")
            .field("first_octave", &self.first_octave)
            .field("amplitudes", &self.amplitudes)
            .finish_non_exhaustive()
    }
}

impl PartialEq for StateNoise {
    fn eq(&self, other: &Self) -> bool {
        self.first_octave == other.first_octave && self.amplitudes == other.amplitudes
    }
}

impl StateNoise {
    /// `noise.get(x * scale, y * scale, z * scale)` at a block position.
    pub fn at(&self, pos: plank_types::BlockPos, scale: f64) -> f32 {
        use crate::noise::Noise;
        self.noise.get(
            f64::from(pos.x) * scale,
            f64::from(pos.y) * scale,
            f64::from(pos.z) * scale,
        )
    }
}

/// Vanilla block-state providers reachable from built-in 26.3 feature data.
#[derive(Debug, Clone, PartialEq)]
#[allow(missing_docs)]
pub enum BlockStateProvider {
    Simple(u16),
    Weighted(Vec<Weighted<BlockStateProvider>>),
    RandomizedInt {
        source: Box<BlockStateProvider>,
        property: String,
        values: IntProvider,
    },
    RuleBased {
        fallback: Option<Box<BlockStateProvider>>,
        rules: Vec<StateRule>,
    },
    Rotated {
        source: Box<BlockStateProvider>,
        direction: Option<String>,
    },
    RandomBlock(String),
    Noise {
        seed: i64,
        noise: StateNoise,
        scale: f64,
        states: Vec<u16>,
    },
    DualNoise {
        seed: i64,
        noise: StateNoise,
        scale: f64,
        slow_noise: StateNoise,
        slow_scale: f64,
        states: Vec<u16>,
        variety: Vec<i32>,
    },
    NoiseThreshold {
        seed: i64,
        noise: StateNoise,
        scale: f64,
        threshold: f64,
        high_chance: f32,
        default_state: u16,
        low_states: Vec<u16>,
        high_states: Vec<u16>,
    },
}

impl BlockStateProvider {
    /// Decodes a direct provider or a reference in the block-state-provider registry.
    pub fn decode(value: &Value) -> Result<Self, ProviderError> {
        Self::decode_inner(value, &mut Vec::new())
    }

    fn decode_inner(value: &Value, stack: &mut Vec<String>) -> Result<Self, ProviderError> {
        if let Some(id) = value.as_str() {
            // A bare id names an entry of the provider registry (direct states are objects);
            // a plain block id is accepted as a fallback for hand-written configurations.
            let registered =
                plank_data::registry::registry_data("minecraft:worldgen/block_state_provider")
                    .and_then(|entries| entries.iter().find(|(entry, _)| *entry == id))
                    .map(|(_, source)| *source);
            let Some(source) = registered else {
                return block_state(value)
                    .map(Self::Simple)
                    .ok_or_else(|| error(format!("unknown block or block-state provider '{id}'")));
            };
            if stack.iter().any(|entry| entry == id) {
                return Err(error(format!(
                    "block-state-provider cycle: {} -> {id}",
                    stack.join(" -> ")
                )));
            }
            let referenced =
                serde_json::from_str(source).map_err(|cause| error(cause.to_string()))?;
            stack.push(id.to_owned());
            let result = Self::decode_inner(&referenced, stack);
            stack.pop();
            return result;
        }
        let object = object(value)?;
        if object.contains_key("id") {
            return block_state(value)
                .map(Self::Simple)
                .ok_or_else(|| error("invalid block state"));
        }
        match string(object, "type")? {
            "minecraft:weighted" => Ok(Self::Weighted(weighted_with(
                field(object, "entries")?,
                |value| Self::decode_inner(value, stack),
            )?)),
            "minecraft:randomized_int" => Ok(Self::RandomizedInt {
                source: Box::new(Self::decode_inner(field(object, "source")?, stack)?),
                property: string(object, "property")?.to_owned(),
                values: IntProvider::decode(field(object, "values")?)?,
            }),
            "minecraft:rule_based" => rule_based_provider(object, stack),
            "minecraft:rotated" => Ok(Self::Rotated {
                source: Box::new(Self::decode_inner(field(object, "state")?, stack)?),
                direction: object
                    .get("direction")
                    .map(|value| {
                        value
                            .as_str()
                            .map(str::to_owned)
                            .ok_or_else(|| error("rotated direction must be a string"))
                    })
                    .transpose()?,
            }),
            "minecraft:random_block" => Ok(Self::RandomBlock(string(object, "blocks")?.to_owned())),
            "minecraft:noise" => Ok(Self::Noise {
                seed: integer_i64(object, "seed")?,
                noise: state_noise(field(object, "noise")?, integer_i64(object, "seed")?)?,
                scale: java_float(number(object, "scale")?),
                states: states(field(object, "states")?)?,
            }),
            "minecraft:dual_noise" => Ok(Self::DualNoise {
                seed: integer_i64(object, "seed")?,
                noise: state_noise(field(object, "noise")?, integer_i64(object, "seed")?)?,
                scale: java_float(number(object, "scale")?),
                slow_noise: state_noise(
                    field(object, "slow_noise")?,
                    integer_i64(object, "seed")?,
                )?,
                slow_scale: java_float(number(object, "slow_scale")?),
                states: states(field(object, "states")?)?,
                variety: field(object, "variety")?
                    .as_array()
                    .ok_or_else(|| error("variety must be an array"))?
                    .iter()
                    .map(value_i32)
                    .collect::<Result<_, _>>()?,
            }),
            "minecraft:noise_threshold" => Ok(Self::NoiseThreshold {
                seed: integer_i64(object, "seed")?,
                noise: state_noise(field(object, "noise")?, integer_i64(object, "seed")?)?,
                scale: java_float(number(object, "scale")?),
                threshold: java_float(number(object, "threshold")?),
                high_chance: float(object, "high_chance")?,
                default_state: block_state(field(object, "default_state")?)
                    .ok_or_else(|| error("invalid default state"))?,
                low_states: states(field(object, "low_states")?)?,
                high_states: states(field(object, "high_states")?)?,
            }),
            kind => Err(error(format!("unsupported block-state provider '{kind}'"))),
        }
    }

    /// Provider type identifier.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Simple(_) => "minecraft:simple_state_provider",
            Self::Weighted(_) => "minecraft:weighted",
            Self::RandomizedInt { .. } => "minecraft:randomized_int",
            Self::RuleBased { .. } => "minecraft:rule_based",
            Self::Rotated { .. } => "minecraft:rotated",
            Self::RandomBlock(_) => "minecraft:random_block",
            Self::Noise { .. } => "minecraft:noise",
            Self::DualNoise { .. } => "minecraft:dual_noise",
            Self::NoiseThreshold { .. } => "minecraft:noise_threshold",
        }
    }

    /// Samples providers that do not need block or noise context.
    ///
    /// Returns `None` for rule/noise/random-block providers, which need a generation region or
    /// position and are evaluated by the feature runtime.
    pub fn sample_without_world(&self, random: &mut Random) -> Option<u16> {
        match self {
            Self::Simple(state) => Some(*state),
            Self::Weighted(entries) => select(entries, random).sample_without_world(random),
            Self::RandomizedInt {
                source,
                property,
                values,
            } => {
                let state = source.sample_without_world(random)?;
                let block = plank_data::blocks::block_of_state(state)?;
                let sampled = values.sample(random).to_string();
                let properties = block
                    .property_values(state)?
                    .into_iter()
                    .map(|(name, value)| {
                        (
                            name.to_owned(),
                            if name == property {
                                sampled.clone()
                            } else {
                                value.to_owned()
                            },
                        )
                    })
                    .collect::<Vec<_>>();
                let properties = properties
                    .iter()
                    .filter(|(name, _)| {
                        plank_data::blocks::property_in_version(block, name).is_some()
                    })
                    .map(|(name, value)| (name.as_str(), value.as_str()))
                    .collect::<Vec<_>>();
                block.state_with(&properties)
            }
            Self::Rotated { .. }
            | Self::RuleBased { .. }
            | Self::RandomBlock(_)
            | Self::Noise { .. }
            | Self::DualNoise { .. }
            | Self::NoiseThreshold { .. } => None,
        }
    }
}

fn rule_based_provider(
    object: &Map<String, Value>,
    stack: &mut Vec<String>,
) -> Result<BlockStateProvider, ProviderError> {
    let fallback = object
        .get("fallback")
        .map(|value| BlockStateProvider::decode_inner(value, stack).map(Box::new))
        .transpose()?;
    let mut rules = Vec::new();
    for rule in array(object, "rules")? {
        let rule = self::object(rule)?;
        rules.push(StateRule {
            predicate: BlockPredicate::decode(field(rule, "if_true")?)?,
            provider: BlockStateProvider::decode_inner(field(rule, "then")?, stack)?,
        });
    }
    Ok(BlockStateProvider::RuleBased { fallback, rules })
}

/// Vanilla integer providers reachable from 26.3 feature data.
#[derive(Debug, Clone, PartialEq)]
#[allow(missing_docs)]
pub enum IntProvider {
    /// A constant.
    Constant(i32),
    /// Inclusive uniform range.
    Uniform { min: i32, max: i32 },
    /// Two-draw bottom-biased range.
    BiasedToBottom { min: i32, max: i32 },
    /// Three-draw bottom-biased range.
    VeryBiasedToBottom { min: i32, max: i32 },
    /// Trapezoidal distribution.
    Trapezoid { min: i32, max: i32, plateau: i32 },
    /// Weighted nested providers.
    Weighted(Vec<Weighted<IntProvider>>),
    /// A nested provider clamped to an inclusive range.
    Clamped {
        source: Box<IntProvider>,
        min: i32,
        max: i32,
    },
    /// A clamped normal distribution.
    ClampedNormal {
        mean: f32,
        deviation: f32,
        min: i32,
        max: i32,
    },
}

impl IntProvider {
    /// Decodes a provider from its data-pack JSON.
    pub fn decode_json(source: &str) -> Result<Self, ProviderError> {
        let value = serde_json::from_str(source).map_err(|cause| error(cause.to_string()))?;
        Self::decode(&value)
    }

    /// Decodes a provider from a JSON value.
    pub fn decode(value: &Value) -> Result<Self, ProviderError> {
        if let Some(value) = value.as_i64() {
            return Ok(Self::Constant(
                i32::try_from(value).map_err(|_| error("integer overflow"))?,
            ));
        }
        let object = object(value)?;
        match string(object, "type")? {
            "minecraft:constant" => Ok(Self::Constant(integer(object, "value")?)),
            "minecraft:uniform" => {
                let min = integer(object, "min_inclusive")?;
                let max = integer(object, "max_inclusive")?;
                range(min, max)?;
                Ok(Self::Uniform { min, max })
            }
            "minecraft:biased_to_bottom" => {
                let min = integer(object, "min_inclusive")?;
                let max = integer(object, "max_inclusive")?;
                range(min, max)?;
                Ok(Self::BiasedToBottom { min, max })
            }
            "minecraft:very_biased_to_bottom" => {
                let min = integer(object, "min_inclusive")?;
                let max = integer(object, "max_inclusive")?;
                range(min, max)?;
                Ok(Self::VeryBiasedToBottom { min, max })
            }
            "minecraft:trapezoid" => {
                let min = integer(object, "min")?;
                let max = integer(object, "max")?;
                let plateau = integer(object, "plateau")?;
                range(min, max)?;
                if !(0..=max - min).contains(&plateau) {
                    return Err(error("integer trapezoid plateau is outside its range"));
                }
                Ok(Self::Trapezoid { min, max, plateau })
            }
            "minecraft:weighted_list" => Ok(Self::Weighted(weighted(
                field(object, "distribution")?,
                Self::decode,
            )?)),
            "minecraft:clamped" => {
                let min = integer(object, "min_inclusive")?;
                let max = integer(object, "max_inclusive")?;
                range(min, max)?;
                Ok(Self::Clamped {
                    source: Box::new(Self::decode(field(object, "source")?)?),
                    min,
                    max,
                })
            }
            "minecraft:clamped_normal" => {
                let min = integer(object, "min_inclusive")?;
                let max = integer(object, "max_inclusive")?;
                range(min, max)?;
                Ok(Self::ClampedNormal {
                    mean: float(object, "mean")?,
                    deviation: float(object, "deviation")?,
                    min,
                    max,
                })
            }
            kind => Err(error(format!("unsupported integer provider '{kind}'"))),
        }
    }

    /// Samples with vanilla's exact integer draw order.
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    pub fn sample(&self, random: &mut Random) -> i32 {
        match self {
            Self::Constant(value) => *value,
            Self::Uniform { min, max } => random.next_int_between_inclusive(*min, *max),
            Self::BiasedToBottom { min, max } => {
                let upper = random.next_int_bounded(max - min + 1);
                min + random.next_int_bounded(upper + 1)
            }
            Self::VeryBiasedToBottom { min, max } => {
                let upper = random.next_int_bounded(max - min + 1);
                let middle = random.next_int_bounded(upper + 1);
                min + random.next_int_bounded(middle + 1)
            }
            Self::Trapezoid { min, max, plateau } => {
                if *plateau == 0 && *max == -*min {
                    return random.next_int_bounded(max + 1) - random.next_int_bounded(max + 1);
                }
                let span = max - min;
                if *plateau == span {
                    return random.next_int_between_inclusive(*min, *max);
                }
                let lower = (span - plateau) / 2;
                let upper = span - lower;
                min + random.next_int_between_inclusive(0, upper)
                    + random.next_int_between_inclusive(0, lower)
            }
            Self::Weighted(entries) => select(entries, random).sample(random),
            Self::Clamped { source, min, max } => source.sample(random).clamp(*min, *max),
            Self::ClampedNormal {
                mean,
                deviation,
                min,
                max,
            } => {
                // `Mth.normal` in float arithmetic, clamped as a float, then truncated: a
                // double sum can land on the other side of an integer.
                (*mean + random.next_gaussian() as f32 * *deviation).clamp(*min as f32, *max as f32)
                    as i32
            }
        }
    }
}

/// Vanilla float providers reachable from 26.3 feature data.
#[derive(Debug, Clone, PartialEq)]
#[allow(missing_docs)]
pub enum FloatProvider {
    /// A constant.
    Constant(f32),
    /// Half-open uniform range.
    Uniform { min: f32, max: f32 },
    /// Trapezoidal distribution.
    Trapezoid { min: f32, max: f32, plateau: f32 },
    /// A clamped normal distribution.
    ClampedNormal {
        mean: f32,
        deviation: f32,
        min: f32,
        max: f32,
    },
}

impl FloatProvider {
    /// Decodes a provider from data-pack JSON.
    pub fn decode_json(source: &str) -> Result<Self, ProviderError> {
        let value = serde_json::from_str(source).map_err(|cause| error(cause.to_string()))?;
        Self::decode(&value)
    }

    /// Decodes a provider from a JSON value.
    #[allow(clippy::cast_possible_truncation)]
    pub fn decode(value: &Value) -> Result<Self, ProviderError> {
        if let Some(value) = value.as_f64() {
            return Ok(Self::Constant(value as f32));
        }
        let object = object(value)?;
        match string(object, "type")? {
            "minecraft:constant" => Ok(Self::Constant(float(object, "value")?)),
            "minecraft:uniform" => Ok(Self::Uniform {
                min: float(object, "min_inclusive")?,
                max: float(object, "max_exclusive")?,
            }),
            "minecraft:trapezoid" => Ok(Self::Trapezoid {
                min: float(object, "min")?,
                max: float(object, "max")?,
                plateau: float(object, "plateau")?,
            }),
            "minecraft:clamped_normal" => Ok(Self::ClampedNormal {
                mean: float(object, "mean")?,
                deviation: float(object, "deviation")?,
                min: float(object, "min")?,
                max: float(object, "max")?,
            }),
            kind => Err(error(format!("unsupported float provider '{kind}'"))),
        }
    }

    /// Samples with vanilla `float` arithmetic and draw order.
    #[allow(clippy::cast_possible_truncation)]
    pub fn sample(&self, random: &mut Random) -> f32 {
        match *self {
            Self::Constant(value) => value,
            Self::Uniform { min, max } => min + random.next_float() * (max - min),
            Self::Trapezoid { min, max, plateau } => {
                let range = max - min;
                let lower = (range - plateau) / 2.0;
                let upper = range - lower;
                min + random.next_float() * upper + random.next_float() * lower
            }
            Self::ClampedNormal {
                mean,
                deviation,
                min,
                max,
            } => (mean + random.next_gaussian() as f32 * deviation).clamp(min, max),
        }
    }
}

/// Dimension limits used to resolve vertical anchors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeightContext {
    /// Lowest build Y.
    pub min_y: i32,
    /// Build height.
    pub height: i32,
    /// Generator sea level.
    pub sea_level: i32,
}

/// A vertical anchor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerticalAnchor {
    /// Absolute Y.
    Absolute(i32),
    /// Offset above the dimension bottom.
    AboveBottom(i32),
    /// Offset below the dimension top.
    BelowTop(i32),
    /// Offset from sea level.
    RelativeToSeaLevel(i32),
}

impl VerticalAnchor {
    /// Resolves this anchor in `context`.
    pub fn resolve(self, context: HeightContext) -> i32 {
        match self {
            Self::Absolute(value) => value,
            Self::AboveBottom(value) => context.min_y + value,
            Self::BelowTop(value) => context.min_y + context.height - 1 - value,
            Self::RelativeToSeaLevel(value) => context.sea_level + value,
        }
    }
}

/// Vanilla height providers reachable from 26.3 feature data.
#[derive(Debug, Clone, PartialEq)]
#[allow(missing_docs)]
pub enum HeightProvider {
    /// A constant anchor.
    Constant(VerticalAnchor),
    /// Inclusive uniform anchors.
    Uniform {
        min: VerticalAnchor,
        max: VerticalAnchor,
    },
    /// Bottom-biased anchors.
    BiasedToBottom {
        min: VerticalAnchor,
        max: VerticalAnchor,
        inner: i32,
    },
    /// Strongly bottom-biased anchors.
    VeryBiasedToBottom {
        min: VerticalAnchor,
        max: VerticalAnchor,
        inner: i32,
    },
    /// Trapezoidal anchors.
    Trapezoid {
        min: VerticalAnchor,
        max: VerticalAnchor,
        plateau: i32,
    },
    /// Weighted nested providers.
    Weighted(Vec<Weighted<HeightProvider>>),
}

impl HeightProvider {
    /// Decodes a height provider from data-pack JSON.
    pub fn decode_json(source: &str) -> Result<Self, ProviderError> {
        let value = serde_json::from_str(source).map_err(|cause| error(cause.to_string()))?;
        Self::decode(&value)
    }

    /// Decodes a height provider from a JSON value.
    pub fn decode(value: &Value) -> Result<Self, ProviderError> {
        if is_anchor(value) {
            return Ok(Self::Constant(anchor(value)?));
        }
        let object = object(value)?;
        let min = || anchor(field(object, "min_inclusive")?);
        let max = || anchor(field(object, "max_inclusive")?);
        match string(object, "type")? {
            "minecraft:constant" => Ok(Self::Constant(anchor(field(object, "value")?)?)),
            "minecraft:uniform" => Ok(Self::Uniform {
                min: min()?,
                max: max()?,
            }),
            "minecraft:biased_to_bottom" => Ok(Self::BiasedToBottom {
                min: min()?,
                max: max()?,
                inner: optional_integer(object, "inner", 1)?,
            }),
            "minecraft:very_biased_to_bottom" => Ok(Self::VeryBiasedToBottom {
                min: min()?,
                max: max()?,
                inner: optional_integer(object, "inner", 1)?,
            }),
            "minecraft:trapezoid" => Ok(Self::Trapezoid {
                min: min()?,
                max: max()?,
                plateau: optional_integer(object, "plateau", 0)?,
            }),
            "minecraft:weighted_list" => Ok(Self::Weighted(weighted(
                field(object, "distribution")?,
                Self::decode,
            )?)),
            kind => Err(error(format!("unsupported height provider '{kind}'"))),
        }
    }

    /// Samples a Y coordinate.
    pub fn sample(&self, random: &mut Random, context: HeightContext) -> i32 {
        match self {
            Self::Constant(value) => value.resolve(context),
            Self::Uniform { min, max } => {
                random.next_int_between_inclusive(min.resolve(context), max.resolve(context))
            }
            Self::BiasedToBottom { min, max, inner } => {
                let min = min.resolve(context);
                let max = max.resolve(context);
                let span = max - min - inner + 1;
                if span <= 0 {
                    min
                } else {
                    let limit = random.next_int_bounded(span);
                    random.next_int_bounded(limit + inner) + min
                }
            }
            Self::VeryBiasedToBottom { min, max, inner } => {
                let min = min.resolve(context);
                let max = max.resolve(context);
                if max - min - inner < 0 {
                    min
                } else {
                    let upper = random.next_int_in_range(min + inner, max);
                    let biased_upper = random.next_int_in_range(min, upper - 1);
                    random.next_int_in_range(min, biased_upper - 1 + inner)
                }
            }
            Self::Trapezoid { min, max, plateau } => {
                let min = min.resolve(context);
                let max = max.resolve(context);
                if min > max {
                    return min;
                }
                let span = max - min;
                if *plateau >= span {
                    return random.next_int_between_inclusive(min, max);
                }
                let lower = (span - plateau) / 2;
                let upper = span - lower;
                min + random.next_int_between_inclusive(0, upper)
                    + random.next_int_between_inclusive(0, lower)
            }
            Self::Weighted(entries) => select(entries, random).sample(random, context),
        }
    }
}

fn is_anchor(value: &Value) -> bool {
    value.as_object().is_some_and(|object| {
        [
            "absolute",
            "above_bottom",
            "below_top",
            "relative_to_sea_level",
        ]
        .iter()
        .any(|key| object.contains_key(*key))
    })
}

fn anchor(value: &Value) -> Result<VerticalAnchor, ProviderError> {
    let object = object(value)?;
    for (key, constructor) in [
        (
            "absolute",
            VerticalAnchor::Absolute as fn(i32) -> VerticalAnchor,
        ),
        ("above_bottom", VerticalAnchor::AboveBottom),
        ("below_top", VerticalAnchor::BelowTop),
        ("relative_to_sea_level", VerticalAnchor::RelativeToSeaLevel),
    ] {
        if let Some(value) = object.get(key) {
            return Ok(constructor(value_i32(value)?));
        }
    }
    Err(error("unknown vertical anchor"))
}

fn weighted<T>(
    value: &Value,
    decode: impl Fn(&Value) -> Result<T, ProviderError>,
) -> Result<Vec<Weighted<T>>, ProviderError> {
    weighted_with(value, decode)
}

fn weighted_with<T>(
    value: &Value,
    mut decode: impl FnMut(&Value) -> Result<T, ProviderError>,
) -> Result<Vec<Weighted<T>>, ProviderError> {
    let values = value
        .as_array()
        .ok_or_else(|| error("weighted distribution must be an array"))?;
    let mut result = Vec::with_capacity(values.len());
    for value in values {
        let object = object(value)?;
        let weight = integer(object, "weight")?;
        if weight <= 0 {
            return Err(error("weight must be positive"));
        }
        result.push(Weighted {
            value: decode(field(object, "data")?)?,
            weight,
        });
    }
    if result.is_empty() {
        return Err(error("weighted distribution must not be empty"));
    }
    Ok(result)
}

pub(crate) fn block_state(value: &Value) -> Option<u16> {
    let (id, properties) = if let Some(id) = value.as_str() {
        (id, None)
    } else {
        let object = value.as_object()?;
        (
            object.get("id")?.as_str()?,
            object.get("properties").and_then(Value::as_object),
        )
    };
    let block = plank_data::blocks::block_in_version(id)?;
    let properties = properties
        .into_iter()
        .flat_map(|properties| properties.iter())
        .filter(|(name, _)| plank_data::blocks::property_in_version(block, name.as_str()).is_some())
        .map(|(name, value)| Some((name.as_str(), value.as_str()?)))
        .collect::<Option<Vec<_>>>()?;
    block.state_with(&properties)
}

fn states(value: &Value) -> Result<Vec<u16>, ProviderError> {
    value
        .as_array()
        .ok_or_else(|| error("states must be an array"))?
        .iter()
        .map(|value| block_state(value).ok_or_else(|| error("invalid block state")))
        .collect()
}

/// A JSON number read as a Java `float` and widened back, as the codecs store these fields.
#[allow(clippy::cast_possible_truncation)]
fn java_float(value: f64) -> f64 {
    f64::from(value as f32)
}

fn state_noise(value: &Value, seed: i64) -> Result<StateNoise, ProviderError> {
    let object = object(value)?;
    let first_octave = integer(object, "base_octave")?;
    let base_amplitude = object
        .get("base_amplitude")
        .and_then(Value::as_f64)
        .unwrap_or(1.0);
    let octave_count = object
        .get("octave_count")
        .and_then(Value::as_i64)
        .and_then(|count| i32::try_from(count).ok())
        .unwrap_or(1);
    let normalize = object
        .get("normalize")
        .is_none_or(|value| value.as_str() != Some("disabled") && value.as_bool() != Some(false));
    let modifiers: Vec<f64> = object
        .get("amplitude_modifiers")
        .and_then(Value::as_array)
        .map_or_else(Vec::new, |values| {
            values.iter().filter_map(Value::as_f64).collect()
        });
    let parameters = crate::noise::NormalNoise::new(
        base_amplitude,
        first_octave,
        octave_count,
        normalize,
        &modifiers,
    );
    let noise = parameters.create(&mut Random::legacy(seed));
    let mut amplitudes = vec![base_amplitude];
    amplitudes.extend(modifiers);
    Ok(StateNoise {
        first_octave,
        amplitudes,
        noise: std::sync::Arc::new(noise),
    })
}

fn select<'a, T>(entries: &'a [Weighted<T>], random: &mut Random) -> &'a T {
    let total = entries.iter().map(|entry| entry.weight).sum();
    let mut choice = random.next_int_bounded(total);
    for entry in entries {
        choice -= entry.weight;
        if choice < 0 {
            return &entry.value;
        }
    }
    &entries[0].value
}

fn range(min: i32, max: i32) -> Result<(), ProviderError> {
    if min <= max {
        Ok(())
    } else {
        Err(error("provider maximum is below its minimum"))
    }
}

fn object(value: &Value) -> Result<&Map<String, Value>, ProviderError> {
    value.as_object().ok_or_else(|| error("expected object"))
}

fn field<'a>(object: &'a Map<String, Value>, name: &str) -> Result<&'a Value, ProviderError> {
    object
        .get(name)
        .ok_or_else(|| error(format!("missing provider field '{name}'")))
}

fn array<'a>(object: &'a Map<String, Value>, name: &str) -> Result<&'a [Value], ProviderError> {
    field(object, name)?
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| error(format!("provider field '{name}' must be an array")))
}

fn string<'a>(object: &'a Map<String, Value>, name: &str) -> Result<&'a str, ProviderError> {
    field(object, name)?
        .as_str()
        .ok_or_else(|| error(format!("provider field '{name}' must be a string")))
}

fn value_i32(value: &Value) -> Result<i32, ProviderError> {
    value
        .as_i64()
        .and_then(|value| i32::try_from(value).ok())
        .ok_or_else(|| error("expected 32-bit integer"))
}

fn integer(object: &Map<String, Value>, name: &str) -> Result<i32, ProviderError> {
    value_i32(field(object, name)?)
}

fn integer_i64(object: &Map<String, Value>, name: &str) -> Result<i64, ProviderError> {
    field(object, name)?
        .as_i64()
        .ok_or_else(|| error(format!("provider field '{name}' must be an integer")))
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
        .ok_or_else(|| error(format!("provider field '{name}' must be a number")))
}

#[allow(clippy::cast_possible_truncation)]
fn float(object: &Map<String, Value>, name: &str) -> Result<f32, ProviderError> {
    field(object, name)?
        .as_f64()
        .map(|value| value as f32)
        .ok_or_else(|| error(format!("provider field '{name}' must be a number")))
}

fn error(message: impl Into<String>) -> ProviderError {
    provider_error(message)
}

pub(crate) fn provider_error(message: impl Into<String>) -> ProviderError {
    ProviderError(message.into())
}

/// The value of property `name` of `state`, if the block has it.
pub fn property(state: u16, name: &str) -> Option<&'static str> {
    plank_data::blocks::property_of(state, name)
}

/// `trySetValue`: `state` with property `name` set to `value`, or `state` unchanged when the
/// block has no such property (or no such value).
pub fn with_property(state: u16, name: &str, value: &str) -> u16 {
    let Some(block) = plank_data::blocks::block_of_state(state) else {
        return state;
    };
    block.with_property(state, name, value)
}

/// `Util.getRandom(list, random)`.
fn pick(states: &[u16], random: &mut Random) -> u16 {
    let len = i32::try_from(states.len()).unwrap_or(1);
    states[usize::try_from(random.next_int_bounded(len)).unwrap_or(0)]
}

/// `NoiseProvider.getRandomState(states, noiseValue)`.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]
fn noise_pick(states: &[u16], noise: f32) -> u16 {
    // Java float arithmetic, not a widened midpoint.
    #[allow(clippy::manual_midpoint)]
    let placement = ((1.0 + noise) / 2.0).clamp(0.0, 0.9999);
    states[(placement * states.len() as f32) as usize]
}

/// `Direction.getRandom(random)`: one of the six directions in vanilla's order.
fn random_direction(random: &mut Random) -> &'static str {
    const NAMES: [&str; 6] = ["down", "up", "north", "south", "west", "east"];
    NAMES[usize::try_from(random.next_int_bounded(6)).unwrap_or(0)]
}

fn axis_of(direction: &str) -> &'static str {
    match direction {
        "down" | "up" => "y",
        "north" | "south" => "z",
        _ => "x",
    }
}

/// `Mth.clampedMap(value, fromMin, fromMax, toMin, toMax)`.
fn clamped_map(value: f64, from_min: f64, from_max: f64, to_min: f64, to_max: f64) -> f64 {
    let t = ((value - from_min) / (from_max - from_min)).clamp(0.0, 1.0);
    to_min + t * (to_max - to_min)
}

impl BlockStateProvider {
    /// `getState(level, random, pos)`.
    pub fn state(
        &self,
        level: &super::level::FeatureLevel<'_>,
        random: &mut Random,
        pos: plank_types::BlockPos,
    ) -> u16 {
        match self {
            Self::RuleBased { .. } | Self::RandomBlock(_) => self
                .optional_state(level, random, pos)
                .unwrap_or_else(|| level.block(pos)),
            _ => self.optional_state(level, random, pos).unwrap_or(0),
        }
    }

    /// `getOptionalState(level, random, pos)`: `None` where vanilla returns `null` (a rule
    /// set with no matching rule and no fallback, or an empty random-block set).
    #[allow(clippy::too_many_lines)]
    pub fn optional_state(
        &self,
        level: &super::level::FeatureLevel<'_>,
        random: &mut Random,
        pos: plank_types::BlockPos,
    ) -> Option<u16> {
        match self {
            Self::Simple(state) => Some(*state),
            Self::Weighted(entries) => Some(select(entries, random).state(level, random, pos)),
            Self::RandomizedInt {
                source,
                property: name,
                values,
            } => {
                let state = source.state(level, random, pos);
                if property(state, name).is_none() {
                    return Some(state);
                }
                let value = values.sample(random).to_string();
                Some(with_property(state, name, &value))
            }
            Self::RuleBased { fallback, rules } => {
                for rule in rules {
                    if rule.predicate.test(level, pos)
                        && let Some(state) = rule.provider.optional_state(level, random, pos)
                    {
                        return Some(state);
                    }
                }
                fallback
                    .as_ref()
                    .and_then(|fallback| fallback.optional_state(level, random, pos))
            }
            Self::Rotated { source, direction } => {
                let direction = match direction {
                    Some(direction) => direction.as_str(),
                    None => random_direction(random),
                };
                let state = source.state(level, random, pos);
                let state = with_property(state, "axis", axis_of(direction));
                let state = with_property(state, "facing", direction);
                Some(if axis_of(direction) == "y" {
                    state
                } else {
                    with_property(state, "facing", direction)
                })
            }
            Self::RandomBlock(blocks) => {
                let set = super::blockset::BlockSet::decode(&Value::String(blocks.clone())).ok()?;
                let ids = set.ids();
                if ids.is_empty() {
                    return None;
                }
                let len = i32::try_from(ids.len()).unwrap_or(1);
                let block = ids[usize::try_from(random.next_int_bounded(len)).unwrap_or(0)];
                plank_data::blocks::BLOCKS
                    .get(usize::try_from(block).ok()?)
                    .map(|block| block.default_state)
            }
            Self::Noise {
                noise,
                scale,
                states,
                ..
            } => Some(noise_pick(states, noise.at(pos, *scale))),
            Self::DualNoise {
                noise,
                scale,
                slow_noise,
                slow_scale,
                states,
                variety,
                ..
            } => {
                let variety_noise = f64::from(slow_noise.at(pos, *slow_scale));
                #[allow(clippy::cast_possible_truncation)]
                let local_variety = clamped_map(
                    variety_noise,
                    -1.0,
                    1.0,
                    f64::from(variety[0]),
                    f64::from(variety[1] + 1),
                ) as i32;
                let mut possible = Vec::new();
                for i in 0..local_variety {
                    let offset = plank_types::BlockPos::new(
                        pos.x.wrapping_add(i.wrapping_mul(54_545)),
                        pos.y,
                        pos.z.wrapping_add(i.wrapping_mul(34_234)),
                    );
                    possible.push(noise_pick(states, slow_noise.at(offset, *slow_scale)));
                }
                Some(noise_pick(&possible, noise.at(pos, *scale)))
            }
            Self::NoiseThreshold {
                noise,
                scale,
                threshold,
                high_chance,
                default_state,
                low_states,
                high_states,
                ..
            } => {
                let local = f64::from(noise.at(pos, *scale));
                if local < *threshold {
                    Some(pick(low_states, random))
                } else if random.next_float() < *high_chance {
                    Some(pick(high_states, random))
                } else {
                    Some(*default_state)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{BlockStateProvider, HeightContext, HeightProvider, VerticalAnchor, block_state};
    use crate::random::{Random, RandomSource as _};

    /// The very-biased height sample draws its upper bound through the form
    /// that returns the bound without a draw when both ends coincide
    /// (`min + inner == max` here), so the whole sample takes two draws, not
    /// three, and lands where a fresh generator taking those two draws lands.
    #[test]
    fn very_biased_height_skips_the_draw_when_inner_spans_the_range() {
        let provider = HeightProvider::VeryBiasedToBottom {
            min: VerticalAnchor::Absolute(10),
            max: VerticalAnchor::Absolute(12),
            inner: 2,
        };
        let context = HeightContext {
            min_y: 0,
            height: 64,
            sea_level: 32,
        };
        let mut reference = Random::legacy(0);
        let biased_upper = 10 + reference.next_int_bounded(2);
        let expected = 10 + reference.next_int_bounded(biased_upper - 10 + 2);
        let mut random = Random::legacy(0);
        assert_eq!(provider.sample(&mut random, context), expected);
        assert_eq!(random, reference);
    }

    #[test]
    fn named_block_state_providers_follow_both_version_data_sets() {
        use plank_data::{GameVersion, game_data};
        plank_mojang::testing::install_templates().expect("official server jar");

        let decoded = [GameVersion::V26_3, GameVersion::V26_4].map(|version| {
            game_data::with_version(version, || {
                plank_data::registry::registry_data("minecraft:worldgen/block_state_provider")
                    .unwrap()
                    .iter()
                    .map(|(id, _)| {
                        BlockStateProvider::decode(&serde_json::Value::String((*id).to_owned()))
                            .is_ok()
                    })
                    .collect::<Vec<_>>()
            })
        });
        assert_eq!(decoded[0], decoded[1]);
        assert!(decoded[0].iter().any(|&ok| ok));
    }

    /// A property 26.4 added is applied in 26.4 and ignored by a 26.3 session.
    #[test]
    fn block_state_properties_follow_the_running_version() {
        let value = json!({
            "id": "minecraft:jukebox",
            "properties": {"has_record": "true", "playlist_mode": "true"},
        });
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            let state = block_state(&value).unwrap();
            assert_eq!(
                plank_data::blocks::property_of(state, "playlist_mode"),
                Some("true")
            );
        });
        plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || {
            let state = block_state(&value).unwrap();
            assert_eq!(
                plank_data::blocks::property_of(state, "playlist_mode"),
                Some("false")
            );
            // A block 26.4 added is unknown to a 26.3 session (structure palettes read
            // through here too).
            assert_eq!(block_state(&json!({"id": "minecraft:brittle_ice"})), None);
        });
    }
}
