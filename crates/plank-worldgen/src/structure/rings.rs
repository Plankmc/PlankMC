//! Stronghold rings (`concentric_rings`): the ring positions of a world, computed once per
//! generator through a biome search (`ChunkGeneratorStructureState.generateRingPositions`).
//!
//! The positions depend only on the seed, the placement and the biome source. Vanilla runs
//! the 128 biome searches asynchronously, but each search has its own random (forked from the
//! ring random in a fixed order), so the result is deterministic. Plank runs them on scoped
//! threads with the same forks.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};

use plank_game::loot::random::RandomSource;
use plank_types::{BlockPos, ChunkPos};

use super::StructureEnv;
use super::types::{BiomeSet, StructurePlacement, StructureSet};
use crate::random::Random;

/// The radius in blocks of the biome search around each initial ring position.
const SEARCH_RADIUS: i32 = 112;

/// The ring positions of one `concentric_rings` set, in generation order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RingPositions {
    positions: Vec<ChunkPos>,
    lookup: HashSet<ChunkPos>,
}

impl RingPositions {
    /// Ring positions in generation order.
    pub fn new(positions: Vec<ChunkPos>) -> Self {
        let lookup = positions.iter().copied().collect();
        Self { positions, lookup }
    }

    /// The positions, in generation order (`getRingPositionsFor`).
    pub fn positions(&self) -> &[ChunkPos] {
        &self.positions
    }

    /// Whether `chunk` is one of the positions.
    pub fn contains(&self, chunk: ChunkPos) -> bool {
        self.lookup.contains(&chunk)
    }
}

/// A set's positions, filled once (`None` when the set has no ring positions).
type RingCell = Arc<OnceLock<Option<Arc<RingPositions>>>>;

/// The ring positions of every `concentric_rings` set, computed on first use and kept for the
/// generator's lifetime. Thread safe: the first thread computes a set's positions, the others
/// wait for it.
#[derive(Debug, Default)]
pub struct RingCache {
    sets: Mutex<HashMap<usize, RingCell>>,
    /// The seed of the ring random when it is not the level seed (flat worlds use 0).
    seed: Option<i64>,
}

impl RingCache {
    /// An empty cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// An empty cache whose rings use `seed` in place of the level seed
    /// (`ChunkGeneratorStructureState.createForFlat` passes 0).
    pub fn with_seed(seed: i64) -> Self {
        Self {
            sets: Mutex::default(),
            seed: Some(seed),
        }
    }

    /// The ring positions of `set` (`getRingPositionsFor`), computing them on first use;
    /// `None` when the set does not use concentric rings or has no structure whose biomes the
    /// biome source can produce (vanilla keeps no positions for it).
    pub fn positions(
        &self,
        env: &StructureEnv<'_>,
        set: &StructureSet,
    ) -> Option<Arc<RingPositions>> {
        let StructurePlacement::ConcentricRings {
            distance,
            spread,
            count,
            preferred_biomes,
            ..
        } = &set.placement
        else {
            return None;
        };
        let cell = match self.sets.lock() {
            Ok(mut sets) => Arc::clone(sets.entry(set.index).or_default()),
            Err(_) => Arc::new(OnceLock::new()),
        };
        cell.get_or_init(|| {
            let possible = env.biomes.possible_biomes();
            let placeable = set.structures.iter().any(|entry| {
                entry
                    .structure
                    .biomes
                    .ids()
                    .iter()
                    .any(|biome| possible.contains(biome))
            });
            placeable.then(|| {
                Arc::new(RingPositions::new(ring_positions(
                    env,
                    self.seed.unwrap_or(env.seed),
                    *distance,
                    *spread,
                    *count,
                    preferred_biomes,
                )))
            })
        })
        .clone()
    }
}

/// One initial ring position and the random its biome search uses.
struct RingCandidate {
    x: i32,
    z: i32,
    random: Random,
}

/// `generateRingPositions`: `count` chunk positions on concentric rings around the origin,
/// each moved to a preferred biome near it when the search finds one. `rings_seed` is the
/// level seed for normal worlds.
pub fn ring_positions(
    env: &StructureEnv<'_>,
    rings_seed: i64,
    distance: i32,
    spread: i32,
    count: i32,
    preferred_biomes: &BiomeSet,
) -> Vec<ChunkPos> {
    let candidates = ring_candidates(rings_seed, distance, spread, count);
    let search = |candidate: &mut RingCandidate| -> ChunkPos {
        find_biome_horizontal(
            env,
            (candidate.x << 4) + 8,
            0,
            (candidate.z << 4) + 8,
            SEARCH_RADIUS,
            1,
            |biome| preferred_biomes.contains(biome),
            &mut candidate.random,
            false,
        )
        .map_or(ChunkPos::new(candidate.x, candidate.z), |pos| {
            ChunkPos::new(pos.x >> 4, pos.z >> 4)
        })
    };
    let mut candidates = candidates;
    let threads = std::thread::available_parallelism()
        .map_or(1, std::num::NonZeroUsize::get)
        .clamp(1, 16);
    if threads == 1 || candidates.len() < 2 {
        return candidates.iter_mut().map(search).collect();
    }
    let chunk_size = candidates.len().div_ceil(threads);
    let mut results = vec![ChunkPos::new(0, 0); candidates.len()];
    std::thread::scope(|scope| {
        for (inputs, outputs) in candidates
            .chunks_mut(chunk_size)
            .zip(results.chunks_mut(chunk_size))
        {
            let search = &search;
            scope.spawn(move || {
                for (candidate, output) in inputs.iter_mut().zip(outputs.iter_mut()) {
                    *output = search(candidate);
                }
            });
        }
    });
    results
}

/// The initial ring positions and the forked search randoms, drawn in vanilla's order from a
/// legacy random seeded with `rings_seed`.
fn ring_candidates(rings_seed: i64, distance: i32, spread: i32, count: i32) -> Vec<RingCandidate> {
    let count = count.max(0);
    let mut candidates = Vec::with_capacity(usize::try_from(count).unwrap_or(0));
    if count == 0 {
        return candidates;
    }
    let mut random = Random::legacy(rings_seed);
    let mut angle = random.next_double() * std::f64::consts::PI * 2.0;
    let mut spread = spread;
    let mut position_in_circle = 0;
    let mut circle = 0;
    for i in 0..count {
        let base = 4i32
            .wrapping_mul(distance)
            .wrapping_add(distance.wrapping_mul(circle).wrapping_mul(6));
        let dist = f64::from(base) + (random.next_double() - 0.5) * (f64::from(distance) * 2.5);
        let x = java_round(angle.cos() * dist);
        let z = java_round(angle.sin() * dist);
        let search_random = random.fork();
        candidates.push(RingCandidate {
            x,
            z,
            random: search_random,
        });
        angle += (std::f64::consts::PI * 2.0) / f64::from(spread);
        position_in_circle += 1;
        if position_in_circle == spread {
            circle += 1;
            position_in_circle = 0;
            spread += 2 * spread / (circle + 1);
            spread = spread.min(count - i);
            angle += random.next_double() * std::f64::consts::PI * 2.0;
        }
    }
    candidates
}

/// `(int) Math.round(value)`: rounds half up (towards positive infinity), saturating to a
/// `long` and then wrapping to an `int` like the Java cast chain.
#[allow(
    clippy::cast_possible_truncation,
    reason = "Java's (int) cast of the long Math.round returns"
)]
fn java_round(value: f64) -> i32 {
    if value.is_nan() {
        return 0;
    }
    let floor = value.floor();
    // value - floor is exact for every finite double, so this is Java's half-up rule.
    let rounded = if value - floor >= 0.5 {
        floor + 1.0
    } else {
        floor
    };
    // `as i64` saturates like Java's double-to-long conversion; the int cast wraps.
    (rounded as i64) as i32
}

/// `BiomeSource.findBiomeHorizontal`: scans the noise biomes at quart height `y >> 2` in the
/// square of `radius` blocks around (`x`, `z`), in steps of `skip_steps` quarts. With
/// `find_closest` it walks rings outwards and returns the first match; otherwise it scans the
/// whole square (rows by z, then x) and keeps a uniformly random match (reservoir sampling
/// with `random`). The result is the matching quart's block corner at height `y`.
///
/// A fixed biome source answers without scanning (`FixedBiomeSource.findBiomeHorizontal`):
/// when its biome is allowed, the origin itself with `find_closest`, otherwise a random block
/// of the square (x, then z, each `nextInt(2 * radius + 1)` from the square's corner).
#[allow(
    clippy::too_many_arguments,
    reason = "mirrors the vanilla search signature"
)]
pub fn find_biome_horizontal(
    env: &StructureEnv<'_>,
    x: i32,
    y: i32,
    z: i32,
    radius: i32,
    skip_steps: i32,
    allowed: impl Fn(u32) -> bool,
    random: &mut Random,
    find_closest: bool,
) -> Option<BlockPos> {
    if let crate::biome::BiomeSource::Fixed(biome) = env.biomes {
        if !allowed(*biome) {
            return None;
        }
        if find_closest {
            return Some(BlockPos::new(x, y, z));
        }
        let span = radius * 2 + 1;
        let found_x = x - radius + random.next_int_bounded(span);
        let found_z = z - radius + random.next_int_bounded(span);
        return Some(BlockPos::new(found_x, y, found_z));
    }
    let center_x = x >> 2;
    let center_z = z >> 2;
    let noise_radius = radius >> 2;
    let noise_y = y >> 2;
    let step = skip_steps.max(1);
    let mut result = None;
    let mut found = 0;
    let mut current_radius = if find_closest { 0 } else { noise_radius };
    while current_radius <= noise_radius {
        let mut dz = -current_radius;
        while dz <= current_radius {
            let z_edge = dz.abs() == current_radius;
            let mut dx = -current_radius;
            while dx <= current_radius {
                let x_edge = dx.abs() == current_radius;
                if !find_closest || x_edge || z_edge {
                    let noise_x = center_x + dx;
                    let noise_z = center_z + dz;
                    if allowed(env.noise_biome(noise_x, noise_y, noise_z)) {
                        if result.is_none() || random.next_int_bounded(found + 1) == 0 {
                            let pos = BlockPos::new(noise_x << 2, y, noise_z << 2);
                            if find_closest {
                                return Some(pos);
                            }
                            result = Some(pos);
                        }
                        found += 1;
                    }
                }
                dx += step;
            }
            dz += step;
        }
        current_radius += step;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn java_round_rounds_half_up() {
        plank_mojang::testing::install_templates().expect("official server jar");
        assert_eq!(java_round(2.5), 3);
        assert_eq!(java_round(-2.5), -2);
        assert_eq!(java_round(-2.6), -3);
        assert_eq!(java_round(0.499_999_999_999_999_94), 0);
        assert_eq!(java_round(-0.5), 0);
        assert_eq!(java_round(f64::NAN), 0);
    }

    /// FNV-1a over the packed positions, in generation order.
    fn positions_hash(positions: &[ChunkPos]) -> u64 {
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for pos in positions {
            for byte in pos.x.to_le_bytes().into_iter().chain(pos.z.to_le_bytes()) {
                hash ^= u64::from(byte);
                hash = hash.wrapping_mul(0x100_0000_01b3);
            }
        }
        hash
    }

    /// The (set id, positions hash) of every concentric-ring set of a synchronous
    /// overworld generator for `seed`, under the calling thread's version selection.
    fn synchronous_ring_hashes(seed: i64) -> Vec<(String, u64)> {
        use crate::pipeline::OverworldGenerator;
        let generator = OverworldGenerator::new(seed).unwrap().with_structures(true);
        let env = generator.structure_env();
        let sets: Vec<&StructureSet> = env
            .registry
            .sets()
            .iter()
            .filter(|set| matches!(set.placement, StructurePlacement::ConcentricRings { .. }))
            .collect();
        assert!(!sets.is_empty(), "seed {seed}: no ring set");
        let mut hashes = Vec::new();
        for set in sets {
            let StructurePlacement::ConcentricRings { count, .. } = set.placement else {
                unreachable!("filtered above");
            };
            let positions = generator
                .structure_starts()
                .rings()
                .positions(&env, set)
                .unwrap_or_else(|| panic!("seed {seed}: no positions"))
                .positions()
                .to_vec();
            assert_eq!(
                positions.len(),
                usize::try_from(count).unwrap(),
                "seed {seed} set {}",
                set.id
            );
            hashes.push((set.id.clone(), positions_hash(&positions)));
        }
        hashes
    }

    /// The ring positions of every concentric-ring set are pinned per seed and version:
    /// the hash of the positions in generation order, as the synchronous computation
    /// produces them today. Starting the computation in the background, on another thread
    /// or at another time, must not change them (each candidate keeps the random forked
    /// for it in ring order).
    #[test]
    fn ring_positions_are_pinned_per_seed_and_version() {
        plank_mojang::testing::install_templates().expect("official server jar");
        use plank_data::GameVersion;
        const SEEDS: [i64; 3] = [0, 1_234_567_890, -987_654_321];
        const EXPECTED_26_3: [u64; 3] = [
            0x96b6_488d_a452_29e0,
            0xcd17_e413_69ae_303a,
            0x4ff8_a76f_8cab_f94e,
        ];
        const EXPECTED_26_4: [u64; 3] = [
            0x110e_51ab_d02a_2ddd,
            0x4f5f_5f01_68cd_f3d8,
            0xcb42_a618_f79d_7dac,
        ];
        let mut actual = Vec::new();
        for version in [GameVersion::V26_3, GameVersion::V26_4] {
            let hashes = plank_data::game_data::with_version(version, || {
                let mut all = Vec::new();
                for &seed in &SEEDS {
                    for (set_id, hash) in synchronous_ring_hashes(seed) {
                        all.push((seed, set_id, hash));
                    }
                }
                all
            });
            actual.push((version, hashes));
        }
        let mut mismatches = Vec::new();
        for (version, expected) in [
            (GameVersion::V26_3, EXPECTED_26_3),
            (GameVersion::V26_4, EXPECTED_26_4),
        ] {
            let hashes = &actual
                .iter()
                .find(|(known, _)| *known == version)
                .expect("both versions measured")
                .1;
            assert_eq!(hashes.len(), SEEDS.len(), "{version:?}: one entry per seed");
            for ((seed, set_id, got), want) in hashes.iter().zip(expected.iter()) {
                if got != want {
                    mismatches.push(format!(
                        "{version:?} seed {seed} set {set_id} hash {got:#018x} want {want:#018x}"
                    ));
                }
            }
        }
        assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
    }

    /// Ring positions started in the background equal the synchronous ones, pinned
    /// hash included, whichever thread joins them and whenever: each candidate keeps
    /// the random forked for it, so neither the computing thread nor the join time
    /// can change the result.
    #[test]
    fn rings_started_in_background_match_the_pinned_positions() {
        plank_mojang::testing::install_templates().expect("official server jar");
        use crate::pipeline::{GeneratorSpec, NoiseChunkGenerator};
        use plank_data::GameVersion;
        use std::sync::Arc;
        // (seed, hash 26.3, hash 26.4) for the first two pinned seeds.
        let cases = [
            (0, 0x96b6_488d_a452_29e0u64, 0x110e_51ab_d02a_2ddd),
            (1_234_567_890, 0xcd17_e413_69ae_303a, 0x4f5f_5f01_68cd_f3d8),
        ];
        for (version, hashes) in [
            (GameVersion::V26_3, [cases[0].1, cases[1].1]),
            (GameVersion::V26_4, [cases[0].2, cases[1].2]),
        ] {
            plank_data::game_data::with_version(version, || {
                for ((seed, _, _), want) in cases.into_iter().zip(hashes.iter()) {
                    // The synchronous reference, on this thread.
                    let synchronous = synchronous_ring_hashes(seed);
                    assert_eq!(synchronous.len(), 1, "{version:?} seed {seed}");
                    let (set_id, sync_hash) = &synchronous[0];
                    assert_eq!(sync_hash, want, "{version:?} seed {seed} set {set_id}");

                    // The same generator, with the searches started in the background
                    // and joined here, possibly before they ran at all.
                    let generator = Arc::new(
                        NoiseChunkGenerator::new(seed, GeneratorSpec::overworld().unwrap())
                            .unwrap()
                            .with_structures(true),
                    );
                    generator.start_rings_in_background();
                    let env = generator.structure_env();
                    let set = env
                        .registry
                        .sets()
                        .iter()
                        .find(|set| {
                            matches!(set.placement, StructurePlacement::ConcentricRings { .. })
                        })
                        .expect("a ring set");
                    let joined = generator
                        .structure_starts()
                        .rings()
                        .positions(&env, set)
                        .expect("ring positions")
                        .positions()
                        .to_vec();
                    assert_eq!(positions_hash(&joined), *want, "{version:?} seed {seed}");
                    // A second join, after the background work certainly finished,
                    // reads the same cached positions.
                    let again = generator
                        .structure_starts()
                        .rings()
                        .positions(&env, set)
                        .expect("ring positions")
                        .positions()
                        .to_vec();
                    assert_eq!(again, joined, "{version:?} seed {seed}");
                }
            });
        }
    }

    #[test]
    fn ring_spread_grows_per_circle() {
        plank_mojang::testing::install_templates().expect("official server jar");
        // 128 strongholds with spread 3: circles of 3, 6, 10, 15, 21, 28, 36 and the last 9.
        let candidates = ring_candidates(0, 32, 3, 128);
        assert_eq!(candidates.len(), 128);
        let first = &candidates[0];
        let radius = f64::from(first.x).hypot(f64::from(first.z));
        // 4 * distance +- 1.25 * distance.
        assert!((88.0..=168.0).contains(&radius), "{radius}");
        let last = &candidates[127];
        let radius = f64::from(last.x).hypot(f64::from(last.z));
        // The eighth circle: 4 * 32 + 7 * 6 * 32 = 1472 +- 40.
        assert!((1430.0..=1514.0).contains(&radius), "{radius}");
    }
}
