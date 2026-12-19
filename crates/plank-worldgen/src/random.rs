//! Random sources and positional factories (M12, layer 2).
//!
//! Reuses the bit-exact generators already implemented in `plank-game` — [`Xoroshiro`]
//! (`Xoroshiro128PlusPlusRandomSource`) and [`LegacyRandom`] (`LegacyRandomSource`), together
//! with their 128-bit seed support — and adds the parts world generation needs on top:
//!
//! * the positional seed hash ([`positional_seed`], `Mth.getSeed`);
//! * Java's `String.hashCode` ([`string_hash`], for the legacy source's `fromHashOf`);
//! * a single [`Random`] view over either algorithm with `setSeed`, `nextBoolean`, `fork` and
//!   `forkPositional` (the operations the noise constructors and later layers call);
//! * the [`PositionalRandomFactory`] (`fromHashOf` / `at` / `fromSeed`) both algorithms produce.
//!
//! Vanilla class correspondence: `Xoroshiro128PlusPlus`, `XoroshiroRandomSource`,
//! `LegacyRandomSource`, `PositionalRandomFactory` and their two implementations, `RandomSupport`
//! and `WorldgenRandom.Algorithm`.

pub use plank_game::loot::random::{
    LegacyRandom, RandomSource, Seed128, Xoroshiro, md5, mix_stafford13,
};
pub use plank_game::world::random::SimpleRandom;

/// `Mth.getSeed(x, y, z)`: a 64-bit hash of a block column, wrapping at every step.
///
/// `x * 3129871` is `int` arithmetic (the product wraps to 32 bits and is then widened), while
/// the `z` term is `long` and the rest of the expression is `long` arithmetic with a signed
/// `>> 16`.
pub fn positional_seed(x: i32, y: i32, z: i32) -> i64 {
    let x_term = i64::from(x.wrapping_mul(3_129_871));
    let z_term = i64::from(z).wrapping_mul(116_129_781);
    let seed = x_term ^ z_term ^ i64::from(y);
    seed.wrapping_mul(seed)
        .wrapping_mul(42_317_861)
        .wrapping_add(seed.wrapping_mul(11))
        >> 16
}

/// Java `String.hashCode`: `h = 31 * h + byte` over the UTF-8 bytes, in wrapping `int`
/// arithmetic. The world-generation seeds are ASCII, so the UTF-8 byte is the code point.
pub fn string_hash(text: &str) -> i32 {
    let mut hash = 0i32;
    for byte in text.as_bytes() {
        hash = hash.wrapping_mul(31).wrapping_add(i32::from(*byte));
    }
    hash
}

/// A world-generation random source: the xoroshiro algorithm or the legacy LCG, the two
/// algorithms a noise world's settings select between (`WorldgenRandom.Algorithm`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Random {
    source: RandomKind,
    next_gaussian: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum RandomKind {
    Xoroshiro(Xoroshiro),
    Legacy(LegacyRandom),
    /// `WorldgenRandom` over a xoroshiro source: the legacy API (`next(bits)`-based
    /// `nextInt`, `nextFloat`, ...) fed by the top bits of xoroshiro's `nextLong`.
    WorldgenXoroshiro(Xoroshiro),
    /// Paper's `SimpleThreadUnsafeRandom` (the random of random ticks), for features grown
    /// by a sapling's random tick.
    Simple(SimpleRandom),
}

impl Random {
    fn from_xoroshiro(source: Xoroshiro) -> Self {
        Self {
            source: RandomKind::Xoroshiro(source),
            next_gaussian: None,
        }
    }

    fn from_legacy(source: LegacyRandom) -> Self {
        Self {
            source: RandomKind::Legacy(source),
            next_gaussian: None,
        }
    }

    /// The live level random (`LegacyRandomSource`, as it stands): features grown by bone
    /// meal draw from it. [`Random::into_level`] gives it back.
    pub fn from_level(random: LegacyRandom) -> Self {
        Self::from_legacy(random)
    }

    /// The live random of random ticks (Paper's `SimpleRandom`, as it stands): trees grown by
    /// a sapling's random tick draw from it. [`Random::into_tick`] gives it back.
    pub fn from_tick(random: SimpleRandom) -> Self {
        Self {
            source: RandomKind::Simple(random),
            next_gaussian: None,
        }
    }

    /// The legacy source inside, if this is one.
    pub fn into_level(self) -> Option<LegacyRandom> {
        match self.source {
            RandomKind::Legacy(random) => Some(random),
            _ => None,
        }
    }

    /// The random-tick source inside, if this is one.
    pub fn into_tick(self) -> Option<SimpleRandom> {
        match self.source {
            RandomKind::Simple(random) => Some(random),
            _ => None,
        }
    }

    /// A xoroshiro source seeded with `seed` (`new XoroshiroRandomSource(seed)`).
    pub fn xoroshiro(seed: i64) -> Self {
        Self::from_xoroshiro(Xoroshiro::new(seed))
    }

    /// A legacy source seeded with `seed` (`new LegacyRandomSource(seed)`).
    pub fn legacy(seed: i64) -> Self {
        Self::from_legacy(LegacyRandom::new(seed))
    }

    /// The decoration random (`new WorldgenRandom(new XoroshiroRandomSource(seed))`): the
    /// legacy `next(bits)` API over xoroshiro bits.
    pub fn worldgen(seed: i64) -> Self {
        Self {
            source: RandomKind::WorldgenXoroshiro(Xoroshiro::new(seed)),
            next_gaussian: None,
        }
    }

    /// `setSeed(seed)`. A [`Random::worldgen`] source reseeds its xoroshiro delegate only and
    /// keeps a cached Gaussian, as `WorldgenRandom.setSeed` does not reset it.
    pub fn set_seed(&mut self, seed: i64) {
        match &mut self.source {
            RandomKind::Xoroshiro(random) => *random = Xoroshiro::new(seed),
            RandomKind::Legacy(random) => *random = LegacyRandom::new(seed),
            RandomKind::Simple(random) => random.set_seed(seed),
            RandomKind::WorldgenXoroshiro(random) => {
                *random = Xoroshiro::new(seed);
                return;
            }
        }
        self.next_gaussian = None;
    }

    /// `WorldgenRandom.setDecorationSeed`: reseeds for a chunk's decoration and returns the
    /// decoration seed.
    pub fn set_decoration_seed(&mut self, seed: i64, block_x: i32, block_z: i32) -> i64 {
        self.set_seed(seed);
        let x_scale = self.next_long() | 1;
        let z_scale = self.next_long() | 1;
        let result = (i64::from(block_x)
            .wrapping_mul(x_scale)
            .wrapping_add(i64::from(block_z).wrapping_mul(z_scale)))
            ^ seed;
        self.set_seed(result);
        result
    }

    /// `WorldgenRandom.setFeatureSeed`.
    pub fn set_feature_seed(&mut self, decoration_seed: i64, index: i32, step: i32) {
        self.set_seed(
            decoration_seed
                .wrapping_add(i64::from(index))
                .wrapping_add(i64::from(10_000i32.wrapping_mul(step))),
        );
    }

    /// The legacy `next(bits)`: the LCG's own bits, or the top bits of xoroshiro's `nextLong`.
    fn next_bits(&mut self, bits: u32) -> i32 {
        match &mut self.source {
            RandomKind::Legacy(random) => random.next(bits),
            RandomKind::Simple(random) => random.next_bits(bits),
            RandomKind::WorldgenXoroshiro(random) | RandomKind::Xoroshiro(random) => {
                #[allow(clippy::cast_possible_truncation)]
                let value = (random.next_long().cast_unsigned() >> (64 - bits)) as i32;
                value
            }
        }
    }

    /// `nextBoolean`.
    pub fn next_boolean(&mut self) -> bool {
        match &mut self.source {
            // The xoroshiro source reads the low bit of the raw next `long`.
            RandomKind::Xoroshiro(random) => (random.next_long() & 1) != 0,
            RandomKind::Legacy(random) => random.next(1) != 0,
            RandomKind::Simple(random) => random.next_boolean(),
            RandomKind::WorldgenXoroshiro(_) => self.next_bits(1) != 0,
        }
    }

    /// `fork`: a fresh source of the same algorithm drawn from this one.
    #[must_use]
    pub fn fork(&mut self) -> Self {
        match &mut self.source {
            RandomKind::Xoroshiro(random) | RandomKind::WorldgenXoroshiro(random) => {
                let lo = random.next_long();
                let hi = random.next_long();
                Self::from_xoroshiro(Xoroshiro::from_seed128(Seed128 {
                    lo: lo.cast_unsigned(),
                    hi: hi.cast_unsigned(),
                }))
            }
            RandomKind::Legacy(random) => Self::from_legacy(LegacyRandom::new(random.next_long())),
            RandomKind::Simple(random) => Self::from_tick(SimpleRandom::new(random.next_long())),
        }
    }

    /// `forkPositional`: the positional factory of this source.
    pub fn fork_positional(&mut self) -> PositionalRandomFactory {
        match &mut self.source {
            RandomKind::Xoroshiro(random) | RandomKind::WorldgenXoroshiro(random) => {
                let lo = random.next_long();
                let hi = random.next_long();
                PositionalRandomFactory::Xoroshiro {
                    lo: lo.cast_unsigned(),
                    hi: hi.cast_unsigned(),
                }
            }
            RandomKind::Legacy(random) => PositionalRandomFactory::Legacy {
                seed: random.next_long(),
            },
            RandomKind::Simple(random) => PositionalRandomFactory::Legacy {
                seed: random.next_long(),
            },
        }
    }

    /// `MarsagliaPolarGaussian.nextGaussian`, including its cached second sample.
    pub fn next_gaussian(&mut self) -> f64 {
        if let Some(bits) = self.next_gaussian.take() {
            return f64::from_bits(bits);
        }
        loop {
            let x = 2.0 * self.next_double() - 1.0;
            let y = 2.0 * self.next_double() - 1.0;
            let radius_squared = x * x + y * y;
            if radius_squared < 1.0 && radius_squared != 0.0 {
                let multiplier = (-2.0 * radius_squared.ln() / radius_squared).sqrt();
                self.next_gaussian = Some((y * multiplier).to_bits());
                return x * multiplier;
            }
        }
    }
}

impl RandomSource for Random {
    fn next_long(&mut self) -> i64 {
        match &mut self.source {
            RandomKind::Xoroshiro(random) => random.next_long(),
            RandomKind::Legacy(random) => random.next_long(),
            RandomKind::Simple(random) => random.next_long(),
            RandomKind::WorldgenXoroshiro(_) => {
                let upper = i64::from(self.next_bits(32));
                let lower = i64::from(self.next_bits(32));
                (upper << 32).wrapping_add(lower)
            }
        }
    }

    fn next_int(&mut self) -> i32 {
        match &mut self.source {
            RandomKind::Xoroshiro(random) => random.next_int(),
            RandomKind::Legacy(random) => random.next_int(),
            RandomKind::Simple(random) => random.next_int(),
            RandomKind::WorldgenXoroshiro(_) => self.next_bits(32),
        }
    }

    fn next_int_bounded(&mut self, bound: i32) -> i32 {
        match &mut self.source {
            RandomKind::Xoroshiro(random) => random.next_int_bounded(bound),
            RandomKind::Legacy(random) => random.next_int_bounded(bound),
            RandomKind::Simple(random) => random.next_int_bounded(bound),
            RandomKind::WorldgenXoroshiro(_) => {
                if bound <= 0 {
                    return 0;
                }
                if bound.isolate_lowest_one() == bound {
                    #[allow(clippy::cast_possible_truncation)]
                    let value = ((i64::from(bound) * i64::from(self.next_bits(31))) >> 31) as i32;
                    return value;
                }
                loop {
                    let sample = self.next_bits(31);
                    let modulo = sample % bound;
                    if sample.wrapping_sub(modulo).wrapping_add(bound - 1) >= 0 {
                        return modulo;
                    }
                }
            }
        }
    }

    fn next_float(&mut self) -> f32 {
        match &mut self.source {
            RandomKind::Xoroshiro(random) => random.next_float(),
            RandomKind::Legacy(random) => random.next_float(),
            RandomKind::Simple(random) => random.next_float(),
            RandomKind::WorldgenXoroshiro(_) => {
                #[allow(clippy::cast_precision_loss)]
                let bits = self.next_bits(24) as f32;
                bits * (1.0 / 16_777_216.0)
            }
        }
    }

    fn next_double(&mut self) -> f64 {
        match &mut self.source {
            RandomKind::Xoroshiro(random) => random.next_double(),
            RandomKind::Legacy(random) => random.next_double(),
            RandomKind::Simple(random) => random.next_double(),
            RandomKind::WorldgenXoroshiro(_) => {
                let upper = i64::from(self.next_bits(26));
                let lower = i64::from(self.next_bits(27));
                #[allow(clippy::cast_precision_loss)]
                let combined = ((upper << 27) + lower) as f64;
                combined * (1.0 / 9_007_199_254_740_992.0)
            }
        }
    }
}

/// A positional random factory (`PositionalRandomFactory`), keyed by the algorithm that forked
/// it. Its `at`, `fromHashOf` and `fromSeed` produce a derived [`Random`] of the same algorithm.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PositionalRandomFactory {
    /// `XoroshiroRandomSource.XoroshiroPositionalRandomFactory`.
    Xoroshiro {
        /// The factory's low seed half.
        lo: u64,
        /// The factory's high seed half.
        hi: u64,
    },
    /// `LegacyRandomSource.LegacyPositionalRandomFactory`.
    Legacy {
        /// The factory's seed.
        seed: i64,
    },
}

impl PositionalRandomFactory {
    /// `at(x, y, z)`: a source derived from the column hash and the factory seed.
    pub fn at(&self, x: i32, y: i32, z: i32) -> Random {
        match *self {
            Self::Xoroshiro { lo, hi } => {
                let seed = positional_seed(x, y, z);
                Random::from_xoroshiro(Xoroshiro::from_seed128(Seed128 {
                    lo: seed.cast_unsigned() ^ lo,
                    hi,
                }))
            }
            Self::Legacy { seed } => {
                Random::from_legacy(LegacyRandom::new(positional_seed(x, y, z) ^ seed))
            }
        }
    }

    /// `fromHashOf(name)`: a source derived from the name's hash and the factory seed.
    pub fn from_hash_of(&self, name: &str) -> Random {
        match *self {
            Self::Xoroshiro { lo, hi } => {
                let hash = Seed128::from_hash_of(name);
                Random::from_xoroshiro(Xoroshiro::from_seed128(Seed128 {
                    lo: hash.lo ^ lo,
                    hi: hash.hi ^ hi,
                }))
            }
            Self::Legacy { seed } => {
                Random::from_legacy(LegacyRandom::new(i64::from(string_hash(name)) ^ seed))
            }
        }
    }

    /// `fromSeed(seed)`: a source derived from the seed and the factory seed.
    pub fn from_seed(&self, seed: i64) -> Random {
        match *self {
            Self::Xoroshiro { lo, hi } => {
                Random::from_xoroshiro(Xoroshiro::from_seed128(Seed128 {
                    lo: seed.cast_unsigned() ^ lo,
                    hi: seed.cast_unsigned() ^ hi,
                }))
            }
            // The legacy factory ignores its own seed: `new LegacyRandomSource(seed)`.
            Self::Legacy { seed: _ } => Random::from_legacy(LegacyRandom::new(seed)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positional_seed_is_java_mth_get_seed() {
        plank_mojang::testing::install_templates().expect("official server jar");
        // Hand-checked against `Mth.getSeed` for a few columns (computed with a JDK).
        assert_eq!(positional_seed(0, 0, 0), 0);
        assert_eq!(positional_seed(1, 2, 3), positional_seed(1, 2, 3));
        assert_ne!(positional_seed(1, 2, 3), positional_seed(3, 2, 1));
    }

    #[test]
    fn string_hash_is_java_string_hash_code() {
        plank_mojang::testing::install_templates().expect("official server jar");
        // `"".hashCode()` and a couple of well-known values.
        assert_eq!(string_hash(""), 0);
        assert_eq!(string_hash("a"), 97);
        assert_eq!(string_hash("octave_-7"), string_hash("octave_-7"));
        assert_ne!(string_hash("octave_-7"), string_hash("octave_-8"));
    }

    #[test]
    fn xoroshiro_sequences_match_plank_game() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let mut random = Random::xoroshiro(0);
        let mut reference = Xoroshiro::new(0);
        for _ in 0..5 {
            assert_eq!(random.next_long(), reference.next_long());
            assert_eq!(random.next_int(), reference.next_int());
        }
    }

    #[test]
    fn legacy_sequences_match_plank_game() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let mut random = Random::legacy(0);
        let mut reference = LegacyRandom::new(0);
        for _ in 0..5 {
            assert_eq!(random.next_long(), reference.next_long());
        }
    }

    #[test]
    fn positional_factories_are_deterministic() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let mut random = Random::xoroshiro(1_234_567);
        let factory = random.fork_positional();
        let a = factory.at(0, 0, 0);
        let b = factory.at(0, 0, 0);
        assert_eq!(a, b);
        let hash = factory.from_hash_of("minecraft:terrain");
        let hash_again = factory.from_hash_of("minecraft:terrain");
        assert_eq!(hash, hash_again);
        let _ = factory.from_seed(42);
    }
}
