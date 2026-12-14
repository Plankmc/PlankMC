//! Structure placement (`StructurePlacement.isStructureChunk`): `random_spread` regions with
//! linear or triangular spread, stronghold rings, the four frequency reductions and exclusion
//! zones.
//!
//! A chunk is a structure chunk of a set when the set's placement picks it
//! (`isPlacementChunk`), the frequency reduction keeps it (`applyAdditionalChunkRestrictions`)
//! and no exclusion zone forbids it (`applyInteractionsWithOtherStructures`), in that order.
//! Plank uses the data salts, which are Paper's defaults (its `seed-*` world options).

use plank_game::loot::random::RandomSource;
use plank_types::ChunkPos;

use super::StructureEnv;
use super::rings::RingCache;
use super::types::{
    FrequencyReduction, PlacementCommon, SpreadType, StructurePlacement, StructureSet,
};
use super::{large_feature_random, large_feature_random_with_salt};
use crate::random::Random;

/// The fixed salt of `legacy_type_2` (buried treasure), vanilla's
/// `HIGHLY_ARBITRARY_RANDOM_SALT`.
pub const LEGACY_TYPE_2_SALT: i32 = 10_387_320;

/// `RandomSpreadType.evaluate`: an offset in `0..limit`.
#[allow(
    clippy::manual_midpoint,
    reason = "both draws are in 0..limit, as in vanilla"
)]
pub fn evaluate_spread(spread_type: SpreadType, random: &mut Random, limit: i32) -> i32 {
    match spread_type {
        SpreadType::Linear => random.next_int_bounded(limit),
        SpreadType::Triangular => {
            (random.next_int_bounded(limit) + random.next_int_bounded(limit)) / 2
        }
    }
}

/// `RandomSpreadStructurePlacement.getPotentialStructureChunk`: the one chunk of the
/// `spacing`-sized region holding (`chunk_x`, `chunk_z`) that may hold a start.
pub fn potential_structure_chunk(
    seed: i64,
    spacing: i32,
    separation: i32,
    spread_type: SpreadType,
    salt: i32,
    chunk_x: i32,
    chunk_z: i32,
) -> ChunkPos {
    let region_x = chunk_x.div_euclid(spacing);
    let region_z = chunk_z.div_euclid(spacing);
    let mut random = large_feature_random_with_salt(seed, region_x, region_z, salt);
    let limit = spacing - separation;
    let spread_x = evaluate_spread(spread_type, &mut random, limit);
    let spread_z = evaluate_spread(spread_type, &mut random, limit);
    ChunkPos::new(
        region_x.wrapping_mul(spacing).wrapping_add(spread_x),
        region_z.wrapping_mul(spacing).wrapping_add(spread_z),
    )
}

/// `FrequencyReductionMethod.shouldGenerate`: whether the reduction keeps the candidate
/// chunk (`chunk_x`, `chunk_z`) with `probability`.
pub fn frequency_reduction_keeps(
    method: FrequencyReduction,
    seed: i64,
    salt: i32,
    chunk_x: i32,
    chunk_z: i32,
    probability: f32,
) -> bool {
    match method {
        // Vanilla passes the salt and the chunk coordinates shifted by one argument: the salt
        // is the "x", the chunk x the "z" and the chunk z the salt.
        FrequencyReduction::Default => {
            large_feature_random_with_salt(seed, salt, chunk_x, chunk_z).next_float() < probability
        }
        // `legacyPillagerOutpostReducer`.
        FrequencyReduction::LegacyType1 => {
            let region_x = chunk_x >> 4;
            let region_z = chunk_z >> 4;
            let mut random = Random::legacy(i64::from(region_x ^ (region_z << 4)) ^ seed);
            random.next_int();
            #[allow(clippy::cast_possible_truncation, reason = "Java's (int) cast")]
            let bound = (1.0f32 / probability) as i32;
            random.next_int_bounded(bound) == 0
        }
        // `legacyArbitrarySaltProbabilityReducer`.
        FrequencyReduction::LegacyType2 => {
            large_feature_random_with_salt(seed, chunk_x, chunk_z, LEGACY_TYPE_2_SALT).next_float()
                < probability
        }
        // `legacyProbabilityReducerWithDouble`.
        FrequencyReduction::LegacyType3 => {
            large_feature_random(seed, ChunkPos::new(chunk_x, chunk_z)).next_double()
                < f64::from(probability)
        }
    }
}

/// `applyAdditionalChunkRestrictions`: a frequency below 1 thins the candidates with the
/// placement's reduction method.
pub fn passes_frequency(common: &PlacementCommon, seed: i64, chunk_x: i32, chunk_z: i32) -> bool {
    common.frequency >= 1.0
        || frequency_reduction_keeps(
            common.frequency_reduction,
            seed,
            common.salt,
            chunk_x,
            chunk_z,
            common.frequency,
        )
}

/// What placement decisions read (`ChunkGeneratorStructureState`): the seed, the registry
/// (for exclusion zones) and the stronghold rings, through the generator's [`StructureEnv`].
#[derive(Clone, Copy)]
pub struct PlacementState<'s> {
    /// The generator's data.
    pub env: StructureEnv<'s>,
    rings: &'s RingCache,
}

impl std::fmt::Debug for PlacementState<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PlacementState")
            .field("seed", &self.env.seed)
            .finish_non_exhaustive()
    }
}

impl<'s> PlacementState<'s> {
    /// Placement over `env`, with ring positions from (and cached in) `rings`.
    pub const fn new(env: StructureEnv<'s>, rings: &'s RingCache) -> Self {
        Self { env, rings }
    }

    /// The ring cache.
    pub const fn rings(&self) -> &'s RingCache {
        self.rings
    }

    /// `isStructureChunk(state, x, z)` for `set`.
    pub fn is_structure_chunk(&self, set: &StructureSet, chunk_x: i32, chunk_z: i32) -> bool {
        let common = set.placement.common();
        self.is_placement_chunk(set, chunk_x, chunk_z)
            && passes_frequency(common, self.env.seed, chunk_x, chunk_z)
            && common.exclusion_zone.as_ref().is_none_or(|zone| {
                self.env
                    .registry
                    .sets()
                    .get(zone.other_index)
                    .is_none_or(|other| {
                        !self.has_structure_chunk_in_range(
                            other,
                            chunk_x,
                            chunk_z,
                            zone.chunk_count,
                        )
                    })
            })
    }

    /// `isPlacementChunk`: the placement's own choice, before frequency and exclusion.
    pub fn is_placement_chunk(&self, set: &StructureSet, chunk_x: i32, chunk_z: i32) -> bool {
        match &set.placement {
            StructurePlacement::RandomSpread {
                common,
                spacing,
                separation,
                spread_type,
            } => {
                potential_structure_chunk(
                    self.env.seed,
                    *spacing,
                    *separation,
                    *spread_type,
                    common.salt,
                    chunk_x,
                    chunk_z,
                ) == ChunkPos::new(chunk_x, chunk_z)
            }
            StructurePlacement::ConcentricRings { .. } => self
                .rings
                .positions(&self.env, set)
                .is_some_and(|rings| rings.contains(ChunkPos::new(chunk_x, chunk_z))),
        }
    }

    /// `hasStructureChunkInRange`: whether any chunk within `range` chunks (a square) of
    /// (`chunk_x`, `chunk_z`) is a structure chunk of `set`.
    pub fn has_structure_chunk_in_range(
        &self,
        set: &StructureSet,
        chunk_x: i32,
        chunk_z: i32,
        range: i32,
    ) -> bool {
        (chunk_x - range..=chunk_x + range).any(|test_x| {
            (chunk_z - range..=chunk_z + range)
                .any(|test_z| self.is_structure_chunk(set, test_x, test_z))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn potential_chunk_stays_inside_its_region() {
        plank_mojang::testing::install_templates().expect("official server jar");
        for (x, z) in [(0, 0), (-1, -1), (33, -34), (-100, 77)] {
            let chunk = potential_structure_chunk(42, 34, 8, SpreadType::Linear, 10_387_312, x, z);
            assert_eq!(chunk.x.div_euclid(34), x.div_euclid(34));
            assert_eq!(chunk.z.div_euclid(34), z.div_euclid(34));
            assert!(chunk.x.rem_euclid(34) < 26 && chunk.z.rem_euclid(34) < 26);
        }
    }

    #[test]
    #[allow(clippy::manual_midpoint)]
    fn potential_chunk_matches_the_region_random() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let seed = 1234;
        let mut random = large_feature_random_with_salt(seed, -1, 2, 10_387_313);
        let x = (random.next_int_bounded(27) + random.next_int_bounded(27)) / 2;
        let z = (random.next_int_bounded(27) + random.next_int_bounded(27)) / 2;
        assert_eq!(
            potential_structure_chunk(seed, 32, 5, SpreadType::Triangular, 10_387_313, -5, 70),
            ChunkPos::new(-32 + x, 64 + z)
        );
    }

    #[test]
    fn legacy_type_1_keeps_one_in_five() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let kept = (0..4096)
            .filter(|i| {
                frequency_reduction_keeps(
                    FrequencyReduction::LegacyType1,
                    7,
                    0,
                    (i % 64) * 32,
                    (i / 64) * 32,
                    0.2,
                )
            })
            .count();
        assert!((600..1050).contains(&kept), "{kept}");
    }
}
