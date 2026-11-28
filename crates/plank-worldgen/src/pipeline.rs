//! The complete overworld noise pipeline (M12): biomes, base terrain, surfaces and carvers for
//! the terrain status, then biome decoration.
//!
//! A chunk's final blocks depend on the decoration of every chunk around it, and each
//! decoration reads and writes its own 3×3 neighbourhood. Like vanilla's chunk system, the
//! generator decorates every chunk exactly once, into shared proto chunks: generating a chunk
//! decorates whichever chunks of its 3×3 are not decorated yet (rows north to south, each
//! west to east) and then hands out the finished chunk. Each decoration sees the 5×5 around
//! it as it stands at that moment, so the world matches vanilla for the same decoration
//! order; vanilla's (and Paper's) order follows its scheduling and is not reproducible, so
//! features that cross into chunks other features also write can differ at chunk borders.
//! [`OverworldGenerator::decorate_around`] keeps the oracle's fixed, stateless order.
//!
//! Terrain chunks do not depend on any neighbour, so they are cached (bounded) and reused.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Mutex;

use plank_data::dimension::DimensionType;
use plank_ports::ChunkGenerator;
use plank_types::ChunkPos;
use plank_world::{Chunk, HeightmapKind};

use crate::biome::MultiNoiseBiomeSource;
use crate::carver::CarverSet;
use crate::density::{CompiledNoiseSettings, DensityCompiler, DensityContext, NoiseGenerator};
use crate::feature::decorate::Decorator;
use crate::feature::level::{FeatureLevel, ProtoChunk, Trace, mix};
use crate::feature::provider::HeightContext;
use crate::feature::{FeatureCompiler, FeatureSet};
use crate::material::SurfaceGenerator;
use crate::plains_biome_id;
use crate::structure::beard::Beardifier;
use crate::structure::{StartCache, StructureEnv, StructureRegistry};

/// How many terrain chunks the generator keeps for reuse.
const TERRAIN_CACHE: usize = 1024;

/// The vanilla overworld generator for one world seed.
pub struct OverworldGenerator {
    seed: i64,
    settings: &'static CompiledNoiseSettings,
    surface: SurfaceGenerator<'static>,
    noise: NoiseGenerator,
    biomes: MultiNoiseBiomeSource,
    carvers: CarverSet,
    features: FeatureSet,
    decorator: Decorator,
    decorate: bool,
    simple_light: bool,
    structures: bool,
    structure_registry: StructureRegistry,
    starts: StartCache,
    terrain: Mutex<TerrainCache>,
    biome_cells: Mutex<HashMap<ChunkPos, std::sync::Arc<Vec<u32>>>>,
    decoration: Mutex<DecorationState>,
}

/// How many finished chunks are kept to answer a repeated request identically.
const FINISHED_CACHE: usize = 1024;

/// The shared decoration state: proto chunks being written by decorations, which chunks are
/// decorated, and recently finished chunks.
#[derive(Default)]
struct DecorationState {
    protos: HashMap<ChunkPos, ProtoChunk>,
    decorated: HashSet<ChunkPos>,
    finished: HashMap<ChunkPos, ProtoChunk>,
    finished_order: VecDeque<ChunkPos>,
}

impl std::fmt::Debug for OverworldGenerator {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OverworldGenerator")
            .field("seed", &self.seed)
            .finish_non_exhaustive()
    }
}

/// Terrain chunks by position. Each cell is filled once, by the first thread that needs it
/// (the others wait for it), so threads working on neighbouring chunks share the 49 terrain
/// chunks of a window instead of each computing them.
#[derive(Default)]
struct TerrainCache {
    chunks: HashMap<ChunkPos, std::sync::Arc<std::sync::OnceLock<Chunk>>>,
    order: VecDeque<ChunkPos>,
}

/// Why the overworld generator could not be built from the built-in data.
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

impl OverworldGenerator {
    /// Compiles the built-in `minecraft:overworld` noise settings, biome source, carvers and
    /// features for `seed`.
    pub fn new(seed: i64) -> Result<Self, PipelineError> {
        // One compiled settings per generator, kept for the generator's lifetime (a world
        // keeps its generator until shutdown) so the compiled surface rules can borrow it.
        let settings: &'static CompiledNoiseSettings = Box::leak(Box::new(
            DensityCompiler::new(seed)
                .compile_settings("minecraft:overworld")
                .map_err(error)?,
        ));
        let surface =
            SurfaceGenerator::new(seed, "minecraft:overworld", settings).map_err(error)?;
        let noise = NoiseGenerator::new(seed, "minecraft:overworld")
            .map_err(error)?
            .unlit();
        let biomes = MultiNoiseBiomeSource::from_preset("minecraft:overworld").map_err(error)?;
        let carvers = CarverSet::overworld().map_err(error)?;
        let features = FeatureCompiler::overworld().map_err(error)?;
        let decorator = Decorator::new(&features, &biomes.possible_biomes()).map_err(error)?;
        let structure_registry = StructureRegistry::builtin().map_err(error)?;
        Ok(Self {
            seed,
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
            terrain: Mutex::new(TerrainCache::default()),
            biome_cells: Mutex::new(HashMap::new()),
            decoration: Mutex::new(DecorationState::default()),
        })
    }

    /// Returns chunks without generator-provided light, for the server light engine.
    #[must_use]
    pub fn unlit(mut self) -> Self {
        self.simple_light = false;
        self
    }

    /// Skips biome decoration: chunks stop at the terrain status.
    #[must_use]
    pub fn without_features(mut self) -> Self {
        self.decorate = false;
        self
    }

    /// Whether the generator places structures (a world's `generate_structures`). Off by
    /// default; structure generation is still being built, so the flag does not change
    /// chunks yet.
    #[must_use]
    pub const fn with_structures(mut self, enabled: bool) -> Self {
        self.structures = enabled;
        self
    }

    /// Whether structures are enabled.
    pub const fn structures_enabled(&self) -> bool {
        self.structures
    }

    /// The structure and structure set registries.
    pub const fn structure_registry(&self) -> &StructureRegistry {
        &self.structure_registry
    }

    /// The structure starts computed so far.
    pub const fn structure_starts(&self) -> &StartCache {
        &self.starts
    }

    /// What structure code reads from this generator.
    pub fn structure_env(&self) -> StructureEnv<'_> {
        StructureEnv {
            seed: self.seed,
            noise: &self.noise,
            biomes: &self.biomes,
            router: self.settings.router(),
            features: &self.features,
            registry: &self.structure_registry,
            heights: self.heights(),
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

    fn heights(&self) -> HeightContext {
        HeightContext {
            min_y: self.settings.min_y(),
            height: self.settings.height(),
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
                    if cache.chunks.len() >= TERRAIN_CACHE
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
        // The structure hook builds this from the starts the chunk references; until then the
        // terrain has no structure contribution.
        let beardifier = Beardifier::EMPTY;
        let mut chunk =
            self.noise
                .generate_in(pos, dimension, DensityContext::with_beardifier(&beardifier));
        self.biomes.fill_chunk(self.settings.router(), &mut chunk);
        let resolver = |x: i32, y: i32, z: i32| self.stored_noise_biome(x, y, z, dimension);
        let surface = self.surface.clone().with_biome_resolver(&resolver);
        surface.apply(&mut chunk);
        self.carvers
            .carve_with_surface(self.seed, self.settings, &surface, &mut chunk);
        // Chunks are not lit before decoration: vanilla's light engine has no data for them,
        // so features read full sky light and no block light (mushroom survival depends on
        // it). Light is computed after decoration.
        chunk.put_light(plank_world::ChunkLight::null(0));
        chunk.prime_heightmaps(&HeightmapKind::ALL);
        chunk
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
                if cache.len() >= TERRAIN_CACHE * 4 {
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
    ) -> HashMap<ChunkPos, ProtoChunk> {
        let mut chunks = HashMap::new();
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
                );
                if let Some(trace) = trace.as_deref_mut() {
                    level = level.with_trace(trace);
                }
                self.decorator
                    .decorate(&mut level, pos, self.heights(), &label, filter);
                if let Some(proto) = chunks.get_mut(&pos) {
                    proto.decorated = true;
                }
            }
        }
        chunks
    }
}

impl OverworldGenerator {
    /// The finished proto chunk at `pos`: every chunk of its 3×3 decorated exactly once into
    /// the shared state (see the module docs).
    fn finished_chunk(&self, pos: ChunkPos, dimension: &'static DimensionType) -> ProtoChunk {
        if !self.decorate {
            return ProtoChunk::new(self.terrain_chunk(pos, dimension));
        }
        if let Ok(state) = self.decoration.lock()
            && let Some(proto) = state.finished.get(&pos)
        {
            return proto.clone();
        }
        // Terrain needs no shared state: build the 7×7 the pending decorations may read
        // before taking the lock (the terrain cache keeps them).
        let mut terrain = HashMap::new();
        for dz in -3..=3 {
            for dx in -3..=3 {
                let at = ChunkPos::new(pos.x + dx, pos.z + dz);
                terrain.insert(at, self.terrain_chunk(at, dimension));
            }
        }
        let Ok(mut guard) = self.decoration.lock() else {
            return ProtoChunk::new(Chunk::empty(pos, dimension, plains_biome_id()));
        };
        let state = &mut *guard;
        if let Some(proto) = state.finished.get(&pos) {
            return proto.clone();
        }
        let fallback = |x: i32, y: i32, z: i32| self.noise_biome(x, y, z);
        for dz in -1..=1 {
            for dx in -1..=1 {
                let target = ChunkPos::new(pos.x + dx, pos.z + dz);
                if state.decorated.contains(&target) {
                    continue;
                }
                // The decoration sees the 5×5 around it as it stands now, like the oracle.
                let mut window = HashMap::new();
                for wz in -2..=2 {
                    for wx in -2..=2 {
                        let at = ChunkPos::new(target.x + wx, target.z + wz);
                        if let Some(done) = state.finished.get(&at) {
                            // Finished chunks are only read (no decoration left can reach
                            // them).
                            window.insert(at, done.clone());
                            continue;
                        }
                        let proto = state.protos.remove(&at).unwrap_or_else(|| {
                            let chunk = terrain
                                .get(&at)
                                .cloned()
                                .unwrap_or_else(|| self.terrain_chunk(at, dimension));
                            let mut proto = ProtoChunk::new(chunk);
                            proto.decorated = state.decorated.contains(&at);
                            proto
                        });
                        window.insert(at, proto);
                    }
                }
                let mut level = FeatureLevel::new(
                    &mut window,
                    target,
                    self.seed,
                    self.settings.sea_level(),
                    &fallback,
                );
                self.decorator
                    .decorate(&mut level, target, self.heights(), "", None);
                if let Some(proto) = window.get_mut(&target) {
                    proto.decorated = true;
                }
                state.decorated.insert(target);
                for (at, proto) in window {
                    if !state.finished.contains_key(&at) {
                        state.protos.insert(at, proto);
                    }
                }
            }
        }
        let proto = state
            .protos
            .remove(&pos)
            .unwrap_or_else(|| ProtoChunk::new(Chunk::empty(pos, dimension, plains_biome_id())));
        // Proto chunks no decoration has written into (no decorated chunk in their 3×3) are
        // plain terrain, rebuilt from the terrain cache when needed again.
        let decorated = &state.decorated;
        state.protos.retain(|at, _| {
            (-1..=1).any(|dz| {
                (-1..=1).any(|dx| decorated.contains(&ChunkPos::new(at.x + dx, at.z + dz)))
            })
        });
        if state.finished.len() >= FINISHED_CACHE
            && let Some(oldest) = state.finished_order.pop_front()
        {
            state.finished.remove(&oldest);
        }
        state.finished.insert(pos, proto.clone());
        state.finished_order.push_back(pos);
        proto
    }
}

impl ChunkGenerator for OverworldGenerator {
    fn offload(&self) -> bool {
        true
    }

    /// Builds the terrain of the 7×7 window the decoration of `pos` may read (the terrain
    /// cache keeps it), which is most of the time of a chunk and needs no shared state.
    fn prepare(&self, pos: ChunkPos, dimension: &'static DimensionType) {
        for dz in -3..=3 {
            for dx in -3..=3 {
                self.terrain_chunk(ChunkPos::new(pos.x + dx, pos.z + dz), dimension);
            }
        }
    }

    fn generate(&self, pos: ChunkPos, dimension: &'static DimensionType) -> Chunk {
        let proto = self.finished_chunk(pos, dimension);
        let mut chunk = proto.chunk;
        chunk.prime_heightmaps(&HeightmapKind::FINAL);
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
}

/// The oracle's block hash of a chunk: FNV over every state id, Y then Z then X.
pub fn chunk_block_hash(chunk: &Chunk) -> i64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let top = chunk.min_y() + i32::try_from(chunk.height()).unwrap_or(0);
    for y in chunk.min_y()..top {
        for z in 0..16 {
            for x in 0..16 {
                hash = mix(hash, i32::from(chunk.block(x, y, z)));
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
