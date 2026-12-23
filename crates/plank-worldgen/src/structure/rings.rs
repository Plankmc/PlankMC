//! Stronghold rings (`concentric_rings`): the ring positions of a world, computed once per
//! generator through a biome search (`ChunkGeneratorStructureState.generateRingPositions`).
//!
//! The positions depend only on the seed, the placement and the biome source. Vanilla runs
//! the 128 biome searches asynchronously, but each search has its own random (forked from the
//! ring random in a fixed order), so the result is deterministic. Plank runs them on scoped
//! threads with the same forks.

use std::collections::{HashMap, HashSet};
#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};

use plank_game::loot::random::RandomSource;
use plank_types::{BlockPos, ChunkPos};

use super::StructureEnv;
use super::StructureRegistry;
use super::ring_cache::{RingMemory, RingStore};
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
    biomes: BiomeSource,
}

/// What a prefetch was computed from: the ring seed, the biome source's possible
/// biomes and every concentric set's ring parameters. A cache that installs a
/// prefetch checks this against its own environment before joining it (see
/// [`RingCache::positions`]): a mismatch falls back to computing on first use, so a
/// wrongly installed prefetch can never change the positions. (The noise settings
/// identity is the installer's guard: an environment carries no settings id.)
#[derive(Debug, Clone, PartialEq, Eq)]
struct RingFingerprint {
    seed: i64,
    possible_biomes: Vec<u32>,
    sets: Vec<RingSetFingerprint>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RingSetFingerprint {
    index: usize,
    distance: i32,
    spread: i32,
    count: i32,
    preferred_biomes: Vec<u32>,
}

impl RingFingerprint {
    /// Whether a computation from this fingerprint reads the same seed, biome source
    /// and set table as `env` (with the cache's ring seed `rings_seed`).
    fn matches(&self, env: &StructureEnv<'_>, rings_seed: i64) -> bool {
        self.seed == rings_seed
            && self.possible_biomes == env.biomes.possible_biomes()
            && self.sets == registry_ring_sets(env.registry)
    }
}

/// The concentric sets of `registry` as fingerprints, in registry order.
fn registry_ring_sets(registry: &StructureRegistry) -> Vec<RingSetFingerprint> {
    registry
        .sets()
        .iter()
        .filter_map(|set| match &set.placement {
            StructurePlacement::ConcentricRings {
                distance,
                spread,
                count,
                preferred_biomes,
                ..
            } => Some(RingSetFingerprint {
                index: set.index,
                distance: *distance,
                spread: *spread,
                count: *count,
                preferred_biomes: preferred_biomes.ids().to_vec(),
            }),
            StructurePlacement::RandomSpread { .. } => None,
        })
        .collect()
}

/// A completed prefetch: what it was computed from and its positions by set index.
#[derive(Debug, Clone)]
struct PublishedRings {
    fingerprint: RingFingerprint,
    results: HashMap<usize, Option<Arc<RingPositions>>>,
}

#[derive(Debug)]
struct PrefetchedInner {
    published: Mutex<Option<PublishedRings>>,
    ready: Condvar,
}

impl PrefetchedRings {
    /// The biome source the positions are searched with. The generator that installs the
    /// prefetch takes a clone of it instead of building the same tables again.
    pub const fn biome_source(&self) -> &BiomeSource {
        &self.biomes
    }

    /// A pending prefetch, to be completed by [`Self::complete`].
    fn pending(biomes: BiomeSource) -> Self {
        Self {
            biomes,
            inner: Arc::new(PrefetchedInner {
                published: Mutex::new(None),
                ready: Condvar::new(),
            }),
        }
    }

    /// Publishes the computed prefetch and wakes the joiners.
    fn complete(&self, published: PublishedRings) {
        let mut held = self
            .inner
            .published
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *held = Some(published);
        drop(held);
        self.inner.ready.notify_all();
    }

    /// The completed prefetch, waiting until the background computation publishes it.
    fn wait_published(&self) -> PublishedRings {
        let mut held: MutexGuard<'_, Option<PublishedRings>> = self
            .inner
            .published
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        while held.is_none() {
            held = self
                .inner
                .ready
                .wait(held)
                .unwrap_or_else(PoisonError::into_inner);
        }
        held.clone().unwrap_or_else(|| PublishedRings {
            fingerprint: RingFingerprint {
                seed: 0,
                possible_biomes: Vec::new(),
                sets: Vec::new(),
            },
            results: HashMap::new(),
        })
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
    /// Positions stored by an earlier start of this world setup.
    memory: Option<RingMemory>,
    /// The sets this cache searched itself.
    #[cfg(test)]
    searches: AtomicUsize,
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
            ..Self::default()
        }
    }

    /// Reads positions stored by an earlier start of the noise generator with settings
    /// `settings_id` from `store` instead of searching for them, and stores the ones this
    /// start finds ([`super::ring_cache`]). Call it before generating anything.
    pub fn remember_in(&mut self, store: Arc<dyn RingStore>, settings_id: &str) {
        self.memory = Some(RingMemory::new(store, settings_id.to_owned()));
    }

    /// How many sets this cache has searched itself.
    #[cfg(test)]
    pub(crate) fn searches(&self) -> usize {
        self.searches.load(Ordering::SeqCst)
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
        // What the cell was just filled with and the store does not hold yet. It is stored
        // after the cell is filled: threads waiting for the cell do not wait for the disk,
        // the one that filled it does.
        let mut unstored = None;
        let result = cell
            .get_or_init(|| {
                let rings_seed = self.seed.unwrap_or(env.seed);
                let key = || {
                    let memory = self.memory.as_ref()?;
                    env.router.map(|_| memory.key(env, rings_seed, set.index))
                };
                // Positions prefetched before this generator existed join here: the same
                // result the computation below would produce for this set. A prefetch
                // computed from another seed, biome source or set table never matches
                // this environment and falls through to that computation.
                if let Some(prefetched) = &self.prefetched {
                    let published = prefetched.wait_published();
                    if published.fingerprint.matches(env, rings_seed)
                        && let Some(result) = published.results.get(&set.index)
                    {
                        unstored = result.as_ref().and_then(|_| key());
                        return result.clone();
                    }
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
                if !placeable {
                    return None;
                }
                let key = key();
                if let Some(memory) = &self.memory
                    && let Some(key) = key
                    && let Some(positions) = memory.lookup(key, *count)
                {
                    return Some(Arc::new(RingPositions::new(positions)));
                }
                #[cfg(test)]
                self.searches.fetch_add(1, Ordering::SeqCst);
                unstored = key;
                Some(Arc::new(RingPositions::new(ring_positions(
                    env,
                    rings_seed,
                    *distance,
                    *spread,
                    *count,
                    preferred_biomes,
                ))))
            })
            .clone();
        if let Some(memory) = &self.memory
            && let Some(key) = unstored
            && let Some(rings) = &result
        {
            memory.remember(key, rings.positions());
        }
        result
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
/// caller then simply computes on first use, as before). The installing cache checks
/// the prefetch's fingerprint (seed, possible biomes, set table) against its own
/// environment and falls back to computing whenever they differ, so installing a
/// prefetch computed for another seed, biome source or set table cannot change the
/// positions; matching the noise settings id remains the caller's guard (the server
/// installs a prefetch only for the stored generator it was computed from).
pub fn prefetch_rings(
    seed: i64,
    settings_id: &str,
    biomes: BiomeSource,
) -> Result<PrefetchedRings, String> {
    let prefetched = PrefetchedRings::pending(biomes);
    let worker = prefetched.clone();
    let version = plank_data::game_data::current();
    let settings_id = settings_id.to_owned();
    std::thread::Builder::new()
        .name("Plank structure rings".into())
        .spawn(move || {
            plank_data::game_data::with_version(version, || {
                let rings = compute_prefetched_rings(seed, &settings_id, &worker.biomes);
                worker.complete(rings);
            });
        })
        .map_err(|error| error.to_string())?;
    Ok(prefetched)
}

/// The prefetched positions by set index: each concentric-ring set's positions under
/// the same placeability rule first use applies. A set list or settings compilation
/// that fails yields an empty map (and, for a failed set list, a fingerprint that
/// matches no registry), so the join falls back to computing on first use.
fn compute_prefetched_rings(seed: i64, settings_id: &str, biomes: &BiomeSource) -> PublishedRings {
    let possible = biomes.possible_biomes();
    let fingerprint = |sets: Vec<RingSetFingerprint>| RingFingerprint {
        seed,
        possible_biomes: possible.clone(),
        sets,
    };
    let Ok(specs) = super::registry::concentric_ring_specs() else {
        return PublishedRings {
            fingerprint: fingerprint(Vec::new()),
            results: HashMap::new(),
        };
    };
    let sets: Vec<RingSetFingerprint> = specs
        .iter()
        .map(|spec| RingSetFingerprint {
            index: spec.set_index,
            distance: spec.distance,
            spread: spec.spread,
            count: spec.count,
            preferred_biomes: spec.preferred_biomes.ids().to_vec(),
        })
        .collect();
    let Ok(compiled) = DensityCompiler::new(seed).compile_settings(settings_id) else {
        return PublishedRings {
            fingerprint: fingerprint(sets),
            results: HashMap::new(),
        };
    };
    // Owned for the searches only (no leak: the generator compiles its own settings
    // at open time and keeps them for its lifetime, as before).
    let settings = Arc::new(compiled);
    let router = settings.router();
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
    PublishedRings {
        fingerprint: fingerprint(sets),
        results,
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
    // The version this computation reads (the biome distance rule) is the calling
    // thread's; scoped threads would otherwise read the process default, making the
    // positions depend on whether they ran here or on a worker. A server process
    // installs one version, so there this changes nothing.
    let version = plank_data::game_data::current();
    let chunk_size = candidates.len().div_ceil(threads);
    let mut results = vec![ChunkPos::new(0, 0); candidates.len()];
    std::thread::scope(|scope| {
        for (inputs, outputs) in candidates
            .chunks_mut(chunk_size)
            .zip(results.chunks_mut(chunk_size))
        {
            let search = &search;
            scope.spawn(move || {
                plank_data::game_data::with_version(version, || {
                    for (candidate, output) in inputs.iter_mut().zip(outputs.iter_mut()) {
                        *output = search(candidate);
                    }
                });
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
    use super::super::ring_cache::tests::MemoryStore;
    use super::*;
    use std::sync::atomic::Ordering;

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
    /// for it in ring order). The 26.4 hashes are the ones computed with every thread
    /// reading 26.4 (the computation propagates the caller's version to its scoped
    /// threads); with the process default instead, the scoped searches read 26.3's
    /// distance rule and three seeds differ.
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
            0x25ee_c234_fd64_cfaa,
            0x3814_f025_7f7c_5ab6,
            0x174b_ad2d_6fe4_5961,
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
            (0, 0x96b6_488d_a452_29e0u64, 0x25ee_c234_fd64_cfaa),
            (1_234_567_890, 0xcd17_e413_69ae_303a, 0x3814_f025_7f7c_5ab6),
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
        let cases = [(0, 0x96b6_488d_a452_29e0u64, 0x25ee_c234_fd64_cfaa)];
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

    /// A noise generator for a level preset's overworld stem (settings id and biome
    /// source as the server derives them from the preset).
    fn preset_generator(
        seed: i64,
        settings_id: &str,
        biomes: BiomeSource,
    ) -> crate::pipeline::NoiseChunkGenerator {
        use crate::pipeline::{GeneratorSpec, NoiseChunkGenerator};
        let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
        NoiseChunkGenerator::new(
            seed,
            GeneratorSpec {
                settings: settings_id.to_owned(),
                biome_source: biomes,
                dimension,
            },
        )
        .unwrap()
        .with_structures(true)
    }

    /// The synchronous positions of every concentric set of `env`'s registry, by set
    /// index (`None` for a set first use judges not placeable).
    fn synchronous_positions(
        generator: &crate::pipeline::NoiseChunkGenerator,
    ) -> std::collections::HashMap<usize, Option<Vec<ChunkPos>>> {
        let env = generator.structure_env();
        env.registry
            .sets()
            .iter()
            .filter(|set| matches!(set.placement, StructurePlacement::ConcentricRings { .. }))
            .map(|set| {
                (
                    set.index,
                    generator
                        .structure_starts()
                        .rings()
                        .positions(&env, set)
                        .map(|arc| arc.positions().to_vec()),
                )
            })
            .collect()
    }

    /// Prefetched positions equal the synchronous ones for every concentric set of
    /// every noise preset's overworld, across seeds and both versions - and the
    /// prefetch's key set and Some/None pattern are exactly the concentric sets in
    /// the generator's possible sets (a set judged not placeable by the prefetch but
    /// placeable by the generator, or the reverse, would silently add or remove
    /// strongholds, so both directions are asserted).
    #[test]
    fn prefetched_positions_match_synchronous_for_every_preset() {
        use crate::biome::BiomeSource;
        use plank_data::GameVersion;
        const SEEDS: [i64; 5] = [0, 1_234_567, -42, 1_234_567_890, -987_654_321];
        // (preset name, settings id, fixed biome) - None biome: the overworld
        // multi-noise preset, as normal / large_biomes / amplified use.
        const PRESETS: [(&str, &str, Option<&str>); 4] = [
            ("normal", "minecraft:overworld", None),
            ("large_biomes", "minecraft:large_biomes", None),
            ("amplified", "minecraft:amplified", None),
            (
                "single_biome_surface",
                "minecraft:overworld",
                Some("minecraft:plains"),
            ),
        ];
        plank_mojang::testing::install_templates().expect("official server jar");
        let mut mismatches = Vec::new();
        for version in [GameVersion::V26_3, GameVersion::V26_4] {
            plank_data::game_data::with_version(version, || {
                for (preset, settings_id, fixed) in PRESETS {
                    let biomes = match fixed {
                        Some(name) => BiomeSource::fixed(name).unwrap(),
                        None => BiomeSource::multi_noise("minecraft:overworld").unwrap(),
                    };
                    for &seed in &SEEDS {
                        let check = |what: &str, ok: bool, mismatches: &mut Vec<String>| {
                            if !ok {
                                mismatches
                                    .push(format!("{version:?} {preset} seed {seed}: {what}"));
                            }
                        };
                        let synchronous_gen = preset_generator(seed, settings_id, biomes.clone());
                        let env = synchronous_gen.structure_env();
                        let possible: Vec<usize> = synchronous_gen
                            .structure_starts()
                            .possible_sets(&env)
                            .to_vec();
                        let concentric: Vec<usize> = env
                            .registry
                            .sets()
                            .iter()
                            .filter(|set| {
                                matches!(set.placement, StructurePlacement::ConcentricRings { .. })
                            })
                            .map(|set| set.index)
                            .collect();
                        let expected: std::collections::HashMap<usize, Option<Vec<ChunkPos>>> =
                            synchronous_positions(&synchronous_gen);

                        let prefetched = prefetch_rings(seed, settings_id, biomes.clone())
                            .expect("prefetch starts");
                        let published = prefetched.wait_published();
                        check(
                            "fingerprint does not match the generator",
                            published.fingerprint.matches(&env, seed),
                            &mut mismatches,
                        );
                        let mut keys: Vec<usize> = published.results.keys().copied().collect();
                        keys.sort_unstable();
                        let mut want_keys = concentric.clone();
                        want_keys.sort_unstable();
                        check(
                            &format!("prefetch keys {keys:?} != concentric sets {want_keys:?}"),
                            keys == want_keys,
                            &mut mismatches,
                        );
                        let mut some_keys: Vec<usize> = published
                            .results
                            .iter()
                            .filter(|(_, result)| result.is_some())
                            .map(|(index, _)| *index)
                            .collect();
                        some_keys.sort_unstable();
                        let mut want_some: Vec<usize> = concentric
                            .iter()
                            .copied()
                            .filter(|index| possible.contains(index))
                            .collect();
                        want_some.sort_unstable();
                        check(
                            &format!(
                                "prefetch Some keys {some_keys:?} != possible concentric {want_some:?}"
                            ),
                            some_keys == want_some,
                            &mut mismatches,
                        );
                        // The installed prefetch joined through the cache equals the
                        // synchronous computation set by set, None included.
                        let installed = preset_generator(seed, settings_id, biomes.clone())
                            .with_prefetched_rings(prefetched);
                        let joined = synchronous_positions(&installed);
                        check(
                            "installed positions != synchronous positions",
                            joined == expected,
                            &mut mismatches,
                        );
                    }
                }
            });
        }
        assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
    }

    /// The ring positions do not depend on the thread budget: budgets 1, 2 and the
    /// full count give the synchronous positions (each candidate keeps its forked
    /// random, so the partition of candidates over threads cannot matter).
    #[test]
    fn ring_positions_do_not_depend_on_the_thread_budget() {
        use crate::pipeline::OverworldGenerator;
        use plank_data::GameVersion;
        plank_mojang::testing::install_templates().expect("official server jar");
        for version in [GameVersion::V26_3, GameVersion::V26_4] {
            plank_data::game_data::with_version(version, || {
                for seed in [0, 1_234_567_890] {
                    let generator = OverworldGenerator::new(seed).unwrap().with_structures(true);
                    let env = generator.structure_env();
                    for set in env.registry.sets().iter().filter(|set| {
                        matches!(set.placement, StructurePlacement::ConcentricRings { .. })
                    }) {
                        let StructurePlacement::ConcentricRings {
                            distance,
                            spread,
                            count,
                            preferred_biomes,
                            ..
                        } = &set.placement
                        else {
                            unreachable!("filtered above");
                        };
                        let synchronous = ring_positions(
                            &env,
                            seed,
                            *distance,
                            *spread,
                            *count,
                            preferred_biomes,
                        );
                        for budget in [1usize, 2, available_threads()] {
                            let got = ring_positions_with(
                                env.biomes,
                                env.router,
                                seed,
                                *distance,
                                *spread,
                                *count,
                                preferred_biomes,
                                budget,
                            );
                            assert_eq!(got, synchronous, "{version:?} seed {seed} budget {budget}");
                        }
                    }
                }
            });
        }
    }

    /// A prefetch computed for another seed or another biome source, installed into
    /// the wrong generator, never matches its fingerprint and falls back to the
    /// synchronous computation (the pinned positions of the installing generator).
    #[test]
    fn a_prefetch_for_another_seed_or_biome_falls_back() {
        use crate::biome::BiomeSource;
        use plank_data::GameVersion;
        plank_mojang::testing::install_templates().expect("official server jar");
        for (version, want) in [
            (GameVersion::V26_3, 0xcd17_e413_69ae_303a),
            (GameVersion::V26_4, 0x3814_f025_7f7c_5ab6),
        ] {
            plank_data::game_data::with_version(version, || {
                let seed = 1_234_567_890;
                let wrong_seed = prefetch_rings(
                    0,
                    "minecraft:overworld",
                    BiomeSource::multi_noise("minecraft:overworld").unwrap(),
                )
                .unwrap();
                let wrong_biome = prefetch_rings(
                    seed,
                    "minecraft:overworld",
                    BiomeSource::fixed("minecraft:plains").unwrap(),
                )
                .unwrap();
                for prefetched in [wrong_seed, wrong_biome] {
                    let generator = preset_generator(
                        seed,
                        "minecraft:overworld",
                        BiomeSource::multi_noise("minecraft:overworld").unwrap(),
                    )
                    .with_prefetched_rings(prefetched);
                    let joined = synchronous_positions(&generator);
                    let positions = joined.values().next().expect("one ring set");
                    let positions = positions.as_ref().expect("placeable");
                    assert_eq!(
                        positions_hash(positions),
                        want,
                        "{version:?}: fallback must give the synchronous positions"
                    );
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

    /// A generator of `preset_generator`'s kind that keeps its rings in `store`.
    fn storing_generator(
        seed: i64,
        settings_id: &str,
        biomes: BiomeSource,
        store: &Arc<MemoryStore>,
    ) -> crate::pipeline::NoiseChunkGenerator {
        preset_generator(seed, settings_id, biomes).with_ring_store(store.clone())
    }

    /// Positions read from the store equal the searched ones, in order, for every noise
    /// preset and both versions, and reading them runs no search. Searches are slow in a
    /// test build, so only the normal and the single biome world try several seeds.
    #[test]
    fn stored_positions_match_the_search_and_run_none() {
        use plank_data::GameVersion;
        const SEEDS: [i64; 3] = [0, 1_234_567_890, -987_654_321];
        const PRESETS: [(&str, Option<&str>, &[i64]); 4] = [
            ("minecraft:overworld", None, &SEEDS),
            ("minecraft:large_biomes", None, &[1_234_567_890]),
            ("minecraft:amplified", None, &[-987_654_321]),
            ("minecraft:overworld", Some("minecraft:plains"), &SEEDS),
        ];
        plank_mojang::testing::install_templates().expect("official server jar");
        for version in [GameVersion::V26_3, GameVersion::V26_4] {
            plank_data::game_data::with_version(version, || {
                // One store for all of them: no setup may read another one's positions.
                let store = Arc::new(MemoryStore::default());
                for (settings_id, fixed, seeds) in PRESETS {
                    for &seed in seeds {
                        let what = format!("{version:?} {settings_id} {fixed:?} seed {seed}");
                        let biomes = match fixed {
                            Some(name) => BiomeSource::fixed(name).unwrap(),
                            None => BiomeSource::multi_noise("minecraft:overworld").unwrap(),
                        };
                        let first = storing_generator(seed, settings_id, biomes.clone(), &store);
                        let searched = synchronous_positions(&first);
                        assert_eq!(first.structure_starts().rings().searches(), 1, "{what}");
                        let second = storing_generator(seed, settings_id, biomes, &store);
                        assert_eq!(synchronous_positions(&second), searched, "{what}");
                        assert_eq!(second.structure_starts().rings().searches(), 0, "{what}");
                    }
                }
                assert_eq!(store.damaged.load(Ordering::SeqCst), 0);
            });
        }
    }

    /// A damaged, truncated, empty or foreign file gives the searched positions and is
    /// written anew. A single biome world: its search is quick.
    #[test]
    fn a_bad_file_falls_back_to_the_search() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let plains = || BiomeSource::fixed("minecraft:plains").unwrap();
        let store = Arc::new(MemoryStore::default());
        let first = storing_generator(0, "minecraft:overworld", plains(), &store);
        let searched = synchronous_positions(&first);
        let good = store.bytes().expect("stored");
        let mut flipped = good.clone();
        flipped[40] ^= 1;
        for bad in [
            flipped,
            good[..good.len() / 2].to_vec(),
            Vec::new(),
            b"something else".to_vec(),
        ] {
            store.set(bad);
            let generator = storing_generator(0, "minecraft:overworld", plains(), &store);
            assert_eq!(synchronous_positions(&generator), searched);
            assert_eq!(generator.structure_starts().rings().searches(), 1);
            assert_eq!(store.bytes(), Some(good.clone()));
        }
    }

    /// The positions a new world prefetched are stored by the join, so that the first
    /// restart already reads them.
    #[test]
    fn prefetched_positions_are_stored() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let overworld = || BiomeSource::multi_noise("minecraft:overworld").unwrap();
        let store = Arc::new(MemoryStore::default());
        let prefetched = prefetch_rings(0, "minecraft:overworld", overworld()).unwrap();
        let created = storing_generator(0, "minecraft:overworld", overworld(), &store)
            .with_prefetched_rings(prefetched);
        let joined = synchronous_positions(&created);
        let restarted = storing_generator(0, "minecraft:overworld", overworld(), &store);
        assert_eq!(synchronous_positions(&restarted), joined);
        assert_eq!(restarted.structure_starts().rings().searches(), 0);
    }
}
