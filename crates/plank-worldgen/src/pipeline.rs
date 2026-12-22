//! The noise chunk generator (M12): biomes, base terrain, surfaces and carvers for the
//! terrain status, then biome decoration.
//!
//! [`NoiseChunkGenerator`] is vanilla's `NoiseBasedChunkGenerator` for any built-in noise
//! settings, biome source and dimension ([`GeneratorSpec`]): the overworld and its level
//! types, the nether and the end. [`OverworldGenerator`] is the overworld one. When the
//! settings' noise is shorter than the level (the nether and the end fill 128 of 256 blocks),
//! the blocks above it are air and biomes still cover the whole level.
//!
//! A chunk's final blocks depend on the decoration of every chunk around it, and each
//! decoration reads and writes its own 3×3 neighbourhood. Like vanilla's chunk system, the
//! generator decorates every chunk exactly once, into shared proto chunks: generating a chunk
//! decorates whichever chunks of its 3×3 are not decorated yet (rows north to south, each
//! west to east) and then hands out the finished chunk. Each decoration sees the 5×5 around
//! it as it stands at that moment, so the world matches vanilla for the same decoration
//! order; vanilla's (and Paper's) order follows its scheduling and is not reproducible, so
//! features that cross into chunks other features also write can differ at chunk borders.
//! [`NoiseChunkGenerator::decorate_around`] keeps the oracle's fixed, stateless order.
//!
//! Terrain chunks do not depend on any neighbour, so they are cached (bounded) and reused.
//!
//! # Structures
//!
//! With [`NoiseChunkGenerator::with_structures`], structure starts come from the shared
//! [`StartCache`]. Starts depend only on the seed, the biome source and the noise without the
//! beardifier, so they are computed in any order and on any thread. Each terrain chunk gets
//! a beardifier from the starts it references (`References`: valid starts within ±8 chunks
//! whose box crosses its column), so the terrain window of a decoration (7×7) needs the
//! starts of ±8 chunks around it. Each decoration step places the referenced starts of its
//! structures before its features, clipped to the decorated chunk's writable area, and every
//! finished chunk carries its own starts and `References` in its `structures` compound.

use std::collections::VecDeque;
use std::ops::Deref;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use plank_data::dimension::DimensionType;
use plank_data::{GameVersion, game_data};
use plank_ports::{
    ChunkGenerator, GenerationFacts, LevelRandomState, PlaceLevel, PlaceOutcome, RegionRandomSeed,
};
use plank_types::{BlockPos, ChunkPos, Identifier};
use plank_world::{Chunk, HeightmapKind};

use crate::biome::BiomeSource;
use crate::biome_upscale::{cell_block, clamp_cell};
use crate::carver::CarverSet;
use crate::density::{
    ChunkNoise, CompiledNoiseSettings, DensityCompiler, DensityContext, NoiseGenerator,
};
use crate::feature::decorate::{Decorator, StructurePlacer};
use crate::feature::level::{ChunkWindow, FeatureLevel, ProtoChunk, Trace, mix};
use crate::feature::provider::HeightContext;
use crate::feature::{FeatureCompiler, FeatureSet};
use crate::material::SurfaceGenerator;
use crate::plains_biome_id;
use crate::random::Random;
use crate::structure::beard::Beardifier;
use crate::structure::placement::potential_structure_chunk;
use crate::structure::starts::{ChunkReferences, REFERENCE_RANGE, SharedStart};
use crate::structure::{
    BaseTerrain, BoundingBox, GenerationStep, Mirror, PostProcessContext, Rotation, StartCache,
    Structure, StructureEnv, StructureGenerator, StructurePlacement, StructureRegistry,
    StructureStart, TerrainAdaptation, nbt,
};
use rustc_hash::{FxHashMap, FxHashSet};

/// The fewest undecorated terrain chunks a generator keeps for reuse, and how many it keeps
/// unless it is told otherwise ([`NoiseChunkGenerator::with_terrain_cache`]).
pub const MIN_TERRAIN_CACHE: usize = 1024;

/// The most undecorated terrain chunks [`terrain_cache_for_radius`] asks a generator to keep:
/// the terrain read around the largest view distance (32 chunks).
pub const MAX_TERRAIN_CACHE: usize = terrain_window_chunks(32);

/// How many biome-cell grids the generator keeps for reuse.
const BIOME_CELL_CACHE: usize = 4096;

/// How far (in chunks) from a chunk the terrain its decoration may read reaches.
const TERRAIN_WINDOW: i32 = 3;

/// The terrain chunks the decorations of a square of `radius` chunks around a centre read:
/// the square widened by [`TERRAIN_WINDOW`] on every side.
const fn terrain_window_chunks(radius: u32) -> usize {
    let side = 2 * (radius as usize + TERRAIN_WINDOW.unsigned_abs() as usize) + 1;
    side * side
}

/// How many terrain chunks a generator should keep when chunks are generated up to `radius`
/// chunks around a centre (the view distance, or a pregeneration radius): the whole terrain
/// window of that square, so the generation rings moving outwards reread the terrain of the
/// rings behind them instead of rebuilding it. At least [`MIN_TERRAIN_CACHE`] and at most
/// [`MAX_TERRAIN_CACHE`]. The cache only saves work: the chunks generated are the same at
/// any size.
#[must_use]
pub const fn terrain_cache_for_radius(radius: u32) -> usize {
    let radius = if radius > 32 { 32 } else { radius };
    let chunks = terrain_window_chunks(radius);
    if chunks < MIN_TERRAIN_CACHE {
        MIN_TERRAIN_CACHE
    } else {
        chunks
    }
}

/// How many chunks' `References` the generator keeps for reuse.
const REFERENCES_CACHE: usize = 4096;

/// What a noise generator is built from: the noise settings, the biome source and the
/// dimension type of the level it generates (vanilla's `NoiseBasedChunkGenerator` codec plus
/// the level stem's dimension type).
#[derive(Debug, Clone)]
pub struct GeneratorSpec {
    /// A `minecraft:worldgen/noise_settings` id, such as `minecraft:overworld`,
    /// `minecraft:amplified`, `minecraft:large_biomes`, `minecraft:nether` or `minecraft:end`.
    pub settings: String,
    /// The biome source.
    pub biome_source: BiomeSource,
    /// The level's dimension type (its height may exceed the settings' noise height).
    pub dimension: &'static DimensionType,
}

impl GeneratorSpec {
    /// A spec from its parts, the dimension type by id (`minecraft:overworld`,
    /// `minecraft:the_nether`, `minecraft:the_end`, ...).
    pub fn new(
        settings: impl Into<String>,
        biome_source: BiomeSource,
        dimension: &str,
    ) -> Result<Self, PipelineError> {
        let dimension = plank_data::dimension::dimension_type(dimension)
            .ok_or_else(|| error(format!("unknown dimension type '{dimension}'")))?;
        Ok(Self {
            settings: settings.into(),
            biome_source,
            dimension,
        })
    }

    /// The `minecraft:overworld` stem of the default world preset: overworld settings and
    /// the overworld multi-noise preset.
    pub fn overworld() -> Result<Self, PipelineError> {
        Self::new(
            "minecraft:overworld",
            BiomeSource::multi_noise("minecraft:overworld").map_err(error)?,
            "minecraft:overworld",
        )
    }

    /// The `minecraft:the_nether` stem: nether settings and the nether multi-noise preset.
    pub fn nether() -> Result<Self, PipelineError> {
        Self::new(
            "minecraft:nether",
            BiomeSource::multi_noise("minecraft:nether").map_err(error)?,
            "minecraft:the_nether",
        )
    }

    /// The `minecraft:the_end` stem: end settings and the end biome source.
    pub fn end() -> Result<Self, PipelineError> {
        Self::new(
            "minecraft:end",
            BiomeSource::the_end().map_err(error)?,
            "minecraft:the_end",
        )
    }
}

/// A vanilla noise generator for one world seed and [`GeneratorSpec`].
pub struct NoiseChunkGenerator {
    seed: i64,
    settings_id: String,
    dimension: &'static DimensionType,
    settings: &'static CompiledNoiseSettings,
    surface: SurfaceGenerator<'static>,
    noise: NoiseGenerator,
    biomes: BiomeSource,
    carvers: CarverSet,
    features: FeatureSet,
    decorator: Decorator,
    decorate: bool,
    simple_light: bool,
    structures: bool,
    structure_registry: StructureRegistry,
    starts: StartCache,
    references: Mutex<FxHashMap<ChunkPos, Arc<ChunkReferences>>>,
    terrain: Mutex<TerrainCache>,
    biome_cells: Mutex<FxHashMap<ChunkPos, std::sync::Arc<Vec<u32>>>>,
    /// Chunks explicitly given as stored ones ([`NoiseChunkGenerator::with_finished_chunks`]):
    /// the 26.4 biomes step answers their cells with their block biomes. Kept apart from the
    /// decoration cache so that a chunk this generator made never answers with its blocks.
    stored_neighbours: FxHashMap<ChunkPos, Arc<Chunk>>,
    decoration: Decorations,
    /// The settings' random algorithm (`true`: legacy) when they spawn creatures in new chunks
    /// (no `disable_mob_generation`), `None` otherwise.
    creature_pass: Option<bool>,
    /// The level facts decorations read ([`ChunkGenerator::set_generation_facts`]).
    facts: GenerationFactsCell,
}

/// The level facts a generator's decorations read, published by the server between ticks.
#[derive(Debug, Default)]
pub(crate) struct GenerationFactsCell(std::sync::RwLock<GenerationFacts>);

impl GenerationFactsCell {
    /// The current facts.
    pub(crate) fn get(&self) -> GenerationFacts {
        self.0
            .read()
            .map_or_else(|_| GenerationFacts::default(), |facts| *facts)
    }

    /// Replaces the facts.
    pub(crate) fn set(&self, facts: GenerationFacts) {
        if let Ok(mut current) = self.0.write() {
            *current = facts;
        }
    }
}

/// The seed of `WorldGenRegion.getRandom()` for the region centred on `chunk` (the settings'
/// random state's `minecraft:worldgen_region_random` factory at the chunk's corner), with the
/// algorithm the settings select.
pub fn region_random_seed(seed: i64, legacy: bool, chunk: ChunkPos) -> RegionRandomSeed {
    use crate::random::{PositionalRandomFactory, Random, positional_seed};
    let mut root = if legacy {
        Random::legacy(seed)
    } else {
        Random::xoroshiro(seed)
    };
    let factory = root
        .fork_positional()
        .from_hash_of("minecraft:worldgen_region_random")
        .fork_positional();
    let at = positional_seed(chunk.x * 16, 0, chunk.z * 16);
    match factory {
        PositionalRandomFactory::Xoroshiro { lo, hi } => RegionRandomSeed::Xoroshiro {
            lo: at.cast_unsigned() ^ lo,
            hi,
        },
        PositionalRandomFactory::Legacy { seed } => RegionRandomSeed::Legacy(at ^ seed),
    }
}

/// Whether the noise settings `settings_id` spawn creatures in new chunks (vanilla
/// `NoiseGeneratorSettings.disableMobGeneration` is false).
fn mob_generation(settings_id: &str) -> bool {
    plank_data::worldgen::noise_settings(settings_id)
        .and_then(|source| serde_json::from_str::<serde_json::Value>(source).ok())
        .and_then(|root| root.get("disable_mob_generation")?.as_bool())
        .is_some_and(|disabled| !disabled)
}

/// How many finished chunks are kept to answer a repeated request identically.
const FINISHED_CACHE: usize = 1024;

/// The shared decoration state: proto chunks being written by decorations, which chunks are
/// decorated, which were handed out, and recently finished chunks.
#[derive(Default)]
struct DecorationState {
    protos: FxHashMap<ChunkPos, ProtoChunk>,
    decorated: FxHashSet<ChunkPos>,
    /// Every chunk handed out as finished. Its proto chunk left `protos` then, so once its
    /// copy leaves `finished` it can only be rebuilt ([`Decorations::rebuild`]).
    handed_out: FxHashSet<ChunkPos>,
    finished: FxHashMap<ChunkPos, ProtoChunk>,
    finished_order: VecDeque<ChunkPos>,
}

/// The callbacks of [`Decorations::finish`].
struct Steps<'a> {
    dimension: &'static DimensionType,
    terrain: &'a dyn Fn(ChunkPos) -> Chunk,
    decorate: &'a dyn Fn(&mut ChunkWindow, ChunkPos),
    finish: &'a dyn Fn(&mut Chunk),
}

/// A generator's decorations (see the module docs): every chunk is decorated exactly once,
/// into shared proto chunks, and a finished chunk is handed out once its 3×3 is decorated.
/// Shared by the noise and the flat generators.
///
/// A request reads and writes only the shared state of the 7×7 chunks around it (the 5×5
/// windows of its 3×3), so each request first claims that area ([`Claims`]): requests whose
/// areas overlap run one after the other, and the others run at the same time. The state's
/// lock is held only to take chunks out of the state and put them back; the decorations and
/// rebuilds themselves run outside it. One thread alone performs exactly the steps of one
/// request after the other.
pub(crate) struct Decorations {
    state: Mutex<DecorationState>,
    claims: Claims,
    /// How many finished chunks are kept ([`FINISHED_CACHE`] by default).
    capacity: usize,
}

/// The areas of the requests in progress: the centres of their 7×7 squares.
#[derive(Default)]
struct Claims {
    centres: Mutex<Vec<ChunkPos>>,
    released: Condvar,
}

/// How far (in chunks, per axis) a request's claimed area reaches from its centre.
const CLAIM_REACH: i32 = 3;

impl Claims {
    /// Waits until no request in progress claims a chunk of the 7×7 around `centre`, then
    /// claims it until the returned guard is dropped.
    fn claim(&self, centre: ChunkPos) -> Claim<'_> {
        let overlaps = |other: &ChunkPos| {
            (other.x - centre.x).abs() <= 2 * CLAIM_REACH
                && (other.z - centre.z).abs() <= 2 * CLAIM_REACH
        };
        let mut centres = self.centres.lock().unwrap_or_else(PoisonError::into_inner);
        while centres.iter().any(overlaps) {
            centres = self
                .released
                .wait(centres)
                .unwrap_or_else(PoisonError::into_inner);
        }
        centres.push(centre);
        Claim {
            claims: self,
            centre,
        }
    }
}

/// A claimed area, released on drop.
struct Claim<'a> {
    claims: &'a Claims,
    centre: ChunkPos,
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        let mut centres = self
            .claims
            .centres
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(index) = centres.iter().position(|centre| *centre == self.centre) {
            centres.swap_remove(index);
        }
        drop(centres);
        self.claims.released.notify_all();
    }
}

impl Default for Decorations {
    fn default() -> Self {
        Self::with_capacity(FINISHED_CACHE)
    }
}

impl Decorations {
    /// Decorations keeping `capacity` finished chunks (at least one).
    pub(crate) fn with_capacity(capacity: usize) -> Self {
        Self {
            state: Mutex::default(),
            claims: Claims::default(),
            capacity: capacity.max(1),
        }
    }

    /// The finished chunk at `pos` if it was handed out recently.
    pub(crate) fn cached(&self, pos: ChunkPos) -> Option<ProtoChunk> {
        self.state.lock().ok()?.finished.get(&pos).cloned()
    }

    /// Locks the shared state (a poisoned lock is taken over).
    fn lock(&self) -> MutexGuard<'_, DecorationState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Decorates every chunk of the 3×3 around `pos` not decorated yet (rows north to south,
    /// each west to east) and returns the finished chunk at `pos`. `terrain` gives a chunk at
    /// the terrain status, `decorate` decorates a chunk inside the 5×5 window around it, and
    /// `finish` completes the finished chunk (its `structures` compound).
    ///
    /// A chunk asked for again after its finished copy left the cache (the spawn search and
    /// the margins of lit pregeneration ask for chunks twice) is rebuilt the way a fresh
    /// generator builds it ([`Self::rebuild`]): its proto chunk left the shared state when it
    /// was handed out and its 3×3 is decorated, so the shared state alone would give an
    /// empty chunk.
    pub(crate) fn finish(
        &self,
        pos: ChunkPos,
        dimension: &'static DimensionType,
        terrain: &dyn Fn(ChunkPos) -> Chunk,
        decorate: &dyn Fn(&mut ChunkWindow, ChunkPos),
        finish: &dyn Fn(&mut Chunk),
    ) -> ProtoChunk {
        let steps = Steps {
            dimension,
            terrain,
            decorate,
            finish,
        };
        let _claim = self.claims.claim(pos);
        let mut guard = self.lock();
        if let Some(proto) = guard.finished.get(&pos) {
            return proto.clone();
        }
        let proto = if guard.handed_out.contains(&pos) {
            drop(guard);
            let proto = Self::rebuild(pos, &steps);
            guard = self.lock();
            proto
        } else {
            guard = self.decorate_neighbourhood(&self.state, guard, pos, &steps);
            let proto = guard.protos.remove(&pos);
            drop(guard);
            let mut proto = proto.unwrap_or_else(|| {
                ProtoChunk::new(Chunk::empty(pos, dimension, plains_biome_id()))
            });
            finish(&mut proto.chunk);
            guard = self.lock();
            proto
        };
        let state = &mut *guard;
        // Proto chunks no decoration has written into (no decorated chunk in their 3×3) are
        // plain terrain, rebuilt from the terrain when needed again.
        let decorated = &state.decorated;
        state.protos.retain(|at, _| {
            (-1..=1).any(|dz| {
                (-1..=1).any(|dx| decorated.contains(&ChunkPos::new(at.x + dx, at.z + dz)))
            })
        });
        state.handed_out.insert(pos);
        self.keep_finished(state, pos, proto.clone());
        proto
    }

    /// Decorates the chunks of the 3×3 around `pos` that are not decorated yet, into the
    /// proto chunks of the state behind `lock` (locked as `guard`). The lock is released while
    /// a decoration or a rebuild runs and the guard taken again is returned; the caller's
    /// claim keeps every other request away from the chunks read and written here.
    fn decorate_neighbourhood<'s>(
        &self,
        lock: &'s Mutex<DecorationState>,
        mut guard: MutexGuard<'s, DecorationState>,
        pos: ChunkPos,
        steps: &Steps<'_>,
    ) -> MutexGuard<'s, DecorationState> {
        let relock = || lock.lock().unwrap_or_else(PoisonError::into_inner);
        for dz in -1..=1 {
            for dx in -1..=1 {
                let target = ChunkPos::new(pos.x + dx, pos.z + dz);
                if guard.decorated.contains(&target) {
                    continue;
                }
                // The decoration sees the 5×5 around it as it stands now, like the oracle.
                // Fixed array storage: the slot is the offset from `target`, so no hash
                // map is built or probed for the window itself.
                let mut window = ChunkWindow::new(target);
                for wz in -2..=2 {
                    for wx in -2..=2 {
                        let at = ChunkPos::new(target.x + wx, target.z + wz);
                        if !guard.finished.contains_key(&at) && guard.handed_out.contains(&at) {
                            // Handed out and no longer cached: it is read rebuilt.
                            drop(guard);
                            let rebuilt = Self::rebuild(at, steps);
                            guard = relock();
                            self.keep_finished(&mut guard, at, rebuilt);
                        }
                        if let Some(done) = guard.finished.get(&at) {
                            // Finished chunks are only read (no decoration left can reach
                            // them).
                            window.insert(at, done.clone());
                            continue;
                        }
                        let state = &mut *guard;
                        let proto = state.protos.remove(&at).unwrap_or_else(|| {
                            let mut proto = ProtoChunk::new((steps.terrain)(at));
                            proto.decorated = state.decorated.contains(&at);
                            proto
                        });
                        window.insert(at, proto);
                    }
                }
                drop(guard);
                (steps.decorate)(&mut window, target);
                if let Some(proto) = window.get_mut(target) {
                    proto.decorated = true;
                }
                guard = relock();
                let state = &mut *guard;
                state.decorated.insert(target);
                // Slot by slot back into the shared protos, keyed by position: the
                // row-by-row order only sets the map's buckets, never its contents.
                for (at, proto) in window {
                    if !state.handed_out.contains(&at) {
                        state.protos.insert(at, proto);
                    }
                }
            }
        }
        guard
    }

    /// The finished chunk at `pos` as a fresh generator builds it: its 3×3 decorated in order
    /// from terrain alone, in a scratch state; the shared state is not touched.
    fn rebuild(pos: ChunkPos, steps: &Steps<'_>) -> ProtoChunk {
        let scratch = Self::with_capacity(1);
        let guard = scratch.lock();
        let mut guard = scratch.decorate_neighbourhood(&scratch.state, guard, pos, steps);
        let proto = guard.protos.remove(&pos);
        drop(guard);
        let mut proto = proto.unwrap_or_else(|| {
            ProtoChunk::new(Chunk::empty(pos, steps.dimension, plains_biome_id()))
        });
        (steps.finish)(&mut proto.chunk);
        proto
    }

    /// Caches the finished chunk at `pos`, dropping the oldest ones past the capacity.
    fn keep_finished(&self, state: &mut DecorationState, pos: ChunkPos, proto: ProtoChunk) {
        if state.finished.insert(pos, proto).is_some() {
            return;
        }
        state.finished_order.push_back(pos);
        while state.finished.len() > self.capacity {
            let Some(oldest) = state.finished_order.pop_front() else {
                break;
            };
            state.finished.remove(&oldest);
        }
    }
}

impl std::fmt::Debug for NoiseChunkGenerator {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("NoiseChunkGenerator")
            .field("seed", &self.seed)
            .field("settings", &self.settings_id)
            .field("dimension", &self.dimension.name)
            .finish_non_exhaustive()
    }
}

/// Terrain chunks by position. Each cell is filled once, by the first thread that needs it
/// (the others wait for it), so threads working on neighbouring chunks share the 49 terrain
/// chunks of a window instead of each computing them. The oldest cell is dropped first once
/// `capacity` cells are kept.
struct TerrainCache {
    chunks: FxHashMap<ChunkPos, std::sync::Arc<std::sync::OnceLock<Chunk>>>,
    order: VecDeque<ChunkPos>,
    capacity: usize,
}

impl TerrainCache {
    /// An empty cache keeping `capacity` cells (at least one).
    fn with_capacity(capacity: usize) -> Self {
        Self {
            chunks: FxHashMap::default(),
            order: VecDeque::new(),
            capacity: capacity.max(1),
        }
    }
}

#[cfg(test)]
mod claim_tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;

    /// A request waits while another request's 7×7 area overlaps its own (centres at most 6
    /// chunks apart on both axes) and runs at once next to it.
    #[test]
    fn overlapping_claims_wait_and_separate_claims_do_not() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let claims = Claims::default();
        let held = claims.claim(ChunkPos::new(0, 0));
        std::thread::scope(|scope| {
            let (done, finished) = mpsc::channel();
            let claims = &claims;
            let separate = done.clone();
            scope.spawn(move || {
                let _claim = claims.claim(ChunkPos::new(7, -3));
                separate.send("separate").unwrap();
            });
            assert_eq!(
                finished.recv_timeout(Duration::from_secs(5)).unwrap(),
                "separate"
            );
            scope.spawn(move || {
                let _claim = claims.claim(ChunkPos::new(6, -6));
                done.send("overlapping").unwrap();
            });
            assert!(finished.recv_timeout(Duration::from_millis(200)).is_err());
            drop(held);
            assert_eq!(
                finished.recv_timeout(Duration::from_secs(5)).unwrap(),
                "overlapping"
            );
        });
    }
}

#[cfg(test)]
mod terrain_cache_tests {
    use super::*;

    /// Fills `generator`'s terrain cache with `count` empty cells in a row west of x = 0.
    fn fill(generator: &NoiseChunkGenerator, count: i32) {
        let cell = Arc::new(std::sync::OnceLock::new());
        let mut cache = generator.terrain.lock().unwrap();
        for x in -count..0 {
            let pos = ChunkPos::new(x, 0);
            cache.chunks.insert(pos, Arc::clone(&cell));
            cache.order.push_back(pos);
        }
    }

    #[test]
    fn the_cache_follows_the_terrain_window_of_the_radius() {
        plank_mojang::testing::install_templates().expect("official server jar");
        assert_eq!(terrain_cache_for_radius(0), MIN_TERRAIN_CACHE);
        assert_eq!(terrain_cache_for_radius(10), MIN_TERRAIN_CACHE);
        assert_eq!(terrain_cache_for_radius(12), MIN_TERRAIN_CACHE);
        assert_eq!(terrain_cache_for_radius(13), 33 * 33);
        assert_eq!(terrain_cache_for_radius(16), 39 * 39);
        assert_eq!(terrain_cache_for_radius(32), 71 * 71);
        assert_eq!(terrain_cache_for_radius(32), MAX_TERRAIN_CACHE);
        assert_eq!(terrain_cache_for_radius(1_000), MAX_TERRAIN_CACHE);
    }

    #[test]
    fn a_default_generator_drops_the_oldest_cell_past_1024_chunks() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let generator =
            NoiseChunkGenerator::new(1_234_567, GeneratorSpec::overworld().unwrap()).unwrap();
        fill(&generator, 1024);

        generator.terrain_chunk(ChunkPos::new(0, 0), generator.dimension());

        let cache = generator.terrain.lock().unwrap();
        assert!(!cache.chunks.contains_key(&ChunkPos::new(-1024, 0)));
        assert!(cache.chunks.contains_key(&ChunkPos::new(0, 0)));
        assert_eq!(cache.chunks.len(), MIN_TERRAIN_CACHE);
    }

    #[test]
    fn a_view_sized_cache_keeps_a_working_set_larger_than_1024_chunks() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let generator = NoiseChunkGenerator::new(1_234_567, GeneratorSpec::overworld().unwrap())
            .unwrap()
            .with_terrain_cache(terrain_cache_for_radius(32));
        fill(&generator, 1024);

        generator.terrain_chunk(ChunkPos::new(0, 0), generator.dimension());

        let cache = generator.terrain.lock().unwrap();
        assert!(cache.chunks.contains_key(&ChunkPos::new(-1024, 0)));
        assert_eq!(cache.chunks.len(), 1025);
    }
}

/// Why a noise generator could not be built from the built-in data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipelineError(pub String);

impl std::fmt::Display for PipelineError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for PipelineError {}

fn error(cause: impl std::fmt::Display) -> PipelineError {
    PipelineError(cause.to_string())
}

impl NoiseChunkGenerator {
    /// Compiles `spec`'s noise settings, its surface rule, the biome source and the carvers
    /// and decoration of the source's possible biomes for `seed`.
    pub fn new(seed: i64, spec: GeneratorSpec) -> Result<Self, PipelineError> {
        let GeneratorSpec {
            settings: settings_id,
            biome_source: biomes,
            dimension,
        } = spec;
        // One compiled settings per generator, kept for the generator's lifetime (a world
        // keeps its generator until shutdown) so the compiled surface rules can borrow it.
        let settings: &'static CompiledNoiseSettings = Box::leak(Box::new(
            DensityCompiler::new(seed)
                .compile_settings(&settings_id)
                .map_err(error)?,
        ));
        let surface =
            SurfaceGenerator::new(seed, &material_rule(&settings_id)?, settings).map_err(error)?;
        let noise = NoiseGenerator::new(seed, &settings_id)
            .map_err(error)?
            .unlit();
        let possible = biomes.possible_biomes();
        let carvers = CarverSet::for_biomes(&possible).map_err(error)?;
        let features = FeatureCompiler::builtin().map_err(error)?;
        let decorator = Decorator::new(&features, &possible).map_err(error)?;
        let structure_registry = StructureRegistry::builtin().map_err(error)?;
        let creature_pass = mob_generation(&settings_id).then(|| settings.legacy_random_source());
        Ok(Self {
            seed,
            settings_id,
            dimension,
            settings,
            surface,
            noise,
            biomes,
            carvers,
            features,
            decorator,
            decorate: true,
            simple_light: true,
            structures: false,
            structure_registry,
            starts: StartCache::new(),
            references: Mutex::new(FxHashMap::default()),
            terrain: Mutex::new(TerrainCache::with_capacity(MIN_TERRAIN_CACHE)),
            biome_cells: Mutex::new(FxHashMap::default()),
            stored_neighbours: FxHashMap::default(),
            decoration: Decorations::default(),
            creature_pass,
            facts: GenerationFactsCell::default(),
        })
    }

    /// The noise settings id.
    pub fn settings_id(&self) -> &str {
        &self.settings_id
    }

    /// The compiled noise settings.
    pub const fn settings(&self) -> &CompiledNoiseSettings {
        self.settings
    }

    /// The dimension type of the generated level.
    pub const fn dimension(&self) -> &'static DimensionType {
        self.dimension
    }

    /// The biome source.
    pub const fn biome_source(&self) -> &BiomeSource {
        &self.biomes
    }

    /// The base noise generator (heights without the beardifier).
    pub const fn noise(&self) -> &NoiseGenerator {
        &self.noise
    }

    /// Returns chunks without generator-provided light, for the server light engine.
    #[must_use]
    pub fn unlit(mut self) -> Self {
        self.simple_light = false;
        self
    }

    /// Keeps `chunks` finished chunks (at least one; 1024 by default) to answer a repeated
    /// request without rebuilding the chunk. Call it before generating anything.
    #[must_use]
    pub fn with_finished_cache(mut self, chunks: usize) -> Self {
        self.decoration = Decorations::with_capacity(chunks);
        self
    }

    /// Keeps `chunks` undecorated terrain chunks (at least one; [`MIN_TERRAIN_CACHE`] by
    /// default) for the decorations of neighbouring chunks to reuse. A server sizes it from
    /// its view distance with [`terrain_cache_for_radius`]; the chunks generated are the same
    /// at any size. Call it before generating anything.
    #[must_use]
    pub fn with_terrain_cache(mut self, chunks: usize) -> Self {
        self.terrain = Mutex::new(TerrainCache::with_capacity(chunks));
        self
    }

    /// Makes `chunks` the stored neighbours a world already has (chunks read from disk around
    /// the generated area, or test setups). The 26.4 biome step answers their cells with their
    /// block biomes at the cell's corner, as `CachedChunkBiomeResolver` does for a neighbour
    /// that no longer has noise biomes. They are kept apart from the decoration cache: a chunk
    /// this generator made always answers with its noise cells. Call it before generating
    /// anything.
    ///
    /// Nothing in the server passes stored chunks today, so a neighbour that comes from disk
    /// is answered with noise biomes where the official server reads its block (see
    /// `docs/known-differences.md`).
    #[must_use]
    pub fn with_finished_chunks(mut self, chunks: impl IntoIterator<Item = ProtoChunk>) -> Self {
        for proto in chunks {
            let pos = proto.chunk.pos();
            self.stored_neighbours.insert(pos, Arc::new(proto.chunk));
        }
        self
    }

    /// Skips biome decoration: chunks stop at the terrain status.
    #[must_use]
    pub fn without_features(mut self) -> Self {
        self.decorate = false;
        self
    }

    /// Whether the generator places structures (a world's `generate_structures`). Off by
    /// default. When on, terrain is shaped by the beardifier of the starts each chunk
    /// references, decoration places those starts, and chunks carry their `structures`
    /// compound. Structure types without a generator yet produce no start.
    #[must_use]
    pub const fn with_structures(mut self, enabled: bool) -> Self {
        self.structures = enabled;
        self
    }

    /// Stands in `generator` for structure `id` (see [`StructureRegistry::with_generator`]).
    /// Call it before generating anything: starts already computed are kept.
    #[must_use]
    pub fn with_structure_generator(
        mut self,
        id: &str,
        generator: Arc<dyn StructureGenerator>,
    ) -> Self {
        self.structure_registry = self.structure_registry.with_generator(id, generator);
        self
    }

    /// Whether structures are enabled.
    pub const fn structures_enabled(&self) -> bool {
        self.structures
    }

    /// Uses ring positions prefetched in the background from this generator's seed,
    /// settings and biome source ([`crate::structure::rings::prefetch_rings`]) instead
    /// of computing them on first use; the joins read the same positions either way.
    /// Call it before generating anything.
    #[must_use]
    pub fn with_prefetched_rings(
        mut self,
        prefetched: crate::structure::rings::PrefetchedRings,
    ) -> Self {
        self.starts.install_prefetched_rings(prefetched);
        self
    }

    /// Keeps the stronghold ring positions in `store`: a later start of the same world
    /// setup reads them instead of searching again. The positions are the same either way.
    /// Call it before generating anything.
    #[must_use]
    pub fn with_ring_store(
        mut self,
        store: Arc<dyn crate::structure::ring_cache::RingStore>,
    ) -> Self {
        self.starts.remember_rings(store, &self.settings_id);
        self
    }

    /// The structure and structure set registries.
    pub const fn structure_registry(&self) -> &StructureRegistry {
        &self.structure_registry
    }

    /// The structure starts computed so far.
    pub const fn structure_starts(&self) -> &StartCache {
        &self.starts
    }

    /// Starts the ring positions of every concentric-ring set this generator may place
    /// on a background thread, like the official server does when a level is created
    /// (its structure state starts one search per ring candidate and only joins the
    /// result when a placement needs it). The computation is the same one
    /// [`crate::structure::rings::RingCache::positions`] runs on first use, with the
    /// same forked randoms in the same order, so the positions are identical whichever
    /// thread computes them and whenever they are joined; a caller that needs them
    /// while the background thread is still running waits for the same cached result.
    /// Call it as soon as the generator exists (with structures enabled), so the
    /// searches overlap the rest of start-up instead of blocking the first terrain
    /// chunk that needs structure references. This is start-up work only: chunk
    /// generation itself keeps its usual threading. When structures are off, or the
    /// thread cannot be started, nothing changes (the first use computes them).
    pub fn start_rings_in_background(self: &Arc<Self>) {
        if !self.structures {
            return;
        }
        let version = plank_data::game_data::current();
        let generator = Arc::clone(self);
        let spawned = std::thread::Builder::new()
            .name("Plank structure rings".into())
            .spawn(move || {
                plank_data::game_data::with_version(version, || {
                    let env = generator.structure_env();
                    for &index in generator.starts.possible_sets(&env) {
                        let Some(set) = generator.structure_registry.sets().get(index) else {
                            continue;
                        };
                        if matches!(set.placement, StructurePlacement::ConcentricRings { .. }) {
                            let _ = generator.starts.rings().positions(&env, set);
                        }
                    }
                });
            });
        let _ = spawned;
    }

    /// What structure code reads from this generator.
    pub fn structure_env(&self) -> StructureEnv<'_> {
        StructureEnv {
            seed: self.seed,
            terrain: BaseTerrain::Noise(&self.noise),
            biomes: &self.biomes,
            router: Some(self.settings.router()),
            features: &self.features,
            registry: &self.structure_registry,
            heights: self.heights(),
            level: HeightContext {
                min_y: self.dimension.min_y,
                height: self.dimension.height,
                sea_level: self.settings.sea_level(),
            },
        }
    }

    /// The world seed.
    pub const fn seed(&self) -> i64 {
        self.seed
    }

    /// The compiled features.
    pub const fn features(&self) -> &FeatureSet {
        &self.features
    }

    /// The biome decoration lists and their global order.
    pub const fn decorator(&self) -> &Decorator {
        &self.decorator
    }

    /// The generation heights (`WorldGenerationContext`): the noise settings' bottom and
    /// height clamped to the level's.
    fn heights(&self) -> HeightContext {
        let min_y = self.settings.min_y().max(self.dimension.min_y);
        let top = (self.settings.min_y() + self.settings.height())
            .min(self.dimension.min_y + self.dimension.height);
        HeightContext {
            min_y,
            height: top - min_y,
            sea_level: self.settings.sea_level(),
        }
    }

    /// The chunk at the terrain status: biomes, base noise, surface and carvers, with the
    /// world-generation heightmaps as the terrain step leaves them and the final heightmaps
    /// primed.
    pub fn terrain_chunk(&self, pos: ChunkPos, dimension: &'static DimensionType) -> Chunk {
        let cell = match self.terrain.lock() {
            Ok(mut cache) => {
                if let Some(cell) = cache.chunks.get(&pos) {
                    std::sync::Arc::clone(cell)
                } else {
                    if cache.chunks.len() >= cache.capacity
                        && let Some(oldest) = cache.order.pop_front()
                    {
                        cache.chunks.remove(&oldest);
                    }
                    let cell = std::sync::Arc::new(std::sync::OnceLock::new());
                    cache.order.push_back(pos);
                    cache.chunks.insert(pos, std::sync::Arc::clone(&cell));
                    cell
                }
            }
            Err(_) => std::sync::Arc::new(std::sync::OnceLock::new()),
        };
        cell.get_or_init(|| self.build_terrain_chunk(pos, dimension))
            .clone()
    }

    fn build_terrain_chunk(&self, pos: ChunkPos, dimension: &'static DimensionType) -> Chunk {
        let beardifier = if self.structures {
            self.beardifier(pos)
        } else {
            Beardifier::EMPTY
        };
        let resolver = |x: i32, y: i32, z: i32| self.stored_noise_biome(x, y, z, dimension);
        let surface = self.surface.clone().with_biome_resolver(&resolver);
        let context = DensityContext::with_beardifier(&beardifier);
        let mut chunk = if let Some(volume) =
            self.settings
                .chunk_volume(pos, dimension.min_y, dimension.height)
        {
            // One noise state through fill, surface and carvers, like vanilla's noise chunk.
            let noise = ChunkNoise::new(self.settings, volume, context);
            let mut chunk = self.noise.fill(&noise, pos, dimension);
            self.fill_biomes(&mut chunk, pos, dimension);
            // Carvers read the noise biome on purpose, in 26.4 too
            // (`ChunkGenerator.getBiomeGenerationSettingsForCarver`).
            let carver_biome = |x: i32, y: i32, z: i32| self.noise_biome(x, y, z);
            if game_data::current() == GameVersion::V26_4 {
                let mask =
                    self.carvers
                        .carving_mask(self.seed, self.settings, pos, Some(&carver_biome));
                surface.build_terrain_26_4(&mut chunk, &noise, mask.as_ref());
            } else {
                surface.apply_with(&mut chunk, &noise);
                self.carvers.carve_in_biomes(
                    self.seed,
                    self.settings,
                    &surface,
                    &mut chunk,
                    &noise,
                    Some(&carver_biome),
                );
            }
            chunk
        } else {
            let mut chunk = self.noise.generate_in(pos, dimension, context);
            self.fill_biomes(&mut chunk, pos, dimension);
            chunk
        };
        // Chunks are not lit before decoration: vanilla's light engine has no data for them,
        // so features read full sky light and no block light (mushroom survival depends on
        // it). Light is computed after decoration.
        chunk.put_light(plank_world::ChunkLight::null(0));
        chunk.prime_heightmaps(&HeightmapKind::ALL);
        chunk
    }

    /// Fills the chunk's noise biomes, then in 26.4 replaces them with one biome per block
    /// (the biomes step, `ChunkStatusTasks.upscaleBiomes`).
    fn fill_biomes(&self, chunk: &mut Chunk, pos: ChunkPos, dimension: &'static DimensionType) {
        self.biomes.fill_chunk(self.settings.router(), chunk);
        if game_data::current() == GameVersion::V26_4 {
            self.upscale_chunk_biomes(pos, dimension, chunk);
        }
    }

    /// `ChunkGenerator.createBiomes` of 26.4: every section's 4096 block biomes from the noise
    /// biomes of the chunk and its eight neighbours (`CachedChunkBiomeResolver`).
    ///
    /// A neighbour answers the cell, its height limited by [`clamp_cell`], from the noise
    /// source; only a chunk explicitly given as stored ([`Self::with_finished_chunks`])
    /// answers its block biome at the cell's corner, [`cell_block`]. The chunk itself still
    /// has its noise biomes here and answers them. The seed is the world seed:
    /// [`crate::biome_upscale::upscale_biomes`] hashes it itself.
    fn upscale_chunk_biomes(
        &self,
        pos: ChunkPos,
        dimension: &'static DimensionType,
        chunk: &mut Chunk,
    ) {
        let low = dimension.min_section_y();
        let count = i32::try_from(dimension.section_count()).unwrap_or(0);
        let sections = low..low + count;
        // The 3×3 neighbours resolved once, like the official StaticCache2D: a stored chunk
        // is looked up once per neighbour, not once per border cell.
        let mut neighbours: FxHashMap<ChunkPos, Option<&Chunk>> = FxHashMap::default();
        for dz in -1..=1 {
            for dx in -1..=1 {
                let at = ChunkPos::new(pos.x + dx, pos.z + dz);
                neighbours.insert(at, self.stored_neighbours.get(&at).map(Arc::as_ref));
            }
        }
        let noise = |x: i32, y: i32, z: i32| {
            let at = ChunkPos::new(x >> 2, z >> 2);
            if at != pos
                && let Some(Some(stored)) = neighbours.get(&at)
            {
                let block = cell_block((x, y, z), &sections);
                return stored.biome_at(block.x, block.y, block.z);
            }
            self.stored_noise_biome(x, clamp_cell(y, &sections), z, dimension)
        };
        // Each section's container is packed directly from the reused scratch, on this
        // worker thread, instead of through a fresh set of values per chunk.
        crate::biome_upscale::upscale_biomes_reusing(
            noise,
            self.seed,
            pos,
            sections.clone(),
            &mut |index, values| {
                if let Some(section) = chunk.section_mut(index) {
                    section.set_block_biomes(values);
                }
            },
        );
    }

    /// The Y a new world spawns at: the first free block above the generated terrain surface
    /// (motion-blocking heightmap) at block (0, 0). Vanilla searches for a spawn column with
    /// the climate sampler; Plank keeps the spawn at (0, 0).
    pub fn surface_spawn_height(&self, dimension: &'static DimensionType) -> i32 {
        let chunk = self.terrain_chunk(ChunkPos::new(0, 0), dimension);
        let storage = chunk
            .heightmaps()
            .get(HeightmapKind::MotionBlocking)
            .cloned()
            .unwrap_or_else(|| chunk.primed_heightmap(HeightmapKind::MotionBlocking));
        chunk.min_y() + i32::try_from(storage.get(0)).unwrap_or(0)
    }

    /// The noise biome a chunk stores for a quart cell (`y` already clamped to the chunk):
    /// the chunk's biomes filled in vanilla's order. The climate search keeps its previous
    /// result as the first candidate, so a cell exactly on a parameter boundary takes the
    /// biome the fill order leads to; reading the filled chunk reproduces that, a fresh lookup
    /// may not.
    pub fn stored_noise_biome(
        &self,
        quart_x: i32,
        quart_y: i32,
        quart_z: i32,
        dimension: &'static DimensionType,
    ) -> u32 {
        let pos = ChunkPos::new(quart_x >> 2, quart_z >> 2);
        let cached = self
            .biome_cells
            .lock()
            .ok()
            .and_then(|cells| cells.get(&pos).cloned());
        let cells = cached.unwrap_or_else(|| {
            let mut chunk = Chunk::empty(pos, dimension, plains_biome_id());
            self.biomes.fill_chunk(self.settings.router(), &mut chunk);
            let mut cells = Vec::with_capacity(chunk.sections().len() * 64);
            for section in chunk.sections() {
                for index in 0..64 {
                    cells.push(section.biomes().get(index));
                }
            }
            let cells = std::sync::Arc::new(cells);
            if let Ok(mut cache) = self.biome_cells.lock() {
                if cache.len() >= BIOME_CELL_CACHE {
                    cache.clear();
                }
                cache.insert(pos, std::sync::Arc::clone(&cells));
            }
            cells
        });
        let section = quart_y.div_euclid(4) - dimension.min_y.div_euclid(16);
        let index = usize::try_from(section).unwrap_or(0) * 64
            + plank_world::ContainerKind::Biomes.index(
                usize::try_from(quart_x & 3).unwrap_or(0),
                usize::try_from(quart_y & 3).unwrap_or(0),
                usize::try_from(quart_z & 3).unwrap_or(0),
            );
        cells.get(index).copied().unwrap_or_else(plains_biome_id)
    }

    /// The noise biome at quart coordinates, straight from the biome source.
    pub fn noise_biome(&self, quart_x: i32, quart_y: i32, quart_z: i32) -> u32 {
        self.biomes
            .biome_at(self.settings.router(), quart_x, quart_y, quart_z)
            .unwrap_or_else(plains_biome_id)
    }

    /// Builds the 5×5 terrain around `center` and decorates its 3×3 inner chunks in the fixed
    /// order. The trace, when given, records every placed feature with labels
    /// `"{case} {chunk_x} {chunk_z}"`; `filter` restricts decoration to the placed features it
    /// accepts (a debugging aid).
    pub fn decorate_around(
        &self,
        center: ChunkPos,
        dimension: &'static DimensionType,
        mut trace: Option<&mut Trace>,
        case: &str,
        filter: Option<&dyn Fn(&str) -> bool>,
    ) -> FxHashMap<ChunkPos, ProtoChunk> {
        let mut chunks = FxHashMap::default();
        for dz in -2..=2 {
            for dx in -2..=2 {
                let pos = ChunkPos::new(center.x + dx, center.z + dz);
                chunks.insert(pos, ProtoChunk::new(self.terrain_chunk(pos, dimension)));
            }
        }
        if !self.decorate {
            return chunks;
        }
        let fallback = |x: i32, y: i32, z: i32| self.noise_biome(x, y, z);
        for dz in -1..=1 {
            for dx in -1..=1 {
                let pos = ChunkPos::new(center.x + dx, center.z + dz);
                let label = format!("{case} {} {}", pos.x, pos.z);
                let mut level = FeatureLevel::new(
                    &mut chunks,
                    pos,
                    self.seed,
                    self.settings.sea_level(),
                    &fallback,
                )
                .in_dimension(self.dimension.name)
                .with_facts(self.facts.get());
                if let Some(trace) = trace.as_deref_mut() {
                    level = level.with_trace(trace);
                }
                let mut placer = self.structure_placer(pos);
                self.decorator.decorate_with_structures(
                    &mut level,
                    pos,
                    self.heights(),
                    &label,
                    filter,
                    placer
                        .as_mut()
                        .map(|placer| placer as &mut dyn StructurePlacer),
                );
                if let Some(proto) = chunks.get_mut(&pos) {
                    proto.decorated = true;
                }
            }
        }
        chunks
    }
}

impl NoiseChunkGenerator {
    /// The finished proto chunk at `pos`: every chunk of its 3×3 decorated exactly once into
    /// the shared state (see the module docs).
    fn finished_chunk(&self, pos: ChunkPos, dimension: &'static DimensionType) -> ProtoChunk {
        if !self.decorate {
            let mut proto = ProtoChunk::new(self.terrain_chunk(pos, dimension));
            self.attach_structures(&mut proto.chunk);
            return proto;
        }
        if let Some(proto) = self.decoration.cached(pos) {
            return proto;
        }
        // Terrain needs no shared state: build the 7×7 the pending decorations may read
        // before taking the lock (the terrain cache keeps them).
        let mut terrain = FxHashMap::default();
        for dz in -TERRAIN_WINDOW..=TERRAIN_WINDOW {
            for dx in -TERRAIN_WINDOW..=TERRAIN_WINDOW {
                let at = ChunkPos::new(pos.x + dx, pos.z + dz);
                terrain.insert(at, self.terrain_chunk(at, dimension));
            }
        }
        let fallback = |x: i32, y: i32, z: i32| self.noise_biome(x, y, z);
        self.decoration.finish(
            pos,
            dimension,
            &|at| {
                terrain
                    .get(&at)
                    .cloned()
                    .unwrap_or_else(|| self.terrain_chunk(at, dimension))
            },
            &|window, target| {
                let mut level = FeatureLevel::in_window(
                    window,
                    target,
                    self.seed,
                    self.settings.sea_level(),
                    &fallback,
                )
                .in_dimension(self.dimension.name)
                .with_facts(self.facts.get());
                let mut placer = self.structure_placer(target);
                self.decorator.decorate_with_structures(
                    &mut level,
                    target,
                    self.heights(),
                    "",
                    None,
                    placer
                        .as_mut()
                        .map(|placer| placer as &mut dyn StructurePlacer),
                );
            },
            &|chunk| self.attach_structures(chunk),
        )
    }
}

impl NoiseChunkGenerator {
    /// `createReferences` for `chunk` (cached): the valid starts within ±8 chunks whose box
    /// crosses the chunk's column, per structure in registry order.
    pub fn chunk_references(&self, chunk: ChunkPos) -> Arc<ChunkReferences> {
        if let Ok(cache) = self.references.lock()
            && let Some(found) = cache.get(&chunk)
        {
            return Arc::clone(found);
        }
        // Computed outside the lock: the result only depends on the starts, so threads that
        // race here compute the same references.
        let references = Arc::new(self.starts.references(&self.structure_env(), chunk));
        if let Ok(mut cache) = self.references.lock() {
            if cache.len() >= REFERENCES_CACHE {
                cache.clear();
            }
            cache.insert(chunk, Arc::clone(&references));
        }
        references
    }

    /// The referenced starts of `chunk` whose structure passes `keep`, in registry order and,
    /// per structure, in `References` order (`startsForStructure`).
    fn referenced_starts(
        &self,
        chunk: ChunkPos,
        keep: impl Fn(&Structure) -> bool,
    ) -> Vec<(ChunkPos, usize, SharedStart)> {
        let env = self.structure_env();
        let references = self.chunk_references(chunk);
        let mut found = Vec::new();
        for entry in &references.structures {
            if !keep(&entry.structure) {
                continue;
            }
            for &start_chunk in &entry.chunks {
                if let Some(start) = self.starts.start(&env, start_chunk, entry.structure.index) {
                    found.push((start_chunk, entry.structure.index, start));
                }
            }
        }
        found
    }

    /// `Beardifier.forStructuresInChunk`: the beardifier of terrain chunk `chunk` from the
    /// starts it references whose structure adapts the terrain.
    pub fn beardifier(&self, chunk: ChunkPos) -> Beardifier {
        let starts = self.referenced_starts(chunk, |structure| {
            structure.terrain_adaptation != TerrainAdaptation::None
        });
        if starts.is_empty() {
            return Beardifier::EMPTY;
        }
        let guards = lock_starts(&starts);
        Beardifier::for_starts(chunk, guards.iter().map(|guard| &**guard))
    }

    /// The chunk's `structures` compound: its own valid starts and its `References`, both in
    /// structure registry order.
    pub fn structures_tag(&self, chunk: ChunkPos) -> plank_nbt::Compound {
        structures_tag(
            &self.structure_env(),
            &self.starts,
            &self.chunk_references(chunk),
            chunk,
        )
    }

    /// Writes the chunk's `structures` compound when structures are on.
    fn attach_structures(&self, chunk: &mut Chunk) {
        if self.structures {
            chunk.set_structures(self.structures_tag(chunk.pos()));
        }
    }

    /// The structure pass of `chunk`'s decoration, when structures are on.
    fn structure_placer(&self, chunk: ChunkPos) -> Option<ChunkStructures<'_>> {
        if !self.structures {
            return None;
        }
        Some(ChunkStructures {
            registry: &self.structure_registry,
            starts: &self.starts,
            env: self.structure_env(),
            references: self.chunk_references(chunk),
            chunk,
            chunk_box: writable_area(chunk, self.dimension.min_y, self.dimension.height),
        })
    }
}

/// A chunk's `structures` compound: its own valid starts (from `starts`) and its
/// `references`, both in structure registry order.
pub(crate) fn structures_tag(
    env: &StructureEnv<'_>,
    starts: &StartCache,
    references: &ChunkReferences,
    chunk: ChunkPos,
) -> plank_nbt::Compound {
    let own = starts.starts(env, chunk);
    let mut found: Vec<(ChunkPos, usize, SharedStart)> = own
        .structures
        .iter()
        .zip(&own.starts)
        .map(|(&index, start)| (chunk, index, Arc::clone(start)))
        .collect();
    found.sort_by_key(|&(_, index, _)| index);
    let guards = lock_starts(&found);
    let named: Vec<(&str, &StructureStart)> = guards
        .iter()
        .filter_map(|guard| {
            let start: &StructureStart = guard;
            start
                .structure
                .as_ref()
                .map(|structure| (structure.id.as_str(), start))
        })
        .collect();
    nbt::structures_tag(
        named,
        references
            .structures
            .iter()
            .map(|entry| (entry.structure.id.as_str(), entry.chunks.as_slice())),
    )
}

/// `getWritableArea`: the chunk's columns from one above the bottom of the world to its top.
pub const fn writable_area(chunk: ChunkPos, min_y: i32, height: i32) -> BoundingBox {
    let x = chunk.x * 16;
    let z = chunk.z * 16;
    BoundingBox::new(x, min_y + 1, z, x + 15, min_y + height - 1, z + 15)
}

/// Locks `starts` in one global order (start chunk, then structure index), so threads that
/// hold several start locks at once cannot deadlock, and returns the guards in the order
/// given. Poisoned starts are left out.
fn lock_starts(starts: &[(ChunkPos, usize, SharedStart)]) -> Vec<MutexGuard<'_, StructureStart>> {
    let mut order: Vec<usize> = (0..starts.len()).collect();
    order.sort_by_key(|&position| {
        let (chunk, index, _) = &starts[position];
        (chunk.x, chunk.z, *index)
    });
    let mut guards: Vec<Option<MutexGuard<'_, StructureStart>>> =
        starts.iter().map(|_| None).collect();
    for position in order {
        guards[position] = starts[position].2.lock().ok();
    }
    guards.into_iter().flatten().collect()
}

/// The structure pass of one chunk's decoration: the starts the chunk references, placed
/// structure by structure inside the chunk's writable area.
pub(crate) struct ChunkStructures<'g> {
    /// The structures, for their order per decoration step.
    pub(crate) registry: &'g StructureRegistry,
    /// The starts.
    pub(crate) starts: &'g StartCache,
    /// The generator's structure environment.
    pub(crate) env: StructureEnv<'g>,
    /// The decorated chunk's `References`.
    pub(crate) references: Arc<ChunkReferences>,
    /// The decorated chunk.
    pub(crate) chunk: ChunkPos,
    /// Its writable area ([`writable_area`]).
    pub(crate) chunk_box: BoundingBox,
}

impl ChunkStructures<'_> {
    fn structure(&self, step: usize, index: usize) -> Option<&Arc<Structure>> {
        let step = *GenerationStep::ALL.get(step)?;
        self.registry.structures_in_step(step).nth(index)
    }
}

impl StructurePlacer for ChunkStructures<'_> {
    fn count(&self, step: usize) -> usize {
        GenerationStep::ALL
            .get(step)
            .map_or(0, |&step| self.registry.structures_in_step(step).count())
    }

    fn place(
        &mut self,
        level: &mut FeatureLevel<'_>,
        random: &mut Random,
        step: usize,
        index: usize,
        label: &str,
    ) {
        let Some(structure) = self.structure(step, index).cloned() else {
            return;
        };
        let start_chunks = self.references.chunks_of(structure.index);
        let mut traced = false;
        for &start_chunk in start_chunks {
            let Some(shared) = self.starts.start(&self.env, start_chunk, structure.index) else {
                continue;
            };
            // One start lock at a time, and no other lock is taken while it is held.
            let Ok(mut start) = shared.lock() else {
                continue;
            };
            if !start.is_valid() {
                continue;
            }
            if !traced {
                level.trace_begin(label, &structure.id);
                traced = true;
            }
            let mut context = PostProcessContext {
                level: &mut *level,
                env: self.env,
                random: &mut *random,
                chunk_box: self.chunk_box,
                chunk: self.chunk,
                reference_pos: BlockPos::new(0, 0, 0),
            };
            start.place_in_chunk(&mut context);
        }
    }
}

#[cfg(test)]
mod locate_tests {
    use super::Spiral;

    #[test]
    fn spiral_follows_vanillas_order() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let positions: Vec<(i32, i32)> = Spiral::new((0, 0), 1).collect();
        assert_eq!(
            positions,
            [
                (0, 0),
                (1, 0),
                (1, 1),
                (0, 1),
                (-1, 1),
                (-1, 0),
                (-1, -1),
                (0, -1),
                (1, -1)
            ]
        );
        assert_eq!(Spiral::new((5, 7), 0).collect::<Vec<_>>(), [(5, 7)]);
        assert_eq!(Spiral::new((0, 0), 2).count(), 25);
    }
}

/// Squared horizontal distance between `origin` and `pos`.
fn horizontal_distance_sqr(origin: BlockPos, pos: BlockPos) -> f64 {
    let dx = f64::from(pos.x - origin.x);
    let dz = f64::from(pos.z - origin.z);
    dx * dx + dz * dz
}

/// The positions `BlockPos.spiralAround(centre, radius, EAST, SOUTH)` yields, in order.
struct Spiral {
    directions: [(i32, i32); 4],
    legs: i32,
    leg: i32,
    leg_size: i32,
    leg_index: i32,
    cursor: (i32, i32),
    last: (i32, i32),
    done: bool,
}

impl Spiral {
    fn new(center: (i32, i32), radius: i32) -> Self {
        let directions = [(1, 0), (0, 1), (-1, 0), (0, -1)];
        let cursor = (center.0 + directions[1].0, center.1 + directions[1].1);
        Self {
            directions,
            legs: 4 * radius,
            leg: -1,
            leg_size: 0,
            leg_index: 0,
            cursor,
            last: cursor,
            done: false,
        }
    }
}

impl Iterator for Spiral {
    type Item = (i32, i32);

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        let direction = self.directions[usize::try_from((self.leg + 4) % 4).unwrap_or(0)];
        self.cursor = (self.last.0 + direction.0, self.last.1 + direction.1);
        self.last = self.cursor;
        if self.leg_index >= self.leg_size {
            if self.leg >= self.legs {
                self.done = true;
                return None;
            }
            self.leg += 1;
            self.leg_index = 0;
            self.leg_size = self.leg / 2 + 1;
        }
        self.leg_index += 1;
        Some(self.cursor)
    }
}

/// `Mth.outFromOrigin(origin, lower, upper, step)` as a list.
fn out_from_origin(origin: i32, lower: i32, upper: i32, step: i32) -> Vec<i32> {
    let origin = origin.clamp(lower, upper);
    let mut out = Vec::new();
    let mut cursor = origin;
    loop {
        out.push(cursor);
        let distance = (origin - cursor).abs();
        if !(origin - distance >= lower || origin + distance <= upper) {
            break;
        }
        let previous_was_negative = cursor <= origin;
        let can_move_positive = origin + distance + step <= upper;
        let next = if !previous_was_negative || !can_move_positive {
            let attempted = origin - distance - if previous_was_negative { step } else { 0 };
            if attempted >= lower {
                attempted
            } else {
                origin + distance + step
            }
        } else {
            origin + distance + step
        };
        cursor = next;
    }
    out
}

impl NoiseChunkGenerator {
    /// `/locate structure` (see [`ChunkGenerator::locate_structure`]): a ring scan of the
    /// structure sets holding a wanted structure, checking each placement's candidate chunk
    /// (a candidate outside the world border is skipped, as Paper skips ring positions).
    pub fn locate_structure(
        &self,
        targets: &[Identifier],
        origin: BlockPos,
        radius: i32,
        chunk_in_bounds: &dyn Fn(ChunkPos) -> bool,
    ) -> Option<(BlockPos, Identifier)> {
        self.find_structure(targets, origin, radius, false, chunk_in_bounds)
    }

    /// `StructureManager.getStructureWithPieceAt`: whether `pos` lies inside a piece
    /// of a valid start of one of `wanted` that the chunk at `pos` references, read
    /// from the saved starts and references of the loaded chunks `chunk_at` answers.
    /// A referenced start chunk that is not loaded answers from the generator's own
    /// start for it (vanilla loads that chunk at `STRUCTURE_STARTS`).
    pub fn structure_has_piece_at<'a>(
        &self,
        pos: BlockPos,
        wanted: &[Identifier],
        chunk_at: &dyn Fn(ChunkPos) -> Option<&'a Chunk>,
    ) -> bool {
        if !self.structures {
            return false;
        }
        let holder = pos.chunk();
        let Some(structures) = chunk_at(holder).and_then(Chunk::structures) else {
            return false;
        };
        for wanted in wanted {
            let referenced =
                plank_world::structure_bounds::references(structures, wanted.as_str(), holder);
            for start_chunk in referenced {
                if let Some(chunk) = chunk_at(start_chunk) {
                    let Some(start) = chunk.structures().and_then(|structures| {
                        plank_world::structure_bounds::start(structures, wanted.as_str())
                    }) else {
                        continue;
                    };
                    if plank_world::structure_bounds::has_piece_at(start, pos) {
                        return true;
                    }
                    continue;
                }
                // Not loaded: vanilla loads the start chunk at `STRUCTURE_STARTS`, so the
                // generator's start for it answers (the saved path still comes first).
                let Some(structure) = self.structure_registry.structure(wanted.as_str()) else {
                    continue;
                };
                let env = self.structure_env();
                let starts = self.starts.starts(&env, start_chunk);
                for (shared, index) in starts.starts.iter().zip(&starts.structures) {
                    if *index != structure.index {
                        continue;
                    }
                    let Ok(start) = shared.lock() else {
                        continue;
                    };
                    if start.pieces.iter().any(|piece| piece.bbox().is_inside(pos)) {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// `ChunkGenerator.findNearestMapStructure` for an exploration map (see
    /// [`ChunkGenerator::locate_map_structure`]): [`Self::locate_structure`]'s scan, but a
    /// found start is claimed when `create_reference` (each start is referenced once, so a
    /// second map skips it) and only the reference position is returned.
    pub fn locate_map_structure(
        &self,
        targets: &[Identifier],
        origin: BlockPos,
        radius: i32,
        create_reference: bool,
    ) -> Option<BlockPos> {
        // The border check only exists on the concentric-rings path in Paper; a map's
        // random-spread scan is not bounded, and no vanilla map targets a ring structure.
        self.find_structure(targets, origin, radius, create_reference, &|_| true)
            .map(|(pos, _)| pos)
    }

    /// The ring scan of [`Self::locate_structure`], claiming a found start when
    /// `create_reference`.
    fn find_structure(
        &self,
        targets: &[Identifier],
        origin: BlockPos,
        radius: i32,
        create_reference: bool,
        chunk_in_bounds: &dyn Fn(ChunkPos) -> bool,
    ) -> Option<(BlockPos, Identifier)> {
        if !self.structures {
            return None;
        }
        let wanted: Vec<usize> = self
            .structure_registry
            .structures()
            .iter()
            .filter(|structure| targets.iter().any(|target| target.as_str() == structure.id))
            .map(|structure| structure.index)
            .collect();
        if wanted.is_empty() {
            return None;
        }
        let contains = |index: usize| wanted.contains(&index);
        let env = self.structure_env();
        // Stronghold rings first, like vanilla.
        if let Some(found) =
            self.find_structure_in_rings(&env, &contains, origin, create_reference, chunk_in_bounds)
        {
            return Some(found);
        }
        self.find_structure_in_spread(&env, &contains, origin, radius, create_reference)
    }

    /// The nearest valid start of a concentric-rings placement (the strongholds), if any.
    fn find_structure_in_rings(
        &self,
        env: &StructureEnv<'_>,
        contains: &dyn Fn(usize) -> bool,
        origin: BlockPos,
        create_reference: bool,
        chunk_in_bounds: &dyn Fn(ChunkPos) -> bool,
    ) -> Option<(BlockPos, Identifier)> {
        let placement = self.starts.placement(*env);
        let mut nearest: Option<(BlockPos, Identifier)> = None;
        let mut nearest_distance = f64::MAX;
        for set in self.structure_registry.sets() {
            if !matches!(set.placement, StructurePlacement::ConcentricRings { .. })
                || !set
                    .structures
                    .iter()
                    .any(|selection| contains(selection.structure.index))
            {
                continue;
            }
            let Some(rings) = placement.rings().positions(env, set) else {
                continue;
            };
            for chunk in rings.positions() {
                if !chunk_in_bounds(*chunk) {
                    continue;
                }
                if let Some(found) = self.structure_at(
                    env,
                    *chunk,
                    set.placement.common().locate_offset,
                    contains,
                    create_reference,
                ) {
                    let distance = horizontal_distance_sqr(origin, found.0);
                    if distance < nearest_distance {
                        nearest_distance = distance;
                        nearest = Some(found);
                    }
                }
            }
        }
        nearest
    }

    /// The first ring of the chunk-grid spiral holding a valid start, the nearest one in it.
    fn find_structure_in_spread(
        &self,
        env: &StructureEnv<'_>,
        contains: &dyn Fn(usize) -> bool,
        origin: BlockPos,
        radius: i32,
        create_reference: bool,
    ) -> Option<(BlockPos, Identifier)> {
        let placement = self.starts.placement(*env);
        let origin_chunk = ChunkPos::new(origin.x >> 4, origin.z >> 4);
        for radius in 0..=radius {
            let mut found_here: Option<(BlockPos, Identifier)> = None;
            let mut here_distance = f64::MAX;
            for set in self.structure_registry.sets() {
                if !set
                    .structures
                    .iter()
                    .any(|selection| contains(selection.structure.index))
                {
                    continue;
                }
                let StructurePlacement::RandomSpread {
                    common,
                    spacing,
                    separation,
                    spread_type,
                } = &set.placement
                else {
                    continue;
                };
                for x in -radius..=radius {
                    for z in -radius..=radius {
                        if x != -radius && x != radius && z != -radius && z != radius {
                            continue;
                        }
                        let chunk = potential_structure_chunk(
                            env.seed,
                            *spacing,
                            *separation,
                            *spread_type,
                            common.salt,
                            origin_chunk.x.wrapping_add(spacing.wrapping_mul(x)),
                            origin_chunk.z.wrapping_add(spacing.wrapping_mul(z)),
                        );
                        if !placement.is_structure_chunk(set, chunk.x, chunk.z) {
                            continue;
                        }
                        if let Some(found) = self.structure_at(
                            env,
                            chunk,
                            common.locate_offset,
                            contains,
                            create_reference,
                        ) {
                            let distance = horizontal_distance_sqr(origin, found.0);
                            if distance < here_distance {
                                here_distance = distance;
                                found_here = Some(found);
                            }
                        }
                    }
                }
            }
            if found_here.is_some() {
                return found_here;
            }
        }
        None
    }

    /// The first wanted valid start of `chunk`, at the chunk's corner plus `offset` (the
    /// placement's `locate_offset`, what `StructurePlacement.getLocatePos` reports); with
    /// `claim` only a start that can still be referenced is taken, and is referenced.
    fn structure_at(
        &self,
        env: &StructureEnv<'_>,
        chunk: ChunkPos,
        offset: (i32, i32, i32),
        wanted: &dyn Fn(usize) -> bool,
        claim: bool,
    ) -> Option<(BlockPos, Identifier)> {
        let starts = self.starts.starts(env, chunk);
        for shared in &starts.starts {
            let mut start = shared.lock().ok()?;
            let Some(structure) = start.structure.clone() else {
                continue;
            };
            if !start.is_valid() || !wanted(structure.index) {
                continue;
            }
            if claim {
                if !start.can_be_referenced() {
                    continue;
                }
                start.add_reference();
            }
            let id = Identifier::parse(&structure.id).ok()?;
            return Some((
                BlockPos::new(
                    chunk.x.wrapping_mul(16).wrapping_add(offset.0),
                    offset.1,
                    chunk.z.wrapping_mul(16).wrapping_add(offset.2),
                ),
                id,
            ));
        }
        None
    }

    /// `/locate biome` (see [`ChunkGenerator::locate_biome`]): vanilla's spiral of sample
    /// columns, each sampling Y from the origin outwards; the position and the biome found.
    pub fn locate_biome(
        &self,
        targets: &[Identifier],
        origin: BlockPos,
        radius: i32,
        horizontal: i32,
        vertical: i32,
    ) -> Option<(BlockPos, Identifier)> {
        let wanted: Vec<(u32, &Identifier)> = targets
            .iter()
            .filter_map(|target| Some((crate::biome_id(target.as_str())?, target)))
            .collect();
        if wanted.is_empty() {
            return None;
        }
        let sample_radius = radius.div_euclid(horizontal);
        let min_y = self.dimension.min_y;
        let max_y = self.dimension.min_y + self.dimension.height;
        let ys = out_from_origin(origin.y, min_y + 1, max_y + 1, vertical);
        for (dx, dz) in Spiral::new((0, 0), sample_radius) {
            let block_x = origin.x.wrapping_add(dx.wrapping_mul(horizontal));
            let block_z = origin.z.wrapping_add(dz.wrapping_mul(horizontal));
            let (quart_x, quart_z) = (block_x >> 2, block_z >> 2);
            for block_y in &ys {
                let biome = self.noise_biome(quart_x, block_y >> 2, quart_z);
                if let Some((_, name)) = wanted.iter().find(|(id, _)| *id == biome) {
                    return Some((BlockPos::new(block_x, *block_y, block_z), (*name).clone()));
                }
            }
        }
        None
    }

    /// The biome at `pos` (`Level.getBiome`) for a map's biome preview (see
    /// [`ChunkGenerator::biome_at`]).
    pub fn biome_at(&self, pos: BlockPos) -> Option<Identifier> {
        let id = self.noise_biome(pos.x >> 2, pos.y >> 2, pos.z >> 2);
        let name = plank_data::registry::synced_registry(crate::BIOME_REGISTRY)?.entry(id)?;
        Identifier::parse(name).ok()
    }

    /// `/place structure`: generates `structure` at the chunk of `pos` and places its pieces
    /// into `level` (see [`ChunkGenerator::place_structure`]).
    pub fn place_structure_at(
        &self,
        structure_id: &str,
        pos: BlockPos,
        level: &mut dyn PlaceLevel,
    ) -> PlaceOutcome {
        place_structure_in(
            &self.structure_registry,
            self.structure_env(),
            structure_id,
            pos,
            level,
        )
    }

    /// `/place template`: places the structure template `template` at `pos` (see
    /// [`ChunkGenerator::place_template`]).
    #[allow(
        clippy::too_many_arguments,
        reason = "one call of vanilla's placeTemplate"
    )]
    pub fn place_template_at(
        &self,
        template_id: &str,
        pos: BlockPos,
        rotation: Rotation,
        mirror: Mirror,
        integrity: f32,
        seed: i64,
        strict: bool,
        level: &mut dyn PlaceLevel,
    ) -> PlaceOutcome {
        place_template_in(
            level,
            template_id,
            pos,
            rotation,
            mirror,
            integrity,
            seed,
            strict,
        )
    }

    /// `/place jigsaw`: generates a jigsaw structure from `pool` anchored on `target` at
    /// `pos` (see [`ChunkGenerator::place_jigsaw`]).
    pub fn place_jigsaw_at(
        &self,
        pool: &str,
        target: &str,
        max_depth: i32,
        pos: BlockPos,
        level: &mut dyn PlaceLevel,
    ) -> PlaceOutcome {
        crate::structure::jigsaw::place_jigsaw(
            &self.structure_env(),
            level,
            pool,
            target,
            max_depth,
            pos,
        )
    }

    /// A jigsaw block's generate button on this generator (see
    /// [`ChunkGenerator::generate_jigsaw_block`]): draws from the handed-over live level
    /// random, generation order and all.
    #[allow(
        clippy::too_many_arguments,
        reason = "mirrors JigsawBlockEntity.generate"
    )]
    pub fn generate_jigsaw_block_at(
        &self,
        pool: &str,
        target: &str,
        levels: i32,
        pos: BlockPos,
        keep_jigsaws: bool,
        random: &mut LevelRandomState,
        level: &mut dyn PlaceLevel,
    ) -> PlaceOutcome {
        let mut live = crate::structure::jigsaw::level_random(random);
        let outcome = crate::structure::jigsaw::generate_jigsaw(
            &self.structure_env(),
            level,
            pool,
            target,
            levels,
            pos,
            keep_jigsaws,
            &mut live,
        );
        crate::structure::jigsaw::store_level_random(live, random);
        outcome
    }
}

/// `/place structure` on a generator with a structure registry and environment.
pub(crate) fn place_structure_in(
    registry: &StructureRegistry,
    env: StructureEnv<'_>,
    structure_id: &str,
    pos: BlockPos,
    level: &mut dyn PlaceLevel,
) -> PlaceOutcome {
    let Some(structure) = registry.structure(structure_id).cloned() else {
        return PlaceOutcome::Failed;
    };
    if structure.generator.is_none() {
        return PlaceOutcome::Failed;
    }
    // The command generates with a predicate that allows every biome.
    let mut start = structure.generate_with(&env, pos.chunk(), 0, true);
    if !start.is_valid() {
        return PlaceOutcome::Failed;
    }
    let Some(bbox) = start.bbox() else {
        return PlaceOutcome::Failed;
    };
    // Vanilla refuses a structure whose whole box is not loaded (`argument.pos.unloaded`).
    for chunk in bbox.intersecting_chunks() {
        if level.chunk(chunk).is_none() {
            return PlaceOutcome::NotLoaded;
        }
    }
    // Vanilla passes the live level random into every chunk of the placement, so its
    // draws (loot seeds included) come from that stream and leave it advanced.
    let mut state = level.level_random_state();
    let mut random = crate::structure::jigsaw::level_random(&state);
    let min_y = level.min_y();
    let max_y = min_y + level.height();
    for chunk in bbox.intersecting_chunks() {
        crate::live::run_place(
            level,
            chunk,
            env.seed,
            &mut random,
            |feature_level, random| {
                let mut context = PostProcessContext {
                    level: feature_level,
                    env,
                    random,
                    chunk_box: BoundingBox::new(
                        chunk.x * 16,
                        min_y,
                        chunk.z * 16,
                        chunk.x * 16 + 15,
                        max_y + 1,
                        chunk.z * 16 + 15,
                    ),
                    chunk,
                    reference_pos: BlockPos::new(0, 0, 0),
                };
                start.place_in_chunk(&mut context);
            },
        );
    }
    crate::structure::jigsaw::store_level_random(random, &mut state);
    level.set_level_random_state(state);
    PlaceOutcome::Placed
}

/// `/place template` on any live level.
#[allow(
    clippy::too_many_arguments,
    reason = "one call of vanilla's placeTemplate"
)]
pub(crate) fn place_template_in(
    level: &mut dyn PlaceLevel,
    template_id: &str,
    pos: BlockPos,
    rotation: Rotation,
    mirror: Mirror,
    integrity: f32,
    seed: i64,
    strict: bool,
) -> PlaceOutcome {
    use crate::structure::template::template;

    let Ok(template) = template(template_id) else {
        return PlaceOutcome::Failed;
    };
    let processor_integrity = (integrity < 1.0).then_some(integrity);
    place_template_inner(
        level,
        &template,
        pos,
        rotation,
        mirror,
        false,
        processor_integrity,
        seed,
        strict,
        true,
    )
}

/// One template placement on a live level, shared by `/place template` and a structure
/// block's load: the settings carry the entity switch and strictness, a partial integrity
/// adds the block-rot processor, and the placement writes straight to the level — every
/// chunk the template's box covers (plus one chunk of margin) is snapshotted and writable,
/// never cut off past the origin's neighbours. `check_loaded` is the command's loaded-chunk
/// precheck (the position chunk to its far corner); a structure block load has none.
#[allow(
    clippy::too_many_arguments,
    reason = "one call of vanilla's placeInWorld"
)]
#[allow(
    clippy::too_many_lines,
    reason = "the shared placement body of placeTemplate and placeStructure"
)]
fn place_template_inner(
    level: &mut dyn PlaceLevel,
    template: &crate::structure::template::Template,
    pos: BlockPos,
    rotation: Rotation,
    mirror: Mirror,
    ignore_entities: bool,
    processor_integrity: Option<f32>,
    seed: i64,
    strict: bool,
    check_loaded: bool,
) -> PlaceOutcome {
    use crate::structure::template::{PlaceSettings, Processor, SettingsRandom, place_in_world};

    let mut settings = PlaceSettings {
        rotation,
        mirror,
        ignore_entities,
        known_shape: strict,
        ..PlaceSettings::default()
    };
    if let Some(integrity) = processor_integrity {
        settings.random = SettingsRandom::Seeded(seed);
        settings.processors.push(Processor::BlockRot {
            rottable: None,
            integrity,
        });
    }
    if check_loaded {
        // Vanilla checks every chunk from the position to the template's far corner is loaded.
        let size = template.raw_size();
        let min_chunk = pos.chunk();
        let max_chunk = BlockPos::new(
            pos.x.saturating_add(size.0),
            pos.y.saturating_add(size.1),
            pos.z.saturating_add(size.2),
        )
        .chunk();
        for chunk_x in min_chunk.x..=max_chunk.x {
            for chunk_z in min_chunk.z..=max_chunk.z {
                if level.chunk(ChunkPos::new(chunk_x, chunk_z)).is_none() {
                    return PlaceOutcome::NotLoaded;
                }
            }
        }
    }
    let flags = 2 | if strict { 816 } else { 0 };
    let mut random = crate::structure::template::create_random(seed);
    let chunk = pos.chunk();
    let world_seed = level.seed();
    // The snapshot and write area cover the template's whole box, one chunk beyond it for
    // the reads and shape updates at its edge.
    let bbox = template.bounding_box_for(&settings, pos);
    let min_chunk = ChunkPos::new(
        (bbox.min_x >> 4).saturating_sub(1),
        (bbox.min_z >> 4).saturating_sub(1),
    );
    let max_chunk = ChunkPos::new(
        (bbox.max_x >> 4).saturating_add(1),
        (bbox.max_z >> 4).saturating_add(1),
    );
    let placed = crate::live::run_place_area(
        level,
        chunk,
        min_chunk,
        max_chunk,
        world_seed,
        &mut random,
        |feature_level, random| {
            place_in_world(feature_level, template, pos, pos, &settings, random, flags).placed
        },
    );
    if placed {
        PlaceOutcome::Placed
    } else {
        PlaceOutcome::Failed
    }
}

/// A structure block's load (`StructureBlockEntity.placeStructure`) on any live level: the
/// template decoded from its file NBT, placed at `pos` with the block's mirror, rotation,
/// entity switch, strictness, integrity and seed.
#[allow(
    clippy::too_many_arguments,
    reason = "one call of vanilla's placeStructure"
)]
pub(crate) fn place_template_nbt_in(
    level: &mut dyn PlaceLevel,
    template_nbt: &plank_nbt::Compound,
    pos: BlockPos,
    rotation: Rotation,
    mirror: Mirror,
    ignore_entities: bool,
    integrity: f32,
    seed: i64,
    strict: bool,
) -> PlaceOutcome {
    use crate::structure::template::from_nbt;

    let template = from_nbt(template_nbt);
    let processor_integrity = (integrity < 1.0).then(|| integrity.clamp(0.0, 1.0));
    place_template_inner(
        level,
        &template,
        pos,
        rotation,
        mirror,
        ignore_entities,
        processor_integrity,
        seed,
        strict,
        false,
    )
}

/// A structure block's load of one of the game's own templates: the block's entity
/// switch and clamped integrity apply.
#[allow(
    clippy::too_many_arguments,
    reason = "one call of vanilla's placeStructure"
)]
pub(crate) fn place_jar_template_block_in(
    level: &mut dyn PlaceLevel,
    template_id: &str,
    pos: BlockPos,
    rotation: Rotation,
    mirror: Mirror,
    ignore_entities: bool,
    integrity: f32,
    seed: i64,
    strict: bool,
) -> PlaceOutcome {
    use crate::structure::template::template;

    let Ok(template) = template(template_id) else {
        return PlaceOutcome::Failed;
    };
    let processor_integrity = (integrity < 1.0).then(|| integrity.clamp(0.0, 1.0));
    place_template_inner(
        level,
        &template,
        pos,
        rotation,
        mirror,
        ignore_entities,
        processor_integrity,
        seed,
        strict,
        false,
    )
}

/// `/place template` of a template resolved from the world's generated folder or the
/// manager's cache: the command's loaded-chunk check and entity placement apply.
#[allow(
    clippy::too_many_arguments,
    reason = "one call of vanilla's placeTemplate"
)]
pub(crate) fn place_generated_template_in(
    level: &mut dyn PlaceLevel,
    template_nbt: &plank_nbt::Compound,
    pos: BlockPos,
    rotation: Rotation,
    mirror: Mirror,
    integrity: f32,
    seed: i64,
    strict: bool,
) -> PlaceOutcome {
    use crate::structure::template::from_nbt;

    let template = from_nbt(template_nbt);
    let processor_integrity = (integrity < 1.0).then_some(integrity);
    place_template_inner(
        level,
        &template,
        pos,
        rotation,
        mirror,
        false,
        processor_integrity,
        seed,
        strict,
        true,
    )
}

impl ChunkGenerator for NoiseChunkGenerator {
    fn offload(&self) -> bool {
        true
    }

    /// Builds the terrain of the 7×7 window the decoration of `pos` may read (the terrain
    /// cache keeps it), which is most of the time of a chunk and needs no shared state.
    ///
    /// With structures, the starts of the ±8 chunks around that window come first (each
    /// terrain chunk's beardifier reads the starts it references), and the `References` of
    /// the 3×3 the decoration places starts in last; all are cached and order independent.
    fn prepare(&self, pos: ChunkPos, dimension: &'static DimensionType) {
        if self.structures {
            let env = self.structure_env();
            let reach = TERRAIN_WINDOW + REFERENCE_RANGE;
            for dz in -reach..=reach {
                for dx in -reach..=reach {
                    self.starts
                        .starts(&env, ChunkPos::new(pos.x + dx, pos.z + dz));
                }
            }
        }
        for dz in -TERRAIN_WINDOW..=TERRAIN_WINDOW {
            for dx in -TERRAIN_WINDOW..=TERRAIN_WINDOW {
                self.terrain_chunk(ChunkPos::new(pos.x + dx, pos.z + dz), dimension);
            }
        }
        if self.structures {
            for dz in -1..=1 {
                for dx in -1..=1 {
                    self.chunk_references(ChunkPos::new(pos.x + dx, pos.z + dz));
                }
            }
        }
    }

    fn generate(&self, pos: ChunkPos, dimension: &'static DimensionType) -> Chunk {
        let proto = self.finished_chunk(pos, dimension);
        let mut chunk = proto.chunk;
        chunk.prime_heightmaps(&HeightmapKind::FINAL);
        chunk.set_generated_entities(proto.entities);
        let ticks = plank_world::ScheduledTicks {
            blocks: plank_world::TickList::from_saved(proto.block_ticks),
            fluids: plank_world::TickList::from_saved(proto.fluid_ticks),
        };
        let mut chunk = chunk.with_scheduled_ticks(ticks);
        if self.simple_light {
            chunk.fill_simple_light(dimension.has_skylight);
        }
        chunk
    }

    fn sea_level(&self) -> i32 {
        self.settings.sea_level()
    }

    fn spawn_height(&self, _dimension: &'static DimensionType) -> i32 {
        self.settings.sea_level() + 1
    }

    fn persistent(&self) -> bool {
        true
    }

    fn upscale_retrogen_biomes<'a>(
        &self,
        pos: ChunkPos,
        _dimension: &'static DimensionType,
        sections: std::ops::Range<i32>,
        stored_noise: &dyn Fn(i32, i32, i32) -> Option<u32>,
        finished: &dyn Fn(i32, i32) -> Option<&'a Chunk>,
    ) -> Option<Vec<Vec<u32>>> {
        Some(crate::biome_upscale::upscale_stored_biomes(
            self.seed,
            pos,
            sections,
            stored_noise,
            finished,
            &|x, y, z| self.noise_biome(x, y, z),
        ))
    }

    fn creature_spawn_random(&self, chunk: ChunkPos) -> Option<RegionRandomSeed> {
        self.creature_pass
            .map(|legacy| region_random_seed(self.seed, legacy, chunk))
    }

    fn set_generation_facts(&self, facts: GenerationFacts) {
        self.facts.set(facts);
    }

    fn locate_structure(
        &self,
        structures: &[Identifier],
        origin: BlockPos,
        radius: i32,
        chunk_in_bounds: &dyn Fn(ChunkPos) -> bool,
    ) -> Option<(BlockPos, Identifier)> {
        self.locate_structure(structures, origin, radius, chunk_in_bounds)
    }

    fn structure_has_piece_at<'a>(
        &self,
        pos: BlockPos,
        structures: &[Identifier],
        chunk_at: &dyn Fn(ChunkPos) -> Option<&'a Chunk>,
    ) -> bool {
        self.structure_has_piece_at(pos, structures, chunk_at)
    }

    fn locate_biome(
        &self,
        biomes: &[Identifier],
        origin: BlockPos,
        radius: i32,
        horizontal: i32,
        vertical: i32,
    ) -> Option<(BlockPos, Identifier)> {
        self.locate_biome(biomes, origin, radius, horizontal, vertical)
    }

    fn locate_map_structure(
        &self,
        structures: &[Identifier],
        origin: BlockPos,
        radius: i32,
        create_reference: bool,
    ) -> Option<BlockPos> {
        self.locate_map_structure(structures, origin, radius, create_reference)
    }

    fn biome_at(&self, pos: BlockPos) -> Option<Identifier> {
        self.biome_at(pos)
    }

    fn place_structure(
        &self,
        structure: &str,
        pos: BlockPos,
        level: &mut dyn PlaceLevel,
    ) -> PlaceOutcome {
        self.place_structure_at(structure, pos, level)
    }

    fn place_jigsaw(
        &self,
        pool: &str,
        target: &str,
        max_depth: i32,
        pos: BlockPos,
        level: &mut dyn PlaceLevel,
    ) -> PlaceOutcome {
        self.place_jigsaw_at(pool, target, max_depth, pos, level)
    }

    fn generate_jigsaw_block(
        &self,
        pool: &str,
        target: &str,
        levels: i32,
        pos: BlockPos,
        keep_jigsaws: bool,
        random: &mut LevelRandomState,
        level: &mut dyn PlaceLevel,
    ) -> PlaceOutcome {
        self.generate_jigsaw_block_at(pool, target, levels, pos, keep_jigsaws, random, level)
    }

    fn place_template(
        &self,
        template: &str,
        pos: BlockPos,
        rotation: u8,
        mirror: u8,
        integrity: f32,
        seed: i64,
        strict: bool,
        level: &mut dyn PlaceLevel,
    ) -> PlaceOutcome {
        let rotation = match rotation {
            1 => Rotation::Clockwise90,
            2 => Rotation::Clockwise180,
            3 => Rotation::Counterclockwise90,
            _ => Rotation::None,
        };
        let mirror = match mirror {
            1 => Mirror::LeftRight,
            2 => Mirror::FrontBack,
            _ => Mirror::None,
        };
        self.place_template_at(
            template, pos, rotation, mirror, integrity, seed, strict, level,
        )
    }

    fn place_jar_template(
        &self,
        template: &str,
        pos: BlockPos,
        rotation: u8,
        mirror: u8,
        ignore_entities: bool,
        integrity: f32,
        seed: i64,
        strict: bool,
        level: &mut dyn PlaceLevel,
    ) -> PlaceOutcome {
        let rotation = match rotation {
            1 => Rotation::Clockwise90,
            2 => Rotation::Clockwise180,
            3 => Rotation::Counterclockwise90,
            _ => Rotation::None,
        };
        let mirror = match mirror {
            1 => Mirror::LeftRight,
            2 => Mirror::FrontBack,
            _ => Mirror::None,
        };
        place_jar_template_block_in(
            level,
            template,
            pos,
            rotation,
            mirror,
            ignore_entities,
            integrity,
            seed,
            strict,
        )
    }

    fn place_structure_template(
        &self,
        template_nbt: &plank_nbt::Compound,
        pos: BlockPos,
        rotation: u8,
        mirror: u8,
        ignore_entities: bool,
        integrity: f32,
        seed: i64,
        strict: bool,
        level: &mut dyn PlaceLevel,
    ) -> PlaceOutcome {
        let rotation = match rotation {
            1 => Rotation::Clockwise90,
            2 => Rotation::Clockwise180,
            3 => Rotation::Counterclockwise90,
            _ => Rotation::None,
        };
        let mirror = match mirror {
            1 => Mirror::LeftRight,
            2 => Mirror::FrontBack,
            _ => Mirror::None,
        };
        place_template_nbt_in(
            level,
            template_nbt,
            pos,
            rotation,
            mirror,
            ignore_entities,
            integrity,
            seed,
            strict,
        )
    }

    fn place_template_nbt(
        &self,
        template_nbt: &plank_nbt::Compound,
        pos: BlockPos,
        rotation: u8,
        mirror: u8,
        integrity: f32,
        seed: i64,
        strict: bool,
        level: &mut dyn PlaceLevel,
    ) -> PlaceOutcome {
        let rotation = match rotation {
            1 => Rotation::Clockwise90,
            2 => Rotation::Clockwise180,
            3 => Rotation::Counterclockwise90,
            _ => Rotation::None,
        };
        let mirror = match mirror {
            1 => Mirror::LeftRight,
            2 => Mirror::FrontBack,
            _ => Mirror::None,
        };
        place_generated_template_in(
            level,
            template_nbt,
            pos,
            rotation,
            mirror,
            integrity,
            seed,
            strict,
        )
    }

    fn jar_template_size(&self, id: &str) -> Option<(i32, i32, i32)> {
        crate::jar_template_size(id)
    }
}

/// The vanilla overworld generator (`minecraft:overworld` settings and multi-noise preset): a
/// [`NoiseChunkGenerator`] built from [`GeneratorSpec::overworld`], which it dereferences to.
#[derive(Debug)]
pub struct OverworldGenerator(NoiseChunkGenerator);

impl OverworldGenerator {
    /// Compiles the built-in overworld generator for `seed`.
    pub fn new(seed: i64) -> Result<Self, PipelineError> {
        NoiseChunkGenerator::new(seed, GeneratorSpec::overworld()?).map(Self)
    }

    /// See [`NoiseChunkGenerator::unlit`].
    #[must_use]
    pub fn unlit(self) -> Self {
        Self(self.0.unlit())
    }

    /// See [`NoiseChunkGenerator::with_finished_cache`].
    #[must_use]
    pub fn with_finished_cache(self, chunks: usize) -> Self {
        Self(self.0.with_finished_cache(chunks))
    }

    /// See [`NoiseChunkGenerator::with_terrain_cache`].
    #[must_use]
    pub fn with_terrain_cache(self, chunks: usize) -> Self {
        Self(self.0.with_terrain_cache(chunks))
    }

    /// See [`NoiseChunkGenerator::without_features`].
    #[must_use]
    pub fn without_features(self) -> Self {
        Self(self.0.without_features())
    }

    /// See [`NoiseChunkGenerator::with_structures`].
    #[must_use]
    pub fn with_structures(self, enabled: bool) -> Self {
        Self(self.0.with_structures(enabled))
    }

    /// See [`NoiseChunkGenerator::with_structure_generator`].
    #[must_use]
    pub fn with_structure_generator(
        self,
        id: &str,
        generator: Arc<dyn StructureGenerator>,
    ) -> Self {
        Self(self.0.with_structure_generator(id, generator))
    }

    /// The generator itself.
    pub fn into_inner(self) -> NoiseChunkGenerator {
        self.0
    }
}

impl Deref for OverworldGenerator {
    type Target = NoiseChunkGenerator;

    fn deref(&self) -> &NoiseChunkGenerator {
        &self.0
    }
}

impl From<OverworldGenerator> for NoiseChunkGenerator {
    fn from(generator: OverworldGenerator) -> Self {
        generator.0
    }
}

impl ChunkGenerator for OverworldGenerator {
    fn offload(&self) -> bool {
        self.0.offload()
    }

    fn prepare(&self, pos: ChunkPos, dimension: &'static DimensionType) {
        self.0.prepare(pos, dimension);
    }

    fn generate(&self, pos: ChunkPos, dimension: &'static DimensionType) -> Chunk {
        self.0.generate(pos, dimension)
    }

    fn sea_level(&self) -> i32 {
        self.0.sea_level()
    }

    fn spawn_height(&self, dimension: &'static DimensionType) -> i32 {
        self.0.spawn_height(dimension)
    }

    fn persistent(&self) -> bool {
        self.0.persistent()
    }

    fn creature_spawn_random(&self, chunk: ChunkPos) -> Option<RegionRandomSeed> {
        self.0.creature_spawn_random(chunk)
    }

    fn set_generation_facts(&self, facts: GenerationFacts) {
        self.0.set_generation_facts(facts);
    }

    fn locate_structure(
        &self,
        structures: &[Identifier],
        origin: BlockPos,
        radius: i32,
        chunk_in_bounds: &dyn Fn(ChunkPos) -> bool,
    ) -> Option<(BlockPos, Identifier)> {
        self.0
            .locate_structure(structures, origin, radius, chunk_in_bounds)
    }

    fn structure_has_piece_at<'a>(
        &self,
        pos: BlockPos,
        structures: &[Identifier],
        chunk_at: &dyn Fn(ChunkPos) -> Option<&'a Chunk>,
    ) -> bool {
        self.0.structure_has_piece_at(pos, structures, chunk_at)
    }

    fn locate_biome(
        &self,
        biomes: &[Identifier],
        origin: BlockPos,
        radius: i32,
        horizontal: i32,
        vertical: i32,
    ) -> Option<(BlockPos, Identifier)> {
        self.0
            .locate_biome(biomes, origin, radius, horizontal, vertical)
    }

    fn locate_map_structure(
        &self,
        structures: &[Identifier],
        origin: BlockPos,
        radius: i32,
        create_reference: bool,
    ) -> Option<BlockPos> {
        self.0
            .locate_map_structure(structures, origin, radius, create_reference)
    }

    fn biome_at(&self, pos: BlockPos) -> Option<Identifier> {
        self.0.biome_at(pos)
    }

    fn place_structure(
        &self,
        structure: &str,
        pos: BlockPos,
        level: &mut dyn PlaceLevel,
    ) -> PlaceOutcome {
        self.0.place_structure(structure, pos, level)
    }

    fn place_jigsaw(
        &self,
        pool: &str,
        target: &str,
        max_depth: i32,
        pos: BlockPos,
        level: &mut dyn PlaceLevel,
    ) -> PlaceOutcome {
        self.0.place_jigsaw(pool, target, max_depth, pos, level)
    }

    fn generate_jigsaw_block(
        &self,
        pool: &str,
        target: &str,
        levels: i32,
        pos: BlockPos,
        keep_jigsaws: bool,
        random: &mut LevelRandomState,
        level: &mut dyn PlaceLevel,
    ) -> PlaceOutcome {
        self.0
            .generate_jigsaw_block(pool, target, levels, pos, keep_jigsaws, random, level)
    }

    fn place_template(
        &self,
        template: &str,
        pos: BlockPos,
        rotation: u8,
        mirror: u8,
        integrity: f32,
        seed: i64,
        strict: bool,
        level: &mut dyn PlaceLevel,
    ) -> PlaceOutcome {
        self.0.place_template(
            template, pos, rotation, mirror, integrity, seed, strict, level,
        )
    }

    fn place_jar_template(
        &self,
        template: &str,
        pos: BlockPos,
        rotation: u8,
        mirror: u8,
        ignore_entities: bool,
        integrity: f32,
        seed: i64,
        strict: bool,
        level: &mut dyn PlaceLevel,
    ) -> PlaceOutcome {
        self.0.place_jar_template(
            template,
            pos,
            rotation,
            mirror,
            ignore_entities,
            integrity,
            seed,
            strict,
            level,
        )
    }

    fn place_structure_template(
        &self,
        template_nbt: &plank_nbt::Compound,
        pos: BlockPos,
        rotation: u8,
        mirror: u8,
        ignore_entities: bool,
        integrity: f32,
        seed: i64,
        strict: bool,
        level: &mut dyn PlaceLevel,
    ) -> PlaceOutcome {
        self.0.place_structure_template(
            template_nbt,
            pos,
            rotation,
            mirror,
            ignore_entities,
            integrity,
            seed,
            strict,
            level,
        )
    }

    fn place_template_nbt(
        &self,
        template_nbt: &plank_nbt::Compound,
        pos: BlockPos,
        rotation: u8,
        mirror: u8,
        integrity: f32,
        seed: i64,
        strict: bool,
        level: &mut dyn PlaceLevel,
    ) -> PlaceOutcome {
        self.0.place_template_nbt(
            template_nbt,
            pos,
            rotation,
            mirror,
            integrity,
            seed,
            strict,
            level,
        )
    }

    fn jar_template_size(&self, id: &str) -> Option<(i32, i32, i32)> {
        self.0.jar_template_size(id)
    }
}

/// The surface rule (`material_rule`) the noise settings `settings_id` name.
fn material_rule(settings_id: &str) -> Result<String, PipelineError> {
    let source = plank_data::worldgen::noise_settings(settings_id)
        .ok_or_else(|| error(format!("unknown noise settings '{settings_id}'")))?;
    let value: serde_json::Value = serde_json::from_str(source).map_err(error)?;
    value
        .get("material_rule")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| error(format!("{settings_id}: missing material_rule")))
}

/// The id the official-jar oracle numbers `state` with.
///
/// The engine's ids are the canonical ones (the newest tables), but the oracle the goldens
/// come from is the 26.3 jar, so in 26.3 mode a state is numbered by its 26.3 counterpart
/// through the adapter's translation tables (ADR 0030 amendment A1): the same golden then
/// proves the same 26.3 world. A state 26.3 does not have cannot occur in a 26.3 world and is
/// numbered `-1`, which no real id is.
pub fn oracle_state(state: u16) -> i32 {
    if plank_data::game_data::current() == plank_data::GameVersion::V26_3 {
        return plank_data::translation::BLOCK_STATES
            .to_26_3(u32::from(state))
            .and_then(|id| i32::try_from(id).ok())
            .unwrap_or(-1);
    }
    i32::from(state)
}

/// The oracle's block hash of a chunk: FNV over every state id, Y then Z then X, in the
/// oracle's id space ([`oracle_state`]).
pub fn chunk_block_hash(chunk: &Chunk) -> i64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let top = chunk.min_y() + i32::try_from(chunk.height()).unwrap_or(0);
    for y in chunk.min_y()..top {
        for z in 0..16 {
            for x in 0..16 {
                hash = mix(hash, oracle_state(chunk.block(x, y, z)));
            }
        }
    }
    hash.cast_signed()
}

/// The oracle's heightmap hash: FNV over the first free Y of each column, Z then X.
pub fn heightmap_hash(chunk: &Chunk, kind: HeightmapKind) -> i64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let storage = chunk
        .heightmaps()
        .get(kind)
        .cloned()
        .unwrap_or_else(|| chunk.primed_heightmap(kind));
    for column in 0..256 {
        let value = chunk.min_y() + i32::try_from(storage.get(column)).unwrap_or(0);
        hash = mix(hash, value);
    }
    hash.cast_signed()
}

/// Everything a whole-chunk golden compares, in the form our probe prints it for a chunk of
/// the official server (the `X` line of `xtask/probe/DecorationGolden.java`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunkSummary {
    /// [`chunk_block_hash`].
    pub blocks: i64,
    /// The names of the 4×4×4 biome cells, Y then Z then X.
    pub biomes: i64,
    /// [`heightmap_hash`]: world surface WG, world surface, ocean floor WG, ocean floor, motion
    /// blocking, motion blocking without leaves.
    pub heights: [i64; 6],
    /// The post-processing marks in order: count and hash.
    pub marks: (usize, i64),
    /// Fluid ticks, block ticks, and the hash of both lists in order (position, delay, name).
    pub ticks: (usize, usize, i64),
    /// Block entities: count and the hash of their sorted positions, ids and data.
    pub block_entities: (usize, i64),
}

fn mix_text(hash: u64, text: &str) -> u64 {
    text.bytes().fold(hash, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// The count and hash of a chunk's post-processing marks.
pub fn marks_hash(chunk: &Chunk) -> (usize, i64) {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let mut count = 0;
    for (section, list) in chunk.post_processing().sections().iter().enumerate() {
        for packed in list {
            hash = mix(
                mix(hash, i32::try_from(section).unwrap_or(-1)),
                i32::from(packed.cast_signed()),
            );
            count += 1;
        }
    }
    (count, hash.cast_signed())
}

/// The sorted block entities of a chunk, as the oracle writes them: world position, id and
/// canonical data without `id`, `x`, `y`, `z` and `components`.
pub fn block_entity_lines(chunk: &Chunk) -> Vec<String> {
    let mut lines: Vec<String> = chunk
        .block_entities()
        .live()
        .iter()
        .map(|(pos, entity)| {
            let mut tag = entity.nbt.clone();
            let id = tag.string("id").unwrap_or_default().to_owned();
            for key in ["id", "x", "y", "z", "components"] {
                tag.remove(key);
            }
            format!(
                "{} {} {} {id} {}",
                chunk.pos().x * 16 + i32::from(pos.x),
                pos.y,
                chunk.pos().z * 16 + i32::from(pos.z),
                nbt::canonical_snbt(&plank_nbt::Tag::Compound(tag))
            )
        })
        .collect();
    lines.sort();
    lines
}

impl ChunkSummary {
    /// The summary of a decorated chunk.
    pub fn of(proto: &ProtoChunk) -> Self {
        const START: u64 = 0xcbf2_9ce4_8422_2325;
        let chunk = &proto.chunk;
        let biomes = plank_data::registry::synced_registry(crate::BIOME_REGISTRY);
        let mut biome_hash = START;
        for section in chunk.sections() {
            for cell in 0..64 {
                // Cells are numbered Y, then Z, then X.
                let name = biomes.and_then(|biomes| biomes.entry(section.biomes().get(cell)));
                biome_hash = mix_text(biome_hash, name.unwrap_or("?"));
            }
        }
        Self::with_biome_hash(proto, biome_hash.cast_signed())
    }

    /// The summary of a decorated chunk with its biome hash taken from `noise`, the 64 noise
    /// biomes per section (`ProtoChunk.getNoiseBiomeChunk`). A 26.4 chunk stores one biome per
    /// block, but the official summary hashes the noise biomes it was generated from; the
    /// source's cells at [`NoiseChunkGenerator::stored_noise_biome`] are exactly those.
    pub fn of_with_noise(proto: &ProtoChunk, noise: &dyn Fn(i32, i32, i32) -> u32) -> Self {
        const START: u64 = 0xcbf2_9ce4_8422_2325;
        let chunk = &proto.chunk;
        let biomes = plank_data::registry::synced_registry(crate::BIOME_REGISTRY);
        let mut biome_hash = START;
        let min_quart_y = chunk.min_y() >> 2;
        let max_quart_y = min_quart_y + i32::try_from(chunk.height() / 4).unwrap_or(0);
        let (base_x, base_z) = (chunk.pos().x * 4, chunk.pos().z * 4);
        // The official order: Y, then Z, then X, local to the chunk.
        for y in min_quart_y..max_quart_y {
            for z in 0..4 {
                for x in 0..4 {
                    let name =
                        biomes.and_then(|biomes| biomes.entry(noise(base_x + x, y, base_z + z)));
                    biome_hash = mix_text(biome_hash, name.unwrap_or("?"));
                }
            }
        }
        Self::with_biome_hash(proto, biome_hash.cast_signed())
    }

    /// The parts of a summary other than the biome hash.
    fn with_biome_hash(proto: &ProtoChunk, biome_hash: i64) -> Self {
        const START: u64 = 0xcbf2_9ce4_8422_2325;
        let chunk = &proto.chunk;
        let mut tick_hash = START;
        for (registry, ticks) in [
            ("minecraft:fluid", &proto.fluid_ticks),
            ("minecraft:block", &proto.block_ticks),
        ] {
            let names = plank_data::registry::static_registry(registry);
            for tick in ticks {
                for value in [tick.pos.x, tick.pos.y, tick.pos.z, tick.delay] {
                    tick_hash = mix(tick_hash, value);
                }
                let name = names.and_then(|names| names.entry(tick.kind));
                tick_hash = mix_text(tick_hash, name.unwrap_or("?"));
            }
        }
        let entities = block_entity_lines(chunk);
        Self {
            blocks: chunk_block_hash(chunk),
            biomes: biome_hash,
            heights: [
                HeightmapKind::WorldSurfaceWg,
                HeightmapKind::WorldSurface,
                HeightmapKind::OceanFloorWg,
                HeightmapKind::OceanFloor,
                HeightmapKind::MotionBlocking,
                HeightmapKind::MotionBlockingNoLeaves,
            ]
            .map(|kind| heightmap_hash(chunk, kind)),
            marks: marks_hash(chunk),
            ticks: (
                proto.fluid_ticks.len(),
                proto.block_ticks.len(),
                tick_hash.cast_signed(),
            ),
            block_entities: (
                entities.len(),
                mix_text(START, &entities.join("\n")).cast_signed(),
            ),
        }
    }
}

impl std::fmt::Display for ChunkSummary {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{} {}", self.blocks, self.biomes)?;
        for height in self.heights {
            write!(formatter, " {height}")?;
        }
        let (marks, marks_hash) = self.marks;
        let (fluids, blocks, ticks_hash) = self.ticks;
        let (entities, entities_hash) = self.block_entities;
        write!(
            formatter,
            " {marks} {marks_hash} {fluids} {blocks} {ticks_hash} {entities} {entities_hash}"
        )
    }
}

#[cfg(test)]
mod m11b_tests {
    use plank_game::loot::random::{LegacyRandom, RandomSource, Seed128, Xoroshiro};

    use super::*;
    use crate::random::{Random, positional_seed};

    /// M11b CG: the creature pass's region random is `WorldGenRegion.getRandom()` of the
    /// chunk: the settings' algorithm, `minecraft:worldgen_region_random`, the chunk's corner.
    #[test]
    fn m11b_region_random_seed_follows_the_settings_algorithm() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let chunk = ChunkPos::new(-5, 9);
        let RegionRandomSeed::Xoroshiro { lo, hi } = region_random_seed(42, false, chunk) else {
            panic!("xoroshiro settings");
        };
        let mut expected = Random::xoroshiro(42)
            .fork_positional()
            .from_hash_of("minecraft:worldgen_region_random")
            .fork_positional()
            .at(-80, 0, 144);
        let mut actual = Xoroshiro::from_seed128(Seed128 { lo, hi });
        for _ in 0..4 {
            assert_eq!(actual.next_long(), expected.next_long());
        }
        let RegionRandomSeed::Legacy(seed) = region_random_seed(42, true, chunk) else {
            panic!("legacy settings");
        };
        let mut expected = Random::legacy(42)
            .fork_positional()
            .from_hash_of("minecraft:worldgen_region_random")
            .fork_positional()
            .at(-80, 0, 144);
        let mut actual = LegacyRandom::new(seed);
        for _ in 0..4 {
            assert_eq!(actual.next_long(), expected.next_long());
        }
        assert_ne!(positional_seed(-80, 0, 144), 0);
    }

    /// M11b CG: only the end's noise settings disable mob generation.
    #[test]
    fn m11b_mob_generation_follows_the_noise_settings() {
        plank_mojang::testing::install_templates().expect("official server jar");
        for id in [
            "minecraft:overworld",
            "minecraft:large_biomes",
            "minecraft:amplified",
            "minecraft:nether",
            "minecraft:caves",
            "minecraft:floating_islands",
        ] {
            assert!(mob_generation(id), "{id}");
        }
        assert!(!mob_generation("minecraft:end"));
        assert!(!mob_generation("plank_test:unknown"));
    }

    fn overworld_generator() -> NoiseChunkGenerator {
        NoiseChunkGenerator::new(1_234_567_890, GeneratorSpec::overworld().expect("spec"))
            .expect("generator")
            .with_structures(true)
    }

    /// A located position is the start chunk's corner plus the placement's `locate_offset`
    /// (`StructurePlacement.getLocatePos`): buried treasure's placement is offset by 9 in x
    /// and z.
    /// Paper skips concentric-ring candidates outside the world border
    /// (`locateStructuresOutsideWorldBorder` is off by default): a border excluding
    /// every ring chunk finds no stronghold, while the unbounded search does.
    #[test]
    fn locate_structure_skips_ring_chunks_outside_the_world_border() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let generator = overworld_generator();
        let targets = [Identifier::parse("minecraft:stronghold").unwrap()];
        let origin = BlockPos::new(0, 64, 0);
        let found = generator
            .locate_structure(&targets, origin, 512, &|_| true)
            .expect("a stronghold to locate");
        assert_eq!(
            generator
                .locate_structure(&targets, origin, 512, &|chunk| chunk == ChunkPos::new(0, 0)),
            None,
            "a border around the origin excludes every stronghold ring chunk"
        );
        let chunk = ChunkPos::new(found.0.x >> 4, found.0.z >> 4);
        assert_eq!(
            generator.locate_structure(&targets, origin, 512, &|candidate| candidate == chunk),
            Some(found),
            "the chunk holding the found stronghold is accepted"
        );
    }

    #[test]
    fn locate_structure_applies_the_locate_offset() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let generator = overworld_generator();
        let targets = [Identifier::parse("minecraft:buried_treasure").unwrap()];
        let found = generator
            .locate_structure(&targets, BlockPos::new(0, 64, 0), 100, &|_| true)
            .expect("a buried treasure within 100 chunks");
        assert_eq!(
            (
                found.0.x.rem_euclid(16),
                found.0.y,
                found.0.z.rem_euclid(16)
            ),
            (9, 0, 9),
            "{found:?} is not its start chunk's corner plus [9, 0, 9]"
        );
    }

    /// A map's search claims the start it finds (vanilla's `createReference`): the next
    /// search skips it, while a search that does not claim finds the same one again.
    #[test]
    fn locate_map_structure_claims_its_start_once() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let generator = overworld_generator();
        let origin = BlockPos::new(0, 64, 0);
        // Common structures, so the search finds one in any terrain.
        let targets: Vec<Identifier> = [
            "minecraft:village_plains",
            "minecraft:pillager_outpost",
            "minecraft:ruined_portal",
            "minecraft:shipwreck",
        ]
        .iter()
        .filter_map(|id| Identifier::parse(id).ok())
        .collect();
        let unclaimed = generator.locate_map_structure(&targets, origin, 100, false);
        let unclaimed = unclaimed.expect("a structure within 100 chunks");
        assert_eq!(
            generator.locate_map_structure(&targets, origin, 100, false),
            Some(unclaimed),
            "without a claim the same nearest start is found"
        );
        let first = generator.locate_map_structure(&targets, origin, 100, true);
        assert_eq!(first, Some(unclaimed));
        let second = generator.locate_map_structure(&targets, origin, 100, true);
        assert!(second.is_some(), "another structure");
        assert_ne!(first, second, "the claimed start was searched again");
    }

    /// `StructureManager.getStructureWithPieceAt`: the chunk at `pos` gives its saved
    /// `References`, the referenced chunks their saved starts, and a valid start's piece
    /// boxes decide: inside a piece counts, a point inside the start box but outside every
    /// piece does not, and neither does a far position or a different structure. Both
    /// versions: 26.3 saved starts carry their `id`, 26.4 takes it from the `starts` key.
    #[test]
    fn structure_has_piece_at_reads_the_saved_references_and_starts() {
        use plank_data::GameVersion;
        use plank_data::game_data::with_version;
        use plank_nbt::{Compound, Tag};

        fn saved(pos: ChunkPos, structures: Compound) -> Chunk {
            let dimension =
                plank_data::dimension::dimension_type("minecraft:overworld").expect("dimension");
            let mut chunk = Chunk::empty(pos, dimension, 0);
            chunk.set_structures(structures);
            chunk
        }

        fn start(pieces: &[[i32; 6]], id: Option<&str>) -> Compound {
            let children = pieces
                .iter()
                .map(|bb| Tag::Compound(Compound::new().with("BB", Tag::IntArray(bb.to_vec()))))
                .collect();
            let start = Compound::new().with("Children", Tag::List(children));
            match id {
                Some(id) => start.with("id", id),
                None => start,
            }
        }

        plank_mojang::testing::install_templates().expect("official server jar");
        let generator = overworld_generator();
        let holder = ChunkPos::new(0, 0);
        let start_chunk = ChunkPos::new(1, 0);
        let first = Identifier::parse("plank_test:first").unwrap();
        let second = Identifier::parse("plank_test:second").unwrap();
        // Two pieces with a gap between them; the start box encloses both.
        let piece_a = [10, 60, 10, 14, 64, 14];
        let piece_b = [20, 60, 10, 24, 64, 14];
        for version in [GameVersion::V26_3, GameVersion::V26_4] {
            with_version(version, || {
                let with_id = version == GameVersion::V26_3;
                let references = Compound::new()
                    .with("plank_test:first", Tag::LongArray(vec![start_chunk.pack()]))
                    .with(
                        "plank_test:second",
                        Tag::LongArray(vec![start_chunk.pack()]),
                    );
                let starts = Compound::new()
                    .with(
                        "plank_test:first",
                        start(&[piece_a, piece_b], with_id.then_some("plank_test:first")),
                    )
                    .with(
                        "plank_test:second",
                        start(
                            &[[0, 0, 0, 1, 1, 1]],
                            with_id.then_some("plank_test:second"),
                        ),
                    );
                let chunks = FxHashMap::from_iter([
                    (
                        holder,
                        saved(holder, Compound::new().with("References", references)),
                    ),
                    (
                        start_chunk,
                        saved(start_chunk, Compound::new().with("starts", starts)),
                    ),
                ]);
                let chunk_at = |pos: ChunkPos| chunks.get(&pos);
                let inside_piece = BlockPos::new(piece_a[0], piece_a[1], piece_a[2]);
                assert!(
                    generator.structure_has_piece_at(
                        inside_piece,
                        std::slice::from_ref(&first),
                        &chunk_at
                    ),
                    "{version:?}: {inside_piece:?} is inside the first piece"
                );
                // The start box encloses both pieces; the gap between them is in no piece.
                let gap = BlockPos::new(17, 62, 12);
                assert!(
                    !generator.structure_has_piece_at(gap, std::slice::from_ref(&first), &chunk_at),
                    "{version:?}: {gap:?} is inside the start box but outside every piece"
                );
                let far = BlockPos::new(inside_piece.x + 100_000, inside_piece.y, inside_piece.z);
                assert!(
                    !generator.structure_has_piece_at(far, std::slice::from_ref(&first), &chunk_at),
                    "{version:?}: far away is not in a first piece"
                );
                assert!(
                    !generator.structure_has_piece_at(
                        inside_piece,
                        std::slice::from_ref(&second),
                        &chunk_at
                    ),
                    "{version:?}: a first piece is not a second piece"
                );
            });
        }
    }

    /// A referenced start chunk that is not loaded is loaded by vanilla at
    /// `STRUCTURE_STARTS`; Plank answers it from the generator's start instead, after the
    /// saved data of the loaded chunks.
    #[test]
    fn structure_has_piece_at_falls_back_to_the_generator_for_an_unloaded_start() {
        use plank_nbt::{Compound, Tag};

        plank_mojang::testing::install_templates().expect("official server jar");
        let generator = overworld_generator();
        let stronghold = Identifier::parse("minecraft:stronghold").unwrap();
        let env = generator.structure_env();
        let (found, _) = generator
            .locate_structure(
                std::slice::from_ref(&stronghold),
                BlockPos::new(0, 64, 0),
                512,
                &|_| true,
            )
            .expect("a stronghold to locate");
        let index = generator
            .structure_registry
            .structure("minecraft:stronghold")
            .expect("the stronghold")
            .index;
        // A piece of a real stronghold start that reaches into another chunk: the start
        // chunk stays unloaded, the piece's chunk is the loaded holder.
        let mut chosen = None;
        'search: for dx in -8..=8 {
            for dz in -8..=8 {
                let start_chunk =
                    ChunkPos::new(found.x.div_euclid(16) + dx, found.z.div_euclid(16) + dz);
                let starts = generator.starts.starts(&env, start_chunk);
                for (shared, structure) in starts.starts.iter().zip(&starts.structures) {
                    if *structure != index {
                        continue;
                    }
                    let Ok(start) = shared.lock() else { continue };
                    for piece in &start.pieces {
                        let bb = piece.bbox();
                        for pos in [
                            BlockPos::new(bb.min_x, bb.min_y, bb.min_z),
                            BlockPos::new(bb.max_x, bb.max_y, bb.max_z),
                        ] {
                            if pos.chunk() != start_chunk {
                                chosen = Some((start_chunk, pos));
                                break 'search;
                            }
                        }
                    }
                }
            }
        }
        let (start_chunk, pos) = chosen.expect("a stronghold piece reaching another chunk");
        let holder = pos.chunk();
        let references = Compound::new().with(
            "minecraft:stronghold",
            Tag::LongArray(vec![start_chunk.pack()]),
        );
        let dimension =
            plank_data::dimension::dimension_type("minecraft:overworld").expect("dimension");
        let mut holder_chunk = Chunk::empty(holder, dimension, 0);
        holder_chunk.set_structures(Compound::new().with("References", references));
        let chunks = FxHashMap::from_iter([(holder, holder_chunk)]);
        let chunk_at = |chunk: ChunkPos| chunks.get(&chunk);
        assert!(
            generator.structure_has_piece_at(pos, std::slice::from_ref(&stronghold), &chunk_at),
            "{pos:?} is inside a stronghold piece whose start chunk {start_chunk:?} is not loaded"
        );
    }

    /// The biome at a position is the one the locate spiral samples there.
    #[test]
    fn biome_at_agrees_with_the_locate_spiral() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let generator = overworld_generator();
        let pos = BlockPos::new(0, 64, 0);
        let biome = generator.biome_at(pos).expect("a biome at the origin");
        assert_eq!(
            generator.locate_biome(std::slice::from_ref(&biome), pos, 0, 32, 64),
            Some((pos, biome))
        );
    }
}

#[cfg(test)]
mod decoration_window_tests {
    use plank_data::{GameVersion, game_data};

    use super::*;

    /// Decorates `target` in `map` with `generator` (the map path).
    fn decorate_in_map(
        generator: &NoiseChunkGenerator,
        map: &mut FxHashMap<ChunkPos, ProtoChunk>,
        target: ChunkPos,
        seed: i64,
        dimension: &'static DimensionType,
    ) {
        let fallback = |x: i32, y: i32, z: i32| generator.noise_biome(x, y, z);
        let mut level =
            FeatureLevel::new(map, target, seed, generator.settings.sea_level(), &fallback)
                .in_dimension(dimension.name)
                .with_facts(generator.facts.get());
        let mut placer = generator.structure_placer(target);
        generator.decorator.decorate_with_structures(
            &mut level,
            target,
            generator.heights(),
            "",
            None,
            placer
                .as_mut()
                .map(|placer| placer as &mut dyn StructurePlacer),
        );
    }

    /// Decorates `target` in `window` with `generator` (the window path).
    fn decorate_in_window(
        generator: &NoiseChunkGenerator,
        window: &mut ChunkWindow,
        target: ChunkPos,
        seed: i64,
        dimension: &'static DimensionType,
    ) {
        let fallback = |x: i32, y: i32, z: i32| generator.noise_biome(x, y, z);
        let mut level = FeatureLevel::in_window(
            window,
            target,
            seed,
            generator.settings.sea_level(),
            &fallback,
        )
        .in_dimension(dimension.name)
        .with_facts(generator.facts.get());
        let mut placer = generator.structure_placer(target);
        generator.decorator.decorate_with_structures(
            &mut level,
            target,
            generator.heights(),
            "",
            None,
            placer
                .as_mut()
                .map(|placer| placer as &mut dyn StructurePlacer),
        );
    }

    /// Decorates the real terrain chunk at `target` once through a map of its 5×5 and
    /// once through the fixed window over the same 5×5, each on a fresh generator of the
    /// same seed and spec (structure starts are placed statefully, so the two runs must
    /// not share a start cache), and compares every proto chunk of the 5×5: the chunk
    /// itself (sections, biomes, heightmaps, block entities, post-processing), the
    /// scheduled ticks and the spawned entities. The centre chunk additionally compares
    /// its per-block hash, every heightmap hash and its block entity lines.
    fn map_and_window_agree(
        seed: i64,
        spec: GeneratorSpec,
        dimension: &'static DimensionType,
        target: ChunkPos,
    ) {
        let map_generator = NoiseChunkGenerator::new(seed, spec.clone())
            .expect("generator")
            .with_structures(true);
        let window_generator = NoiseChunkGenerator::new(seed, spec)
            .expect("generator")
            .with_structures(true);
        let mut map: FxHashMap<ChunkPos, ProtoChunk> = FxHashMap::default();
        let mut window = ChunkWindow::new(target);
        for dz in -2..=2 {
            for dx in -2..=2 {
                let at = ChunkPos::new(target.x + dx, target.z + dz);
                let terrain = map_generator.terrain_chunk(at, dimension);
                map.insert(at, ProtoChunk::new(terrain.clone()));
                assert!(
                    window.insert(at, ProtoChunk::new(terrain)),
                    "{at:?} in window"
                );
            }
        }
        decorate_in_map(&map_generator, &mut map, target, seed, dimension);
        decorate_in_window(&window_generator, &mut window, target, seed, dimension);
        for dz in -2..=2 {
            for dx in -2..=2 {
                let at = ChunkPos::new(target.x + dx, target.z + dz);
                let from_map = map.get(&at).expect("map holds the 5x5");
                let from_window = window.get(at).expect("window holds the 5x5");
                let label = format!("seed {seed} target {target:?} chunk {at:?}");
                assert_eq!(from_map.chunk, from_window.chunk, "{label}: chunk");
                assert_eq!(
                    from_map.decorated, from_window.decorated,
                    "{label}: decorated"
                );
                assert_eq!(
                    from_map.block_ticks, from_window.block_ticks,
                    "{label}: block ticks"
                );
                assert_eq!(
                    from_map.fluid_ticks, from_window.fluid_ticks,
                    "{label}: fluid ticks"
                );
                assert_eq!(from_map.entities, from_window.entities, "{label}: entities");
            }
        }
        let centre_map = map.get(&target).expect("centre in map");
        let centre_window = window.get(target).expect("centre in window");
        assert_eq!(
            chunk_block_hash(&centre_map.chunk),
            chunk_block_hash(&centre_window.chunk),
            "seed {seed} target {target:?}: centre blocks"
        );
        for kind in HeightmapKind::ALL {
            assert_eq!(
                heightmap_hash(&centre_map.chunk, kind),
                heightmap_hash(&centre_window.chunk, kind),
                "seed {seed} target {target:?}: centre heightmap {kind:?}"
            );
        }
        assert_eq!(
            block_entity_lines(&centre_map.chunk),
            block_entity_lines(&centre_window.chunk),
            "seed {seed} target {target:?}: centre block entities"
        );
    }

    /// The map path and the window path decorate real generated chunks identically:
    /// both game versions, overworld and nether, seeds 0 and 1234567, plain positions,
    /// negative coordinates and a located structure start chunk of each dimension.
    #[test]
    fn the_window_and_the_map_decorate_real_chunks_identically() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let dimensions = [
            (
                "overworld",
                GeneratorSpec::overworld().expect("spec"),
                plank_data::dimension::dimension_type("minecraft:overworld").expect("dimension"),
                "minecraft:village_plains",
            ),
            (
                "nether",
                GeneratorSpec::nether().expect("spec"),
                plank_data::dimension::dimension_type("minecraft:the_nether").expect("dimension"),
                "minecraft:fortress",
            ),
        ];
        for version in [GameVersion::V26_3, GameVersion::V26_4] {
            game_data::with_version(version, || {
                for (_name, spec, dimension, structure) in &dimensions {
                    for seed in [0, 1_234_567] {
                        let locator = NoiseChunkGenerator::new(seed, spec.clone())
                            .expect("generator")
                            .with_structures(true);
                        let located = locator
                            .locate_structure(
                                &[Identifier::parse(structure).expect("structure id")],
                                BlockPos::new(0, 64, 0),
                                2048,
                                &|_| true,
                            )
                            .unwrap_or_else(|| {
                                panic!("a {structure} start within 2048 blocks of the origin")
                            })
                            .0
                            .chunk();
                        let mut positions = vec![
                            ChunkPos::new(0, 0),
                            ChunkPos::new(-4, 3),
                            ChunkPos::new(6, -5),
                        ];
                        if !positions.contains(&located) {
                            positions.push(located);
                        }
                        for target in positions {
                            map_and_window_agree(seed, spec.clone(), dimension, target);
                        }
                    }
                }
            });
        }
    }
}
