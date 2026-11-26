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

/// Compact octave-noise parameters embedded by feature state providers.
#[derive(Debug, Clone, PartialEq)]
pub struct StateNoise {
    /// First octave.
    pub first_octave: i32,
    /// Amplitudes, in octave order.
    pub amplitudes: Vec<f64>,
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
            if let Some(state) = block_state(value) {
                return Ok(Self::Simple(state));
            }
            if stack.iter().any(|entry| entry == id) {
                return Err(error(format!(
                    "block-state-provider cycle: {} -> {id}",
                    stack.join(" -> ")
                )));
            }
            let source =
                plank_data::registry::registry_data("minecraft:worldgen/block_state_provider")
                    .and_then(|entries| entries.iter().find(|(entry, _)| *entry == id))
                    .map(|(_, source)| *source)
                    .ok_or_else(|| {
                        error(format!("unknown block or block-state provider '{id}'"))
                    })?;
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
                noise: state_noise(field(object, "noise")?)?,
                scale: number(object, "scale")?,
                states: states(field(object, "states")?)?,
            }),
            "minecraft:dual_noise" => Ok(Self::DualNoise {
                seed: integer_i64(object, "seed")?,
                noise: state_noise(field(object, "noise")?)?,
                scale: number(object, "scale")?,
                slow_noise: state_noise(field(object, "slow_noise")?)?,
                slow_scale: number(object, "slow_scale")?,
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
                noise: state_noise(field(object, "noise")?)?,
                scale: number(object, "scale")?,
                threshold: number(object, "threshold")?,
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
    #[allow(clippy::cast_possible_truncation)]
    pub fn sample(&self, random: &mut Random) -> i32 {
        match self {
            Self::Constant(value) => *value,
            Self::Uniform { min, max } => between(random, *min, *max),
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
                    return between(random, *min, *max);
                }
                let lower = (span - plateau) / 2;
                let upper = span - lower;
                min + between(random, 0, upper) + between(random, 0, lower)
            }
            Self::Weighted(entries) => select(entries, random).sample(random),
            Self::Clamped { source, min, max } => source.sample(random).clamp(*min, *max),
            Self::ClampedNormal {
                mean,
                deviation,
                min,
                max,
            } => {
                let gaussian = random.next_gaussian();
                ((f64::from(*mean) + gaussian * f64::from(*deviation)) as i32).clamp(*min, *max)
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
                between(random, min.resolve(context), max.resolve(context))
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
                    let upper = between(random, min + inner, max);
                    let biased_upper = between(random, min, upper - 1);
                    between(random, min, biased_upper - 1 + inner)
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
                    return between(random, min, max);
                }
                let lower = (span - plateau) / 2;
                let upper = span - lower;
                min + between(random, 0, upper) + between(random, 0, lower)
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
    let block = plank_data::blocks::block(id)?;
    let properties = properties
        .into_iter()
        .flat_map(|properties| properties.iter())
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

fn state_noise(value: &Value) -> Result<StateNoise, ProviderError> {
    let object = object(value)?;
    let first_octave = integer(object, "base_octave")?;
    let amplitudes = if let Some(amplitudes) = object.get("amplitudes") {
        amplitudes
            .as_array()
            .ok_or_else(|| error("noise amplitudes must be an array"))?
            .iter()
            .map(|value| {
                value
                    .as_f64()
                    .ok_or_else(|| error("noise amplitude must be a number"))
            })
            .collect::<Result<_, _>>()?
    } else {
        vec![number(object, "base_amplitude")?]
    };
    Ok(StateNoise {
        first_octave,
        amplitudes,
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

fn between(random: &mut Random, min: i32, max: i32) -> i32 {
    min + random.next_int_bounded(max - min + 1)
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
