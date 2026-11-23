//! Value effects and level-based values (M10 design D34): `add`, `multiply`, `set`,
//! `remove_binomial`, `all_of` over `linear`, `fraction`, `lookup`, `clamped`,
//! `levels_squared` and constants.
//!
//! W0 stub: the shapes; evaluation passes the value through. EN (W1) fills it.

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
}

impl LevelBasedValue {
    /// The value at `level`.
    pub fn calculate(&self, level: i32) -> f32 {
        let _ = level;
        match self {
            Self::Constant(value) => *value,
            _ => 0.0,
        }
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
    /// `all_of`.
    AllOf(Vec<ValueEffect>),
}

impl ValueEffect {
    /// `process(level, random, value)`.
    pub fn process(
        &self,
        level: i32,
        random: &mut crate::util::java_random::JavaRandom,
        value: f32,
    ) -> f32 {
        let _ = (level, random);
        value
    }
}
