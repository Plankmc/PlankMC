//! Random sources with vanilla's algorithms (`RandomSource`), so drops are drawn the way the
//! game draws them:
//!
//! * [`Xoroshiro`]: `XoroshiroRandomSource` (Xoroshiro128++), used for loot tables through
//!   their `random_sequence` ([`RandomSequences`]);
//! * [`LegacyRandom`]: `LegacyRandomSource` (the 48-bit linear congruential generator of
//!   `java.util.Random`), the level's own random (item scatter and spawn offsets).
//!
//! The helpers on [`RandomSource`] follow `Mth.nextInt`, `Mth.nextDouble` and
//! `RandomSource.triangle`. Exact parity of random drops with a Paper server would need the
//! same world seed and the same sequence positions, so tests compare distributions; the
//! algorithms themselves are pinned by known vectors.

use std::collections::HashMap;

use plank_nbt::{Compound, Tag};

/// `5.9604645E-8F`: 2^-24, the unit of `nextFloat`.
const FLOAT_UNIT: f32 = 5.960_464_5e-8;

/// `1.110223E-16F` widened to a double: the unit of `nextDouble` (vanilla writes the constant
/// as a float literal, so it is not exactly 2^-53).
fn double_unit() -> f64 {
    f64::from(1.110_223e-16_f32)
}

/// `RandomSupport.GOLDEN_RATIO_64`.
const GOLDEN_RATIO_64: u64 = 0x9E37_79B9_7F4A_7C15;
/// `RandomSupport.SILVER_RATIO_64`.
const SILVER_RATIO_64: u64 = 0x6A09_E667_F3BC_C909;

/// The operations of vanilla's `RandomSource` that loot and drops use.
pub trait RandomSource {
    /// `nextLong`.
    fn next_long(&mut self) -> i64;
    /// `nextInt()`: 32 random bits.
    fn next_int(&mut self) -> i32;
    /// `nextInt(bound)`: uniform in `0..bound` (`bound` must be positive; 0 otherwise).
    fn next_int_bounded(&mut self, bound: i32) -> i32;
    /// `nextFloat`: uniform in `[0, 1)`.
    fn next_float(&mut self) -> f32;
    /// `nextDouble`: uniform in `[0, 1)`.
    fn next_double(&mut self) -> f64;

    /// `nextBoolean`: one bit. The default reads `nextInt(2)`; the random sources with a
    /// bit draw (the LCG, Xoroshiro) override it with `next(1) != 0`.
    fn next_boolean(&mut self) -> bool {
        self.next_int_bounded(2) == 0
    }

    /// `nextGaussian` (`MarsagliaPolarGaussian`): the polar method, drawing pairs of
    /// doubles. The default keeps no second value; the level and entity randoms override
    /// it with the cached pair vanilla keeps.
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

    /// `Mth.nextInt(random, min, max)`: uniform in `min..=max`, returning `min`
    /// without a draw when `min >= max`.
    fn next_int_in_range(&mut self, min: i32, max: i32) -> i32 {
        if min >= max {
            return min;
        }
        let span = max.wrapping_sub(min).wrapping_add(1);
        self.next_int_bounded(span).wrapping_add(min)
    }

    /// `RandomSource.nextIntBetweenInclusive(min, max)` (also
    /// `Mth.randomBetweenInclusive(random, min, max)`): uniform in
    /// `min..=max`, always taking the `nextInt(max - min + 1)` draw, even
    /// when `min == max`.
    fn next_int_between_inclusive(&mut self, min: i32, max: i32) -> i32 {
        let span = max.wrapping_sub(min).wrapping_add(1);
        self.next_int_bounded(span).wrapping_add(min)
    }

    /// `RandomSource.nextInt(origin, bound)`: uniform in `origin..bound`
    /// (the bound is exclusive), taking the `nextInt(bound - origin)` draw.
    /// Panics when `origin >= bound`, matching the official throw for a
    /// non-positive span.
    fn next_int_origin_bound(&mut self, origin: i32, bound: i32) -> i32 {
        assert!(origin < bound, "origin must be below bound");
        origin.wrapping_add(self.next_int_bounded(bound.wrapping_sub(origin)))
    }

    /// `Mth.nextFloat(random, min, max)`.
    fn next_float_between(&mut self, min: f32, max: f32) -> f32 {
        if min >= max {
            min
        } else {
            self.next_float() * (max - min) + min
        }
    }

    /// `Mth.nextDouble(random, min, max)`.
    fn next_double_between(&mut self, min: f64, max: f64) -> f64 {
        if min >= max {
            min
        } else {
            self.next_double() * (max - min) + min
        }
    }

    /// `triangle(mean, spread)`: `mean + spread × (nextDouble − nextDouble)`.
    fn triangle(&mut self, mean: f64, spread: f64) -> f64 {
        let a = self.next_double();
        let b = self.next_double();
        mean + spread * (a - b)
    }
}

/// `RandomSupport.mixStafford13`.
pub const fn mix_stafford13(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// A 128-bit seed (`RandomSupport.Seed128bit`): low and high halves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Seed128 {
    /// Low half.
    pub lo: u64,
    /// High half.
    pub hi: u64,
}

impl Seed128 {
    /// `upgradeSeedTo128bitUnmixed`.
    pub const fn upgrade_unmixed(seed: i64) -> Self {
        let lo = seed.cast_unsigned() ^ SILVER_RATIO_64;
        Self {
            lo,
            hi: lo.wrapping_add(GOLDEN_RATIO_64),
        }
    }

    /// `upgradeSeedTo128bit`.
    pub const fn upgrade(seed: i64) -> Self {
        Self::upgrade_unmixed(seed).mixed()
    }

    /// `seedFromHashOf`: the MD5 of the UTF-8 string, as two big-endian longs.
    pub fn from_hash_of(text: &str) -> Self {
        let digest = md5(text.as_bytes());
        let mut lo = [0u8; 8];
        let mut hi = [0u8; 8];
        lo.copy_from_slice(&digest[..8]);
        hi.copy_from_slice(&digest[8..]);
        Self {
            lo: u64::from_be_bytes(lo),
            hi: u64::from_be_bytes(hi),
        }
    }

    /// `xor`.
    #[must_use]
    pub const fn xor(self, other: Self) -> Self {
        Self {
            lo: self.lo ^ other.lo,
            hi: self.hi ^ other.hi,
        }
    }

    /// `mixed`: both halves through [`mix_stafford13`].
    #[must_use]
    pub const fn mixed(self) -> Self {
        Self {
            lo: mix_stafford13(self.lo),
            hi: mix_stafford13(self.hi),
        }
    }
}

/// `XoroshiroRandomSource` over `Xoroshiro128PlusPlus`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Xoroshiro {
    lo: u64,
    hi: u64,
}

impl Xoroshiro {
    /// A generator from a 128-bit seed (an all-zero seed becomes vanilla's fixed non-zero one).
    pub const fn from_seed128(seed: Seed128) -> Self {
        if seed.lo == 0 && seed.hi == 0 {
            Self {
                lo: GOLDEN_RATIO_64,
                hi: SILVER_RATIO_64,
            }
        } else {
            Self {
                lo: seed.lo,
                hi: seed.hi,
            }
        }
    }

    /// `new XoroshiroRandomSource(long)`: the seed upgraded to 128 bits.
    pub const fn new(seed: i64) -> Self {
        Self::from_seed128(Seed128::upgrade(seed))
    }

    fn next_u64(&mut self) -> u64 {
        let (lo, mut hi) = (self.lo, self.hi);
        let result = lo.wrapping_add(hi).rotate_left(17).wrapping_add(lo);
        hi ^= lo;
        self.lo = lo.rotate_left(49) ^ hi ^ (hi << 21);
        self.hi = hi.rotate_left(28);
        result
    }

    fn next_bits(&mut self, bits: u32) -> u64 {
        self.next_u64() >> (64 - bits)
    }
}

impl RandomSource for Xoroshiro {
    fn next_long(&mut self) -> i64 {
        self.next_u64().cast_signed()
    }

    fn next_int(&mut self) -> i32 {
        // `(int) nextLong()`: the low 32 bits.
        #[allow(clippy::cast_possible_truncation)]
        let low = self.next_u64() as u32;
        low.cast_signed()
    }

    /// Lemire's multiply-and-reject method, as `XoroshiroRandomSource.nextInt(bound)`.
    fn next_int_bounded(&mut self, bound: i32) -> i32 {
        if bound <= 0 {
            return 0;
        }
        let bound = u64::from(bound.cast_unsigned());
        let mut product = u64::from(self.next_int().cast_unsigned()) * bound;
        let mut fraction = product & 0xFFFF_FFFF;
        if fraction < bound {
            // `Integer.remainderUnsigned(-bound, bound)`.
            let threshold = (bound.wrapping_neg() & 0xFFFF_FFFF) % bound;
            while fraction < threshold {
                product = u64::from(self.next_int().cast_unsigned()) * bound;
                fraction = product & 0xFFFF_FFFF;
            }
        }
        // The high half is below `bound`, so it fits.
        #[allow(clippy::cast_possible_truncation)]
        let value = (product >> 32) as i32;
        value
    }

    fn next_float(&mut self) -> f32 {
        // 24 bits are exact in a float.
        #[allow(clippy::cast_precision_loss)]
        let bits = self.next_bits(24) as f32;
        bits * FLOAT_UNIT
    }

    fn next_double(&mut self) -> f64 {
        // 53 bits are exact in a double.
        #[allow(clippy::cast_precision_loss)]
        let bits = self.next_bits(53) as f64;
        bits * double_unit()
    }

    /// `BitRandomSource.nextBoolean`: `next(1) != 0`.
    fn next_boolean(&mut self) -> bool {
        self.next_bits(1) != 0
    }
}

/// `LegacyRandomSource`: `java.util.Random`'s 48-bit linear congruential generator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyRandom {
    seed: u64,
    /// `nextDouble` in float arithmetic (`long * 1.110223E-16F`), as `BitRandomSource` does;
    /// see [`LegacyRandom::with_float_double`].
    float_double: bool,
    /// The second value of the last gaussian pair (`v2 * multiplier` as bits), returned by
    /// the next `nextGaussian` call, as `MarsagliaPolarGaussian` keeps it.
    gaussian_cache: u64,
    /// Whether `gaussian_cache` holds a value.
    gaussian_cached: bool,
}

const LCG_MULTIPLIER: u64 = 0x5_DEEC_E66D;
const LCG_MASK: u64 = (1 << 48) - 1;

impl LegacyRandom {
    /// `new LegacyRandomSource(seed)` (the seed is scrambled like `setSeed`).
    pub const fn new(seed: i64) -> Self {
        Self {
            seed: (seed.cast_unsigned() ^ LCG_MULTIPLIER) & LCG_MASK,
            float_double: false,
            gaussian_cache: 0,
            gaussian_cached: false,
        }
    }

    /// The same generator with `nextDouble` computed as Java does for `BitRandomSource`:
    /// `(long) * 1.110223E-16F` is a float multiplication, so the value has float precision.
    /// Off by default (the global behaviour is the double product, see known differences);
    /// the lockstep test mode turns it on.
    #[must_use]
    pub const fn with_float_double(mut self) -> Self {
        self.float_double = true;
        self
    }

    /// The 48-bit state, for the lockstep dump.
    pub const fn state(&self) -> u64 {
        self.seed
    }

    /// A generator continuing from a 48-bit state another one reached
    /// ([`LegacyRandom::state`]), without the seed scramble: a handed-over live stream
    /// (a jigsaw generation draws from the level random as it stands).
    pub const fn from_state(state: u64) -> Self {
        Self {
            seed: state & LCG_MASK,
            float_double: false,
            gaussian_cache: 0,
            gaussian_cached: false,
        }
    }

    /// Whether `nextDouble` uses the float product ([`LegacyRandom::with_float_double`]).
    pub const fn float_double(&self) -> bool {
        self.float_double
    }

    /// `next(bits)`: the top `bits` bits of the next 48-bit state.
    pub fn next(&mut self, bits: u32) -> i32 {
        self.seed = self.seed.wrapping_mul(LCG_MULTIPLIER).wrapping_add(11) & LCG_MASK;
        // `(int)(seed >> (48 - bits))`: keeps the low 32 bits.
        #[allow(clippy::cast_possible_truncation)]
        let value = (self.seed >> (48 - bits)) as u32;
        value.cast_signed()
    }
}

impl RandomSource for LegacyRandom {
    fn next_long(&mut self) -> i64 {
        let upper = i64::from(self.next(32));
        let lower = i64::from(self.next(32));
        (upper << 32).wrapping_add(lower)
    }

    fn next_int(&mut self) -> i32 {
        self.next(32)
    }

    fn next_int_bounded(&mut self, bound: i32) -> i32 {
        if bound <= 0 {
            return 0;
        }
        if bound & (bound - 1) == 0 {
            // `(int)((long) bound * next(31) >> 31)`.
            #[allow(clippy::cast_possible_truncation)]
            let value = ((i64::from(bound) * i64::from(self.next(31))) >> 31) as i32;
            return value;
        }
        loop {
            let sample = self.next(31);
            let modulo = sample % bound;
            if sample.wrapping_sub(modulo).wrapping_add(bound - 1) >= 0 {
                return modulo;
            }
        }
    }

    fn next_float(&mut self) -> f32 {
        // 24 bits are exact in a float.
        #[allow(clippy::cast_precision_loss)]
        let bits = self.next(24) as f32;
        bits * FLOAT_UNIT
    }

    fn next_double(&mut self) -> f64 {
        let upper = i64::from(self.next(26));
        let lower = i64::from(self.next(27));
        if self.float_double {
            #[allow(clippy::cast_precision_loss)]
            let product = ((upper << 27) + lower) as f32 * 1.110_223e-16_f32;
            return f64::from(product);
        }
        // 53 bits are exact in a double.
        #[allow(clippy::cast_precision_loss)]
        let combined = ((upper << 27) + lower) as f64;
        combined * double_unit()
    }

    /// `BitRandomSource.nextBoolean`: `next(1) != 0`.
    fn next_boolean(&mut self) -> bool {
        self.next(1) != 0
    }

    /// `nextGaussian` (`MarsagliaPolarGaussian`): the second value of each accepted pair
    /// is kept for the next call.
    fn next_gaussian(&mut self) -> f64 {
        if self.gaussian_cached {
            self.gaussian_cached = false;
            return f64::from_bits(self.gaussian_cache);
        }
        loop {
            let v1 = 2.0 * self.next_double() - 1.0;
            let v2 = 2.0 * self.next_double() - 1.0;
            let s = v1 * v1 + v2 * v2;
            if s < 1.0 && s != 0.0 {
                let multiplier = (-2.0 * s.ln() / s).sqrt();
                self.gaussian_cache = (v2 * multiplier).to_bits();
                self.gaussian_cached = true;
                return v1 * multiplier;
            }
        }
    }
}

/// The server's random sequences (`RandomSequences`, one store for every level): one
/// [`Xoroshiro`] per id, created
/// on first use from the seed defaults (salt 0, world seed and sequence id included,
/// until `/random reset` changes them) like
/// `RandomSequences.createSequence`.
#[derive(Debug, Clone)]
pub struct RandomSequences {
    world_seed: i64,
    salt: i32,
    include_world_seed: bool,
    include_sequence_id: bool,
    sequences: HashMap<String, Xoroshiro>,
    /// Whether the saved form may be out of date (`SavedData.isDirty`).
    dirty: bool,
}

impl RandomSequences {
    /// No sequence drawn yet, for a world with `world_seed`.
    pub fn new(world_seed: i64) -> Self {
        Self {
            world_seed,
            salt: 0,
            include_world_seed: true,
            include_sequence_id: true,
            sequences: HashMap::new(),
            dirty: false,
        }
    }

    /// The store of a world with `world_seed` from the `data` compound of its
    /// `minecraft:random_sequences` saved data (`None`: no file): the seed defaults and each
    /// sequence's two state words. An entry without them is skipped.
    pub fn from_saved(world_seed: i64, data: Option<&Compound>) -> Self {
        let mut store = Self::new(world_seed);
        let Some(data) = data else {
            return store;
        };
        let flag = |name| data.byte(name).is_none_or(|value| value != 0);
        store.salt = data.int("salt").unwrap_or(0);
        store.include_world_seed = flag("include_world_seed");
        store.include_sequence_id = flag("include_sequence_id");
        for (id, entry) in data
            .compound("sequences")
            .into_iter()
            .flat_map(Compound::iter)
        {
            let Some(&[lo, hi]) = entry
                .as_compound()
                .and_then(|entry| entry.long_array("source"))
            else {
                continue;
            };
            let state = Seed128 {
                lo: lo.cast_unsigned(),
                hi: hi.cast_unsigned(),
            };
            store
                .sequences
                .insert(id.to_owned(), Xoroshiro::from_seed128(state));
        }
        store
    }

    /// The `data` compound to save when the store was used or changed since the last call, in
    /// id order; the two flags are written only when they are not their default.
    pub fn take_changes(&mut self) -> Option<Compound> {
        if !std::mem::take(&mut self.dirty) {
            return None;
        }
        let mut data = Compound::new();
        data.insert("salt", self.salt);
        if !self.include_world_seed {
            data.insert("include_world_seed", Tag::Byte(0));
        }
        if !self.include_sequence_id {
            data.insert("include_sequence_id", Tag::Byte(0));
        }
        let mut ids: Vec<&String> = self.sequences.keys().collect();
        ids.sort_unstable();
        let mut sequences = Compound::new();
        for id in ids {
            let state = &self.sequences[id];
            let mut entry = Compound::new();
            entry.insert(
                "source",
                Tag::LongArray(vec![state.lo.cast_signed(), state.hi.cast_signed()]),
            );
            sequences.insert(id, Tag::Compound(entry));
        }
        data.insert("sequences", Tag::Compound(sequences));
        Some(data)
    }

    /// The world seed (ES: the slime chunks).
    pub const fn world_seed(&self) -> i64 {
        self.world_seed
    }

    /// The generator of sequence `id` (e.g. `minecraft:blocks/stone`), created with the
    /// current seed defaults on first use.
    pub fn get(&mut self, id: &str) -> &mut Xoroshiro {
        let (salt, include_seed, include_id) =
            (self.salt, self.include_world_seed, self.include_sequence_id);
        let world_seed = self.world_seed;
        // The caller takes the generator to draw from it.
        self.dirty = true;
        self.sequences
            .entry(id.to_owned())
            .or_insert_with(|| sequence_with(world_seed, id, salt, include_seed, include_id))
    }

    /// `RandomSequences.reset(id, worldSeed)`: recreates `id` with the current defaults.
    pub fn reset(&mut self, id: &str) {
        let (salt, include_seed, include_id) =
            (self.salt, self.include_world_seed, self.include_sequence_id);
        let world_seed = self.world_seed;
        self.dirty = true;
        self.sequences.insert(
            id.to_owned(),
            sequence_with(world_seed, id, salt, include_seed, include_id),
        );
    }

    /// `RandomSequences.reset(id, worldSeed, salt, includeWorldSeed, includeSequenceId)`:
    /// recreates `id` with the given parameters (the defaults are unchanged).
    pub fn reset_with(
        &mut self,
        id: &str,
        salt: i32,
        include_world_seed: bool,
        include_sequence_id: bool,
    ) {
        let world_seed = self.world_seed;
        self.dirty = true;
        self.sequences.insert(
            id.to_owned(),
            sequence_with(
                world_seed,
                id,
                salt,
                include_world_seed,
                include_sequence_id,
            ),
        );
    }

    /// `RandomSequences.clear`: forgets every sequence and returns how many there were
    /// (they are recreated from the defaults on next use).
    pub fn clear(&mut self) -> usize {
        let count = self.sequences.len();
        self.dirty = true;
        self.sequences.clear();
        count
    }

    /// `RandomSequences.setSeedDefaults`: the parameters new sequences are created with.
    pub fn set_defaults(&mut self, salt: i32, include_world_seed: bool, include_sequence_id: bool) {
        self.dirty = true;
        self.salt = salt;
        self.include_world_seed = include_world_seed;
        self.include_sequence_id = include_sequence_id;
    }

    /// The ids of the sequences created so far (`RandomSequences.forAllSequences`).
    pub fn ids(&self) -> Vec<String> {
        self.sequences.keys().cloned().collect()
    }
}

/// `new RandomSequence(seed, id)`: the unmixed upgrade of the seed xored with the id's hash,
/// then mixed.
pub fn sequence(world_seed: i64, id: &str) -> Xoroshiro {
    sequence_with(world_seed, id, 0, true, true)
}

/// `RandomSequences.createSequence`: the seed is the world seed (or 0) xored with the
/// salt, upgraded unmixed and xored with the id's hash when the id is included, then
/// mixed.
pub fn sequence_with(
    world_seed: i64,
    id: &str,
    salt: i32,
    include_world_seed: bool,
    include_sequence_id: bool,
) -> Xoroshiro {
    let base = (if include_world_seed { world_seed } else { 0 }) ^ i64::from(salt);
    let seed = Seed128::upgrade_unmixed(base);
    let seed = if include_sequence_id {
        seed.xor(Seed128::from_hash_of(id))
    } else {
        seed
    };
    Xoroshiro::from_seed128(seed.mixed())
}

// ---------------------------------------------------------------------------------------------
// MD5 (RFC 1321), for `seedFromHashOf`
// ---------------------------------------------------------------------------------------------

const MD5_SHIFTS: [u32; 64] = [
    7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9,
    14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10, 15,
    21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
];

/// `floor(abs(sin(i + 1)) × 2^32)`.
const MD5_K: [u32; 64] = [
    0xd76a_a478,
    0xe8c7_b756,
    0x2420_70db,
    0xc1bd_ceee,
    0xf57c_0faf,
    0x4787_c62a,
    0xa830_4613,
    0xfd46_9501,
    0x6980_98d8,
    0x8b44_f7af,
    0xffff_5bb1,
    0x895c_d7be,
    0x6b90_1122,
    0xfd98_7193,
    0xa679_438e,
    0x49b4_0821,
    0xf61e_2562,
    0xc040_b340,
    0x265e_5a51,
    0xe9b6_c7aa,
    0xd62f_105d,
    0x0244_1453,
    0xd8a1_e681,
    0xe7d3_fbc8,
    0x21e1_cde6,
    0xc337_07d6,
    0xf4d5_0d87,
    0x455a_14ed,
    0xa9e3_e905,
    0xfcef_a3f8,
    0x676f_02d9,
    0x8d2a_4c8a,
    0xfffa_3942,
    0x8771_f681,
    0x6d9d_6122,
    0xfde5_380c,
    0xa4be_ea44,
    0x4bde_cfa9,
    0xf6bb_4b60,
    0xbebf_bc70,
    0x289b_7ec6,
    0xeaa1_27fa,
    0xd4ef_3085,
    0x0488_1d05,
    0xd9d4_d039,
    0xe6db_99e5,
    0x1fa2_7cf8,
    0xc4ac_5665,
    0xf429_2244,
    0x432a_ff97,
    0xab94_23a7,
    0xfc93_a039,
    0x655b_59c3,
    0x8f0c_cc92,
    0xffef_f47d,
    0x8584_5dd1,
    0x6fa8_7e4f,
    0xfe2c_e6e0,
    0xa301_4314,
    0x4e08_11a1,
    0xf753_7e82,
    0xbd3a_f235,
    0x2ad7_d2bb,
    0xeb86_d391,
];

/// The MD5 digest of `data`.
#[allow(clippy::many_single_char_names)] // the RFC's names
pub fn md5(data: &[u8]) -> [u8; 16] {
    let mut state: [u32; 4] = [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476];
    let mut message = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_le_bytes());
    let (blocks, _) = message.as_chunks::<64>();
    for block in blocks {
        let mut words = [0u32; 16];
        let (quads, _) = block.as_chunks::<4>();
        for (word, bytes) in words.iter_mut().zip(quads) {
            *word = u32::from_le_bytes(*bytes);
        }
        let [mut a, mut b, mut c, mut d] = state;
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let rotated = a
                .wrapping_add(f)
                .wrapping_add(MD5_K[i])
                .wrapping_add(words[g])
                .rotate_left(MD5_SHIFTS[i]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(rotated);
        }
        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
    }
    let mut digest = [0u8; 16];
    let (quads, _) = digest.as_chunks_mut::<4>();
    for (out, word) in quads.iter_mut().zip(state) {
        *out = word.to_le_bytes();
    }
    digest
}

#[cfg(test)]
mod tests {
    #[test]
    fn saved_sequences_continue_where_they_were() {
        let mut store = RandomSequences::new(42);
        assert_eq!(store.take_changes(), None, "nothing drawn");
        store.set_defaults(5, false, true);
        store.get("minecraft:blocks/stone").next_long();
        let data = store.take_changes().expect("drawn");
        assert_eq!(data.int("salt"), Some(5));
        assert_eq!(data.byte("include_world_seed"), Some(0));
        assert_eq!(
            data.byte("include_sequence_id"),
            None,
            "the default is left out"
        );
        assert_eq!(store.take_changes(), None, "saved");

        let mut loaded = RandomSequences::from_saved(42, Some(&data));
        assert_eq!(loaded.take_changes(), None, "loading changes nothing");
        for id in ["minecraft:blocks/stone", "minecraft:blocks/dirt"] {
            assert_eq!(
                loaded.get(id).next_long(),
                store.get(id).next_long(),
                "{id}: the stored position, and the stored defaults for a new one"
            );
        }
    }

    use super::*;

    fn hex(bytes: &[u8]) -> String {
        use std::fmt::Write;
        bytes.iter().fold(String::new(), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
    }

    #[test]
    fn md5_matches_rfc_vectors() {
        assert_eq!(hex(&md5(b"")), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(hex(&md5(b"abc")), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(
            hex(&md5(
                b"12345678901234567890123456789012345678901234567890123456789012345678901234567890"
            )),
            "57edf4a22be3c955ac49da2e2107b67a"
        );
    }

    #[test]
    fn legacy_random_matches_java_util_random() {
        // `new java.util.Random(0)`: nextInt() = -1155484576, nextInt(10) twice = 8, 9 ...
        let mut random = LegacyRandom::new(0);
        assert_eq!(random.next_int(), -1_155_484_576);
        let mut random = LegacyRandom::new(0);
        assert_eq!(random.next_int_bounded(10), 0);
        assert_eq!(random.next_int_bounded(10), 8);
        assert_eq!(random.next_int_bounded(10), 9);
        // `new java.util.Random(42).nextLong()`.
        let mut random = LegacyRandom::new(42);
        assert_eq!(random.next_long(), -5_025_562_857_975_149_833);
    }

    #[test]
    fn legacy_gaussian_matches_java_util_random() {
        // `new java.util.Random(42).nextGaussian()` twice: the second value comes from the
        // kept pair, so the two draws consume one accepted polar pair.
        let mut random = LegacyRandom::new(42);
        assert!((random.next_gaussian() - 1.141_905_315_473_054_7).abs() < 1e-15);
        let second = random.next_gaussian();
        assert!(second.is_finite(), "{second}");
        // A fresh stream draws the same pair again.
        let mut again = LegacyRandom::new(42);
        assert!((again.next_gaussian() - 1.141_905_315_473_054_7).abs() < 1e-15);
        assert_eq!(again.next_gaussian(), second);
    }

    #[test]
    fn from_state_continues_the_stream() {
        // A generator rebuilt from another one's state (the float-double switch
        // carried over by the caller) draws what the first one would have drawn.
        let mut first = LegacyRandom::new(42).with_float_double();
        let _ = first.next_long();
        let _ = first.next_int_bounded(100);
        let mut continued = LegacyRandom::from_state(first.state()).with_float_double();
        assert!(continued.float_double());
        for _ in 0..8 {
            assert_eq!(continued.next_long(), first.next_long());
            assert_eq!(continued.next_int_bounded(10), first.next_int_bounded(10));
            assert_eq!(continued.next_double(), first.next_double());
        }
        assert!(!LegacyRandom::from_state(0).float_double());
    }

    #[test]
    fn xoroshiro_seeding_and_draws_are_deterministic() {
        // Zero 128-bit seeds are replaced like vanilla.
        let mut zero = Xoroshiro::from_seed128(Seed128 { lo: 0, hi: 0 });
        let mut fixed = Xoroshiro::from_seed128(Seed128 {
            lo: GOLDEN_RATIO_64,
            hi: SILVER_RATIO_64,
        });
        assert_eq!(zero.next_long(), fixed.next_long());
        // Hand-computed first output for lo = 1, hi = 2: rotl(3, 17) + 1.
        let mut small = Xoroshiro::from_seed128(Seed128 { lo: 1, hi: 2 });
        assert_eq!(small.next_long(), (3i64 << 17) + 1);
        let mut a = sequence(1234, "minecraft:blocks/stone");
        let mut b = sequence(1234, "minecraft:blocks/stone");
        let mut c = sequence(1234, "minecraft:blocks/dirt");
        let first = a.next_long();
        assert_eq!(first, b.next_long());
        assert_ne!(first, c.next_long());
    }

    #[test]
    fn bounded_draws_stay_in_range_and_cover_it() {
        let mut xoroshiro = Xoroshiro::new(7);
        let mut legacy = LegacyRandom::new(7);
        let mut seen = [[false; 7]; 2];
        for _ in 0..1000 {
            let a = xoroshiro.next_int_bounded(7);
            let b = legacy.next_int_bounded(7);
            seen[0][usize::try_from(a).unwrap()] = true;
            seen[1][usize::try_from(b).unwrap()] = true;
            let f = xoroshiro.next_float();
            assert!((0.0..1.0).contains(&f));
            let d = legacy.next_double();
            assert!((0.0..1.0).contains(&d));
        }
        assert!(seen.iter().all(|s| s.iter().all(|&x| x)));
        assert_eq!(xoroshiro.next_int_in_range(3, 3), 3);
        assert_eq!(xoroshiro.next_int_in_range(5, 1), 5);
    }

    #[test]
    fn range_forms_take_their_draws_only_where_the_official_ones_do() {
        // Seeded values come from `LegacyRandom::new(0)`: its first three
        // bounded draws of 10 are 0, 8 and 9 (see the vector test above).
        // The form that returns `min` when `min >= max` takes no draw, so
        // the bounded draw after it is still the first one.
        let mut random = LegacyRandom::new(0);
        assert_eq!(random.next_int_in_range(3, 3), 3);
        assert_eq!(random.next_int_bounded(10), 0);
        let mut random = LegacyRandom::new(0);
        assert_eq!(random.next_int_in_range(5, 1), 5);
        assert_eq!(random.next_int_bounded(10), 0);
        // The always-draw form takes its one draw even at a single value,
        // so the bounded draw after it is the second one.
        let mut random = LegacyRandom::new(0);
        assert_eq!(random.next_int_between_inclusive(3, 3), 3);
        assert_eq!(random.next_int_bounded(10), 8);
        // With room to spare both forms take the same single draw.
        assert_eq!(LegacyRandom::new(0).next_int_in_range(5, 14), 5);
        assert_eq!(LegacyRandom::new(0).next_int_between_inclusive(5, 14), 5);
        assert_eq!(LegacyRandom::new(0).next_int_between_inclusive(0, 9), 0);
        // The half-open form draws from the span alone, bound excluded:
        // both seeded draws below are the first bounded draw of 10 and 5.
        assert_eq!(LegacyRandom::new(0).next_int_origin_bound(5, 15), 5);
        assert_eq!(LegacyRandom::new(0).next_int_origin_bound(7, 12), 7);
    }

    #[test]
    #[should_panic(expected = "origin must be below bound")]
    fn origin_bound_rejects_an_empty_span() {
        let mut random = LegacyRandom::new(0);
        random.next_int_origin_bound(5, 5);
    }

    #[test]
    #[should_panic(expected = "origin must be below bound")]
    fn origin_bound_rejects_an_inverted_span() {
        let mut random = LegacyRandom::new(0);
        random.next_int_origin_bound(6, 5);
    }
}
