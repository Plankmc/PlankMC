//! Context number providers, the subset the trade data uses (`ContextIntProviders`).
//!
//! A trade's `count`, `amount`, `max_uses`, `xp` and `duration` are `ContextIntProvider`s and
//! its `reputation_discount` a `ContextFloatProvider`. The shipped 26.3 data only writes plain
//! integers, but the codecs allow the arithmetic forms, so the inline types that do not need a
//! world are modelled here: `constant`, `uniform`, `binomial` and `add`.
//!
//! Evaluation draws exactly like vanilla: `uniform` is `Mth.nextInt` (the minimum when the
//! bounds cross), `binomial` draws one `nextFloat` per trial, and `add` sums in order.

use crate::loot::random::RandomSource;

/// A `ContextIntProvider`: an int from the loot context (here only the random).
#[derive(Debug, Clone, PartialEq)]
pub enum ContextIntProvider {
    /// A literal number or `minecraft:constant`.
    Constant(i32),
    /// `minecraft:uniform`: an inclusive range.
    Uniform(Box<Self>, Box<Self>),
    /// `minecraft:binomial`: `n` trials with success chance `p`.
    Binomial(Box<Self>, ContextFloatProvider),
    /// `minecraft:add`: the sum of the inputs, clamped to the int range.
    Add(Vec<Self>),
}

impl ContextIntProvider {
    /// `exactly(value)` (`ContextIntProviders.exactly`).
    pub const fn exactly(value: i32) -> Self {
        Self::Constant(value)
    }

    /// Decodes one JSON value; unknown types are an error naming the type.
    pub fn decode(value: &serde_json::Value) -> Result<Self, String> {
        if let Some(number) = value.as_i64() {
            return i32::try_from(number)
                .map(Self::Constant)
                .map_err(|_| format!("int provider out of range: {number}"));
        }
        let object = value
            .as_object()
            .ok_or_else(|| format!("expected an int provider, got {value}"))?;
        let kind = object
            .get("type")
            .and_then(serde_json::Value::as_str)
            .ok_or("int provider without a type")?;
        let field = |key: &str| {
            object
                .get(key)
                .ok_or_else(|| format!("{kind} without {key}"))
        };
        let provider = match kind {
            "minecraft:constant" => {
                check_keys(object, &["type", "value"])?;
                Self::decode(field("value")?)?
            }
            "minecraft:uniform" => {
                check_keys(object, &["type", "min", "max"])?;
                Self::Uniform(
                    Box::new(Self::decode(field("min")?)?),
                    Box::new(Self::decode(field("max")?)?),
                )
            }
            "minecraft:binomial" => {
                check_keys(object, &["type", "n", "p"])?;
                Self::Binomial(
                    Box::new(Self::decode(field("n")?)?),
                    ContextFloatProvider::decode(field("p")?)?,
                )
            }
            "minecraft:add" => {
                check_keys(object, &["type", "inputs"])?;
                let inputs = field("inputs")?
                    .as_array()
                    .ok_or("add: inputs is not a list")?
                    .iter()
                    .map(Self::decode)
                    .collect::<Result<_, _>>()?;
                Self::Add(inputs)
            }
            other => return Err(format!("unsupported int provider {other}")),
        };
        Ok(provider)
    }

    /// `getInt`: the value for this draw, with vanilla's guards.
    pub fn get(&self, random: &mut dyn RandomSource) -> i32 {
        match self {
            Self::Constant(value) => *value,
            Self::Uniform(min, max) => {
                let min = min.get(random);
                let max = max.get(random);
                if min >= max {
                    min
                } else {
                    // `Mth.nextInt`: `random.nextInt(max - min + 1) + min`, wrapping like ints.
                    random
                        .next_int_bounded(max.wrapping_sub(min).wrapping_add(1))
                        .wrapping_add(min)
                }
            }
            Self::Binomial(n, p) => {
                let n = n.get(random);
                let p = p.get(random);
                let mut successes = 0;
                for _ in 0..n {
                    if random.next_float() < p {
                        successes += 1;
                    }
                }
                successes
            }
            Self::Add(inputs) => {
                let sum: i64 = inputs
                    .iter()
                    .map(|input| i64::from(input.get(random)))
                    .sum();
                i32::try_from(sum).unwrap_or(if sum < 0 { i32::MIN } else { i32::MAX })
            }
        }
    }
}

/// A `ContextFloatProvider`: a float from the loot context (here only the random).
#[derive(Debug, Clone, PartialEq)]
pub enum ContextFloatProvider {
    /// A literal number or `minecraft:constant`.
    Constant(f32),
    /// `minecraft:uniform`: an inclusive range.
    Uniform(Box<Self>, Box<Self>),
}

impl ContextFloatProvider {
    /// Decodes one JSON value.
    pub fn decode(value: &serde_json::Value) -> Result<Self, String> {
        if let Some(number) = value.as_f64() {
            #[allow(
                clippy::cast_possible_truncation,
                reason = "Java reads the literal as a float"
            )]
            return Ok(Self::Constant(number as f32));
        }
        let object = value
            .as_object()
            .ok_or_else(|| format!("expected a float provider, got {value}"))?;
        let kind = object
            .get("type")
            .and_then(serde_json::Value::as_str)
            .ok_or("float provider without a type")?;
        let provider = match kind {
            "minecraft:constant" => {
                check_keys(object, &["type", "value"])?;
                Self::decode(object.get("value").ok_or("constant without value")?)?
            }
            "minecraft:uniform" => {
                check_keys(object, &["type", "min", "max"])?;
                Self::Uniform(
                    Box::new(Self::decode(
                        object.get("min").ok_or("uniform without min")?,
                    )?),
                    Box::new(Self::decode(
                        object.get("max").ok_or("uniform without max")?,
                    )?),
                )
            }
            other => return Err(format!("unsupported float provider {other}")),
        };
        Ok(provider)
    }

    /// `getFloat`: the value for this draw.
    pub fn get(&self, random: &mut dyn RandomSource) -> f32 {
        match self {
            Self::Constant(value) => *value,
            Self::Uniform(min, max) => {
                let min = min.get(random);
                let max = max.get(random);
                if min >= max {
                    min
                } else {
                    // `Mth.nextFloat`.
                    random.next_float() * (max - min) + min
                }
            }
        }
    }
}

/// Rejects a key the decoder does not read.
pub(super) fn check_keys(
    object: &serde_json::Map<String, serde_json::Value>,
    allowed: &[&str],
) -> Result<(), String> {
    match object.keys().find(|key| !allowed.contains(&key.as_str())) {
        Some(key) => Err(format!("unsupported field {key}")),
        None => Ok(()),
    }
}
