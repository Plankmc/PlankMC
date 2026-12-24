//! Value effects and level-based values (M10 design D34): `add`, `multiply`, `set`,
//! `remove_binomial`, `exponential` and `all_of` over `linear`, `fraction`, `lookup`,
//! `clamped`, `levels_squared`, `exponent` and constants, with their JSON decoders.
//!
//! Every draw goes through [`EffectRandom`], implemented by the entity random
//! ([`JavaRandom`]) and, through [`SourceRandom`], by any loot [`RandomSource`] (the level
//! random Unbreaking draws from).

use std::cell::RefCell;

use serde_json::{Map, Value};

use crate::loot::random::{LegacyRandom, RandomSource};
use crate::util::java_random::JavaRandom;

/// A decoding failure, with the path of the offending element.
pub type DecodeError = String;

/// The draws the evaluator makes (`RandomSource.nextFloat`, `nextDouble`, `nextGaussian`).
pub trait EffectRandom {
    /// `nextFloat`: uniform in `[0, 1)`.
    fn next_float(&mut self) -> f32;
    /// `nextDouble`: uniform in `[0, 1)`.
    fn next_double(&mut self) -> f64;
    /// `nextInt(bound)`: uniform in `[0, bound)`.
    fn next_int_bounded(&mut self, bound: i32) -> i32;

    /// `nextGaussian` by Marsaglia's polar method over `nextDouble`, as vanilla's random
    /// sources draw it. The second value of each pair, which vanilla caches for the next call,
    /// is dropped (only `remove_binomial` on more than 128 points draws a gaussian).
    fn next_gaussian(&mut self) -> f64 {
        loop {
            let v1 = 2.0 * self.next_double() - 1.0;
            let v2 = 2.0 * self.next_double() - 1.0;
            let s = v1 * v1 + v2 * v2;
            if s < 1.0 && s != 0.0 {
                return v1 * (-2.0 * s.ln() / s).sqrt();
            }
        }
    }
}

impl EffectRandom for JavaRandom {
    fn next_float(&mut self) -> f32 {
        JavaRandom::next_float(self)
    }

    fn next_double(&mut self) -> f64 {
        JavaRandom::next_double(self)
    }

    fn next_int_bounded(&mut self, bound: i32) -> i32 {
        JavaRandom::next_int(self, bound)
    }
}

/// A loot [`RandomSource`] seen as an [`EffectRandom`].
pub struct SourceRandom<'a>(pub &'a mut dyn RandomSource);

impl EffectRandom for SourceRandom<'_> {
    fn next_float(&mut self) -> f32 {
        self.0.next_float()
    }

    fn next_double(&mut self) -> f64 {
        self.0.next_double()
    }

    fn next_int_bounded(&mut self, bound: i32) -> i32 {
        self.0.next_int_bounded(bound)
    }
}

/// The level random of an enchantment run whose effects draw from it too (Unbreaking on the
/// wear of a Thorns piece): the requirements draw through this, and each effect is applied
/// with the stream moved to its user and back.
pub struct SharedRandom<'a>(pub &'a RefCell<LegacyRandom>);

impl EffectRandom for SharedRandom<'_> {
    fn next_float(&mut self) -> f32 {
        self.0.borrow_mut().next_float()
    }

    fn next_double(&mut self) -> f64 {
        self.0.borrow_mut().next_double()
    }

    fn next_int_bounded(&mut self, bound: i32) -> i32 {
        self.0.borrow_mut().next_int_bounded(bound)
    }
}

/// `LevelBasedValue`.
#[derive(Debug, Clone, PartialEq)]
pub enum LevelBasedValue {
    /// A constant.
    Constant(f32),
    /// `linear`: base + per level above the first.
    Linear {
        /// At level 1.
        base: f32,
        /// Per level above 1.
        per_level_above_first: f32,
    },
    /// `levels_squared`.
    LevelsSquared {
        /// Added to the square.
        added: f32,
    },
    /// `clamped`.
    Clamped {
        /// The value.
        value: Box<LevelBasedValue>,
        /// Minimum.
        min: f32,
        /// Maximum.
        max: f32,
    },
    /// `fraction`.
    Fraction {
        /// Numerator.
        numerator: Box<LevelBasedValue>,
        /// Denominator.
        denominator: Box<LevelBasedValue>,
    },
    /// `lookup`.
    Lookup {
        /// Values by level.
        values: Vec<f32>,
        /// Beyond the list.
        fallback: Box<LevelBasedValue>,
    },
    /// `exponent`: `base ^ power`, computed in doubles.
    Exponent {
        /// The base.
        base: Box<LevelBasedValue>,
        /// The power.
        power: Box<LevelBasedValue>,
    },
}

impl LevelBasedValue {
    /// The value at `level`.
    pub fn calculate(&self, level: i32) -> f32 {
        match self {
            Self::Constant(value) => *value,
            Self::Linear {
                base,
                per_level_above_first,
            } => base + per_level_above_first * int_to_float(level - 1),
            Self::LevelsSquared { added } => {
                let level = int_to_float(level);
                level * level + added
            }
            Self::Clamped { value, min, max } => value.calculate(level).clamp(*min, *max),
            Self::Fraction {
                numerator,
                denominator,
            } => {
                let denominator = denominator.calculate(level);
                if denominator == 0.0 {
                    0.0
                } else {
                    numerator.calculate(level) / denominator
                }
            }
            Self::Lookup { values, fallback } => usize::try_from(level - 1)
                .ok()
                .and_then(|index| values.get(index))
                .copied()
                .unwrap_or_else(|| fallback.calculate(level)),
            Self::Exponent { base, power } => double_to_float(
                f64::from(base.calculate(level)).powf(f64::from(power.calculate(level))),
            ),
        }
    }

    /// Decodes a level-based value: a bare number or a typed object.
    pub fn decode(value: &Value) -> Result<Self, DecodeError> {
        if let Some(number) = value.as_f64() {
            return Ok(Self::Constant(double_to_float(number)));
        }
        let object = value.as_object().ok_or_else(|| {
            format!("level-based value: expected a number or an object, got {value}")
        })?;
        let boxed = |key: &str| -> Result<Box<Self>, DecodeError> {
            object
                .get(key)
                .ok_or_else(|| format!("level-based value without {key}"))
                .and_then(Self::decode)
                .map(Box::new)
        };
        Ok(match type_of(object)? {
            "minecraft:constant" => Self::Constant(float(object, "value")?),
            "minecraft:linear" => Self::Linear {
                base: float(object, "base")?,
                per_level_above_first: float(object, "per_level_above_first")?,
            },
            "minecraft:levels_squared" => Self::LevelsSquared {
                added: float(object, "added")?,
            },
            "minecraft:clamped" => Self::Clamped {
                value: boxed("value")?,
                min: float(object, "min")?,
                max: float(object, "max")?,
            },
            "minecraft:fraction" => Self::Fraction {
                numerator: boxed("numerator")?,
                denominator: boxed("denominator")?,
            },
            "minecraft:lookup" => Self::Lookup {
                values: object
                    .get("values")
                    .and_then(Value::as_array)
                    .ok_or("lookup without values")?
                    .iter()
                    .map(|v| {
                        v.as_f64()
                            .map(double_to_float)
                            .ok_or_else(|| format!("lookup value {v}"))
                    })
                    .collect::<Result<_, _>>()?,
                fallback: boxed("fallback")?,
            },
            "minecraft:exponent" => Self::Exponent {
                base: boxed("base")?,
                power: boxed("power")?,
            },
            other => return Err(format!("unsupported level-based value {other}")),
        })
    }
}

/// `EnchantmentValueEffect`.
#[derive(Debug, Clone, PartialEq)]
pub enum ValueEffect {
    /// `add`.
    Add(LevelBasedValue),
    /// `multiply`.
    Multiply(LevelBasedValue),
    /// `set`.
    Set(LevelBasedValue),
    /// `remove_binomial` (Unbreaking).
    RemoveBinomial(LevelBasedValue),
    /// `exponential`: `value × base ^ exponent`.
    Exponential {
        /// The base.
        base: LevelBasedValue,
        /// The exponent.
        exponent: LevelBasedValue,
    },
    /// `all_of`.
    AllOf(Vec<ValueEffect>),
}

impl ValueEffect {
    /// `process(level, random, value)`.
    pub fn process(&self, level: i32, random: &mut dyn EffectRandom, value: f32) -> f32 {
        match self {
            Self::Add(amount) => value + amount.calculate(level),
            Self::Multiply(factor) => value * factor.calculate(level),
            Self::Set(amount) => amount.calculate(level),
            Self::RemoveBinomial(chance) => remove_binomial(chance.calculate(level), random, value),
            Self::Exponential { base, exponent } => double_to_float(
                f64::from(value)
                    * f64::from(base.calculate(level)).powf(f64::from(exponent.calculate(level))),
            ),
            Self::AllOf(effects) => effects
                .iter()
                .fold(value, |value, effect| effect.process(level, random, value)),
        }
    }

    /// Decodes a value effect.
    pub fn decode(value: &Value) -> Result<Self, DecodeError> {
        let object = value
            .as_object()
            .ok_or_else(|| format!("value effect: expected an object, got {value}"))?;
        let lbv = |key: &str| -> Result<LevelBasedValue, DecodeError> {
            object
                .get(key)
                .ok_or_else(|| format!("value effect without {key}"))
                .and_then(LevelBasedValue::decode)
        };
        Ok(match type_of(object)? {
            "minecraft:add" => Self::Add(lbv("value")?),
            "minecraft:multiply" => Self::Multiply(lbv("factor")?),
            "minecraft:set" => Self::Set(lbv("value")?),
            "minecraft:remove_binomial" => Self::RemoveBinomial(lbv("chance")?),
            "minecraft:exponential" => Self::Exponential {
                base: lbv("base")?,
                exponent: lbv("exponent")?,
            },
            "minecraft:all_of" => Self::AllOf(
                object
                    .get("effects")
                    .and_then(Value::as_array)
                    .ok_or("all_of without effects")?
                    .iter()
                    .map(Self::decode)
                    .collect::<Result<_, _>>()?,
            ),
            other => return Err(format!("unsupported value effect {other}")),
        })
    }
}

/// The point count above which the normal approximation may replace per-point trials.
const APPROXIMATION_FROM_POINTS: f32 = 128.0;
/// The smaller expected tail (removed or kept) the approximation needs on both sides.
const APPROXIMATION_MIN_EXPECTED_TAIL: f32 = 20.0;

/// `RemoveBinomial.process`: each point is removed independently with the given chance.
/// Small counts draw one float per point; large counts with both expected tails large enough
/// draw a single gaussian instead and round/clamp its estimate. The kept count is points
/// minus removed, with the subtraction in single precision.
fn remove_binomial(removal_chance: f32, draws: &mut dyn EffectRandom, point_count: f32) -> f32 {
    // Both products stay single-precision: the tail checks, the floored centre and the spread
    // all narrow through f32 first, exactly as the count arithmetic elsewhere.
    let expected_removed = point_count * removal_chance;
    let expected_kept = point_count * (1.0 - removal_chance);
    if point_count > APPROXIMATION_FROM_POINTS
        && expected_removed >= APPROXIMATION_MIN_EXPECTED_TAIL
        && expected_kept >= APPROXIMATION_MIN_EXPECTED_TAIL
    {
        // Draw order matters: this path draws one gaussian and no per-point floats. The
        // spread and centre are both pure arithmetic on the expected tails, settled before
        // that draw.
        let spread = f64::from(expected_removed * (1.0 - removal_chance)).sqrt();
        let centre = f64::from(expected_removed).floor();
        let estimate = (centre + draws.next_gaussian() * spread).round();
        let removed = double_to_int(estimate).clamp(0, float_to_int(point_count).max(0));
        return point_count - int_to_float(removed);
    }
    // Draw order matters: trials run in point order, one float each, until the floating
    // counter reaches the (possibly fractional) count.
    let mut removed_points: i32 = 0;
    let mut next_point = 0.0_f32;
    while next_point < point_count {
        if draws.next_float() < removal_chance {
            removed_points += 1;
        }
        next_point += 1.0;
    }
    point_count - int_to_float(removed_points)
}

/// The `type` key of a typed object.
pub(crate) fn type_of(object: &Map<String, Value>) -> Result<&str, DecodeError> {
    object
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing type".to_owned())
}

/// A float field.
pub(crate) fn float(object: &Map<String, Value>, key: &str) -> Result<f32, DecodeError> {
    object
        .get(key)
        .and_then(Value::as_f64)
        .map(double_to_float)
        .ok_or_else(|| format!("missing number {key}"))
}

/// `(float) i` for a level or count (exact below 2^24).
#[allow(clippy::cast_precision_loss)]
pub(crate) fn int_to_float(value: i32) -> f32 {
    value as f32
}

/// `(float) d`.
#[allow(clippy::cast_possible_truncation)]
pub(crate) fn double_to_float(value: f64) -> f32 {
    value as f32
}

/// `(int) f`: Java's saturating truncation (NaN is 0).
#[allow(clippy::cast_possible_truncation)]
pub(crate) fn float_to_int(value: f32) -> i32 {
    value as i32
}

/// `(int) d`: Java's saturating truncation (NaN is 0).
#[allow(clippy::cast_possible_truncation)]
pub(crate) fn double_to_int(value: f64) -> i32 {
    value as i32
}

#[cfg(test)]
#[allow(clippy::float_cmp, reason = "exact scripted values")]
mod tests {
    use super::*;

    /// Plays back scripted draws and counts them, so draw kind and order are pinned.
    struct ScriptedRandom {
        floats: Vec<f32>,
        gaussians: Vec<f64>,
        float_draws: usize,
        gaussian_draws: usize,
    }

    impl ScriptedRandom {
        fn new(floats: Vec<f32>, gaussians: Vec<f64>) -> Self {
            Self {
                floats,
                gaussians,
                float_draws: 0,
                gaussian_draws: 0,
            }
        }
    }

    impl EffectRandom for ScriptedRandom {
        fn next_float(&mut self) -> f32 {
            let drawn = self.floats[self.float_draws];
            self.float_draws += 1;
            drawn
        }

        fn next_double(&mut self) -> f64 {
            // The gaussian path is scripted directly; nothing draws a double here.
            0.0
        }

        fn next_int_bounded(&mut self, _bound: i32) -> i32 {
            0
        }

        fn next_gaussian(&mut self) -> f64 {
            let drawn = self.gaussians[self.gaussian_draws];
            self.gaussian_draws += 1;
            drawn
        }
    }

    /// Small counts: one float per trial in order, strictly below the chance removes, and a
    /// fractional count still trials while the floating counter is below it.
    #[test]
    fn per_trial_draws_in_order() {
        let mut random = ScriptedRandom::new(vec![0.4, 0.5, 0.49], Vec::new());
        assert_eq!(remove_binomial(0.5, &mut random, 2.5), 0.5);
        assert_eq!((random.float_draws, random.gaussian_draws), (3, 0));

        let mut random = ScriptedRandom::new(vec![0.5], Vec::new());
        assert_eq!(remove_binomial(0.5, &mut random, 1.0), 1.0);
        assert_eq!(random.float_draws, 1);

        let mut random = ScriptedRandom::new(Vec::new(), Vec::new());
        assert_eq!(remove_binomial(0.5, &mut random, 0.0), 0.0);
        assert_eq!(remove_binomial(0.5, &mut random, -3.0), -3.0);
        assert_eq!(random.float_draws, 0);
    }

    /// The approximation only starts above 128 points with both expected tails at least 20:
    /// 128 points, and 129 points expected below 20, still draw per trial.
    #[test]
    fn approximation_thresholds() {
        let mut random = ScriptedRandom::new(vec![0.9; 128], Vec::new());
        assert_eq!(remove_binomial(0.5, &mut random, 128.0), 128.0);
        assert_eq!((random.float_draws, random.gaussian_draws), (128, 0));

        let mut random = ScriptedRandom::new(vec![0.9; 129], Vec::new());
        assert_eq!(remove_binomial(0.15, &mut random, 129.0), 129.0);
        assert_eq!((random.float_draws, random.gaussian_draws), (129, 0));

        // Each tail exactly at 20 takes the approximation: one gaussian, no floats.
        let mut random = ScriptedRandom::new(Vec::new(), vec![0.0]);
        assert_eq!(remove_binomial(0.1, &mut random, 200.0), 180.0);
        assert_eq!((random.float_draws, random.gaussian_draws), (0, 1));

        let mut random = ScriptedRandom::new(Vec::new(), vec![0.0]);
        assert_eq!(remove_binomial(0.9, &mut random, 200.0), 20.0);
        assert_eq!((random.float_draws, random.gaussian_draws), (0, 1));
    }

    /// The centre is the floor of the single-precision product widened to a double: at 1000
    /// points and chance 0.02 that product is exactly 20, where the widened product of the
    /// operands alone would floor to 19.
    #[test]
    fn approximation_narrows_before_floor() {
        let mut random = ScriptedRandom::new(Vec::new(), vec![0.0]);
        assert_eq!(remove_binomial(0.02, &mut random, 1000.0), 980.0);
        assert_eq!((random.float_draws, random.gaussian_draws), (0, 1));
    }

    /// The drawn count rounds to the nearest integer and clamps to the point count.
    #[test]
    fn approximation_rounds_and_clamps() {
        let mut random = ScriptedRandom::new(Vec::new(), vec![0.1]);
        assert_eq!(remove_binomial(0.5, &mut random, 200.0), 99.0);

        let mut random = ScriptedRandom::new(Vec::new(), vec![100.0]);
        assert_eq!(remove_binomial(0.5, &mut random, 200.0), 0.0);

        let mut random = ScriptedRandom::new(Vec::new(), vec![-100.0]);
        assert_eq!(remove_binomial(0.5, &mut random, 200.0), 200.0);
    }
}
