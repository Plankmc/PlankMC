//! Decorated superflat levels: the structures, biome features and lakes vanilla's flat
//! generator (`FlatLevelSource`) adds on top of its layers when the flat settings ask for them.
//!
//! [`FlatWorld`] is what [`crate::FlatGenerator`] runs when the settings enable features,
//! lakes or structures. It reuses the noise generator's machinery:
//!
//! * **Structures.** The possible sets are the settings' `structure_overrides` (every set
//!   when absent), kept to those with a structure that may start in the flat biome
//!   (`ChunkGeneratorStructureState.createForFlat`), and the stronghold rings are seeded with
//!   0. Starts read base heights and columns from the layers ([`BaseTerrain::Flat`]) and the
//!   biome from a fixed source. Flat terrain has no beardifier. Each decoration step places
//!   the starts its chunk references, and every finished chunk carries its starts and
//!   `References`.
//! * **Decoration** uses the flat settings' adjusted generation settings
//!   (`FlatLevelGeneratorSettings.adjustGenerationSettings`): the two lava lakes in the
//!   lakes step when `lakes` is on; the biome's own features except the two structure steps
//!   (and its lakes step when `lakes` is on) when `features` is on and the layers are not
//!   all air (or the biome is `the_void`).
//! * **Fill layers.** Vanilla moves every layer whose block does not block motion (air,
//!   plants, carpets, ...) out of the terrain into a `FillLayerFeature` at the end of the
//!   last decoration step, which fills the row's air blocks. These are the last writes of a
//!   chunk's decoration, so they run after it here.
//!
//! The decoration order across chunks is the noise generator's (see [`crate::pipeline`]).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use plank_data::blocks;
use plank_data::dimension::DimensionType;
use plank_types::{BlockPos, ChunkPos};
use plank_world::{Chunk, HeightmapKind, Section};

use crate::biome::BiomeSource;
use crate::feature::decorate::{Decorator, StructurePlacer, biome_lists, biome_name};
use crate::feature::level::{ChunkWindow, FeatureLevel, ProtoChunk, Trace, UPDATE_CLIENTS};
use crate::feature::provider::HeightContext;
use crate::feature::{FeatureCompiler, FeatureSet};
use crate::pipeline::{ChunkStructures, Decorations, structures_tag, writable_area};
use crate::structure::starts::{ChunkReferences, REFERENCE_RANGE, set_has_biomes};
use crate::structure::{
    BaseTerrain, StartCache, StructureEnv, StructurePlacement, StructureRegistry,
};
use rustc_hash::FxHashMap;

/// Sea level of every vanilla flat world (`FlatLevelSource#getSeaLevel`).
pub const FLAT_SEA_LEVEL: i32 = -63;

/// `FlatLevelSource#getMinY`: the bottom of the flat generation context.
const FLAT_MIN_Y: i32 = 0;

/// `FlatLevelSource#getGenDepth`.
const FLAT_GEN_DEPTH: i32 = 384;

/// The decoration step of vanilla's lakes (`GenerationStep.Decoration.LAKES`).
const LAKES_STEP: usize = 1;

/// The decoration steps flat worlds leave out of the biome's features
/// (`UNDERGROUND_STRUCTURES` and `SURFACE_STRUCTURES`).
const STRUCTURE_STEPS: [usize; 2] = [3, 4];

/// The lava lakes vanilla adds when `lakes` is on (`FlatLevelGeneratorSettings.createLakesList`).
const LAKES: [&str; 2] = [
    "minecraft:lake_lava_underground",
    "minecraft:lake_lava_surface",
];

/// How many chunks' `References` a flat world keeps for reuse.
const REFERENCES_CACHE: usize = 4096;

/// What a flat level generates beyond its layers, from its stored flat settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlatOptions {
    /// The world seed.
    pub seed: i64,
    /// `features`: the biome's own features.
    pub features: bool,
    /// `lakes`: the two lava lakes.
    pub lakes: bool,
    /// The possible structure sets (registry indices, in override order), empty when
    /// structures are off or none can start in the biome.
    pub structure_sets: Vec<usize>,
}

impl FlatOptions {
    /// Whether the level decorates at all.
    pub fn decorates(&self) -> bool {
        self.features || self.lakes || !self.structure_sets.is_empty()
    }
}

/// A flat level with decoration: structures, features, lakes and fill layers (see the module
/// docs).
pub struct FlatWorld {
    options: FlatOptions,
    dimension: &'static DimensionType,
    biome: u32,
    biomes: BiomeSource,
    /// The terrain state of each layer row from the bottom of the level; air for the rows
    /// moved into fill layers.
    rows: Vec<u16>,
    /// Every layer row as written, fill layers included (the 26.4 base column reads it).
    layers: Vec<u16>,
    /// `(row, state)` of every fill layer, bottom up.
    fill_layers: Vec<(i32, u16)>,
    features: FeatureSet,
    decorator: Decorator,
    registry: StructureRegistry,
    starts: StartCache,
    references: Mutex<HashMap<ChunkPos, Arc<ChunkReferences>>>,
    decorations: Decorations,
    /// The written sections of a terrain chunk of the level's own dimension, by index: every
    /// terrain chunk holds the same blocks, so they are built once ([`FlatWorld::terrain_chunk`]).
    terrain: OnceLock<Vec<(usize, Section)>>,
    /// The level facts decorations read (structure mobs).
    facts: crate::pipeline::GenerationFactsCell,
}

impl std::fmt::Debug for FlatWorld {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("FlatWorld")
            .field("options", &self.options)
            .field("dimension", &self.dimension.name)
            .field("biome", &self.biome)
            .finish_non_exhaustive()
    }
}

/// The sections of `chunk` that hold a written row (any non-air layer state), by index.
fn written_sections(chunk: &Chunk) -> Vec<(usize, Section)> {
    let height = i32::try_from(chunk.height()).unwrap_or(i32::MAX);
    let min_y = chunk.min_y();
    chunk
        .sections()
        .iter()
        .enumerate()
        .filter(|(index, _)| {
            let base = min_y + i32::try_from(*index).unwrap_or(i32::MAX) * 16;
            (base..base + 16)
                .filter(|y| *y < min_y + height)
                .any(|y| chunk.block(0, y, 0) != 0)
        })
        .map(|(index, section)| (index, Section::clone(section)))
        .collect()
}

/// The stored structure overrides resolved to set indices: every set (registry order) when
/// absent or when an id is unknown (vanilla's lenient codec then drops the field).
fn candidate_sets(registry: &StructureRegistry, overrides: Option<&[String]>) -> Vec<usize> {
    let all = || registry.sets().iter().map(|set| set.index).collect();
    let Some(overrides) = overrides else {
        return all();
    };
    let resolved: Option<Vec<usize>> = overrides
        .iter()
        .map(|id| registry.set(&crate::normalize_id(id)).map(|set| set.index))
        .collect();
    resolved.unwrap_or_else(all)
}

impl FlatWorld {
    /// Publishes the level facts later decorations read.
    pub(crate) fn set_facts(&self, facts: plank_ports::GenerationFacts) {
        self.facts.set(facts);
    }

    /// The possible structure sets of a flat level of `biome`: `overrides` (or every set),
    /// kept to the sets with a structure that may start in `biome`. Empty when
    /// `generate_structures` is off.
    pub fn structure_sets(
        registry: &StructureRegistry,
        overrides: Option<&[String]>,
        generate_structures: bool,
        biome: u32,
    ) -> Vec<usize> {
        if !generate_structures {
            return Vec::new();
        }
        candidate_sets(registry, overrides)
            .into_iter()
            .filter(|&index| {
                registry
                    .sets()
                    .get(index)
                    .is_some_and(|set| set_has_biomes(set, &[biome]))
            })
            .collect()
    }

    /// A decorated flat level of `dimension`. `layers` holds the state of every layer row from
    /// the bottom of the level (clipped to its height); `void` says whether every stored layer
    /// is air (`voidGen`); `registry` must be the one `options.structure_sets` indexes.
    pub fn new(
        options: FlatOptions,
        layers: &[u16],
        void: bool,
        biome: u32,
        dimension: &'static DimensionType,
        registry: StructureRegistry,
    ) -> Result<Self, String> {
        let mut rows = Vec::with_capacity(layers.len());
        let mut fill_layers = Vec::new();
        for (row, &state) in layers.iter().enumerate() {
            if HeightmapKind::MotionBlocking.matches(state) {
                rows.push(state);
            } else {
                rows.push(0);
                fill_layers.push((i32::try_from(row).unwrap_or(i32::MAX), state));
            }
        }
        let features = FeatureCompiler::builtin().map_err(|error| error.to_string())?;
        let name = biome_name(biome).ok_or_else(|| format!("unknown biome {biome}"))?;
        let own = biome_lists(&name).map_err(|error| error.to_string())?;
        let mut lists: Vec<Vec<String>> = Vec::new();
        let mut add = |step: usize, id: &str| {
            if lists.len() <= step {
                lists.resize_with(step + 1, Vec::new);
            }
            lists[step].push(id.to_owned());
        };
        if options.lakes {
            for lake in LAKES {
                add(LAKES_STEP, lake);
            }
        }
        if options.features && (!void || name == "minecraft:the_void") {
            for (step, ids) in own.iter().enumerate() {
                if STRUCTURE_STEPS.contains(&step) || (options.lakes && step == LAKES_STEP) {
                    continue;
                }
                for id in ids {
                    add(step, id);
                }
            }
        }
        let decorator = Decorator::from_lists(&features, &[biome], &[lists])
            .map_err(|error| error.to_string())?;
        let starts = StartCache::for_flat(options.structure_sets.clone());
        Ok(Self {
            options,
            dimension,
            biome,
            biomes: BiomeSource::Fixed(biome),
            rows,
            layers: layers.to_vec(),
            fill_layers,
            features,
            decorator,
            registry,
            starts,
            references: Mutex::new(HashMap::new()),
            decorations: Decorations::default(),
            terrain: OnceLock::new(),
            facts: crate::pipeline::GenerationFactsCell::default(),
        })
    }

    /// What the level generates beyond its layers.
    pub const fn options(&self) -> &FlatOptions {
        &self.options
    }

    /// Whether structures are placed.
    pub fn structures_enabled(&self) -> bool {
        !self.options.structure_sets.is_empty()
    }

    /// The structure and structure set registries.
    pub const fn structure_registry(&self) -> &StructureRegistry {
        &self.registry
    }

    /// The structure starts computed so far.
    pub const fn structure_starts(&self) -> &StartCache {
        &self.starts
    }

    /// Starts the ring positions of every concentric-ring set this generator may place
    /// on a background thread (see [`crate::pipeline::NoiseChunkGenerator`]'s method of
    /// the same name): the same computation, joined where a placement needs it. A flat
    /// world's fixed biome answers each search at once, so this only overlaps the
    /// trivial work with start-up; structures off, or a thread that cannot be started,
    /// leaves the usual first-use computation.
    pub(crate) fn start_rings_in_background(self: &Arc<Self>) {
        if !self.structures_enabled() {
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
                        let Some(set) = generator.registry.sets().get(index) else {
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

    /// The level's dimension type.
    pub const fn dimension(&self) -> &'static DimensionType {
        self.dimension
    }

    /// The decoration lists and their global order.
    pub const fn decorator(&self) -> &Decorator {
        &self.decorator
    }

    /// The generation context (`WorldGenerationContext` of a flat generator): the level's
    /// bottom raised to 0 and its height capped at 384, with the flat sea level.
    pub fn heights(&self) -> HeightContext {
        HeightContext {
            min_y: self.dimension.min_y.max(FLAT_MIN_Y),
            height: self.dimension.height.min(FLAT_GEN_DEPTH),
            sea_level: FLAT_SEA_LEVEL,
        }
    }

    /// What structure code reads from this level.
    pub fn structure_env(&self) -> StructureEnv<'_> {
        StructureEnv {
            seed: self.options.seed,
            terrain: BaseTerrain::Flat {
                rows: &self.rows,
                layers: &self.layers,
            },
            biomes: &self.biomes,
            router: None,
            features: &self.features,
            registry: &self.registry,
            heights: self.heights(),
            level: HeightContext {
                min_y: self.dimension.min_y,
                height: self.dimension.height,
                sea_level: FLAT_SEA_LEVEL,
            },
        }
    }

    /// The chunk at the terrain status: the layers that block motion, the biome, the
    /// world-generation heightmaps primed, and no light (features read full sky light).
    pub fn terrain_chunk(&self, pos: ChunkPos, dimension: &'static DimensionType) -> Chunk {
        let mut chunk = Chunk::empty(pos, dimension, self.biome);
        if dimension.name == self.dimension.name {
            // Copying the built sections gives the very containers the block by block writes
            // below would (palette order and width included) without their per-block cost.
            let sections = self
                .terrain
                .get_or_init(|| written_sections(&self.layer_chunk(dimension)));
            for (index, section) in sections {
                if let Some(target) = chunk.section_mut(*index) {
                    target.clone_from(section);
                }
            }
        } else {
            chunk = self.layer_chunk_in(chunk, dimension);
        }
        chunk.put_light(plank_world::ChunkLight::null(0));
        chunk.prime_heightmaps(&HeightmapKind::ALL);
        chunk
    }

    /// A chunk at the origin holding the layer rows, written block by block.
    fn layer_chunk(&self, dimension: &'static DimensionType) -> Chunk {
        self.layer_chunk_in(
            Chunk::empty(ChunkPos::new(0, 0), dimension, self.biome),
            dimension,
        )
    }

    /// Writes the layer rows into `chunk`, block by block.
    fn layer_chunk_in(&self, mut chunk: Chunk, dimension: &'static DimensionType) -> Chunk {
        let top = dimension.min_y.saturating_add(dimension.height);
        for (y, &state) in (dimension.min_y..top).zip(&self.rows) {
            if state == 0 {
                continue;
            }
            for z in 0..16 {
                for x in 0..16 {
                    chunk.set_block(x, y, z, state);
                }
            }
        }
        chunk
    }

    /// `createReferences` for `chunk` (cached).
    pub fn chunk_references(&self, chunk: ChunkPos) -> Arc<ChunkReferences> {
        if let Ok(cache) = self.references.lock()
            && let Some(found) = cache.get(&chunk)
        {
            return Arc::clone(found);
        }
        let references = Arc::new(self.starts.references(&self.structure_env(), chunk));
        if let Ok(mut cache) = self.references.lock() {
            if cache.len() >= REFERENCES_CACHE {
                cache.clear();
            }
            cache.insert(chunk, Arc::clone(&references));
        }
        references
    }

    /// The chunk's `structures` compound: its own valid starts and its `References`.
    pub fn structures_tag(&self, chunk: ChunkPos) -> plank_nbt::Compound {
        structures_tag(
            &self.structure_env(),
            &self.starts,
            &self.chunk_references(chunk),
            chunk,
        )
    }

    /// Computes the starts and `References` the decoration of `pos` and its finished chunk
    /// read; all are cached and order independent.
    pub fn prepare(&self, pos: ChunkPos) {
        if !self.structures_enabled() {
            return;
        }
        let env = self.structure_env();
        let reach = 1 + REFERENCE_RANGE;
        for dz in -reach..=reach {
            for dx in -reach..=reach {
                self.starts
                    .starts(&env, ChunkPos::new(pos.x + dx, pos.z + dz));
            }
        }
        for dz in -1..=1 {
            for dx in -1..=1 {
                self.chunk_references(ChunkPos::new(pos.x + dx, pos.z + dz));
            }
        }
    }

    /// Decorates `target` inside `window` (its 5×5 map): structures and features step by
    /// step, then the fill layers. The map path of [`FlatWorld::decorate_around`].
    fn decorate_map(
        &self,
        window: &mut FxHashMap<ChunkPos, ProtoChunk>,
        target: ChunkPos,
        trace: Option<&mut Trace>,
        label: &str,
        filter: Option<&dyn Fn(&str) -> bool>,
    ) {
        let biome = self.biome;
        let fallback = move |_: i32, _: i32, _: i32| biome;
        let mut level =
            FeatureLevel::new(window, target, self.options.seed, FLAT_SEA_LEVEL, &fallback)
                .in_dimension(self.dimension.name)
                .with_facts(self.facts.get());
        if let Some(trace) = trace {
            level = level.with_trace(trace);
        }
        self.decorate_level(&mut level, target, label, filter);
    }

    /// Decorates `target` inside its fixed 5×5 `window` (the finished-chunk path).
    fn decorate_window(&self, window: &mut ChunkWindow, target: ChunkPos) {
        let biome = self.biome;
        let fallback = move |_: i32, _: i32, _: i32| biome;
        let mut level =
            FeatureLevel::in_window(window, target, self.options.seed, FLAT_SEA_LEVEL, &fallback)
                .in_dimension(self.dimension.name)
                .with_facts(self.facts.get());
        self.decorate_level(&mut level, target, "", None);
    }

    /// The decoration of `target` in `level`: structures and features step by step, then
    /// the fill layers.
    fn decorate_level(
        &self,
        level: &mut FeatureLevel<'_>,
        target: ChunkPos,
        label: &str,
        filter: Option<&dyn Fn(&str) -> bool>,
    ) {
        let mut placer = self.structures_enabled().then(|| ChunkStructures {
            registry: &self.registry,
            starts: &self.starts,
            env: self.structure_env(),
            references: self.chunk_references(target),
            chunk: target,
            chunk_box: writable_area(target, self.dimension.min_y, self.dimension.height),
        });
        self.decorator.decorate_with_structures(
            level,
            target,
            self.heights(),
            label,
            filter,
            placer
                .as_mut()
                .map(|placer| placer as &mut dyn StructurePlacer),
        );
        // `FillLayerFeature`: the row's air blocks, columns x outer, z inner.
        let min_y = level.min_y();
        for &(row, state) in &self.fill_layers {
            for dx in 0..16 {
                for dz in 0..16 {
                    let pos = BlockPos::new(target.x * 16 + dx, min_y + row, target.z * 16 + dz);
                    if blocks::is_air(level.block(pos)) {
                        level.set_block(pos, state, UPDATE_CLIENTS);
                    }
                }
            }
        }
    }

    /// The finished proto chunk at `pos`: every chunk of its 3×3 decorated exactly once.
    pub fn finished_chunk(&self, pos: ChunkPos, dimension: &'static DimensionType) -> ProtoChunk {
        if let Some(proto) = self.decorations.cached(pos) {
            return proto;
        }
        self.decorations.finish(
            pos,
            dimension,
            &|at| self.terrain_chunk(at, dimension),
            &|window, target| self.decorate_window(window, target),
            &|chunk| {
                if self.structures_enabled() {
                    chunk.set_structures(self.structures_tag(chunk.pos()));
                }
            },
        )
    }

    /// Builds the 5×5 terrain around `center` and decorates its 3×3 inner chunks in the fixed
    /// order (rows north to south, each west to east), like
    /// [`crate::pipeline::NoiseChunkGenerator::decorate_around`].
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
        for dz in -1..=1 {
            for dx in -1..=1 {
                let pos = ChunkPos::new(center.x + dx, center.z + dz);
                let label = format!("{case} {} {}", pos.x, pos.z);
                self.decorate_map(&mut chunks, pos, trace.as_deref_mut(), &label, filter);
                if let Some(proto) = chunks.get_mut(&pos) {
                    proto.decorated = true;
                }
            }
        }
        chunks
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests")]

    use plank_data::dimension::dimension_type;
    use plank_ports::{FlatLayerSpec, FlatSettings};

    use super::*;
    use crate::FlatGenerator;

    /// The copied terrain sections equal the block by block writes, containers included.
    #[test]
    fn terrain_chunks_equal_the_block_by_block_writes() {
        plank_mojang::testing::install_templates().expect("official server jar");
        for (dimension, layers, biome) in [
            (
                "minecraft:overworld",
                vec![("minecraft:bedrock", 1), ("minecraft:sandstone", 67)],
                "minecraft:desert",
            ),
            (
                "minecraft:the_nether",
                vec![("minecraft:bedrock", 1), ("minecraft:basalt", 3)],
                "minecraft:basalt_deltas",
            ),
            (
                "minecraft:overworld",
                vec![
                    ("minecraft:bedrock", 1),
                    ("minecraft:dirt", 2),
                    ("minecraft:grass_block", 1),
                    ("minecraft:short_grass", 1),
                    ("minecraft:air", 20),
                    ("minecraft:glass", 1),
                ],
                "minecraft:plains",
            ),
        ] {
            let settings = FlatSettings {
                layers: layers
                    .iter()
                    .map(|(block, height)| FlatLayerSpec::new(*block, *height))
                    .collect(),
                biome: biome.to_owned(),
                features: false,
                lakes: false,
                structure_overrides: None,
                generate_structures: true,
            };
            let dimension = dimension_type(dimension).unwrap();
            let (generator, _) = FlatGenerator::from_settings(&settings, dimension, 7).unwrap();
            let world = generator.world().unwrap();
            for pos in [
                ChunkPos::new(0, 0),
                ChunkPos::new(-3, 5),
                ChunkPos::new(0, 0),
            ] {
                let mut expected =
                    world.layer_chunk_in(Chunk::empty(pos, dimension, world.biome), dimension);
                expected.put_light(plank_world::ChunkLight::null(0));
                expected.prime_heightmaps(&HeightmapKind::ALL);
                let copied = world.terrain_chunk(pos, dimension);
                assert_eq!(copied, expected, "{biome} {pos:?}");
                for (a, b) in copied.sections().iter().zip(expected.sections()) {
                    assert_eq!(a.blocks().palette(), b.blocks().palette());
                    assert_eq!(a.blocks().storage(), b.blocks().storage());
                    assert_eq!(a.random_ticks(), b.random_ticks());
                }
            }
        }
    }
}
