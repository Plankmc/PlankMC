//! # plank-worldgen
//!
//! **Layer:** adapter (implements the `ChunkGenerator` port).
//!
//! These generators exist ([`debug::DebugGenerator`] is the debug world's block-state grid):
//!
//! * [`FlatGenerator`]: superflat terrain built from the world's stored flat settings
//!   ([`FlatGenerator::from_settings`]). It reproduces vanilla's layers and biome exactly,
//!   and the structures, features and lakes the settings enable ([`flat`]), so its chunks may
//!   be saved (D10).
//! * [`EmptyGenerator`]: air everywhere, for worlds whose stored generator Plank cannot run
//!   (other noise settings, or flat settings naming an unknown block). Its chunks are served but never
//!   saved, so the world on disk is never filled with terrain its own generator would not
//!   have made.
//!
//! [`pipeline::NoiseChunkGenerator`] is vanilla's noise generator for a
//! [`pipeline::GeneratorSpec`]: noise settings, a [`biome::BiomeSource`] (multi-noise, fixed
//! or the end's) and the level's dimension type. [`pipeline::OverworldGenerator`] builds the
//! vanilla overworld (`minecraft:overworld` noise settings) bit for bit from the world seed:
//! biomes, terrain, surfaces, carvers and biome decoration (M12). Structures (the
//! [`structure`] module) are complete for the overworld: with
//! [`pipeline::NoiseChunkGenerator::with_structures`] the generator beards the
//! terrain, places starts and pieces during decoration, stores the entities they spawn and
//! writes each chunk's `structures` compound.
//!
//! # Light (M8 D34)
//!
//! The server lights every chunk that has no trusted light with its own light engine once the
//! chunk is loaded, from scratch: whatever light a generator puts into a chunk is discarded.
//! A generator built with `unlit()` therefore returns chunks without light (every light
//! section `Null`), which is what the server should use. By default generators still fill
//! Plank's simple light ([`Chunk::fill_simple_light`]), exact for flat terrain of opaque
//! blocks; tools that compare generated chunks with Paper's without running the engine (the
//! world lab, golden tests) keep it as their oracle.

#![forbid(unsafe_code)]

use std::fmt;
use std::sync::Arc;

use plank_data::dimension::{DimensionType, dimension_type};
use plank_data::{blocks, registry};
use plank_ports::{ChunkGenerator, FlatSettings, LevelRandomState, PlaceLevel, PlaceOutcome};
use plank_types::{BlockPos, ChunkPos, Identifier};
use plank_world::{Chunk, HeightmapKind};

use crate::feature::FeatureSet;
use crate::structure::{BaseTerrain, StructureEnv, StructureRegistry};

pub mod biome;
pub mod biome_upscale;
pub mod carver;
pub mod climate;
pub mod debug;
pub mod density;
pub mod feature;
pub mod flat;
pub mod live;
pub mod material;
pub mod noise;
pub mod pipeline;
pub mod random;
pub mod region;
pub mod spawn;
pub mod structure;

/// The biome registry generated chunks take their biome ids from.
const BIOME_REGISTRY: &str = "minecraft:worldgen/biome";

/// The biome vanilla falls back to when the stored flat biome is unknown.
const PLAINS: &str = "minecraft:plains";

use flat::{FLAT_SEA_LEVEL, FlatOptions, FlatWorld};

/// The network id of `minecraft:plains`, the biome vanilla substitutes for unknown biomes and
/// the one [`EmptyGenerator`] stand-ins use.
///
/// Returns 0 only if the generated registry data lacks plains, which the data build rules out.
pub fn plains_biome_id() -> u32 {
    biome_id(PLAINS).unwrap_or_default()
}

/// 26.4: gives every section one biome per block, for generators whose whole world is one
/// biome field (flat, empty, debug): each 4×4×4 cell expands to the blocks it covers. The noise
/// pipeline upscales from its real noise biomes instead. 26.3 is left untouched.
pub(crate) fn expand_biomes_if_26_4(chunk: &mut Chunk) {
    if plank_data::game_data::current() != plank_data::GameVersion::V26_4 {
        return;
    }
    chunk.expand_biomes();
}

/// The network id of a biome in the synced biome registry, by identifier (`plains` and
/// `minecraft:plains` are the same biome).
pub fn biome_id(name: &str) -> Option<u32> {
    let version = plank_data::game_data::current();
    let id = registry::synced_registry_for(version, BIOME_REGISTRY)?.id_of(&normalize_id(name))?;
    let canonical = plank_data::translation::canonical_version();
    if version == canonical {
        return Some(id);
    }
    // The canonical id space is the engine's; a version's own id is mapped by name.
    let mapped = i32::try_from(id)
        .ok()
        .and_then(|id| plank_data::translation::map_id(BIOME_REGISTRY, id, version, canonical))
        .and_then(|id| u32::try_from(id).ok());
    // An entry the canonical tables lack (a newer release's biome) decodes to plains until
    // the canonical tables include it; 26.4 mode is not served yet.
    mapped.or_else(|| registry::synced_registry(BIOME_REGISTRY)?.id_of(PLAINS))
}

/// Applies vanilla's identifier default: a name without a namespace (or with an empty one)
/// lives in `minecraft`, as `ResourceLocation` parsing does for registry codecs.
fn normalize_id(name: &str) -> String {
    match name.split_once(':') {
        Some(("", path)) => format!("minecraft:{path}"),
        Some(_) => name.to_owned(),
        None => format!("minecraft:{name}"),
    }
}

/// A layer of a flat world: a block state repeated `height` times.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlatLayer {
    /// Block state id.
    pub state: u16,
    /// Number of blocks.
    pub height: u32,
}

/// Why stored flat settings cannot be turned into a [`FlatGenerator`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlatSettingsError {
    /// A layer names a block that does not exist in 26.3. Vanilla refuses to load such a
    /// world; Plank serves it with an [`EmptyGenerator`] instead and never generates
    /// replacement terrain (§5).
    UnknownBlock(String),
}

impl fmt::Display for FlatSettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownBlock(block) => {
                write!(f, "the stored flat settings use an unknown block '{block}'")
            }
        }
    }
}

impl std::error::Error for FlatSettingsError {}

/// A note about stored flat settings for the startup log.
///
/// The generator still builds the layers and biome; the caller logs each warning once at
/// startup (§5, C3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlatWarning {
    /// The stored biome is unknown; plains is used, as vanilla does (`Unknown biome,
    /// defaulting to plains`).
    UnknownBiome(String),
    /// The structures, features or lakes the settings enable could not be set up from the
    /// built-in data (never expected): only the layers and biome are generated.
    GenerationUnavailable(String),
}

impl fmt::Display for FlatWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownBiome(biome) => {
                write!(
                    f,
                    "Unknown biome '{biome}' in the stored flat settings, defaulting to plains"
                )
            }
            Self::GenerationUnavailable(cause) => write!(
                f,
                "The structures, features and lakes of the stored flat settings cannot be \
                 generated ({cause}); Plank generates layers and biome only"
            ),
        }
    }
}

/// Superflat terrain: horizontal layers from the bottom of the world, one biome everywhere,
/// and the structures, features and lakes the stored settings enable.
#[derive(Debug, Clone)]
pub struct FlatGenerator {
    layers: Vec<FlatLayer>,
    biome: u32,
    /// The world seed (the structure random of `/place` when there is no decoration).
    seed: i64,
    /// Fill simple light into generated chunks (see the crate documentation).
    simple_light: bool,
    /// The decoration, when the settings enable structures, features or lakes.
    world: Option<Arc<FlatWorld>>,
}

impl PartialEq for FlatGenerator {
    /// Generators are equal when they generate the same chunks: the same layers, biome, light
    /// choice and decoration options.
    fn eq(&self, other: &Self) -> bool {
        self.layers == other.layers
            && self.biome == other.biome
            && self.seed == other.seed
            && self.simple_light == other.simple_light
            && self.world.as_ref().map(|world| world.options())
                == other.world.as_ref().map(|world| world.options())
    }
}

impl Eq for FlatGenerator {}

impl FlatGenerator {
    /// Builds a generator from layers (bottom first) and a biome network id, without
    /// structures, features or lakes.
    pub fn new(layers: Vec<FlatLayer>, biome: u32) -> Self {
        Self {
            layers,
            biome,
            seed: 0,
            simple_light: true,
            world: None,
        }
    }

    /// The same generator returning unlit chunks, for a server that lights them itself.
    #[must_use]
    pub fn unlit(mut self) -> Self {
        self.simple_light = false;
        self
    }

    /// Builds the generator a world's stored flat settings describe, for `dimension` and the
    /// world `seed`.
    ///
    /// * Each layer uses its block's default state (`FlatLayerInfo#getBlockState`); a block
    ///   name without a namespace means `minecraft`. An unknown block is an error: vanilla
    ///   fails to load such a world, and Plank must not invent terrain for it.
    /// * Layers above the top of the dimension are clipped (`FlatLevelSource` builds only
    ///   `min(height, layers)` rows), so the stored total may exceed 384.
    /// * An unknown biome becomes plains with a warning, as in vanilla.
    /// * Features, lakes and structures (with `generate_structures`, from the structure
    ///   overrides or every structure set) are generated as vanilla does ([`flat`]).
    pub fn from_settings(
        settings: &FlatSettings,
        dimension: &'static DimensionType,
        seed: i64,
    ) -> Result<(Self, Vec<FlatWarning>), FlatSettingsError> {
        let mut remaining = u32::try_from(dimension.height).unwrap_or_default();
        let mut layers = Vec::with_capacity(settings.layers.len());
        let mut void = true;
        for spec in &settings.layers {
            // Resolve every block, clipped or not: vanilla's codec rejects an unknown block
            // anywhere in the list.
            let name = normalize_id(&spec.block);
            let state = blocks::default_state(&name)
                .ok_or_else(|| FlatSettingsError::UnknownBlock(spec.block.clone()))?;
            if spec.height > 0 && name != "minecraft:air" {
                void = false;
            }
            let height = spec.height.min(remaining);
            remaining -= height;
            if height > 0 {
                layers.push(FlatLayer { state, height });
            }
        }

        let mut warnings = Vec::new();
        let biome = biome_id(&settings.biome).unwrap_or_else(|| {
            warnings.push(FlatWarning::UnknownBiome(settings.biome.clone()));
            plains_biome_id()
        });
        let mut generator = Self::new(layers, biome);
        generator.seed = seed;
        match Self::decoration(settings, &generator, void, dimension, seed) {
            Ok(world) => generator.world = world.map(Arc::new),
            Err(cause) => warnings.push(FlatWarning::GenerationUnavailable(cause)),
        }
        Ok((generator, warnings))
    }

    /// The decoration of a flat level, when its settings enable any.
    fn decoration(
        settings: &FlatSettings,
        generator: &Self,
        void: bool,
        dimension: &'static DimensionType,
        seed: i64,
    ) -> Result<Option<FlatWorld>, String> {
        // An explicit empty override list means "no structure sets": nothing would generate.
        let any_sets = settings
            .structure_overrides
            .as_ref()
            .is_none_or(|sets| !sets.is_empty());
        let wants_structures = settings.generate_structures && any_sets;
        if !settings.features && !settings.lakes && !wants_structures {
            return Ok(None);
        }
        let registry =
            structure::StructureRegistry::builtin().map_err(|error| error.to_string())?;
        let options = FlatOptions {
            seed,
            features: settings.features,
            lakes: settings.lakes,
            structure_sets: FlatWorld::structure_sets(
                &registry,
                settings.structure_overrides.as_deref(),
                wants_structures,
                generator.biome,
            ),
        };
        if !options.decorates() {
            return Ok(None);
        }
        let rows: Vec<u16> = generator
            .layers
            .iter()
            .flat_map(|layer| {
                std::iter::repeat_n(layer.state, usize::try_from(layer.height).unwrap_or(0))
            })
            .collect();
        FlatWorld::new(options, &rows, void, generator.biome, dimension, registry).map(Some)
    }

    /// Vanilla's default superflat preset ("Classic Flat"): bedrock, 2 dirt, grass block,
    /// plains. Equal to [`FlatGenerator::from_settings`] on [`FlatSettings::classic`] for the
    /// overworld.
    pub fn classic() -> Self {
        let Some(overworld) = dimension_type("minecraft:overworld") else {
            panic!("generated data lacks the overworld dimension type");
        };
        match Self::from_settings(&FlatSettings::classic(), overworld, 0) {
            Ok((generator, _)) => generator,
            Err(e) => panic!("generated data cannot build the classic flat preset: {e}"),
        }
    }

    /// The layers (bottom first) after clipping to the dimension the generator was built for.
    pub fn layers(&self) -> &[FlatLayer] {
        &self.layers
    }

    /// The biome network id of every generated chunk.
    pub fn biome(&self) -> u32 {
        self.biome
    }

    /// The decorated level (structures, features, lakes), when the settings enable any.
    pub fn world(&self) -> Option<&FlatWorld> {
        self.world.as_deref()
    }

    /// Starts the ring positions of every concentric-ring set this generator may place
    /// on a background thread (see [`crate::pipeline::NoiseChunkGenerator`]'s method of
    /// the same name): the same computation, joined where a placement needs it. A flat
    /// world's fixed biome answers each search at once, so this only overlaps the
    /// trivial work with start-up; no decorated level, or a thread that cannot be
    /// started, leaves the usual first-use computation.
    pub fn start_rings_in_background(self: &std::sync::Arc<Self>) {
        if let Some(world) = &self.world {
            world.start_rings_in_background();
        }
    }

    fn total_height(&self) -> i32 {
        i32::try_from(self.layers.iter().map(|l| u64::from(l.height)).sum::<u64>())
            .unwrap_or(i32::MAX)
    }
}

impl FlatGenerator {
    /// A finished decorated chunk: decoration's entities and scheduled ticks kept.
    fn decorated(world: &FlatWorld, pos: ChunkPos, dimension: &'static DimensionType) -> Chunk {
        let proto = world.finished_chunk(pos, dimension);
        let mut chunk = proto.chunk;
        chunk.prime_heightmaps(&HeightmapKind::FINAL);
        chunk.set_generated_entities(proto.entities);
        let ticks = plank_world::ScheduledTicks {
            blocks: plank_world::TickList::from_saved(proto.block_ticks),
            fluids: plank_world::TickList::from_saved(proto.fluid_ticks),
        };
        chunk.with_scheduled_ticks(ticks)
    }

    /// Runs a `/place` action on a flat level without decoration: the built-in structure and
    /// feature registries, this world's biome and layers, and the flat heights (the same
    /// environment a decorated flat level has, built on demand).
    fn with_command_environment(
        &self,
        level: &mut dyn PlaceLevel,
        run: impl FnOnce(&StructureRegistry, StructureEnv<'_>, &mut dyn PlaceLevel) -> PlaceOutcome,
    ) -> PlaceOutcome {
        static FEATURES: std::sync::OnceLock<Option<FeatureSet>> = std::sync::OnceLock::new();
        static STRUCTURES: std::sync::OnceLock<Option<StructureRegistry>> =
            std::sync::OnceLock::new();
        let Some(features) = FEATURES
            .get_or_init(|| crate::feature::FeatureCompiler::builtin().ok())
            .as_ref()
        else {
            return PlaceOutcome::Failed;
        };
        let Some(registry) = STRUCTURES
            .get_or_init(|| StructureRegistry::builtin().ok())
            .as_ref()
        else {
            return PlaceOutcome::Failed;
        };
        let biomes = crate::biome::BiomeSource::Fixed(self.biome);
        let layers: Vec<u16> = self
            .layers
            .iter()
            .flat_map(|layer| {
                std::iter::repeat_n(layer.state, usize::try_from(layer.height).unwrap_or(0))
            })
            .collect();
        let rows: Vec<u16> = layers
            .iter()
            .map(|&state| {
                if HeightmapKind::MotionBlocking.matches(state) {
                    state
                } else {
                    0
                }
            })
            .collect();
        let heights = crate::feature::provider::HeightContext {
            min_y: 0,
            height: 384,
            sea_level: FLAT_SEA_LEVEL,
        };
        let env = StructureEnv {
            seed: self.seed,
            terrain: BaseTerrain::Flat {
                rows: &rows,
                layers: &layers,
            },
            biomes: &biomes,
            router: None,
            features,
            registry,
            heights,
            // The level the placement writes into: the dimension's bounds, like a
            // decorated flat level's environment (a piece below y=0 must still stand).
            level: crate::feature::provider::HeightContext {
                min_y: level.min_y(),
                height: level.height(),
                sea_level: FLAT_SEA_LEVEL,
            },
        };
        run(registry, env, level)
    }
}

impl ChunkGenerator for FlatGenerator {
    /// Decorated levels generate on a worker, like noise levels; plain layers stay on the
    /// tick thread.
    fn offload(&self) -> bool {
        self.world.is_some()
    }

    fn prepare(&self, pos: ChunkPos, _dimension: &'static DimensionType) {
        if let Some(world) = &self.world {
            world.prepare(pos);
        }
    }

    fn locate_biome(
        &self,
        biomes: &[Identifier],
        origin: BlockPos,
        _radius: i32,
        _horizontal: i32,
        _vertical: i32,
    ) -> Option<(BlockPos, Identifier)> {
        biomes
            .iter()
            .find(|id| crate::biome_id(id.as_str()) == Some(self.biome))
            .map(|id| (origin, id.clone()))
    }

    fn generate(&self, pos: ChunkPos, dimension: &'static DimensionType) -> Chunk {
        if let Some(world) = &self.world {
            let mut chunk = Self::decorated(world, pos, dimension);
            if self.simple_light {
                chunk.fill_simple_light(dimension.has_skylight);
            }
            expand_biomes_if_26_4(&mut chunk);
            return chunk;
        }
        let mut chunk = Chunk::empty(pos, dimension, self.biome);
        let top = dimension.min_y.saturating_add(dimension.height);
        let mut y = dimension.min_y;
        'layers: for layer in &self.layers {
            for _ in 0..layer.height {
                // Clip again here: the generator may serve a lower dimension than the one it
                // was built for.
                if y >= top {
                    break 'layers;
                }
                // Air layers are already air (vanilla places them too, via `FillLayerFeature`).
                if !blocks::is_air(layer.state) {
                    for z in 0..16 {
                        for x in 0..16 {
                            chunk.set_block(x, y, z, layer.state);
                        }
                    }
                }
                y += 1;
            }
        }
        // `set_block` already maintains the FINAL heightmaps; priming states the vanilla
        // values outright, as a generated chunk must carry them (R16, R26).
        chunk.prime_heightmaps(&HeightmapKind::FINAL);
        if self.simple_light {
            chunk.fill_simple_light(dimension.has_skylight);
        }
        expand_biomes_if_26_4(&mut chunk);
        chunk
    }

    fn is_flat(&self) -> bool {
        true
    }

    fn sea_level(&self) -> i32 {
        FLAT_SEA_LEVEL
    }

    fn spawn_height(&self, dimension: &'static DimensionType) -> i32 {
        // `FlatLevelSource#getSpawnHeight`: min_y + min(height, layer rows).
        dimension.min_y + self.total_height().min(dimension.height)
    }

    /// Flat terrain, with its structures, features and lakes, is reproducible from the stored
    /// settings, so its chunks may be saved.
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
            &|_, _, _| self.biome,
        ))
    }

    fn set_generation_facts(&self, facts: plank_ports::GenerationFacts) {
        if let Some(world) = &self.world {
            world.set_facts(facts);
        }
    }

    fn place_structure(
        &self,
        structure: &str,
        pos: BlockPos,
        level: &mut dyn PlaceLevel,
    ) -> PlaceOutcome {
        if let Some(world) = &self.world {
            return crate::pipeline::place_structure_in(
                world.structure_registry(),
                world.structure_env(),
                structure,
                pos,
                level,
            );
        }
        self.with_command_environment(level, |registry, env, level| {
            crate::pipeline::place_structure_in(registry, env, structure, pos, level)
        })
    }

    fn place_jigsaw(
        &self,
        pool: &str,
        target: &str,
        max_depth: i32,
        pos: BlockPos,
        level: &mut dyn PlaceLevel,
    ) -> PlaceOutcome {
        if let Some(world) = &self.world {
            return crate::structure::jigsaw::place_jigsaw(
                &world.structure_env(),
                level,
                pool,
                target,
                max_depth,
                pos,
            );
        }
        self.with_command_environment(level, |_, env, level| {
            crate::structure::jigsaw::place_jigsaw(&env, level, pool, target, max_depth, pos)
        })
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
        let mut live = crate::structure::jigsaw::level_random(random);
        let outcome = if let Some(world) = &self.world {
            crate::structure::jigsaw::generate_jigsaw(
                &world.structure_env(),
                level,
                pool,
                target,
                levels,
                pos,
                keep_jigsaws,
                &mut live,
            )
        } else {
            self.with_command_environment(level, |_, env, level| {
                crate::structure::jigsaw::generate_jigsaw(
                    &env,
                    level,
                    pool,
                    target,
                    levels,
                    pos,
                    keep_jigsaws,
                    &mut live,
                )
            })
        };
        crate::structure::jigsaw::store_level_random(live, random);
        outcome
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
        use crate::structure::types::{Mirror, Rotation};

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
        crate::pipeline::place_template_in(
            level, template, pos, rotation, mirror, integrity, seed, strict,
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
        place_jar_template_with_entities(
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
        place_structure_template(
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
        place_generated_template(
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
        jar_template_size(id)
    }
}

/// The size of the game's own template `id` (`StructureTemplate.getSize()`), or `None` when
/// the id names no template in the jar (a missing entry is the empty template, which the
/// template manager does not load).
pub fn jar_template_size(id: &str) -> Option<(i32, i32, i32)> {
    let template = crate::structure::template::template(id).ok()?;
    (template.palette_count() > 0).then(|| template.raw_size())
}

/// Places the game's own template `id` on a live level (`/place template`): `rotation` and
/// `mirror` are the codes of [`ChunkGenerator::place_template`].
#[allow(
    clippy::too_many_arguments,
    reason = "one call of vanilla's placeTemplate"
)]
pub fn place_jar_template(
    level: &mut dyn PlaceLevel,
    template: &str,
    pos: BlockPos,
    rotation: u8,
    mirror: u8,
    integrity: f32,
    seed: i64,
    strict: bool,
) -> PlaceOutcome {
    use crate::structure::types::{Mirror, Rotation};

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
    crate::pipeline::place_template_in(
        level, template, pos, rotation, mirror, integrity, seed, strict,
    )
}

/// A structure block's load of one of the game's own templates on a live level
/// (`placeStructure` with a jar template): the block's entity switch applies.
#[allow(
    clippy::too_many_arguments,
    reason = "one call of vanilla's placeStructure"
)]
pub fn place_jar_template_with_entities(
    level: &mut dyn PlaceLevel,
    template: &str,
    pos: BlockPos,
    rotation: u8,
    mirror: u8,
    ignore_entities: bool,
    integrity: f32,
    seed: i64,
    strict: bool,
) -> PlaceOutcome {
    use crate::structure::types::{Mirror, Rotation};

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
    crate::pipeline::place_jar_template_block_in(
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

/// A structure block's load from a template file's NBT on a live level (`placeStructure`):
/// `rotation` and `mirror` are the codes of [`ChunkGenerator::place_template`] (1 clockwise
/// 90 / left-right, 2 clockwise 180 / front-back, 3 counterclockwise 90).
#[allow(
    clippy::too_many_arguments,
    reason = "one call of vanilla's placeStructure"
)]
pub fn place_structure_template(
    level: &mut dyn PlaceLevel,
    template_nbt: &plank_nbt::Compound,
    pos: BlockPos,
    rotation: u8,
    mirror: u8,
    ignore_entities: bool,
    integrity: f32,
    seed: i64,
    strict: bool,
) -> PlaceOutcome {
    use crate::structure::types::{Mirror, Rotation};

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
    crate::pipeline::place_template_nbt_in(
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

/// `/place template` of a template resolved from the world's generated folder or the
/// manager's cache, on a live level: the command's loaded-chunk check applies and its
/// entities are placed.
#[allow(
    clippy::too_many_arguments,
    reason = "one call of vanilla's placeTemplate"
)]
pub fn place_generated_template(
    level: &mut dyn PlaceLevel,
    template_nbt: &plank_nbt::Compound,
    pos: BlockPos,
    rotation: u8,
    mirror: u8,
    integrity: f32,
    seed: i64,
    strict: bool,
) -> PlaceOutcome {
    use crate::structure::types::{Mirror, Rotation};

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
    crate::pipeline::place_generated_template_in(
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

/// A stand-in generator that produces air-only chunks that must never be saved.
///
/// Used when the world's stored generator cannot run in Plank (for example flat settings with
/// an unknown block). Chunks on disk are served normally; chunks missing from
/// disk are served empty and marked volatile by the application (R78).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmptyGenerator {
    is_flat: bool,
    sea_level: i32,
    biome: u32,
    /// Fill simple light into generated chunks (see the crate documentation).
    simple_light: bool,
}

impl EmptyGenerator {
    /// A generator reporting `is_flat` and `sea_level` to clients (so the sky renders as the
    /// stored generator would) and filling chunks with `biome` (a network id).
    pub fn new(is_flat: bool, sea_level: i32, biome: u32) -> Self {
        Self {
            is_flat,
            sea_level,
            biome,
            simple_light: true,
        }
    }

    /// The same generator returning unlit chunks, for a server that lights them itself.
    #[must_use]
    pub fn unlit(mut self) -> Self {
        self.simple_light = false;
        self
    }
}

impl ChunkGenerator for EmptyGenerator {
    fn generate(&self, pos: ChunkPos, dimension: &'static DimensionType) -> Chunk {
        let mut chunk = Chunk::empty(pos, dimension, self.biome);
        chunk.prime_heightmaps(&HeightmapKind::FINAL);
        if self.simple_light {
            chunk.fill_simple_light(dimension.has_skylight);
        }
        expand_biomes_if_26_4(&mut chunk);
        chunk
    }

    fn is_flat(&self) -> bool {
        self.is_flat
    }

    fn sea_level(&self) -> i32 {
        self.sea_level
    }

    /// There is no terrain: the spawn stands on the world floor, as vanilla's flat source
    /// computes for zero layers.
    fn spawn_height(&self, dimension: &'static DimensionType) -> i32 {
        dimension.min_y
    }

    /// Never: the content is not what the world's own generator would make (D10).
    fn persistent(&self) -> bool {
        false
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
            0,
            pos,
            sections,
            stored_noise,
            finished,
            &|_, _, _| self.biome,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plank_ports::FlatLayerSpec;
    use plank_world::{LightNibble, LightOrigin};

    fn overworld() -> &'static DimensionType {
        dimension_type("minecraft:overworld").unwrap()
    }

    fn name_at(chunk: &Chunk, y: i32) -> &'static str {
        blocks::block_of_state(chunk.block(0, y, 0)).unwrap().name
    }

    #[test]
    fn classic_flat_layers() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let overworld = overworld();
        let generator = FlatGenerator::classic();
        let chunk = generator.generate(ChunkPos::new(0, 0), overworld);
        assert_eq!(name_at(&chunk, -64), "minecraft:bedrock");
        assert_eq!(name_at(&chunk, -63), "minecraft:dirt");
        assert_eq!(name_at(&chunk, -62), "minecraft:dirt");
        assert_eq!(name_at(&chunk, -61), "minecraft:grass_block");
        assert_eq!(name_at(&chunk, -60), "minecraft:air");
        assert_eq!(chunk.sections()[0].non_air_count(), 4 * 256);
        assert_eq!(generator.spawn_height(overworld), -60);
        assert_eq!(generator.sea_level(), -63);
        assert!(generator.is_flat());
        assert!(generator.persistent());
    }

    #[test]
    fn from_classic_settings_equals_classic() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let (generator, warnings) =
            FlatGenerator::from_settings(&FlatSettings::classic(), overworld(), 0).unwrap();
        assert_eq!(generator, FlatGenerator::classic());
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(generator.biome(), plains_biome_id());
        assert_eq!(generator.layers().len(), 3);
    }

    #[test]
    fn unknown_block_is_an_error() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let mut settings = FlatSettings::classic();
        settings.layers.push(FlatLayerSpec::new("unknown:block", 2));
        assert_eq!(
            FlatGenerator::from_settings(&settings, overworld(), 0),
            Err(FlatSettingsError::UnknownBlock("unknown:block".to_owned()))
        );
    }

    #[test]
    fn unknown_block_above_the_top_is_still_an_error() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let settings = FlatSettings {
            layers: vec![
                FlatLayerSpec::new("minecraft:stone", 384),
                FlatLayerSpec::new("minecraft:no_such_block", 1),
            ],
            ..FlatSettings::classic()
        };
        assert!(matches!(
            FlatGenerator::from_settings(&settings, overworld(), 0),
            Err(FlatSettingsError::UnknownBlock(b)) if b == "minecraft:no_such_block"
        ));
    }

    #[test]
    fn names_without_namespace_mean_minecraft() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let settings = FlatSettings {
            layers: vec![
                FlatLayerSpec::new("stone", 2),
                FlatLayerSpec::new(":dirt", 1),
            ],
            biome: "desert".to_owned(),
            ..FlatSettings::classic()
        };
        let (generator, warnings) =
            FlatGenerator::from_settings(&settings, overworld(), 0).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(generator.biome(), biome_id("minecraft:desert").unwrap());
        let chunk = generator.generate(ChunkPos::new(0, 0), overworld());
        assert_eq!(name_at(&chunk, -64), "minecraft:stone");
        assert_eq!(name_at(&chunk, -62), "minecraft:dirt");
    }

    #[test]
    fn unknown_biome_becomes_plains_with_a_warning() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let settings = FlatSettings {
            biome: "minecraft:not_a_biome".to_owned(),
            ..FlatSettings::classic()
        };
        let (generator, warnings) =
            FlatGenerator::from_settings(&settings, overworld(), 0).unwrap();
        assert_eq!(generator.biome(), plains_biome_id());
        assert_eq!(
            warnings,
            [FlatWarning::UnknownBiome(
                "minecraft:not_a_biome".to_owned()
            )]
        );
        assert!(warnings[0].to_string().contains("defaulting to plains"));
    }

    #[test]
    fn layers_are_clipped_at_the_top_of_the_world() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let settings = FlatSettings {
            layers: vec![
                FlatLayerSpec::new("minecraft:bedrock", 1),
                FlatLayerSpec::new("minecraft:stone", 382),
                FlatLayerSpec::new("minecraft:dirt", 10),
                FlatLayerSpec::new("minecraft:glass", 5),
            ],
            ..FlatSettings::classic()
        };
        let overworld = overworld();
        let (generator, _) = FlatGenerator::from_settings(&settings, overworld, 0).unwrap();
        let heights: Vec<u32> = generator.layers().iter().map(|l| l.height).collect();
        assert_eq!(heights, [1, 382, 1], "dirt clipped to 1, glass dropped");
        assert_eq!(heights.iter().sum::<u32>(), 384);
        assert_eq!(generator.spawn_height(overworld), 320);

        let chunk = generator.generate(ChunkPos::new(3, -7), overworld);
        assert_eq!(name_at(&chunk, -64), "minecraft:bedrock");
        assert_eq!(name_at(&chunk, 318), "minecraft:stone");
        assert_eq!(name_at(&chunk, 319), "minecraft:dirt");
        assert!(chunk.sections().iter().all(|s| s.non_air_count() == 4096));
        for kind in HeightmapKind::FINAL {
            let map = chunk.heightmaps().get(kind).unwrap();
            assert!((0..256).all(|i| map.get(i) == 384), "{kind:?}");
        }
    }

    #[test]
    fn generate_clips_to_a_lower_dimension() {
        plank_mojang::testing::install_templates().expect("official server jar");
        // Built for the overworld (384 rows) but asked for a 256-row dimension.
        let nether = dimension_type("minecraft:the_nether").unwrap();
        let generator = FlatGenerator::new(
            vec![FlatLayer {
                state: blocks::default_state("minecraft:stone").unwrap(),
                height: 384,
            }],
            plains_biome_id(),
        );
        let chunk = generator.generate(ChunkPos::new(0, 0), nether);
        let top = nether.min_y + nether.height - 1;
        assert_eq!(name_at(&chunk, top), "minecraft:stone");
        assert_eq!(generator.spawn_height(nether), nether.min_y + nether.height);
    }

    #[test]
    fn enabled_generation_builds_a_decorated_level() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let settings = FlatSettings {
            features: true,
            lakes: true,
            generate_structures: true,
            ..FlatSettings::classic()
        };
        let (generator, warnings) =
            FlatGenerator::from_settings(&settings, overworld(), 7).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        let world = generator.world().unwrap();
        let options = world.options();
        assert_eq!(options.seed, 7);
        assert!(options.features && options.lakes);
        let ids: Vec<&str> = options
            .structure_sets
            .iter()
            .map(|&index| world.structure_registry().sets()[index].id.as_str())
            .collect();
        assert_eq!(ids, ["minecraft:strongholds", "minecraft:villages"]);
        assert!(generator.offload());
        assert_ne!(generator, FlatGenerator::classic());
    }

    #[test]
    fn structures_depend_on_the_flag_the_overrides_and_the_biome() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let sets = |generate_structures, structure_overrides: Option<Vec<&str>>, biome: &str| {
            let settings = FlatSettings {
                generate_structures,
                structure_overrides: structure_overrides
                    .map(|ids| ids.into_iter().map(str::to_owned).collect()),
                biome: biome.to_owned(),
                ..FlatSettings::classic()
            };
            let (generator, _) = FlatGenerator::from_settings(&settings, overworld(), 0).unwrap();
            generator.world().map_or_else(Vec::new, |world| {
                world
                    .options()
                    .structure_sets
                    .iter()
                    .map(|&index| world.structure_registry().sets()[index].id.clone())
                    .collect()
            })
        };
        let plains = "minecraft:plains";
        assert!(sets(false, None, plains).is_empty());
        assert!(sets(false, Some(vec!["minecraft:villages"]), plains).is_empty());
        assert!(
            sets(true, Some(Vec::new()), plains).is_empty(),
            "an explicit empty list generates nothing"
        );
        assert_eq!(
            sets(true, Some(vec!["minecraft:villages"]), plains),
            ["minecraft:villages"]
        );
        // Every set whose structures may start in the biome, in registry order.
        let all = sets(true, None, plains);
        assert!(all.contains(&"minecraft:villages".to_owned()), "{all:?}");
        assert!(!all.contains(&"minecraft:end_cities".to_owned()), "{all:?}");
        // An unknown id drops the whole override list (vanilla's lenient codec).
        assert_eq!(sets(true, Some(vec!["minecraft:nope"]), plains), all);
        // The end biome has no structure (end cities start in the highlands and midlands).
        assert!(sets(true, None, "minecraft:the_end").is_empty());
        let deltas = sets(true, None, "minecraft:basalt_deltas");
        assert_eq!(
            deltas,
            ["minecraft:nether_complexes", "minecraft:ruined_portals"]
        );
    }

    #[test]
    fn air_layers_leave_a_gap() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let settings = FlatSettings {
            layers: vec![
                FlatLayerSpec::new("minecraft:bedrock", 1),
                FlatLayerSpec::new("minecraft:air", 3),
                FlatLayerSpec::new("minecraft:stone", 1),
            ],
            ..FlatSettings::classic()
        };
        let (generator, _) = FlatGenerator::from_settings(&settings, overworld(), 0).unwrap();
        let chunk = generator.generate(ChunkPos::new(0, 0), overworld());
        assert_eq!(name_at(&chunk, -63), "minecraft:air");
        assert_eq!(name_at(&chunk, -60), "minecraft:stone");
        assert_eq!(generator.spawn_height(overworld()), -59);
    }

    #[test]
    fn empty_generator_serves_air_and_is_not_persistent() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let overworld = overworld();
        let generator = EmptyGenerator::new(true, -63, plains_biome_id());
        assert!(!generator.persistent());
        assert!(generator.is_flat());
        assert_eq!(generator.sea_level(), -63);
        assert_eq!(generator.spawn_height(overworld), -64);
        let noise = EmptyGenerator::new(false, 63, plains_biome_id());
        assert!(!noise.is_flat());
        assert_eq!(noise.sea_level(), 63);

        let chunk = generator.generate(ChunkPos::new(5, 9), overworld);
        assert_eq!(chunk.pos(), ChunkPos::new(5, 9));
        assert!(chunk.sections().iter().all(|s| s.non_air_count() == 0));
        assert!(!chunk.heightmaps_stale());
        for kind in HeightmapKind::FINAL {
            let map = chunk.heightmaps().get(kind).unwrap();
            assert!((0..256).all(|i| map.get(i) == 0), "{kind:?}");
        }
        assert_eq!(chunk.light().origin(), LightOrigin::Computed);
        // No terrain, no light sources: nothing carries a lit layer except the open sky.
        assert!(
            chunk
                .light()
                .block()
                .iter()
                .all(|n| matches!(n, LightNibble::Null | LightNibble::Uninit))
        );
    }

    #[test]
    fn sky_light_above_the_surface() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let chunk = FlatGenerator::classic().generate(ChunkPos::new(0, 0), overworld());
        // Light section 1 is the first world section (y -64..-49): surface at local y 4.
        let layer = chunk.light().sky()[1].layer().unwrap();
        assert_eq!(layer.get(0, 3, 0), 0);
        assert_eq!(layer.get(0, 4, 0), 15);
        assert_eq!(chunk.light().sky()[2].layer().unwrap().uniform(), Some(15));
        // Below the world: dark, sent as an "empty" section; block light is empty throughout.
        assert_eq!(chunk.light().sky()[0], LightNibble::Uninit);
        assert!(
            chunk.light().block()[..3]
                .iter()
                .all(|n| *n == LightNibble::Uninit)
        );
        assert_eq!(chunk.light().origin(), LightOrigin::Computed);
    }

    #[test]
    fn generated_chunks_carry_primed_final_heightmaps() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let chunk = FlatGenerator::classic().generate(ChunkPos::new(0, 0), overworld());
        assert!(!chunk.heightmaps_stale());
        let kinds: Vec<HeightmapKind> = chunk.heightmaps().iter().map(|(k, _)| k).collect();
        assert_eq!(kinds, HeightmapKind::FINAL);
        for kind in HeightmapKind::FINAL {
            let map = chunk.heightmaps().get(kind).unwrap();
            // First free block above the grass at y = -61, counted from y = -64.
            assert!((0..256).all(|i| map.get(i) == 4), "{kind:?}");
            assert_eq!(map, &chunk.primed_heightmap(kind));
        }
        assert!(chunk.is_unsaved(), "generated content is new");
    }

    /// The light engine over a map of generated chunks: a chunk is offered once lit, or while
    /// it is being lit.
    struct LitSource<'a> {
        chunks: &'a mut std::collections::HashMap<ChunkPos, Chunk>,
        lit: &'a std::collections::HashSet<ChunkPos>,
        current: ChunkPos,
    }

    impl plank_world::light::LightChunks for LitSource<'_> {
        fn take_chunk(&mut self, pos: ChunkPos) -> Option<plank_world::light::AreaChunk> {
            if pos != self.current && !self.lit.contains(&pos) {
                return None;
            }
            let chunk = self.chunks.get_mut(&pos)?;
            Some(plank_world::light::AreaChunk::new(
                chunk.sections().to_vec(),
                chunk.take_light(),
            ))
        }

        fn put_chunk(&mut self, pos: ChunkPos, chunk: plank_world::light::AreaChunk) {
            if let Some(stored) = self.chunks.get_mut(&pos) {
                stored.put_light(chunk.light);
            }
        }
    }

    #[test]
    fn unlit_generators_return_chunks_without_light() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let flat = FlatGenerator::classic().unlit();
        assert_ne!(flat, FlatGenerator::classic());
        let empty = EmptyGenerator::new(true, -63, plains_biome_id()).unlit();
        for chunk in [
            flat.generate(ChunkPos::new(2, 3), overworld()),
            empty.generate(ChunkPos::new(2, 3), overworld()),
        ] {
            assert!(chunk.light().sky().iter().all(|n| *n == LightNibble::Null));
            assert!(
                chunk
                    .light()
                    .block()
                    .iter()
                    .all(|n| *n == LightNibble::Null)
            );
            assert_eq!(chunk.light().len(), 26);
        }
        // The blocks and heightmaps do not depend on the light choice.
        let lit = FlatGenerator::classic().generate(ChunkPos::new(2, 3), overworld());
        let unlit = flat.generate(ChunkPos::new(2, 3), overworld());
        assert_eq!(lit.sections(), unlit.sections());
        assert_eq!(lit.heightmaps(), unlit.heightmaps());
    }

    /// M8: the engine lights unlit classic flat chunks exactly like the simple light the
    /// generator used to give (which equals Paper's), centre chunk with every neighbour lit.
    #[test]
    fn flat_world_light_unchanged() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let dimension = overworld();
        let generator = FlatGenerator::classic().unlit();
        let mut chunks = std::collections::HashMap::new();
        let mut order = Vec::new();
        for z in -2..=2 {
            for x in -2..=2 {
                let pos = ChunkPos::new(x, z);
                chunks.insert(pos, generator.generate(pos, dimension));
                order.push(pos);
            }
        }
        // Light from the centre outwards, like a player's load order.
        order.sort_by_key(|p| (p.x * p.x + p.z * p.z, p.x, p.z));
        let mut engine = plank_world::light::LightEngine::new();
        let mut lit = std::collections::HashSet::new();
        for pos in order {
            let mut source = LitSource {
                chunks: &mut chunks,
                lit: &lit,
                current: pos,
            };
            let mut area = plank_world::light::LightArea::gather(&mut source, pos, dimension);
            engine.light_chunk(&mut area, &plank_world::light::VanillaLightTable);
            area.scatter(&mut source);
            lit.insert(pos);
        }
        let simple = FlatGenerator::classic().generate(ChunkPos::new(0, 0), dimension);
        for pos in [ChunkPos::new(0, 0), ChunkPos::new(1, -1)] {
            let engine_light = chunks[&pos].light();
            // Equal states and levels, nibble for nibble.
            assert_eq!(engine_light.sky(), simple.light().sky(), "sky of {pos:?}");
            assert_eq!(
                engine_light.block(),
                simple.light().block(),
                "block of {pos:?}"
            );
        }
    }
}
