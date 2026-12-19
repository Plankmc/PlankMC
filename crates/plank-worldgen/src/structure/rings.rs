//! Stronghold rings (`concentric_rings`): the ring positions of a world, computed once per
//! generator through a biome search (`ChunkGeneratorStructureState.generateRingPositions`).
//!
//! The positions depend only on the seed, the placement and the biome source. Vanilla runs
//! the 128 biome searches asynchronously, but each search has its own random (forked from the
//! ring random in a fixed order), so the result is deterministic. Plank runs them on scoped
//! threads with the same forks.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};

use plank_game::loot::random::RandomSource;
use plank_types::{BlockPos, ChunkPos};

use super::StructureEnv;
use super::types::{BiomeSet, StructurePlacement, StructureSet};
use crate::biome::BiomeSource;
use crate::density::{DensityCompiler, NoiseRouter};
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

/// Ring positions computed in the background before the generator that will use them
/// existed ([`prefetch_rings`]): the shared result a [`RingCache`] joins on when it is
/// asked for a set's positions. The computation is the same one first use runs, from
/// the same seed, settings and biome source, so the positions are identical whichever
/// computation (prefetch or first use) a set's positions come from.
#[derive(Debug, Clone)]
pub struct PrefetchedRings {
    inner: Arc<PrefetchedInner>,
}

#[derive(Debug)]
struct PrefetchedInner {
    results: Mutex<Option<HashMap<usize, Option<Arc<RingPositions>>>>>,
    ready: Condvar,
}

impl PrefetchedRings {
    /// A pending prefetch, to be completed by [`Self::complete`].
    fn pending() -> Self {
        Self {
            inner: Arc::new(PrefetchedInner {
                results: Mutex::new(None),
                ready: Condvar::new(),
            }),
        }
    }

    /// Publishes the computed positions (keyed by set index) and wakes the joiners.
    fn complete(&self, results: HashMap<usize, Option<Arc<RingPositions>>>) {
        let mut held = self
            .inner
            .results
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *held = Some(results);
        drop(held);
        self.inner.ready.notify_all();
    }

    /// The computed positions by set index, waiting until the background computation
    /// publishes them.
    fn wait_results(&self) -> HashMap<usize, Option<Arc<RingPositions>>> {
        let mut held: MutexGuard<'_, Option<HashMap<usize, Option<Arc<RingPositions>>>>> = self
            .inner
            .results
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        while held.is_none() {
            held = self
                .inner
                .ready
                .wait(held)
                .unwrap_or_else(PoisonError::into_inner);
        }
        held.clone().unwrap_or_default()
    }
}

/// The ring positions of every `concentric_rings` set, computed on first use and kept for the
/// generator's lifetime. Thread safe: the first thread computes a set's positions, the others
/// wait for it.
#[derive(Debug, Default)]
pub struct RingCache {
    sets: Mutex<HashMap<usize, RingCell>>,
    /// The seed of the ring random when it is not the level seed (flat worlds use 0).
    seed: Option<i64>,
    /// Positions started before this cache existed ([`prefetch_rings`]), joined on
    /// first use in place of computing them here.
    prefetched: Option<PrefetchedRings>,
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
            prefetched: None,
        }
    }

    /// Uses `prefetched` (started from the same seed, settings and biome source this
    /// cache will read) for every set's positions, joining it on first use instead of
    /// computing here. Call it before the generator generates anything.
    pub fn install_prefetched(&mut self, prefetched: PrefetchedRings) {
        self.prefetched = Some(prefetched);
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
            // Positions prefetched before this generator existed join here: the same
            // result the computation below would produce for this set.
            if let Some(prefetched) = &self.prefetched
                && let Some(result) = prefetched.wait_results().get(&set.index)
            {
                return result.clone();
            }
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

/// Starts computing the ring positions of every `concentric_rings` set in the
/// background, from the owned inputs alone: the world `seed` (the ring random's seed
/// and the compiled settings' seed), the noise settings id and the biome source. A
/// generator needs more than these to exist (its feature and structure tables are
/// compiled from the downloaded game assets), but the searches read nothing else, so
/// they can overlap that asset preparation; the generator built afterwards installs
/// the result ([`RingCache::install_prefetched`]) and joins it where a placement
/// first needs a set. The computation and its forked randoms are
/// [`RingCache::positions`]'s, so the positions are identical either way; a set with
/// no structure the biome source can produce maps to `None`, as first use would
/// cache. Returns `Err` only when the background thread cannot be started (the
/// caller then simply computes on first use, as before).
pub fn prefetch_rings(
    seed: i64,
    settings_id: &str,
    biomes: BiomeSource,
) -> Result<PrefetchedRings, String> {
    let prefetched = PrefetchedRings::pending();
    let worker = prefetched.clone();
    let version = plank_data::game_data::current();
    let settings_id = settings_id.to_owned();
    std::thread::Builder::new()
        .name("Plank structure rings".into())
        .spawn(move || {
            plank_data::game_data::with_version(version, || {
                worker.complete(compute_prefetched_rings(seed, &settings_id, &biomes));
            });
        })
        .map_err(|error| error.to_string())?;
    Ok(prefetched)
}

/// The prefetched positions by set index: each concentric-ring set's positions under
/// the same placeability rule first use applies. A set list or settings compilation
/// that fails yields an empty map, so the join falls back to computing on first use.
fn compute_prefetched_rings(
    seed: i64,
    settings_id: &str,
    biomes: &BiomeSource,
) -> HashMap<usize, Option<Arc<RingPositions>>> {
    let Ok(specs) = super::registry::concentric_ring_specs() else {
        return HashMap::new();
    };
    let Ok(compiled) = DensityCompiler::new(seed).compile_settings(settings_id) else {
        return HashMap::new();
    };
    // Owned for the searches only (no leak: the generator compiles its own settings
    // at open time and keeps them for its lifetime, as before).
    let settings = Arc::new(compiled);
    let router = settings.router();
    let possible = biomes.possible_biomes();
    let mut results = HashMap::new();
    for spec in specs {
        let placeable = spec
            .structure_biomes
            .iter()
            .any(|ids| ids.ids().iter().any(|biome| possible.contains(biome)));
        let result = placeable.then(|| {
            Arc::new(RingPositions::new(ring_positions_with(
                biomes,
                Some(router),
                seed,
                spec.distance,
                spec.spread,
                spec.count,
                &spec.preferred_biomes,
                // Cores left for the start-up work this overlaps.
                available_threads().saturating_sub(2).max(1),
            )))
        });
        results.insert(spec.set_index, result);
    }
    results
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
    ring_positions_with(
        env.biomes,
        env.router,
        rings_seed,
        distance,
        spread,
        count,
        preferred_biomes,
        available_threads(),
    )
}

/// The thread budget of a ring computation that runs on its own thread: every
/// available core, as first use has always run it.
fn available_threads() -> usize {
    std::thread::available_parallelism()
        .map_or(1, std::num::NonZeroUsize::get)
        .clamp(1, 16)
}

/// [`ring_positions`] from the biome source and router alone (the only parts of the
/// environment the searches read), for a computation started before the generator
/// whose environment they belong to exists ([`prefetch_rings`]). The candidates, their
/// forked randoms and the scan order are exactly [`ring_positions`]'s.
#[allow(
    clippy::too_many_arguments,
    reason = "mirrors the vanilla search signature plus the thread budget"
)]
pub(crate) fn ring_positions_with(
    biomes: &BiomeSource,
    router: Option<&NoiseRouter>,
    rings_seed: i64,
    distance: i32,
    spread: i32,
    count: i32,
    preferred_biomes: &BiomeSet,
    threads_budget: usize,
) -> Vec<ChunkPos> {
    let candidates = ring_candidates(rings_seed, distance, spread, count);
    let search = |candidate: &mut RingCandidate| -> ChunkPos {
        find_biome_horizontal_with(
            biomes,
            router,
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
    let threads = threads_budget.clamp(1, 16);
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
    find_biome_horizontal_with(
        env.biomes,
        env.router,
        x,
        y,
        z,
        radius,
        skip_steps,
        allowed,
        random,
        find_closest,
    )
}

/// The noise biome at quart coordinates from the biome source and router alone
/// (`StructureEnv::noise_biome`, which this mirrors exactly).
fn noise_biome_with(
    biomes: &BiomeSource,
    router: Option<&NoiseRouter>,
    quart_x: i32,
    quart_y: i32,
    quart_z: i32,
) -> u32 {
    if let BiomeSource::Fixed(biome) = biomes {
        return *biome;
    }
    router
        .and_then(|router| biomes.biome_at(router, quart_x, quart_y, quart_z))
        .unwrap_or_else(crate::plains_biome_id)
}

/// [`find_biome_horizontal`] from the biome source and router alone, for a computation
/// started before the generator whose environment it belongs to exists
/// ([`prefetch_rings`]). The scan, the fixed-source shortcut and the random draws are
/// exactly [`find_biome_horizontal`]'s.
#[allow(
    clippy::too_many_arguments,
    reason = "mirrors the vanilla search signature"
)]
pub(crate) fn find_biome_horizontal_with(
    biomes: &BiomeSource,
    router: Option<&NoiseRouter>,
    x: i32,
    y: i32,
    z: i32,
    radius: i32,
    skip_steps: i32,
    allowed: impl Fn(u32) -> bool,
    random: &mut Random,
    find_closest: bool,
) -> Option<BlockPos> {
    if let BiomeSource::Fixed(biome) = biomes {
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
                    if allowed(noise_biome_with(biomes, router, noise_x, noise_y, noise_z)) {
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
        plank_mojang::testing::install_templates().expect("official server jar");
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
        use crate::pipeline::{GeneratorSpec, NoiseChunkGenerator};
        use plank_data::GameVersion;
        use std::sync::Arc;
        plank_mojang::testing::install_templates().expect("official server jar");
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

    /// Positions prefetched from the owned inputs alone (seed, settings id, biome
    /// source), installed into a generator that did not exist when they were started,
    /// equal the pinned synchronous ones.
    #[test]
    fn prefetched_rings_match_the_pinned_positions() {
        use crate::biome::BiomeSource;
        use crate::pipeline::{GeneratorSpec, NoiseChunkGenerator};
        use plank_data::GameVersion;
        plank_mojang::testing::install_templates().expect("official server jar");
        let cases = [(0, 0x96b6_488d_a452_29e0u64, 0x110e_51ab_d02a_2ddd)];
        for (version, want) in [
            (GameVersion::V26_3, cases[0].1),
            (GameVersion::V26_4, cases[0].2),
        ] {
            plank_data::game_data::with_version(version, || {
                let seed = cases[0].0;
                let prefetched = prefetch_rings(
                    seed,
                    "minecraft:overworld",
                    BiomeSource::multi_noise("minecraft:overworld").unwrap(),
                )
                .unwrap();
                let generator = NoiseChunkGenerator::new(seed, GeneratorSpec::overworld().unwrap())
                    .unwrap()
                    .with_structures(true)
                    .with_prefetched_rings(prefetched);
                let env = generator.structure_env();
                let set = env
                    .registry
                    .sets()
                    .iter()
                    .find(|set| matches!(set.placement, StructurePlacement::ConcentricRings { .. }))
                    .expect("a ring set");
                let joined = generator
                    .structure_starts()
                    .rings()
                    .positions(&env, set)
                    .expect("ring positions")
                    .positions()
                    .to_vec();
                assert_eq!(positions_hash(&joined), want, "{version:?} seed {seed}");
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
