//! `java.util.Random` (vanilla's `LegacyRandomSource`): the entity random of the level
//! (M10 design D3, `WorldContext::entity_random`) and the item entities' draws.

/// `java.util.Random` / vanilla's `LegacyRandomSource`: a 48-bit linear congruential generator.
#[derive(Debug, Clone, PartialEq)]
pub struct JavaRandom {
    seed: i64,
    /// The second value of the last Gaussian pair (`MarsagliaPolarGaussian`).
    next_next_gaussian: Option<f64>,
    /// `nextDouble` is `(long) * 1.110223E-16F` in float arithmetic, as `BitRandomSource` does
    /// (Paper's shared entity random), instead of `java.util.Random`'s exact 2^-53 scaling. Off by default: see the known
    /// differences ("Shared entity random precision"); the lockstep test mode turns it on.
    float_double: bool,
}

impl JavaRandom {
    const MULTIPLIER: i64 = 0x5_DEEC_E66D;
    const MASK: i64 = (1 << 48) - 1;

    /// A generator with Java's seed scrambling.
    pub const fn new(seed: i64) -> Self {
        Self {
            seed: (seed ^ Self::MULTIPLIER) & Self::MASK,
            next_next_gaussian: None,
            float_double: false,
        }
    }

    /// The same generator with `nextDouble` at Paper's precision (see the field).
    #[must_use]
    pub const fn with_float_double(mut self) -> Self {
        self.float_double = true;
        self
    }

    /// The 48-bit state (what Java's `AtomicLong`/`value` field holds), for the lockstep dump.
    pub const fn state(&self) -> i64 {
        self.seed
    }

    /// A generator restored at a saved 48-bit [`Self::state`] (a stream kept across ticks).
    pub const fn from_state(state: i64) -> Self {
        Self {
            seed: state & Self::MASK,
            next_next_gaussian: None,
            float_double: false,
        }
    }

    fn next(&mut self, bits: u32) -> i32 {
        self.seed = (self.seed.wrapping_mul(Self::MULTIPLIER).wrapping_add(0xB)) & Self::MASK;
        // At most 32 bits survive the shift; Java reinterprets them as an int.
        #[allow(clippy::cast_possible_truncation)]
        let value = (self.seed >> (48 - bits)) as i32;
        value
    }

    /// `nextInt(bound)` for a positive bound (0 otherwise).
    pub fn next_int(&mut self, bound: i32) -> i32 {
        if bound <= 0 {
            return 0;
        }
        if bound.cast_unsigned().is_power_of_two() {
            let r = i64::from(self.next(31));
            // The product is below 2^62; the shift leaves a value below `bound`.
            #[allow(clippy::cast_possible_truncation)]
            let value = ((i64::from(bound) * r) >> 31) as i32;
            return value;
        }
        loop {
            let bits = self.next(31);
            let value = bits % bound;
            if bits.wrapping_sub(value).wrapping_add(bound - 1) >= 0 {
                return value;
            }
        }
    }

    /// `nextFloat`: 24 random bits in `[0, 1)`.
    pub fn next_float(&mut self) -> f32 {
        // 24 bits are exact in a float.
        #[allow(clippy::cast_precision_loss)]
        let value = self.next(24) as f32 / (1 << 24) as f32;
        value
    }

    /// `nextDouble`: 53 random bits in `[0, 1)`.
    pub fn next_double(&mut self) -> f64 {
        let high = i64::from(self.next(26));
        let low = i64::from(self.next(27));
        // 53 bits are exact in a double.
        #[allow(clippy::cast_precision_loss)]
        let combined = (high << 27) + low;
        if self.float_double {
            // `long * float` is a float multiplication in Java: the product is rounded to
            // 24 bits and then widened.
            #[allow(clippy::cast_precision_loss)]
            let product = combined as f32 * 1.110_223e-16_f32;
            return f64::from(product);
        }
        #[allow(clippy::cast_precision_loss)]
        let value = combined as f64 * (1.0 / (1_i64 << 53) as f64);
        value
    }

    /// `Mth.nextDouble(random, min, max)`.
    pub fn next_double_between(&mut self, min: f64, max: f64) -> f64 {
        if min >= max {
            min
        } else {
            self.next_double() * (max - min) + min
        }
    }

    /// `RandomSource.triangle(mode, deviation)`.
    pub fn triangle(&mut self, mode: f64, deviation: f64) -> f64 {
        mode + deviation * (self.next_double() - self.next_double())
    }

    /// `setSeed`: restarts the sequence from `seed` (Java's scrambling, the cached Gaussian
    /// dropped).
    pub fn set_seed(&mut self, seed: i64) {
        *self = Self::new(seed);
    }

    /// `nextInt()`: 32 random bits.
    pub fn next_int_unbounded(&mut self) -> i32 {
        self.next(32)
    }

    /// `RandomSource.nextInt(origin, bound)`: `origin + nextInt(bound − origin)` (`origin` when
    /// the range is empty).
    pub fn next_int_between(&mut self, origin: i32, bound: i32) -> i32 {
        if origin >= bound {
            origin
        } else {
            origin + self.next_int(bound - origin)
        }
    }

    /// `RandomSource.nextIntBetweenInclusive(min, max)`.
    pub fn next_int_between_inclusive(&mut self, min: i32, max: i32) -> i32 {
        self.next_int_between(min, max.saturating_add(1))
    }

    /// `nextLong`: two 32-bit draws.
    pub fn next_long(&mut self) -> i64 {
        let high = i64::from(self.next(32));
        let low = i64::from(self.next(32));
        (high << 32).wrapping_add(low)
    }

    /// `nextBoolean`.
    pub fn next_boolean(&mut self) -> bool {
        self.next(1) != 0
    }

    /// `nextGaussian` (vanilla's `MarsagliaPolarGaussian`: the polar method, the second value
    /// of each pair kept for the next call).
    pub fn next_gaussian(&mut self) -> f64 {
        if let Some(value) = self.next_next_gaussian.take() {
            return value;
        }
        loop {
            let v1 = 2.0 * self.next_double() - 1.0;
            let v2 = 2.0 * self.next_double() - 1.0;
            let s = v1 * v1 + v2 * v2;
            if s < 1.0 && s != 0.0 {
                let multiplier = (-2.0 * s.ln() / s).sqrt();
                self.next_next_gaussian = Some(v2 * multiplier);
                return v1 * multiplier;
            }
        }
    }
}

/// The entity random is vanilla's `RandomSource` too (a `LegacyRandomSource`): the POI
/// search and the loot tables take it as their stream. The inherent methods answer, so the
/// names do not recurse.
impl crate::loot::random::RandomSource for JavaRandom {
    fn next_long(&mut self) -> i64 {
        Self::next_long(self)
    }

    fn next_int(&mut self) -> i32 {
        self.next_int_unbounded()
    }

    fn next_int_bounded(&mut self, bound: i32) -> i32 {
        Self::next_int(self, bound)
    }

    fn next_float(&mut self) -> f32 {
        Self::next_float(self)
    }

    fn next_double(&mut self) -> f64 {
        Self::next_double(self)
    }

    fn next_gaussian(&mut self) -> f64 {
        Self::next_gaussian(self)
    }
}

#[cfg(test)]
mod tests {
    use super::JavaRandom;

    /// Values `java.util.Random(42)` produces.
    #[test]
    fn java_random_matches_java_util_random() {
        assert_eq!(JavaRandom::new(42).next_int_unbounded(), -1_170_105_035);
        assert_eq!(JavaRandom::new(42).next_int(10), 0);
        assert_eq!(JavaRandom::new(42).next_long(), -5_025_562_857_975_149_833);
        assert!((JavaRandom::new(42).next_double() - 0.727_563_680_032_868_1).abs() < 1e-16);
        assert!((JavaRandom::new(42).next_float() - 0.727_563_7).abs() < 1e-7);
        assert!(JavaRandom::new(42).next_boolean());
        let mut random = JavaRandom::new(7);
        random.next_long();
        random.set_seed(42);
        assert_eq!(random.next_int_unbounded(), -1_170_105_035);
        assert_eq!(JavaRandom::new(42).next_int_between(5, 15), 5);
        assert!((JavaRandom::new(42).next_gaussian() - 1.141_905_315_473_054_7).abs() < 1e-15);
    }
}
