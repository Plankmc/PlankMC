//! `java.util.Random` (vanilla's `LegacyRandomSource`): the entity random of the level
//! (M10 design D3, `WorldContext::entity_random`) and the item entities' draws.

/// `java.util.Random` / vanilla's `LegacyRandomSource`: a 48-bit linear congruential generator.
#[derive(Debug, Clone)]
pub struct JavaRandom {
    seed: i64,
}

impl JavaRandom {
    const MULTIPLIER: i64 = 0x5_DEEC_E66D;
    const MASK: i64 = (1 << 48) - 1;

    /// A generator with Java's seed scrambling.
    pub const fn new(seed: i64) -> Self {
        Self {
            seed: (seed ^ Self::MULTIPLIER) & Self::MASK,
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
        let value = ((high << 27) + low) as f64 * (1.0 / (1_i64 << 53) as f64);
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
}
