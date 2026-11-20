//! The level's random sources for ticks (M9 design D12, TK §0.10, §1.6.1).
//!
//! * The level random is [`LegacyRandom`](crate::loot::random::LegacyRandom) (Java's LCG),
//!   held by the [`WorldContext`](super::WorldContext) as `random`;
//! * [`SimpleRandom`]: Paper's (Moonrise) random for random ticks and the precipitation
//!   trigger: Java's 48-bit LCG constants, `next_int()` the top 32 bits, `next_int_bounded` by
//!   multiply-and-shift without rejection;
//! * [`PositionLcg`]: the level's position generator (`randValue`) that picks the column of a
//!   precipitation hit.
//!
//! W0 stubs with simple bodies; package K2 pins them against vectors.

const MULTIPLIER: u64 = 0x5_DEEC_E66D;
const ADDEND: u64 = 0xB;
const MASK: u64 = (1 << 48) - 1;

/// Paper's `SimpleRandom`; see the module documentation.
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
    /// A generator seeded like `setSeed(seed)`.
    pub const fn new(seed: i64) -> Self {
        Self {
            seed: (seed.cast_unsigned() ^ MULTIPLIER) & MASK,
        }
    }

    fn next_bits(&mut self, bits: u32) -> u32 {
        self.seed = self.seed.wrapping_mul(MULTIPLIER).wrapping_add(ADDEND) & MASK;
        // At most 32 bits remain after the shift.
        #[allow(clippy::cast_possible_truncation)]
        let value = (self.seed >> (48 - bits)) as u32;
        value
    }

    /// `nextInt()`: the top 32 bits of the next state.
    pub fn next_int(&mut self) -> i32 {
        self.next_bits(32).cast_signed()
    }

    /// `nextInt(bound)`: `(next 31 bits × bound) >> 31`, no rejection (`bound` positive).
    pub fn next_int_bounded(&mut self, bound: i32) -> i32 {
        let bits = u64::from(self.next_bits(31));
        let bound = u64::from(bound.max(0).cast_unsigned());
        // The product of a 31-bit value and a 31-bit bound shifted by 31 fits 31 bits.
        #[allow(clippy::cast_possible_truncation)]
        let value = ((bits * bound) >> 31) as u32;
        value.cast_signed()
    }
}

/// The level's position LCG (`randValue`); see the module documentation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PositionLcg {
    value: i32,
}

impl PositionLcg {
    /// A generator starting at `value`.
    pub const fn new(value: i32) -> Self {
        Self { value }
    }

    /// The next value: `randValue = randValue * 3 + 1013904223`, then `randValue >> 2`.
    pub fn next_value(&mut self) -> i32 {
        self.value = self.value.wrapping_mul(3).wrapping_add(1_013_904_223);
        self.value >> 2
    }
}
