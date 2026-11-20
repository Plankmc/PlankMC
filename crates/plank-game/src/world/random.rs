//! The level's random sources for ticks (M9 design D12, TK §0.10, §1.6.1).
//!
//! * The level random is [`LegacyRandom`] (Java's 48-bit LCG, `java.util.Random` semantics;
//!   Paper's `ThreadUnsafeRandom` draws the same numbers), held by the
//!   [`WorldContext`](super::WorldContext) as `random`: block ticks, sound pitches, dispenser
//!   slots and item spread.
//! * [`SimpleRandom`] is Paper's (Moonrise) random of random ticks and the precipitation
//!   trigger, held as `tick_random`: the same LCG constants and seeding, `next_int()` the top
//!   32 bits of the next state, but `next_int(bound)` by multiply-and-shift of those 32 bits
//!   (`(bits × bound) >> 32`) without rejection.
//! * [`PositionLcg`] is the level's 32-bit position generator (`randValue`), which picks the
//!   column of a precipitation hit (`getBlockRandomPos`).
//!
//! All three are unseeded on the servers (the application seeds them from the clock), so
//! their outcomes are compared statistically; the algorithms are pinned by Java vectors.

use plank_types::BlockPos;

pub use crate::loot::random::LegacyRandom;
use crate::loot::random::RandomSource;

/// Java's LCG multiplier (`0x5DEECE66D`).
const MULTIPLIER: u64 = 0x5_DEEC_E66D;
/// Java's LCG addend.
const ADDEND: u64 = 0xB;
/// The 48-bit state mask.
const MASK: u64 = (1 << 48) - 1;
/// `5.9604645E-8F`: 2^-24, the unit of `nextFloat` (`BitRandomSource.FLOAT_MULTIPLIER`).
const FLOAT_UNIT: f32 = 5.960_464_5e-8;

/// `1.110223E-16F` widened to a double: the unit of `nextDouble`
/// (`BitRandomSource.DOUBLE_MULTIPLIER` is a float literal, so not exactly 2^-53).
fn double_unit() -> f64 {
    f64::from(1.110_223e-16_f32)
}

/// Paper's `SimpleThreadUnsafeRandom`; see the module documentation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimpleRandom {
    seed: u64,
}

impl Default for SimpleRandom {
    fn default() -> Self {
        Self::new(0)
    }
}

impl SimpleRandom {
    /// A generator seeded like `setSeed(seed)` (the seed is scrambled with the multiplier).
    pub const fn new(seed: i64) -> Self {
        Self {
            seed: (seed.cast_unsigned() ^ MULTIPLIER) & MASK,
        }
    }

    /// `setSeed(seed)`.
    pub fn set_seed(&mut self, seed: i64) {
        *self = Self::new(seed);
    }

    /// Advances the 48-bit state and returns it.
    fn advance(&mut self) -> u64 {
        self.seed = self.seed.wrapping_mul(MULTIPLIER).wrapping_add(ADDEND) & MASK;
        self.seed
    }

    /// `next(bits)` (1–32): the top `bits` bits of the next state, as a Java `int` (negative
    /// only for 32 bits).
    pub fn next_bits(&mut self, bits: u32) -> i32 {
        // At most 32 bits remain after the shift; `(int)` keeps them.
        #[allow(clippy::cast_possible_truncation)]
        let value = (self.advance() >> (48 - bits)) as u32;
        value.cast_signed()
    }

    /// `nextInt()`: the top 32 bits of the next state.
    pub fn next_int(&mut self) -> i32 {
        self.next_bits(32)
    }

    /// `nextInt(bound)`: the top 32 bits of the next state (unsigned) times `bound`, shifted
    /// right by 32 — Lemire's reduction, no rejection loop. Java throws for a bound that is
    /// not positive; this returns 0 without drawing.
    pub fn next_int_bounded(&mut self, bound: i32) -> i32 {
        let Ok(bound) = u64::try_from(bound) else {
            return 0;
        };
        if bound == 0 {
            return 0;
        }
        let bits = self.advance() >> 16;
        // `bits < 2^32` and `bound < 2^31`: the product fits, and the result is below `bound`.
        #[allow(clippy::cast_possible_truncation)]
        let value = ((bits * bound) >> 32) as u32;
        value.cast_signed()
    }

    /// `nextLong()`: `(next(32) << 32) + next(32)` with the second half sign-extended.
    pub fn next_long(&mut self) -> i64 {
        let upper = i64::from(self.next_bits(32));
        let lower = i64::from(self.next_bits(32));
        (upper << 32).wrapping_add(lower)
    }

    /// `nextBoolean()`: `next(1) != 0`.
    pub fn next_boolean(&mut self) -> bool {
        self.next_bits(1) != 0
    }

    /// `nextFloat()`: `next(24) × 2^-24`.
    pub fn next_float(&mut self) -> f32 {
        // 24 bits are exact in a float.
        #[allow(clippy::cast_precision_loss)]
        let bits = self.next_bits(24) as f32;
        bits * FLOAT_UNIT
    }

    /// `nextDouble()`: `((next(26) << 27) + next(27)) × 1.110223E-16F`.
    pub fn next_double(&mut self) -> f64 {
        let upper = i64::from(self.next_bits(26));
        let lower = i64::from(self.next_bits(27));
        // 53 bits are exact in a double.
        #[allow(clippy::cast_precision_loss)]
        let combined = ((upper << 27) + lower) as f64;
        combined * double_unit()
    }
}

impl RandomSource for SimpleRandom {
    fn next_long(&mut self) -> i64 {
        Self::next_long(self)
    }

    fn next_int(&mut self) -> i32 {
        Self::next_int(self)
    }

    fn next_int_bounded(&mut self, bound: i32) -> i32 {
        Self::next_int_bounded(self, bound)
    }

    fn next_float(&mut self) -> f32 {
        Self::next_float(self)
    }

    fn next_double(&mut self) -> f64 {
        Self::next_double(self)
    }
}

/// The level's position generator (`Level.randValue`); see the module documentation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PositionLcg {
    value: i32,
}

impl PositionLcg {
    /// `Level.addend`.
    const ADDEND: i32 = 1_013_904_223;

    /// A generator starting at `value` (vanilla draws it from an unseeded random).
    pub const fn new(value: i32) -> Self {
        Self { value }
    }

    /// The next value: `randValue = randValue × 3 + 1013904223` (wrapping), then
    /// `randValue >> 2` (arithmetic).
    pub fn next_value(&mut self) -> i32 {
        self.value = self.value.wrapping_mul(3).wrapping_add(Self::ADDEND);
        self.value >> 2
    }

    /// `getBlockRandomPos(x, y, z, yMask)`: from the next value `v`, the block
    /// `(x + (v & 15), y + ((v >> 16) & y_mask), z + ((v >> 8) & 15))`.
    pub fn block_random_pos(&mut self, x: i32, y: i32, z: i32, y_mask: i32) -> BlockPos {
        let value = self.next_value();
        BlockPos::new(
            x.wrapping_add(value & 15),
            y.wrapping_add((value >> 16) & y_mask),
            z.wrapping_add((value >> 8) & 15),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simple_random_lcg_vectors() {
        // `new java.util.Random(0)`'s first four `nextInt()`: SimpleRandom seeds and steps the
        // same way.
        let mut random = SimpleRandom::new(0);
        let ints: Vec<i32> = (0..4).map(|_| random.next_int()).collect();
        assert_eq!(
            ints,
            [-1_155_484_576, -723_955_400, 1_033_096_058, -1_690_734_402]
        );
        assert_eq!(SimpleRandom::new(42).next_int(), -1_170_105_035);
        assert_eq!(
            SimpleRandom::new(42).next_long(),
            -5_025_562_857_975_149_833
        );

        // `nextInt(48)` multiplies the unsigned top 32 bits: seed 0's first state gives
        // 3139482720 × 48 >> 32 = 35 (`java.util.Random` would reject and reduce instead).
        let mut random = SimpleRandom::new(0);
        let bounded: Vec<i32> = (0..8).map(|_| random.next_int_bounded(48)).collect();
        assert_eq!(bounded, [35, 39, 11, 29, 30, 14, 26, 5]);
        let mut random = SimpleRandom::new(-7);
        let bounded: Vec<i32> = (0..6).map(|_| random.next_int_bounded(10)).collect();
        assert_eq!(bounded, [2, 9, 6, 9, 5, 1]);

        // The random-tick draw `nextInt() & 4095`.
        let mut random = SimpleRandom::new(12_345);
        let picks: Vec<i32> = (0..6).map(|_| random.next_int() & 4095).collect();
        assert_eq!(picks, [214, 817, 2338, 1912, 2446, 3977]);

        let mut random = SimpleRandom::new(1);
        let bits: Vec<bool> = (0..8).map(|_| random.next_boolean()).collect();
        assert_eq!(bits, [true, false, false, false, false, false, false, true]);

        // A bound that is not positive draws nothing.
        let mut random = SimpleRandom::new(5);
        assert_eq!(random.next_int_bounded(0), 0);
        assert_eq!(random.next_int_bounded(-3), 0);
        assert_eq!(random, SimpleRandom::new(5));

        // Floats and doubles stay in [0, 1) and follow the bit layout of `BitRandomSource`.
        let mut a = SimpleRandom::new(9);
        let mut b = SimpleRandom::new(9);
        let float = a.next_float();
        #[allow(clippy::cast_precision_loss)]
        let expected = b.next_bits(24) as f32 * FLOAT_UNIT;
        assert!((0.0..1.0).contains(&float));
        assert_eq!(float.to_bits(), expected.to_bits());
        let double = a.next_double();
        assert!((0.0..1.0).contains(&double));
    }

    #[test]
    fn position_lcg_picks_columns_like_get_block_random_pos() {
        // randValue 0 -> 1013904223, >> 2 = 253476055: x 7, y 11, z 12.
        let mut lcg = PositionLcg::new(0);
        assert_eq!(lcg.block_random_pos(0, 0, 0, 15), BlockPos::new(7, 11, 12));
        assert_eq!(lcg, PositionLcg::new(1_013_904_223));
        // Wrapping arithmetic and an arithmetic shift for negative values.
        assert_eq!(
            lcg.block_random_pos(16, 0, -32, 15),
            BlockPos::new(31, 14, -29)
        );
        assert_eq!(lcg.block_random_pos(0, 64, 0, 0), BlockPos::new(4, 64, 6));
        let mut lcg = PositionLcg::new(-123_456_789);
        assert_eq!(lcg.block_random_pos(0, 0, 0, 15), BlockPos::new(8, 6, 3));
        assert_eq!(lcg.block_random_pos(0, 0, 0, 15), BlockPos::new(15, 0, 5));
        assert_eq!(lcg.block_random_pos(0, 0, 0, 15), BlockPos::new(7, 12, 14));
    }
}
