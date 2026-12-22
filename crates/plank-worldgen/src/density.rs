//! Compilation and sampling of the data-driven 26.3 density graph.
//!
//! This module decodes the committed data-pack trees, resolves registry references, and binds
//! named noise parameters to the world's positional random factory. The parsed graph is then
//! compiled into vanilla's sampler tree (`sampler`), which is evaluated per block or per
//! volume. Terrain is filled the way vanilla's noise chunk does it: the final density of the
//! whole chunk is sampled as one volume (each `interpolated` node fills its cells from the
//! cell corners), and a [`ChunkNoise`] carries the chunk's sampler caches and aquifer from the
//! fill through the surface and the carvers.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

use plank_data::blocks;
use plank_data::dimension::DimensionType;
use plank_data::worldgen;
use plank_ports::ChunkGenerator;
use plank_types::ChunkPos;
use plank_world::{BlockWriteBatch, Chunk, HeightmapKind};
use rustc_hash::FxHashMap;
use serde_json::{Map, Value};

use crate::climate::TargetPoint;
use crate::noise::{BlendedNoise, BlendedSampler, NoiseStack, NormalNoise};
use crate::plains_biome_id;
use crate::random::{PositionalRandomFactory, Random, RandomSource};
use crate::structure::beard::Beardifier;

mod sampler;

pub(crate) use sampler::SamplerRef;
pub use sampler::{DensityVolume, SamplerContext};
use sampler::{EndIslands, SamplerCompiler};

type Expr = Arc<Node>;

/// The per-chunk inputs of context-bound density functions (vanilla's sampler user fields):
/// the [`Beardifier`] of the chunk being filled. The empty context gives every such function
/// its default (`minecraft:beardifier` is zero).
#[derive(Debug, Clone, Copy, Default)]
pub struct DensityContext<'a> {
    beardifier: Option<&'a Beardifier>,
}

impl<'a> DensityContext<'a> {
    /// No per-chunk inputs.
    pub const EMPTY: Self = Self { beardifier: None };

    /// A context with the chunk's beardifier.
    pub const fn with_beardifier(beardifier: &'a Beardifier) -> Self {
        Self {
            beardifier: Some(beardifier),
        }
    }

    /// The beardifier, if any.
    pub const fn beardifier(self) -> Option<&'a Beardifier> {
        self.beardifier
    }
}

/// A block position at which a density function is sampled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DensityPos {
    /// Block X.
    pub x: i32,
    /// Block Y.
    pub y: i32,
    /// Block Z.
    pub z: i32,
}

impl DensityPos {
    /// Creates a density sample position.
    pub const fn new(x: i32, y: i32, z: i32) -> Self {
        Self { x, y, z }
    }
}

/// A data or compilation error in the worldgen graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DensityError(String);

impl DensityError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for DensityError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for DensityError {}

/// Compiles extracted density and noise settings for one world seed.
#[derive(Debug, Clone, Copy)]
pub struct DensityCompiler {
    seed: i64,
}

/// The sampler compiler of one noise setting, memoizing top-level functions by node. The
/// compiled roots are kept alive while it lives: memo keys are node addresses, which a dropped
/// node would free for reuse.
#[derive(Debug, Default)]
struct TopLevelCompiler {
    compiler: SamplerCompiler,
    compiled: HashMap<usize, SamplerRef>,
    roots: Vec<Expr>,
}

impl TopLevelCompiler {
    fn compile(&mut self, expr: &Expr) -> SamplerRef {
        let key = Arc::as_ptr(expr) as usize;
        if let Some(sampler) = self.compiled.get(&key) {
            return Arc::clone(sampler);
        }
        self.roots.push(Arc::clone(expr));
        let sampler = self.compiler.compile(expr);
        self.compiled.insert(key, Arc::clone(&sampler));
        sampler
    }
}

impl DensityCompiler {
    /// Creates a compiler for `seed`.
    pub const fn new(seed: i64) -> Self {
        Self { seed }
    }

    /// Number of extracted density-function definitions.
    pub fn density_function_count(&self) -> usize {
        worldgen::current_tables().density_functions.len()
    }

    /// Number of extracted noise parameter definitions.
    pub fn noise_count(&self) -> usize {
        worldgen::current_tables().noises.len()
    }

    /// Compiles one named normal-noise stack with the settings' random algorithm.
    pub(crate) fn compile_noise(
        self,
        id: &str,
        legacy_random_source: bool,
    ) -> Result<Arc<NoiseStack>, DensityError> {
        Ok(Builder::new(self.seed, legacy_random_source).noise(id)?.0)
    }

    /// Compiles one `minecraft:worldgen/noise_settings` entry.
    pub fn compile_settings(&self, id: &str) -> Result<CompiledNoiseSettings, DensityError> {
        let source = worldgen::noise_settings(id)
            .ok_or_else(|| DensityError::new(format!("unknown noise settings '{id}'")))?;
        let root: Value = serde_json::from_str(source)
            .map_err(|error| DensityError::new(format!("{id}: invalid JSON: {error}")))?;
        let object = root
            .as_object()
            .ok_or_else(|| DensityError::new(format!("{id}: settings must be an object")))?;
        let legacy_random_source = bool_field(object, "legacy_random_source")?;
        let mut builder = Builder::new(self.seed, legacy_random_source);

        // Compile every extracted definition once. Besides warming the memo, this makes unknown
        // node forms and broken references fail at startup rather than in a distant chunk.
        for (name, _) in worldgen::current_tables().density_functions {
            builder.named(name)?;
        }

        let noise = object_field(object, "noise")?;
        let min_y = i32_field(noise, "min_y")?;
        let height = i32_field(noise, "height")?;
        let router_json = object_field(object, "noise_router")?;
        let mut fields = HashMap::with_capacity(router_json.len());
        for (name, value) in router_json {
            fields.insert(name.clone(), builder.expr(value)?);
        }
        let final_density = fields
            .get("final_density")
            .cloned()
            .ok_or_else(|| DensityError::new(format!("{id}: router lacks final_density")))?;
        let chunk_surface_level = fields
            .get("chunk_surface_level")
            .cloned()
            .ok_or_else(|| DensityError::new(format!("{id}: router lacks chunk_surface_level")))?;
        let mut compiler = TopLevelCompiler::default();
        let aquifer = object
            .get("aquifers")
            .map(|value| {
                let config = value.as_object().ok_or_else(|| {
                    DensityError::new(format!("{id}: aquifers must be an object"))
                })?;
                let mut field = |name: &str| -> Result<SamplerRef, DensityError> {
                    Ok(compiler.compile(&builder.field_expr(config, name)?))
                };
                Ok(AquiferConfig {
                    barrier: field("barrier")?,
                    floodedness: field("fluid_level_floodedness")?,
                    spread: field("fluid_level_spread")?,
                    lava: field("lava")?,
                    exclusion: field("exclusion")?,
                    surface_level: field("surface_level")?,
                })
            })
            .transpose()?;
        let mut densities = HashMap::with_capacity(builder.named.len());
        for (name, expr) in &builder.named {
            densities.insert(name.clone(), compiler.compile(expr));
        }
        let fields = fields
            .iter()
            .map(|(name, expr)| (name.clone(), compiler.compile(expr)))
            .collect();
        let final_density = compiler.compile(&final_density);
        let chunk_surface_level = compiler.compile(&chunk_surface_level);

        Ok(CompiledNoiseSettings {
            min_y,
            height,
            sea_level: i32_field(object, "sea_level")?,
            // 26.4 no longer serializes `default_block`: its material rule ends in a block for
            // every dimension, so the fallback below is never the visible terrain (ADR 0030
            // amendment A1).
            default_block: object
                .get("default_block")
                .and_then(Value::as_str)
                .unwrap_or("minecraft:stone")
                .to_owned(),
            default_fluid: string_field(object, "default_fluid")?.to_owned(),
            legacy_random_source,
            seed: self.seed,
            aquifer,
            router: NoiseRouter {
                fields,
                densities,
                final_density,
                chunk_surface_level,
            },
        })
    }
}

/// Compiled settings and their bound noise router.
#[derive(Debug)]
pub struct CompiledNoiseSettings {
    min_y: i32,
    height: i32,
    sea_level: i32,
    default_block: String,
    default_fluid: String,
    legacy_random_source: bool,
    seed: i64,
    aquifer: Option<AquiferConfig>,
    router: NoiseRouter,
}

impl CompiledNoiseSettings {
    /// Bottom build height.
    pub const fn min_y(&self) -> i32 {
        self.min_y
    }

    /// Build height.
    pub const fn height(&self) -> i32 {
        self.height
    }

    /// Sea level used for the default fluid.
    pub const fn sea_level(&self) -> i32 {
        self.sea_level
    }

    /// Default solid block identifier.
    pub fn default_block(&self) -> &str {
        &self.default_block
    }

    /// Default fluid block identifier.
    pub fn default_fluid(&self) -> &str {
        &self.default_fluid
    }

    /// Whether these settings use the legacy worldgen random.
    pub const fn legacy_random_source(&self) -> bool {
        self.legacy_random_source
    }

    /// Bound density router.
    pub const fn router(&self) -> &NoiseRouter {
        &self.router
    }

    /// World seed bound into these settings.
    pub const fn seed(&self) -> i64 {
        self.seed
    }

    /// The noise volume of chunk `pos`: its 16×16 columns over the settings' heights clamped to
    /// the chunk's `min_y..min_y + height` (vanilla's chunk volume), or `None` when they do not
    /// overlap.
    pub fn chunk_volume(&self, pos: ChunkPos, min_y: i32, height: i32) -> Option<DensityVolume> {
        let top = (self.min_y + self.height).min(min_y + height);
        let min_y = self.min_y.max(min_y);
        (top > min_y)
            .then(|| DensityVolume::new([16, top - min_y, 16], [pos.x * 16, min_y, pos.z * 16]))
    }

    /// The global fluid picker without an aquifer: lava below -54 (or the sea level), the
    /// default fluid below the sea level, air above.
    const fn global_fluid(&self, y: i32) -> Fluid {
        if y < if self.sea_level < -54 {
            self.sea_level
        } else {
            -54
        } {
            Fluid::Lava
        } else if y < self.sea_level {
            Fluid::Default
        } else {
            Fluid::Air
        }
    }
}

#[derive(Debug)]
struct AquiferConfig {
    barrier: SamplerRef,
    floodedness: SamplerRef,
    spread: SamplerRef,
    lava: SamplerRef,
    exclusion: SamplerRef,
    surface_level: SamplerRef,
}

/// The sampling state of one chunk (or one column) of noise terrain, vanilla's `NoiseChunk`:
/// the volume, a sampler context with caches enabled and the chunk's beardifier, and the
/// aquifer. The terrain fill, the surface rules and the carvers of a chunk share one, in that
/// order, so cached values and aquifer state carry over as in vanilla. Not shared between
/// threads.
#[derive(Debug)]
pub struct ChunkNoise<'a> {
    settings: &'a CompiledNoiseSettings,
    context: SamplerContext<'a>,
    volume: DensityVolume,
    aquifer: RefCell<Option<NoiseAquifer<'a>>>,
}

impl<'a> ChunkNoise<'a> {
    /// The noise state of `volume` with the per-chunk density inputs `context`. Creating the
    /// aquifer already samples the preliminary surface around the volume, as vanilla does.
    pub fn new(
        settings: &'a CompiledNoiseSettings,
        volume: DensityVolume,
        context: DensityContext<'a>,
    ) -> Self {
        let cx = SamplerContext::cached(context);
        let aquifer = settings.aquifer.as_ref().map(|config| {
            NoiseAquifer::new(
                config,
                settings.seed,
                settings.legacy_random_source,
                settings.sea_level,
                &volume,
                &cx,
            )
        });
        Self {
            settings,
            context: cx,
            volume,
            aquifer: RefCell::new(aquifer),
        }
    }

    /// The volume this state was created for.
    pub const fn volume(&self) -> &DensityVolume {
        &self.volume
    }

    /// The compiled settings.
    pub const fn settings(&self) -> &'a CompiledNoiseSettings {
        self.settings
    }

    /// The sampler context (caches and beardifier).
    pub const fn context(&self) -> &SamplerContext<'a> {
        &self.context
    }

    /// Samples `sampler` over `volume` in this context.
    pub(crate) fn sample_volume(&self, sampler: &SamplerRef, volume: &DensityVolume) -> Vec<f32> {
        let mut buffer = vec![0.0; volume.size()];
        sampler.volume(&self.context, &mut buffer, volume);
        buffer
    }

    /// Samples `sampler` at one block in this context.
    pub(crate) fn sample_value(&self, sampler: &SamplerRef, pos: DensityPos) -> f32 {
        sampler.value(&self.context, pos.x, pos.y, pos.z)
    }

    /// The aquifer's substance at `pos` for `density` (`computeSubstance`): `None` for the
    /// default block, else the fluid (or air); the flag says whether the fluid is marked for
    /// post-processing (`shouldScheduleFluidUpdate`).
    pub(crate) fn compute_substance(&self, pos: DensityPos, density: f32) -> (Option<Fluid>, bool) {
        // Vanilla decides the solid block before the aquifer is touched at all; most blocks
        // of a chunk are solid, so this keeps them off the aquifer borrow and its grid.
        if density > 0.0 {
            return (None, false);
        }
        let mut aquifer = self.aquifer.borrow_mut();
        if let Some(aquifer) = aquifer.as_mut() {
            aquifer.substance(&self.context, pos, density)
        } else {
            (Some(self.settings.global_fluid(pos.y)), false)
        }
    }
}

/// A chunk-local view of the compiled density graph.
#[derive(Debug)]
pub struct NoiseChunk<'a> {
    router: &'a NoiseRouter,
    context: DensityContext<'a>,
    origin_x: i32,
    origin_z: i32,
    min_y: i32,
    height: i32,
}

impl<'a> NoiseChunk<'a> {
    /// Creates a chunk-local view and validates its cell dimensions.
    pub fn new(
        router: &'a NoiseRouter,
        pos: ChunkPos,
        min_y: i32,
        height: i32,
        cell_width: i32,
        cell_height: i32,
    ) -> Self {
        assert!(cell_width > 0 && 16 % cell_width == 0);
        assert!(cell_height > 0 && height % cell_height == 0);
        let origin_x = pos.x * 16;
        let origin_z = pos.z * 16;
        Self {
            router,
            context: DensityContext::EMPTY,
            origin_x,
            origin_z,
            min_y,
            height,
        }
    }

    /// Samples with `context` (the chunk's beardifier) instead of the empty context.
    #[must_use]
    pub const fn with_context(mut self, context: DensityContext<'a>) -> Self {
        self.context = context;
        self
    }

    /// Final density at chunk-local `x`/`z` and world `y`, sampled on its own (vanilla's
    /// `sampleValue`; the terrain fill samples the whole chunk as a volume instead).
    pub fn final_density(&self, x: i32, y: i32, z: i32) -> f32 {
        assert!((0..=16).contains(&x));
        assert!((0..=16).contains(&z));
        assert!((self.min_y..=self.min_y + self.height).contains(&y));
        self.scalar_final_density(x, y, z)
    }

    /// Exact scalar router sample, useful for parity diagnostics.
    pub fn scalar_final_density(&self, x: i32, y: i32, z: i32) -> f32 {
        self.router.final_density_in(
            DensityPos::new(self.origin_x + x, y, self.origin_z + z),
            self.context,
        )
    }
}

/// Base stone/fluid/air terrain generated from one compiled noise setting.
#[derive(Debug)]
pub struct NoiseGenerator {
    settings: CompiledNoiseSettings,
    default_block: u16,
    default_fluid: u16,
    lava: u16,
    simple_light: bool,
}

impl NoiseGenerator {
    /// Compiles `settings_id` for `seed`.
    pub fn new(seed: i64, settings_id: &str) -> Result<Self, DensityError> {
        let settings = DensityCompiler::new(seed).compile_settings(settings_id)?;
        let default_block = blocks::default_state(settings.default_block()).ok_or_else(|| {
            DensityError::new(format!(
                "unknown default block '{}'",
                settings.default_block()
            ))
        })?;
        let default_fluid = blocks::default_state(settings.default_fluid()).ok_or_else(|| {
            DensityError::new(format!(
                "unknown default fluid '{}'",
                settings.default_fluid()
            ))
        })?;
        let lava = blocks::default_state("minecraft:lava")
            .ok_or_else(|| DensityError::new("missing minecraft:lava default state"))?;
        Ok(Self {
            settings,
            default_block,
            default_fluid,
            lava,
            simple_light: true,
        })
    }

    /// Returns chunks without generator-provided light for the server light engine.
    #[must_use]
    pub fn unlit(mut self) -> Self {
        self.simple_light = false;
        self
    }

    /// Compiled settings.
    pub const fn settings(&self) -> &CompiledNoiseSettings {
        &self.settings
    }

    /// Walks the base noise column at block `(x, z)` from the top down
    /// (`NoiseBasedChunkGenerator.iterateNoiseColumn`): the state the noise and the aquifer of
    /// this single column give each Y (stone, the default fluid, lava or air), before surfaces,
    /// carvers and structures, and without the beardifier. The heights are the settings'
    /// clamped to `min_y..min_y + height`. `visit` gets each Y, state and entry kind and stops
    /// the walk by returning `true`; returns the Y it stopped at.
    pub fn walk_base_column(
        &self,
        x: i32,
        z: i32,
        min_y: i32,
        height: i32,
        mut visit: impl FnMut(i32, u16, BaseColumnKind) -> bool,
    ) -> Option<i32> {
        let settings = &self.settings;
        let bottom = settings.min_y.max(min_y);
        let top = (settings.min_y + settings.height).min(min_y + height);
        if top <= bottom {
            return None;
        }
        let volume = DensityVolume::new([1, top - bottom, 1], [x, bottom, z]);
        let noise = ChunkNoise::new(settings, volume, DensityContext::EMPTY);
        let densities = noise.sample_volume(&settings.router.final_density, &volume);
        let air = 0;
        for index in (0..volume.size_y()).rev() {
            let y = volume.block_y(index);
            let pos = DensityPos::new(x, y, z);
            let density = densities[volume.index(0, index, 0)];
            let (substance, _) = noise.compute_substance(pos, density);
            let (state, kind) = match substance {
                None => (self.default_block, BaseColumnKind::Solid),
                Some(Fluid::Default) => (self.default_fluid, BaseColumnKind::Fluid),
                Some(Fluid::Lava) => (self.lava, BaseColumnKind::Fluid),
                Some(Fluid::Air) => (air, BaseColumnKind::Air),
            };
            if visit(y, state, kind) {
                return Some(y);
            }
        }
        None
    }
}

impl NoiseGenerator {
    /// The base terrain of chunk `pos` with the chunk's per-chunk density inputs (its
    /// beardifier). With [`DensityContext::EMPTY`] this is [`ChunkGenerator::generate`].
    pub fn generate_in(
        &self,
        pos: ChunkPos,
        dimension: &'static DimensionType,
        context: DensityContext<'_>,
    ) -> Chunk {
        match self
            .settings
            .chunk_volume(pos, dimension.min_y, dimension.height)
        {
            Some(volume) => self.fill(
                &ChunkNoise::new(&self.settings, volume, context),
                pos,
                dimension,
            ),
            None => self.fill_empty(pos, dimension),
        }
    }

    /// The base terrain of chunk `pos` filled from `noise` (vanilla's `doFill`): the final
    /// density of the whole volume sampled at once, then each column from the top down through
    /// the aquifer. `noise` must have been created for the chunk's
    /// [`CompiledNoiseSettings::chunk_volume`]; it keeps its caches and aquifer state for the
    /// surface and carver steps.
    pub fn fill(
        &self,
        noise: &ChunkNoise<'_>,
        pos: ChunkPos,
        dimension: &'static DimensionType,
    ) -> Chunk {
        let volume = *noise.volume();
        let densities = noise.sample_volume(&self.settings.router.final_density, &volume);
        self.fill_with(noise, pos, dimension, |x, index, z| {
            densities[volume.index(x, index, z)]
        })
    }

    /// [`NoiseGenerator::fill`] with the final density sampled block by block through the
    /// noise state (`sampleValue`) instead of as one volume. Vanilla never fills chunks this
    /// way, but the base-terrain parity oracles do; the two differ in rounding, which rarely
    /// changes a block.
    pub fn fill_per_block(
        &self,
        noise: &ChunkNoise<'_>,
        pos: ChunkPos,
        dimension: &'static DimensionType,
    ) -> Chunk {
        let volume = *noise.volume();
        let sampler = &self.settings.router.final_density;
        self.fill_with(noise, pos, dimension, |x, index, z| {
            noise.sample_value(
                sampler,
                DensityPos::new(volume.block_x(x), volume.block_y(index), volume.block_z(z)),
            )
        })
    }

    fn fill_with(
        &self,
        noise: &ChunkNoise<'_>,
        pos: ChunkPos,
        dimension: &'static DimensionType,
        density_at: impl Fn(i32, i32, i32) -> f32,
    ) -> Chunk {
        let mut chunk = Chunk::empty(pos, dimension, plains_biome_id());
        // Writes are recorded and applied per section at the end: same order, same result,
        // one palette and bit-storage pass per section instead of one per block.
        let mut batch = BlockWriteBatch::new(&chunk);
        let volume = *noise.volume();
        // The volume starts at or above the chunk's bottom: the block offset of its first row.
        let base = usize::try_from(volume.min_y() - chunk.min_y()).unwrap_or(0);
        for z in 0..volume.size_z() {
            for x in 0..volume.size_x() {
                for index in (0..volume.size_y()).rev() {
                    let y = volume.block_y(index);
                    let density = density_at(x, index, z);
                    let world = DensityPos::new(volume.block_x(x), y, volume.block_z(z));
                    let (substance, schedule) = noise.compute_substance(world, density);
                    let state = match substance {
                        None => self.default_block,
                        Some(Fluid::Default) => self.default_fluid,
                        Some(Fluid::Lava) => self.lava,
                        Some(Fluid::Air) => continue,
                    };
                    #[allow(clippy::cast_sign_loss, reason = "local columns are 0..16")]
                    let (local_x, local_z) = (x as usize, z as usize);
                    let offset = base + usize::try_from(index).unwrap_or(0);
                    batch.record_at(local_x, offset, local_z, state);
                    if schedule && blocks::has_fluid(state) {
                        chunk.mark_post_processing(local_x, y, local_z);
                    }
                }
            }
        }
        batch.apply(&mut chunk);
        // `finish` primes the heightmaps once the whole volume is written.
        self.finish(chunk, dimension)
    }

    fn fill_empty(&self, pos: ChunkPos, dimension: &'static DimensionType) -> Chunk {
        self.finish(Chunk::empty(pos, dimension, plains_biome_id()), dimension)
    }

    fn finish(&self, mut chunk: Chunk, dimension: &'static DimensionType) -> Chunk {
        chunk.prime_heightmaps(&HeightmapKind::FINAL);
        if self.simple_light {
            chunk.fill_simple_light(dimension.has_skylight);
        }
        chunk
    }
}

impl ChunkGenerator for NoiseGenerator {
    fn generate(&self, pos: ChunkPos, dimension: &'static DimensionType) -> Chunk {
        self.generate_in(pos, dimension, DensityContext::EMPTY)
    }

    fn sea_level(&self) -> i32 {
        self.settings.sea_level
    }

    fn spawn_height(&self, _dimension: &'static DimensionType) -> i32 {
        self.settings.sea_level + 1
    }

    fn persistent(&self) -> bool {
        true
    }
}

/// Named outputs of a compiled noise router. Its sampling methods sample one block without
/// caches (vanilla's `RandomState.sampleValue`).
#[derive(Debug)]
pub struct NoiseRouter {
    fields: HashMap<String, SamplerRef>,
    densities: HashMap<String, SamplerRef>,
    final_density: SamplerRef,
    chunk_surface_level: SamplerRef,
}

/// Samples `sampler` at `pos` without caches.
fn sample_uncached(sampler: &SamplerRef, pos: DensityPos, context: DensityContext<'_>) -> f32 {
    sampler.value(&SamplerContext::uncached(context), pos.x, pos.y, pos.z)
}

impl NoiseRouter {
    /// Samples the final terrain density.
    pub fn final_density(&self, pos: DensityPos) -> f32 {
        sample_uncached(&self.final_density, pos, DensityContext::EMPTY)
    }

    /// Samples the final terrain density with per-chunk inputs (the chunk's beardifier).
    pub fn final_density_in(&self, pos: DensityPos, context: DensityContext<'_>) -> f32 {
        sample_uncached(&self.final_density, pos, context)
    }

    /// Samples the preliminary chunk surface level.
    pub fn chunk_surface_level(&self, pos: DensityPos) -> f32 {
        sample_uncached(&self.chunk_surface_level, pos, DensityContext::EMPTY)
    }

    /// The compiled preliminary chunk surface level (the surface rules' preliminary surface).
    pub(crate) const fn chunk_surface_sampler(&self) -> &SamplerRef {
        &self.chunk_surface_level
    }

    /// The compiled named density-function definition `name`.
    pub(crate) fn density_sampler(&self, name: &str) -> Option<&SamplerRef> {
        self.densities.get(name)
    }

    /// Samples another named router output.
    pub fn sample(&self, name: &str, pos: DensityPos) -> Option<f32> {
        self.fields
            .get(name)
            .map(|sampler| sample_uncached(sampler, pos, DensityContext::EMPTY))
    }

    /// Whether the router's `erosion` output is the Y-independent end islands function:
    /// sampling it once at a chunk-derived column gives the value at every Y of that
    /// column. Any other router (another dimension's erosion, a missing output) keeps
    /// the per-cell sampling.
    pub(crate) fn erosion_is_end_islands(&self) -> bool {
        self.fields
            .get("erosion")
            .is_some_and(|sampler| sampler.is_end_islands_erosion())
    }

    /// Samples one named density-function definition.
    pub fn sample_density(&self, name: &str, pos: DensityPos) -> Option<f32> {
        self.densities
            .get(name)
            .map(|sampler| sample_uncached(sampler, pos, DensityContext::EMPTY))
    }

    /// A sampler of the six biome-climate outputs for many quart cells of a few columns (a
    /// chunk's biome fill): the same values as [`NoiseRouter::climate_target`], with the parts of
    /// each output that do not depend on Y sampled once per column
    /// ([`SamplerContext::by_column`]).
    pub fn climate_sampler(&self) -> ClimateSampler<'_> {
        const NAMES: [&str; 6] = [
            "temperature",
            "vegetation",
            "continents",
            "erosion",
            "depth",
            "ridges",
        ];
        let fields = match NAMES.map(|name| self.fields.get(name)) {
            [
                Some(temperature),
                Some(vegetation),
                Some(continents),
                Some(erosion),
                Some(depth),
                Some(ridges),
            ] => Some([temperature, vegetation, continents, erosion, depth, ridges]),
            _ => None,
        };
        let independent = fields.map(|fields| fields.map(|field| field.independent_of_y()));
        ClimateSampler {
            fields,
            independent: independent.unwrap_or([false; 6]),
            context: SamplerContext::by_column(DensityContext::EMPTY),
        }
    }

    /// Samples the six biome-climate outputs at quart coordinates.
    pub fn climate_target(&self, quart_x: i32, quart_y: i32, quart_z: i32) -> Option<TargetPoint> {
        let pos = DensityPos::new(quart_x * 4, quart_y * 4, quart_z * 4);
        Some(TargetPoint::from_floats(
            self.sample("temperature", pos)?,
            self.sample("vegetation", pos)?,
            self.sample("continents", pos)?,
            self.sample("erosion", pos)?,
            self.sample("depth", pos)?,
            self.sample("ridges", pos)?,
        ))
    }
}

/// Samples the six biome-climate outputs of a [`NoiseRouter`] at many quart cells
/// ([`NoiseRouter::climate_sampler`]). Not shared between threads; make one per chunk.
#[derive(Debug)]
pub struct ClimateSampler<'r> {
    /// Temperature, vegetation, continents, erosion, depth and ridges; `None` when the router
    /// lacks one of them.
    fields: Option<[&'r SamplerRef; 6]>,
    /// For each output, whether it ignores Y (see the sampler's `independent_of_y`).
    independent: [bool; 6],
    context: SamplerContext<'static>,
}

/// The Y-independent part of one quart column's climate: every output that ignores Y, sampled
/// once ([`ClimateSampler::column`]).
#[derive(Debug, Clone, Copy)]
pub struct ClimateColumn {
    /// One slot per climate output; `Some` when the output ignores Y.
    values: [Option<f32>; 6],
    /// The column's block x.
    x: i32,
    /// The column's block z.
    z: i32,
}

impl ClimateSampler<'_> {
    /// The six outputs at quart coordinates, exactly as [`NoiseRouter::climate_target`] gives
    /// them.
    pub fn target(&self, quart_x: i32, quart_y: i32, quart_z: i32) -> Option<TargetPoint> {
        let [temperature, vegetation, continents, erosion, depth, ridges] = self.fields?;
        let (x, y, z) = (quart_x * 4, quart_y * 4, quart_z * 4);
        let cx = &self.context;
        Some(TargetPoint::from_floats(
            temperature.value(cx, x, y, z),
            vegetation.value(cx, x, y, z),
            continents.value(cx, x, y, z),
            erosion.value(cx, x, y, z),
            depth.value(cx, x, y, z),
            ridges.value(cx, x, y, z),
        ))
    }

    /// Samples the outputs that ignore Y once for one quart column, so that
    /// [`Self::target_in_column`] does not sample them again at any quart Y of the column.
    pub fn column(&self, quart_x: i32, quart_z: i32) -> Option<ClimateColumn> {
        let fields = self.fields?;
        let (x, z) = (quart_x * 4, quart_z * 4);
        let mut values = [None; 6];
        for ((slot, field), independent) in values.iter_mut().zip(fields).zip(self.independent) {
            if independent {
                *slot = Some(field.value(&self.context, x, 0, z));
            }
        }
        Some(ClimateColumn { values, x, z })
    }

    /// The six outputs at one quart Y of a column from [`Self::column`]: bit for bit the same
    /// as [`Self::target`] at the same quart coordinates.
    pub fn target_in_column(&self, column: &ClimateColumn, quart_y: i32) -> Option<TargetPoint> {
        let fields = self.fields?;
        let y = quart_y * 4;
        let at = |index: usize| {
            column.values[index]
                .unwrap_or_else(|| fields[index].value(&self.context, column.x, y, column.z))
        };
        Some(TargetPoint::from_floats(
            at(0),
            at(1),
            at(2),
            at(3),
            at(4),
            at(5),
        ))
    }
}

/// What one entry of a base noise column is, before surfaces and carvers: the three kinds the
/// 26.4 `NoiseColumn` distinguishes (a solid density entry with no state yet, an air entry, and
/// a fluid entry with its state). 26.3 fills the column with concrete states only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BaseColumnKind {
    /// A solid density entry (`SOLID`): the material rule decides the block later.
    Solid,
    /// An air entry.
    Air,
    /// A fluid entry (the default fluid or lava), with its state in the column.
    Fluid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fluid {
    Air,
    Default,
    Lava,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FluidStatus {
    level: i32,
    fluid: Fluid,
}

impl FluidStatus {
    fn at(self, y: i32) -> Fluid {
        if y < self.level {
            self.fluid
        } else {
            Fluid::Air
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct AquiferCell {
    location: DensityPos,
    status: Option<FluidStatus>,
}

/// The aquifer cells a volume can reach, on the bounded 16×12×16 cell grid, as one flat array
/// (`vanilla`'s cache arrays, indexed by the cell coordinate). Every location is drawn once at
/// construction from the positional factory, so a lookup is an index, not a hash.
#[derive(Debug)]
struct AquiferGrid {
    min: (i32, i32, i32),
    size_x: i32,
    size_z: i32,
    stride_x: i32,
    stride_y: i32,
    cells: Vec<AquiferCell>,
    /// The flat indices of the 2×3×2 cells around an anchor, relative to the index of
    /// `(anchor.x, anchor.y - 1, anchor.z)`, in the search order (`x` outer, `y`, `z`).
    candidates: [usize; 12],
}

/// One of the twelve cells around an anchor, with the parts of its squared distance to the
/// current block that do not depend on Y.
#[derive(Debug, Clone, Copy)]
struct AnchorCell {
    cell: usize,
    location_y: i32,
    distance_xz: i32,
}

/// The 2×3×2 cells around one anchor for one block column. The anchor only changes every 12
/// blocks in Y (and 16 in X/Z), and the fill walks a column top-down, so a block usually
/// reuses its predecessor's descriptors: the search then evaluates one Y term per cell
/// instead of reloading locations and rebuilding the X/Z terms.
#[derive(Debug)]
struct AnchorCandidates {
    anchor: (i32, i32, i32),
    x: i32,
    z: i32,
    cells: [AnchorCell; 12],
}

impl AnchorCandidates {
    const NONE: Self = Self {
        anchor: (i32::MIN, i32::MIN, i32::MIN),
        x: i32::MIN,
        z: i32::MIN,
        cells: [AnchorCell {
            cell: 0,
            location_y: 0,
            distance_xz: 0,
        }; 12],
    };

    /// Rebuilds the descriptors when `anchor` or the block column changed.
    fn update(&mut self, grid: &AquiferGrid, anchor: (i32, i32, i32), x: i32, z: i32) {
        if self.anchor == anchor && self.x == x && self.z == z {
            return;
        }
        self.anchor = anchor;
        self.x = x;
        self.z = z;
        let base = grid.index((anchor.0, anchor.1 - 1, anchor.2));
        for (slot, &offset) in self.cells.iter_mut().zip(&grid.candidates) {
            let cell = base + offset;
            let location = grid.cells[cell].location;
            let dx = location.x - x;
            let dz = location.z - z;
            *slot = AnchorCell {
                cell,
                location_y: location.y,
                distance_xz: dx * dx + dz * dz,
            };
        }
    }

    /// The two nearest cells of block Y `y`, as `(distance², cell)`. Ties keep the later
    /// candidate first, like the four-slot walk they replace.
    fn nearest_two(&self, y: i32) -> ((i32, usize), (i32, usize)) {
        let mut first = (i32::MAX, 0);
        let mut second = (i32::MAX, 0);
        for candidate in &self.cells {
            let dy = candidate.location_y - y;
            let distance = candidate.distance_xz + dy * dy;
            if distance <= first.0 {
                second = first;
                first = (distance, candidate.cell);
            } else if distance <= second.0 {
                second = (distance, candidate.cell);
            }
        }
        (first, second)
    }

    /// The third and fourth nearest cells of block Y `y`, given the two nearest.
    fn next_two(&self, y: i32, first: usize, second: usize) -> ((i32, usize), (i32, usize)) {
        let mut third = (i32::MAX, 0);
        let mut fourth = (i32::MAX, 0);
        for candidate in &self.cells {
            if candidate.cell == first || candidate.cell == second {
                continue;
            }
            let dy = candidate.location_y - y;
            let distance = candidate.distance_xz + dy * dy;
            if distance <= third.0 {
                fourth = third;
                third = (distance, candidate.cell);
            } else if distance <= fourth.0 {
                fourth = (distance, candidate.cell);
            }
        }
        (third, fourth)
    }
}

impl AquiferGrid {
    #[allow(
        clippy::cast_sign_loss,
        reason = "grid sizes and cell offsets are positive"
    )]
    fn new(factory: &PositionalRandomFactory, volume: &DensityVolume) -> Self {
        // The cell coordinates `substance` can ask for: the anchor of every sample in the
        // volume, plus the 2×3×2 search around it.
        let min = (
            (volume.min_x() - 5).div_euclid(16),
            (volume.min_y() + 1).div_euclid(12) - 1,
            (volume.min_z() - 5).div_euclid(16),
        );
        let max = (
            (volume.max_x() - 5).div_euclid(16) + 1,
            (volume.max_y() + 1).div_euclid(12) + 1,
            (volume.max_z() - 5).div_euclid(16) + 1,
        );
        let size_x = max.0 - min.0 + 1;
        let size_y = max.1 - min.1 + 1;
        let size_z = max.2 - min.2 + 1;
        let stride_x = size_z;
        let stride_y = size_x * size_z;
        let mut candidates = [0; 12];
        let mut next = 0;
        for x_offset in 0..2 {
            for y_offset in 0..3 {
                for z_offset in 0..2 {
                    candidates[next] =
                        (y_offset * stride_y + x_offset * stride_x + z_offset) as usize;
                    next += 1;
                }
            }
        }
        let mut cells = Vec::with_capacity((size_x * size_y * size_z) as usize);
        for y in min.1..=max.1 {
            for x in min.0..=max.0 {
                for z in min.2..=max.2 {
                    // `location(anchor)`: a positional draw per cell, independent of order.
                    let mut random = factory.at(x, y, z);
                    cells.push(AquiferCell {
                        location: DensityPos::new(
                            x * 16 + random.next_int_bounded(10),
                            y * 12 + random.next_int_bounded(9),
                            z * 16 + random.next_int_bounded(10),
                        ),
                        status: None,
                    });
                }
            }
        }
        Self {
            min,
            size_x,
            size_z,
            stride_x,
            stride_y,
            cells,
            candidates,
        }
    }

    #[allow(
        clippy::cast_sign_loss,
        reason = "callers pass cell coordinates inside the bounded grid"
    )]
    fn index(&self, grid: (i32, i32, i32)) -> usize {
        let x = grid.0 - self.min.0;
        let y = grid.1 - self.min.1;
        let z = grid.2 - self.min.2;
        debug_assert!(x >= 0 && x < self.size_x && z >= 0 && z < self.size_z && y >= 0);
        (y * self.stride_y + x * self.stride_x + z) as usize
    }
}

/// Chunk-local 26.3 noise aquifer. A flat array over the chunk's bounded cell grid replaces
/// vanilla's caches without changing the keyed values or their deterministic sampling order. Its
/// density samples go through the noise chunk's sampler context, passed to each call.
#[derive(Debug)]
pub(crate) struct NoiseAquifer<'a> {
    config: &'a AquiferConfig,
    sea_level: i32,
    skip_sampling_above_y: i32,
    grid: AquiferGrid,
    /// The candidate descriptors of the last searched anchor and column.
    search: AnchorCandidates,
    surfaces: FxHashMap<(i32, i32), i32>,
}

/// The aquifer's positional random factory, forked from the world seed like vanilla.
fn aquifer_factory(seed: i64, legacy: bool) -> PositionalRandomFactory {
    let mut root = if legacy {
        Random::legacy(seed)
    } else {
        Random::xoroshiro(seed)
    };
    let root_factory = root.fork_positional();
    let mut aquifer_random = root_factory.from_hash_of("minecraft:aquifer");
    aquifer_random.fork_positional()
}

impl<'a> NoiseAquifer<'a> {
    const SURFACE_OFFSETS: [(i32, i32); 13] = [
        (0, 0),
        (-2, -1),
        (-1, -1),
        (0, -1),
        (1, -1),
        (-3, 0),
        (-2, 0),
        (-1, 0),
        (1, 0),
        (-2, 1),
        (-1, 1),
        (0, 1),
        (1, 1),
    ];

    /// The aquifer of `volume`: the columns it covers decide above which Y the aquifer stops
    /// sampling. The preliminary surface over the surrounding aquifer cells is sampled as one
    /// volume (and those levels cached), like vanilla's constructor.
    fn new(
        config: &'a AquiferConfig,
        seed: i64,
        legacy: bool,
        sea_level: i32,
        volume: &DensityVolume,
        cx: &SamplerContext<'_>,
    ) -> Self {
        let factory = aquifer_factory(seed, legacy);
        let min_grid_x = (volume.min_x() - 5).div_euclid(16);
        let max_grid_x = (volume.max_x() - 5).div_euclid(16) + 1;
        let min_grid_z = (volume.min_z() - 5).div_euclid(16);
        let max_grid_z = (volume.max_z() - 5).div_euclid(16) + 1;
        let mut aquifer = Self {
            config,
            sea_level,
            skip_sampling_above_y: volume.max_y(),
            grid: AquiferGrid::new(&factory, volume),
            search: AnchorCandidates::NONE,
            surfaces: FxHashMap::default(),
        };
        let surface_max = aquifer.max_surface_level(
            cx,
            min_grid_x * 16,
            min_grid_z * 16,
            max_grid_x * 16 + 9,
            max_grid_z * 16 + 9,
        );
        let skip_grid_y = (surface_max + 8 + 12).div_euclid(12) + 1;
        aquifer.skip_sampling_above_y = skip_grid_y * 12 + 10;
        aquifer
    }

    fn global_fluid(&self, y: i32) -> FluidStatus {
        if y < (-54).min(self.sea_level) {
            FluidStatus {
                level: -54,
                fluid: Fluid::Lava,
            }
        } else {
            FluidStatus {
                level: self.sea_level,
                fluid: Fluid::Default,
            }
        }
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "vanilla floors the finite float density sample to a Java int"
    )]
    fn surface_level(&mut self, cx: &SamplerContext<'_>, x: i32, z: i32) -> i32 {
        let quantized_x = x.div_euclid(4) * 4;
        let quantized_z = z.div_euclid(4) * 4;
        *self
            .surfaces
            .entry((quantized_x, quantized_z))
            .or_insert_with(|| {
                self.config
                    .surface_level
                    .value(cx, quantized_x, 0, quantized_z)
                    .floor() as i32
            })
    }

    /// The highest preliminary surface over the quart columns of the area, sampled as one
    /// volume; every level sampled is cached for [`Self::surface_level`].
    #[allow(
        clippy::cast_possible_truncation,
        reason = "vanilla floors the finite float density sample to a Java int"
    )]
    fn max_surface_level(
        &mut self,
        cx: &SamplerContext<'_>,
        min_x: i32,
        min_z: i32,
        max_x: i32,
        max_z: i32,
    ) -> i32 {
        let (min_quart_x, max_quart_x) = (min_x.div_euclid(4), max_x.div_euclid(4));
        let (min_quart_z, max_quart_z) = (min_z.div_euclid(4), max_z.div_euclid(4));
        let volume = DensityVolume::with_steps(
            [
                max_quart_x - min_quart_x + 1,
                1,
                max_quart_z - min_quart_z + 1,
            ],
            [min_quart_x * 4, 0, min_quart_z * 4],
            [4, 1, 4],
        );
        let mut buffer = vec![0.0; volume.size()];
        self.config.surface_level.volume(cx, &mut buffer, &volume);
        let mut result = i32::MIN;
        for z in 0..volume.size_z() {
            for x in 0..volume.size_x() {
                let level = buffer[volume.index(x, 0, z)].floor() as i32;
                self.surfaces
                    .insert((volume.block_x(x), volume.block_z(z)), level);
                result = result.max(level);
            }
        }
        result
    }

    fn status(&mut self, cx: &SamplerContext<'_>, index: usize) -> FluidStatus {
        if let Some(status) = self.grid.cells[index].status {
            return status;
        }
        let location = self.grid.cells[index].location;
        let status = self.compute_fluid(cx, location);
        self.grid.cells[index].status = Some(status);
        status
    }

    /// `computeSubstance`: the substance at `pos` for `density` (`None` for the default block)
    /// and whether a fluid there sits at a boundary between aquifer cells, which generation
    /// marks for post-processing so the fluid updates once the chunk is complete
    /// (`shouldScheduleFluidUpdate`).
    pub(crate) fn substance(
        &mut self,
        cx: &SamplerContext<'_>,
        pos: DensityPos,
        density: f32,
    ) -> (Option<Fluid>, bool) {
        if density > 0.0 {
            return (None, false);
        }
        let global = self.global_fluid(pos.y);
        if pos.y > self.skip_sampling_above_y {
            return (Some(global.at(pos.y)), false);
        }
        if global.at(pos.y) == Fluid::Lava {
            return (Some(Fluid::Lava), false);
        }

        let anchor = (
            (pos.x - 5).div_euclid(16),
            (pos.y + 1).div_euclid(12),
            (pos.z - 5).div_euclid(16),
        );
        // The 2×3×2 cells around an anchor are fixed; only the distance to `pos` changes per
        // block, and the Y part of it is all that is left once the anchor is known.
        self.search.update(&self.grid, anchor, pos.x, pos.z);
        // The two nearest usually decide the block: unless they are within 25 squared blocks
        // the similarity is non-positive and no pressure test runs, so ranking two slots is
        // enough. The third and fourth are ranked in a second pass only when they can matter.
        let (first, second) = self.search.nearest_two(pos.y);

        let flowing = FLOWING_UPDATE_SIMILARITY;
        let first_status = self.status(cx, first.1);
        let fluid = first_status.at(pos.y);
        // `similarity(a, b) <= 0` is exactly `b - a >= 25`, and `>= flowing` exactly
        // `b - a <= 44`: at both bounds the f64 value is exactly what the comparison needs
        // (0 at 25, the same expression as flowing at 44) and every other integer gap is at
        // least 0.04 away, far beyond rounding. The common path stays in integers.
        let gap_12 = second.0 - first.0;
        if gap_12 >= 25 {
            let schedule = gap_12 <= 44 && first_status != self.status(cx, second.1);
            return (Some(fluid), schedule);
        }
        if fluid == Fluid::Default && self.global_fluid(pos.y - 1).at(pos.y - 1) == Fluid::Lava {
            return (Some(fluid), true);
        }

        let similarity_12 = similarity(first.0, second.0);
        let (third, fourth) = self.search.next_two(pos.y, first.1, second.1);

        let second_status = self.status(cx, second.1);
        let mut barrier_noise = None;
        let pressure_12 = self.pressure(cx, pos, first_status, second_status, &mut barrier_noise);
        if f64::from(density) + similarity_12 * pressure_12 > 0.0 {
            return (None, false);
        }

        let third_status = self.status(cx, third.1);
        let similarity_13 = similarity(first.0, third.0);
        if similarity_13 > 0.0 {
            let pressure_13 =
                self.pressure(cx, pos, first_status, third_status, &mut barrier_noise);
            if f64::from(density) + similarity_12 * similarity_13 * pressure_13 > 0.0 {
                return (None, false);
            }
        }
        let similarity_23 = similarity(second.0, third.0);
        if similarity_23 > 0.0 {
            let pressure_23 =
                self.pressure(cx, pos, second_status, third_status, &mut barrier_noise);
            if f64::from(density) + similarity_12 * similarity_23 * pressure_23 > 0.0 {
                return (None, false);
            }
        }
        let may_flow_12 = first_status != second_status;
        let may_flow_23 = similarity_23 >= flowing && second_status != third_status;
        let may_flow_13 = similarity_13 >= flowing && first_status != third_status;
        let schedule = if may_flow_12 || may_flow_23 || may_flow_13 {
            true
        } else {
            similarity_13 >= flowing
                && similarity(first.0, fourth.0) >= flowing
                && first_status != self.status(cx, fourth.1)
        };
        (Some(fluid), schedule)
    }

    fn pressure(
        &self,
        cx: &SamplerContext<'_>,
        pos: DensityPos,
        first: FluidStatus,
        second: FluidStatus,
        barrier_noise: &mut Option<f64>,
    ) -> f64 {
        let first_type = first.at(pos.y);
        let second_type = second.at(pos.y);
        if matches!(
            (first_type, second_type),
            (Fluid::Lava, Fluid::Default) | (Fluid::Default, Fluid::Lava)
        ) {
            return 2.0;
        }
        let level_difference = (first.level - second.level).abs();
        if level_difference == 0 {
            return 0.0;
        }
        let average_level = 0.5 * f64::from(first.level + second.level);
        let height_from_average = f64::from(pos.y) + 0.5 - average_level;
        let distance_from_edge = f64::from(level_difference) / 2.0 - height_from_average.abs();
        let gradient = if height_from_average > 0.0 {
            if distance_from_edge > 0.0 {
                distance_from_edge / 1.5
            } else {
                distance_from_edge / 2.5
            }
        } else {
            let centered = 3.0 + distance_from_edge;
            if centered > 0.0 {
                centered / 3.0
            } else {
                centered / 10.0
            }
        };
        let noise = if (-2.0..=2.0).contains(&gradient) {
            *barrier_noise.get_or_insert_with(|| {
                f64::from(self.config.barrier.value(cx, pos.x, pos.y, pos.z))
            })
        } else {
            0.0
        };
        2.0 * (noise + gradient)
    }

    fn compute_fluid(&mut self, cx: &SamplerContext<'_>, pos: DensityPos) -> FluidStatus {
        let global = self.global_fluid(pos.y);
        let mut lowest_surface = i32::MAX;
        let top = pos.y + 12;
        let bottom = pos.y - 12;
        let mut center_under_global_fluid = false;
        for (offset_x, offset_z) in Self::SURFACE_OFFSETS {
            let sample_x = pos.x + offset_x * 16;
            let sample_z = pos.z + offset_z * 16;
            let surface = self.surface_level(cx, sample_x, sample_z);
            let adjusted = surface + 8;
            let center = offset_x == 0 && offset_z == 0;
            if center && bottom > adjusted {
                return global;
            }
            let top_above_surface = top > adjusted;
            if top_above_surface || center {
                let global_at_surface = self.global_fluid(adjusted);
                if global_at_surface.at(adjusted) != Fluid::Air {
                    if center {
                        center_under_global_fluid = true;
                    }
                    if top_above_surface {
                        return global_at_surface;
                    }
                }
            }
            lowest_surface = lowest_surface.min(surface);
        }
        let level =
            self.compute_surface_level(cx, pos, global, lowest_surface, center_under_global_fluid);
        FluidStatus {
            level,
            fluid: self.compute_fluid_type(cx, pos, global, level),
        }
    }

    fn compute_surface_level(
        &self,
        cx: &SamplerContext<'_>,
        pos: DensityPos,
        global: FluidStatus,
        lowest_surface: i32,
        center_under_global_fluid: bool,
    ) -> i32 {
        let (partial, full) = if self.config.exclusion.value(cx, pos.x, pos.y, pos.z) > 0.0 {
            (-1.0, -1.0)
        } else {
            let distance_below = lowest_surface + 8 - pos.y;
            let flood_factor = if center_under_global_fluid {
                (1.0 - f64::from(distance_below).clamp(0.0, 64.0) / 64.0).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let floodedness =
                f64::from(self.config.floodedness.value(cx, pos.x, pos.y, pos.z)).clamp(-1.0, 1.0);
            let full_threshold = -0.3 + (1.0 - flood_factor) * 1.1;
            let partial_threshold = -0.8 + (1.0 - flood_factor) * 1.2;
            (
                floodedness - partial_threshold,
                floodedness - full_threshold,
            )
        };
        if full > 0.0 {
            global.level
        } else if partial > 0.0 {
            self.randomized_surface_level(cx, pos, lowest_surface)
        } else {
            -32_512
        }
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "vanilla quantizes the bounded spread noise by flooring to a Java int"
    )]
    fn randomized_surface_level(
        &self,
        cx: &SamplerContext<'_>,
        pos: DensityPos,
        lowest_surface: i32,
    ) -> i32 {
        let cell_x = pos.x.div_euclid(16);
        let cell_y = pos.y.div_euclid(40);
        let cell_z = pos.z.div_euclid(16);
        let middle_y = cell_y * 40 + 20;
        let spread = self.config.spread.value(cx, cell_x, cell_y, cell_z) * 10.0;
        let quantized = (f64::from(spread) / 3.0).floor() as i32 * 3;
        lowest_surface.min(middle_y + quantized)
    }

    fn compute_fluid_type(
        &self,
        cx: &SamplerContext<'_>,
        pos: DensityPos,
        global: FluidStatus,
        surface_level: i32,
    ) -> Fluid {
        if surface_level <= -10 && surface_level != -32_512 && global.fluid != Fluid::Lava {
            let value = self.config.lava.value(
                cx,
                pos.x.div_euclid(64),
                pos.y.div_euclid(40),
                pos.z.div_euclid(64),
            );
            if value.abs() > 0.3 {
                return Fluid::Lava;
            }
        }
        global.fluid
    }
}

/// The similarity of two cells 10 and 12 blocks away: closer pairs may let fluid flow.
const FLOWING_UPDATE_SIMILARITY: f64 = 1.0 - (12 * 12 - 10 * 10) as f64 / 25.0;

fn similarity(first_distance: i32, second_distance: i32) -> f64 {
    1.0 - f64::from(second_distance - first_distance) / 25.0
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum Axis {
    X,
    Y,
    Z,
}

#[derive(Debug, Clone, Copy)]
enum Unary {
    Abs,
    Cube,
    HalfNegative,
    Negate,
    QuarterNegative,
    Square,
    Squeeze,
}

#[derive(Debug, Clone, Copy)]
enum Binary {
    Add,
    Div,
    Max,
    Min,
    Mul,
    Sub,
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum DistanceMetric {
    Euclidean,
    Manhattan,
    Chebyshev,
}

#[derive(Debug)]
struct SplinePoint {
    location: f32,
    derivative: f32,
    value: Expr,
}

#[derive(Debug)]
enum Node {
    Constant(f32),
    Unary(Unary, Expr),
    Binary(Binary, Expr, Expr),
    Clamp {
        input: Expr,
        min: f32,
        max: f32,
    },
    Gradient {
        axis: Axis,
        from_coordinate: i32,
        to_coordinate: i32,
        from_value: f32,
        to_value: f32,
    },
    Noise {
        sampler: Arc<NoiseStack>,
        xz_scale: f64,
        y_scale: f64,
        shift_x: Expr,
        shift_z: Expr,
        // The bound of the noise's symmetric range (`NormalNoise.range()`).
        range: f32,
    },
    Shift {
        sampler: Arc<NoiseStack>,
        kind: ShiftKind,
        range: f32,
    },
    Blended(Arc<BlendedSampler>),
    RangeChoice {
        input: Expr,
        min: f32,
        max: f32,
        inside: Expr,
        outside: Expr,
    },
    Lerp {
        alpha: Expr,
        first: Expr,
        second: Expr,
    },
    Interpolated {
        input: Expr,
        cell_size_xz: i32,
        cell_size_y: i32,
    },
    Spline {
        coordinate: Expr,
        // The coordinate's JSON: equal coordinates of one spline share a sampler.
        coordinate_key: String,
        points: Vec<SplinePoint>,
    },
    Slice {
        axis: Axis,
        coordinate: i32,
        input: Expr,
    },
    Distance {
        metric: DistanceMetric,
        point: DensityPos,
    },
    IntervalSelect {
        input: Expr,
        thresholds: Vec<f32>,
        functions: Vec<Expr>,
    },
    FindTopSurface {
        density: Expr,
        lower: Expr,
        upper: Expr,
        cell_height: i32,
    },
    // `minecraft:beardifier`: the structure contribution of the chunk being filled
    // ([`DensityContext`]), zero without one.
    Beardifier,
    // Fresh terrain has no old-chunk blend contribution.
    FreshBlendAlpha,
    FreshZero,
    // `minecraft:end_outer_islands` (`EndIslandFunction`): the end's outer islands, seeded from
    // the world seed alone.
    EndOuterIslands(Arc<EndIslands>),
    // `minecraft:cache`: one cache id per distinct input JSON (`key`).
    Cache {
        input: Expr,
        key: String,
    },
}

#[derive(Debug, Clone, Copy)]
enum ShiftKind {
    A,
    B,
}

struct Builder {
    seed: i64,
    legacy: bool,
    named: HashMap<String, Expr>,
    compiling: HashSet<String>,
    noises: HashMap<String, (Arc<NoiseStack>, f32)>,
    end_islands: Option<Arc<EndIslands>>,
}

impl Builder {
    fn new(seed: i64, legacy: bool) -> Self {
        Self {
            seed,
            legacy,
            named: HashMap::new(),
            compiling: HashSet::new(),
            noises: HashMap::new(),
            end_islands: None,
        }
    }

    /// The end islands noise of this seed, built on first use. Every `end_outer_islands` node
    /// would build the same noise (it depends on the seed only, whatever the settings'
    /// random source), so they share one.
    fn end_islands(&mut self) -> Arc<EndIslands> {
        let seed = self.seed;
        Arc::clone(
            self.end_islands
                .get_or_insert_with(|| Arc::new(EndIslands::new(seed))),
        )
    }

    fn named(&mut self, id: &str) -> Result<Expr, DensityError> {
        if let Some(node) = self.named.get(id) {
            return Ok(Arc::clone(node));
        }
        if !self.compiling.insert(id.to_owned()) {
            return Err(DensityError::new(format!(
                "cyclic density reference '{id}'"
            )));
        }
        let json = worldgen::density_function(id)
            .ok_or_else(|| DensityError::new(format!("unknown density function '{id}'")))?;
        let value: Value = serde_json::from_str(json)
            .map_err(|error| DensityError::new(format!("{id}: invalid JSON: {error}")))?;
        let node = self.expr(&value)?;
        self.compiling.remove(id);
        self.named.insert(id.to_owned(), Arc::clone(&node));
        Ok(node)
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::too_many_lines,
        reason = "one exhaustive decoder keeps every 26.3 tagged density form visibly covered"
    )]
    fn expr(&mut self, value: &Value) -> Result<Expr, DensityError> {
        if let Some(number) = value.as_f64() {
            return Ok(Arc::new(Node::Constant(number as f32)));
        }
        if let Some(id) = value.as_str() {
            return self.named(id);
        }
        let object = value.as_object().ok_or_else(|| {
            DensityError::new("density expression must be a number, id, or object")
        })?;
        // Recursive spline values use the spline payload codec directly: nested values have
        // `coordinate` and `points`, without repeating the outer density-function `type`.
        if !object.contains_key("type")
            && object.contains_key("coordinate")
            && object.contains_key("points")
        {
            return self.spline(object).map(Arc::new);
        }
        let key = |name: &str| object.get(name).map_or_else(String::new, Value::to_string);
        let kind = string_field(object, "type")?;
        let node = match kind {
            "minecraft:abs" => Node::Unary(Unary::Abs, self.input(object)?),
            "minecraft:cube" => Node::Unary(Unary::Cube, self.input(object)?),
            "minecraft:half_negative" => Node::Unary(Unary::HalfNegative, self.input(object)?),
            "minecraft:negate" => Node::Unary(Unary::Negate, self.input(object)?),
            "minecraft:quarter_negative" => {
                Node::Unary(Unary::QuarterNegative, self.input(object)?)
            }
            "minecraft:square" => Node::Unary(Unary::Square, self.input(object)?),
            "minecraft:squeeze" => Node::Unary(Unary::Squeeze, self.input(object)?),
            "minecraft:add" => self.binary(Binary::Add, object)?,
            "minecraft:div" => self.binary(Binary::Div, object)?,
            "minecraft:max" => self.binary(Binary::Max, object)?,
            "minecraft:min" => self.binary(Binary::Min, object)?,
            "minecraft:mul" => self.binary(Binary::Mul, object)?,
            "minecraft:sub" => self.binary(Binary::Sub, object)?,
            "minecraft:cache" => Node::Cache {
                input: self.input(object)?,
                key: key("input"),
            },
            // Fresh terrain has no blender: the blended density is its input.
            "minecraft:blend_density" => {
                return self.input(object);
            }
            // 26.4 renamed `interpolated` to `upscale` and moved the cell sizes into per-axis
            // objects with an interpolation mode (ADR 0030 amendment A1).
            "minecraft:interpolated" => Node::Interpolated {
                input: self.input(object)?,
                cell_size_xz: i32_field(object, "cell_size_xz")?,
                cell_size_y: i32_field(object, "cell_size_y")?,
            },
            "minecraft:upscale" => {
                let axis = |name: &str| -> Result<(i32, &str), DensityError> {
                    let value = object_field(object, name)?;
                    Ok((i32_field(value, "cell_size")?, string_field(value, "mode")?))
                };
                let (cell_size_x, mode_x) = axis("x")?;
                let (cell_size_y, mode_y) = axis("y")?;
                let (cell_size_z, mode_z) = axis("z")?;
                if cell_size_x != cell_size_z || mode_x != mode_z {
                    return Err(DensityError::new(
                        "upscale x and z must share a cell size and mode",
                    ));
                }
                if mode_x != "interpolate_linear" || mode_y != "interpolate_linear" {
                    return Err(DensityError::new(
                        "unsupported upscale mode (only interpolate_linear)",
                    ));
                }
                Node::Interpolated {
                    input: self.input(object)?,
                    cell_size_xz: cell_size_x,
                    cell_size_y,
                }
            }
            "minecraft:clamp" => Node::Clamp {
                input: self.input(object)?,
                min: f32_field(object, "min")?,
                max: f32_field(object, "max")?,
            },
            "minecraft:gradient" => Node::Gradient {
                axis: axis_field(object, "axis")?,
                from_coordinate: i32_field(object, "from_coordinate")?,
                to_coordinate: i32_field(object, "to_coordinate")?,
                from_value: f32_field(object, "from_value")?,
                to_value: f32_field(object, "to_value")?,
            },
            "minecraft:noise" => {
                let (sampler, range) = self.density_noise(string_field(object, "noise")?)?;
                Node::Noise {
                    sampler,
                    xz_scale: f64_field(object, "xz_scale")?,
                    y_scale: f64_field(object, "y_scale")?,
                    shift_x: self.optional_expr(object, "shift_x")?,
                    shift_z: self.optional_expr(object, "shift_z")?,
                    range,
                }
            }
            "minecraft:shift_a" | "minecraft:shift_b" => {
                let (sampler, range) = self.density_noise(string_field(object, "noise")?)?;
                Node::Shift {
                    sampler,
                    kind: if kind.ends_with("_a") {
                        ShiftKind::A
                    } else {
                        ShiftKind::B
                    },
                    range,
                }
            }
            "minecraft:old_blended_noise" => {
                let blended = BlendedNoise::new(
                    f64_field(object, "xz_scale")?,
                    f64_field(object, "y_scale")?,
                    f64_field(object, "xz_factor")?,
                    f64_field(object, "y_factor")?,
                    f64_field(object, "smear_scale_multiplier")?,
                );
                let mut random = if self.legacy {
                    Random::legacy(self.seed)
                } else {
                    let mut root = Random::xoroshiro(self.seed);
                    root.fork_positional().from_hash_of("minecraft:terrain")
                };
                Node::Blended(Arc::new(blended.compile(&mut random)))
            }
            "minecraft:range_choice" => Node::RangeChoice {
                input: self.field_expr(object, "input")?,
                min: f32_field(object, "min_inclusive")?,
                max: f32_field(object, "max_exclusive")?,
                inside: self.field_expr(object, "when_in_range")?,
                outside: self.field_expr(object, "when_out_of_range")?,
            },
            "minecraft:lerp" => Node::Lerp {
                alpha: self.field_expr(object, "alpha")?,
                first: self.field_expr(object, "first")?,
                second: self.field_expr(object, "second")?,
            },
            "minecraft:spline" => self.spline(object_field(object, "spline")?)?,
            "minecraft:slice" => Node::Slice {
                axis: axis_field(object, "axis")?,
                coordinate: i32_field(object, "coordinate")?,
                input: self.input(object)?,
            },
            "minecraft:distance_to_point" => {
                let point = array_field(object, "point")?;
                if point.len() != 3 {
                    return Err(DensityError::new(
                        "distance point must contain three coordinates",
                    ));
                }
                Node::Distance {
                    metric: match string_field(object, "metric")? {
                        "euclidean" => DistanceMetric::Euclidean,
                        "manhattan" => DistanceMetric::Manhattan,
                        "chebyshev" => DistanceMetric::Chebyshev,
                        metric => {
                            return Err(DensityError::new(format!(
                                "unknown distance metric '{metric}'"
                            )));
                        }
                    },
                    point: DensityPos::new(
                        value_i32(&point[0])?,
                        value_i32(&point[1])?,
                        value_i32(&point[2])?,
                    ),
                }
            }
            "minecraft:interval_select" => Node::IntervalSelect {
                input: self.field_expr(object, "input")?,
                thresholds: array_field(object, "thresholds")?
                    .iter()
                    .map(value_f32)
                    .collect::<Result<_, _>>()?,
                functions: array_field(object, "functions")?
                    .iter()
                    .map(|value| self.expr(value))
                    .collect::<Result<_, _>>()?,
            },
            "minecraft:find_top_surface" => Node::FindTopSurface {
                density: self.field_expr(object, "density")?,
                lower: self.field_expr(object, "lower_bound")?,
                upper: self.field_expr(object, "upper_bound")?,
                cell_height: i32_field(object, "cell_height")?,
            },
            "minecraft:blend_alpha" => Node::FreshBlendAlpha,
            "minecraft:blend_offset" => Node::FreshZero,
            "minecraft:beardifier" => Node::Beardifier,
            "minecraft:end_outer_islands" => Node::EndOuterIslands(self.end_islands()),
            unknown => {
                return Err(DensityError::new(format!(
                    "unsupported density type '{unknown}'"
                )));
            }
        };
        Ok(Arc::new(node))
    }

    fn input(&mut self, object: &Map<String, Value>) -> Result<Expr, DensityError> {
        self.field_expr(object, "input")
    }

    fn binary(
        &mut self,
        operation: Binary,
        object: &Map<String, Value>,
    ) -> Result<Node, DensityError> {
        Ok(Node::Binary(
            operation,
            self.field_expr(object, "left")?,
            self.field_expr(object, "right")?,
        ))
    }

    fn field_expr(
        &mut self,
        object: &Map<String, Value>,
        name: &str,
    ) -> Result<Expr, DensityError> {
        let value = object
            .get(name)
            .ok_or_else(|| DensityError::new(format!("missing density field '{name}'")))?;
        self.expr(value)
    }

    fn optional_expr(
        &mut self,
        object: &Map<String, Value>,
        name: &str,
    ) -> Result<Expr, DensityError> {
        match object.get(name) {
            Some(value) => self.expr(value),
            None => Ok(Arc::new(Node::Constant(0.0))),
        }
    }

    fn spline(&mut self, object: &Map<String, Value>) -> Result<Node, DensityError> {
        let coordinate = self.field_expr(object, "coordinate")?;
        let coordinate_key = object
            .get("coordinate")
            .map_or_else(String::new, Value::to_string);
        let mut points = Vec::new();
        for point in array_field(object, "points")? {
            let point = point
                .as_object()
                .ok_or_else(|| DensityError::new("spline point must be an object"))?;
            points.push(SplinePoint {
                location: f32_field(point, "location")?,
                derivative: f32_field(point, "derivative")?,
                value: self.field_expr(point, "value")?,
            });
        }
        if points.is_empty() {
            return Err(DensityError::new("spline must contain at least one point"));
        }
        Ok(Node::Spline {
            coordinate,
            coordinate_key,
            points,
        })
    }

    /// The noise a density function samples (`createNoiseSampler`): the nether's temperature
    /// and vegetation noises always take the legacy nether biome layout on a legacy random
    /// seeded with the world seed plus 0 and plus 1; every other noise is the shared instance.
    fn density_noise(&mut self, id: &str) -> Result<(Arc<NoiseStack>, f32), DensityError> {
        let offset = match id {
            "minecraft:nether/temperature" => 0,
            "minecraft:nether/vegetation" => 1,
            _ => return self.noise(id),
        };
        let key = format!("legacy_nether_biome:{id}");
        if let Some((noise, range)) = self.noises.get(&key) {
            return Ok((Arc::clone(noise), *range));
        }
        let parameters = noise_parameters(id)?;
        let mut random = Random::legacy(self.seed.wrapping_add(offset));
        let noise = Arc::new(parameters.create_for_legacy_nether_biome(&mut random));
        let range = parameters.range_bound();
        self.noises.insert(key, (Arc::clone(&noise), range));
        Ok((noise, range))
    }

    fn noise(&mut self, id: &str) -> Result<(Arc<NoiseStack>, f32), DensityError> {
        if let Some((noise, range)) = self.noises.get(id) {
            return Ok((Arc::clone(noise), *range));
        }
        let parameters = noise_parameters(id)?;
        let mut root = if self.legacy {
            Random::legacy(self.seed)
        } else {
            Random::xoroshiro(self.seed)
        };
        let factory = root.fork_positional();
        let mut random = factory.from_hash_of(id);
        let noise = Arc::new(parameters.create(&mut random));
        let range = parameters.range_bound();
        self.noises
            .insert(id.to_owned(), (Arc::clone(&noise), range));
        Ok((noise, range))
    }
}

/// The parameters of noise `id` (`minecraft:worldgen/noise`).
fn noise_parameters(id: &str) -> Result<NormalNoise, DensityError> {
    let json =
        worldgen::noise(id).ok_or_else(|| DensityError::new(format!("unknown noise '{id}'")))?;
    let value: Value = serde_json::from_str(json)
        .map_err(|error| DensityError::new(format!("{id}: invalid noise JSON: {error}")))?;
    let object = value
        .as_object()
        .ok_or_else(|| DensityError::new(format!("{id}: noise must be an object")))?;
    let base_amplitude = optional_f64(object, "base_amplitude", 1.0)?;
    let base_octave = i32_field(object, "base_octave")?;
    let octave_count = optional_i32(object, "octave_count", 1)?;
    let normalize = optional_bool(object, "normalize", true)?;
    let modifiers = match object.get("amplitude_modifiers") {
        Some(value) => value
            .as_array()
            .ok_or_else(|| {
                DensityError::new(format!("{id}: amplitude_modifiers must be an array"))
            })?
            .iter()
            .map(value_f64)
            .collect::<Result<Vec<_>, _>>()?,
        None => Vec::new(),
    };
    if !modifiers.is_empty() && modifiers.len() != usize::try_from(octave_count).unwrap_or(0) {
        return Err(DensityError::new(format!(
            "{id}: amplitude modifier count does not equal octave_count"
        )));
    }
    Ok(NormalNoise::new(
        base_amplitude,
        base_octave,
        octave_count,
        normalize,
        &modifiers,
    ))
}

fn axis_field(object: &Map<String, Value>, name: &str) -> Result<Axis, DensityError> {
    match string_field(object, name)? {
        "x" => Ok(Axis::X),
        "y" => Ok(Axis::Y),
        "z" => Ok(Axis::Z),
        axis => Err(DensityError::new(format!("unknown axis '{axis}'"))),
    }
}

fn object_field<'a>(
    object: &'a Map<String, Value>,
    name: &str,
) -> Result<&'a Map<String, Value>, DensityError> {
    object
        .get(name)
        .and_then(Value::as_object)
        .ok_or_else(|| DensityError::new(format!("field '{name}' must be an object")))
}

fn array_field<'a>(
    object: &'a Map<String, Value>,
    name: &str,
) -> Result<&'a Vec<Value>, DensityError> {
    object
        .get(name)
        .and_then(Value::as_array)
        .ok_or_else(|| DensityError::new(format!("field '{name}' must be an array")))
}

fn string_field<'a>(object: &'a Map<String, Value>, name: &str) -> Result<&'a str, DensityError> {
    object
        .get(name)
        .and_then(Value::as_str)
        .ok_or_else(|| DensityError::new(format!("field '{name}' must be a string")))
}

fn bool_field(object: &Map<String, Value>, name: &str) -> Result<bool, DensityError> {
    object
        .get(name)
        .and_then(Value::as_bool)
        .ok_or_else(|| DensityError::new(format!("field '{name}' must be a boolean")))
}

fn optional_bool(
    object: &Map<String, Value>,
    name: &str,
    default: bool,
) -> Result<bool, DensityError> {
    object.get(name).map_or(Ok(default), |value| {
        value
            .as_bool()
            .ok_or_else(|| DensityError::new(format!("field '{name}' must be a boolean")))
    })
}

fn i32_field(object: &Map<String, Value>, name: &str) -> Result<i32, DensityError> {
    object
        .get(name)
        .ok_or_else(|| DensityError::new(format!("missing integer field '{name}'")))
        .and_then(value_i32)
}

fn optional_i32(
    object: &Map<String, Value>,
    name: &str,
    default: i32,
) -> Result<i32, DensityError> {
    object.get(name).map_or(Ok(default), value_i32)
}

fn f32_field(object: &Map<String, Value>, name: &str) -> Result<f32, DensityError> {
    object
        .get(name)
        .ok_or_else(|| DensityError::new(format!("missing number field '{name}'")))
        .and_then(value_f32)
}

fn f64_field(object: &Map<String, Value>, name: &str) -> Result<f64, DensityError> {
    object
        .get(name)
        .ok_or_else(|| DensityError::new(format!("missing number field '{name}'")))
        .and_then(value_f64)
}

fn optional_f64(
    object: &Map<String, Value>,
    name: &str,
    default: f64,
) -> Result<f64, DensityError> {
    object.get(name).map_or(Ok(default), value_f64)
}

fn value_i32(value: &Value) -> Result<i32, DensityError> {
    value
        .as_i64()
        .and_then(|value| i32::try_from(value).ok())
        .ok_or_else(|| DensityError::new("expected a 32-bit integer"))
}

fn value_f32(value: &Value) -> Result<f32, DensityError> {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "26.3 density codecs decode JSON doubles then narrow sampler values to float"
    )]
    fn narrow(value: f64) -> f32 {
        value as f32
    }
    value
        .as_f64()
        .map(narrow)
        .ok_or_else(|| DensityError::new("expected a number"))
}

fn value_f64(value: &Value) -> Result<f64, DensityError> {
    value
        .as_f64()
        .ok_or_else(|| DensityError::new("expected a number"))
}

#[cfg(test)]
mod aquifer_reference {
    use super::*;
    use plank_data::dimension::dimension_type;

    fn mix(hash: &mut u64, value: u64) {
        *hash ^= value;
        *hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }

    fn encode_fluid(fluid: Option<Fluid>) -> u64 {
        match fluid {
            None => 0,
            Some(Fluid::Air) => 1,
            Some(Fluid::Default) => 2,
            Some(Fluid::Lava) => 3,
        }
    }

    /// Hashes the substance sequence of one chunk: every sampled column crosses the
    /// aquifer-cell borders in X and Z, and Y keeps the borders of the 12-block grid.
    fn substance_hash(
        settings_id: &str,
        dimension_id: &str,
        seed: i64,
        chunk: (i32, i32),
    ) -> (u64, usize) {
        let settings = DensityCompiler::new(seed)
            .compile_settings(settings_id)
            .unwrap();
        let dimension = dimension_type(dimension_id).unwrap();
        let pos = ChunkPos::new(chunk.0, chunk.1);
        let volume = settings
            .chunk_volume(pos, dimension.min_y, dimension.height)
            .unwrap();
        let noise = ChunkNoise::new(&settings, volume, DensityContext::EMPTY);
        let offsets = [0, 1, 4, 5, 6, 10, 11, 15];
        let densities = [-1.5f32, 0.0, 0.75];
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        let mut count = 0usize;
        for y in volume.min_y()..=volume.max_y() {
            if y.rem_euclid(12) != 0
                && y.rem_euclid(12) != 10
                && y.rem_euclid(12) != 11
                && y.rem_euclid(7) != 0
            {
                continue;
            }
            for x_offset in offsets {
                for z_offset in offsets {
                    let x = volume.min_x() + x_offset;
                    let z = volume.min_z() + z_offset;
                    for density in densities {
                        let (fluid, schedule) =
                            noise.compute_substance(DensityPos::new(x, y, z), density);
                        mix(&mut hash, encode_fluid(fluid));
                        mix(&mut hash, u64::from(schedule));
                        mix(&mut hash, u64::from(density.to_bits()));
                        count += 1;
                    }
                }
            }
        }
        (hash, count)
    }

    /// The substance sequence of the hash-map implementation, captured before the flat cell
    /// grid replaced it. Do not regenerate: a difference is a behaviour change. Only the
    /// three overworld-type settings have an aquifer config in 26.3; the others take the
    /// global-fluid path.
    /// `(settings, dimension, seed, chunk, substance hash, sample count)`.
    type Case = (&'static str, &'static str, i64, (i32, i32), u64, usize);

    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one table of captured reference hashes"
    )]
    fn substance_matches_the_hash_map_reference() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let cases: [Case; 18] = [
            (
                "minecraft:overworld",
                "minecraft:overworld",
                0,
                (0, 0),
                0x17a4_c2a5_cf7e_75e5,
                26_496,
            ),
            (
                "minecraft:overworld",
                "minecraft:overworld",
                0,
                (-3, -2),
                0x9e39_0469_120b_c933,
                26_496,
            ),
            (
                "minecraft:overworld",
                "minecraft:overworld",
                1_234_567,
                (0, 0),
                0x3213_095d_dc3d_f3f7,
                26_496,
            ),
            (
                "minecraft:overworld",
                "minecraft:overworld",
                1_234_567,
                (-3, -2),
                0x1e68_fcef_5142_7626,
                26_496,
            ),
            (
                "minecraft:overworld",
                "minecraft:overworld",
                -42,
                (0, 0),
                0xa45b_7e06_154f_1a06,
                26_496,
            ),
            (
                "minecraft:overworld",
                "minecraft:overworld",
                -42,
                (-3, -2),
                0xba8a_3871_d7e7_f383,
                26_496,
            ),
            (
                "minecraft:amplified",
                "minecraft:overworld",
                0,
                (0, 0),
                0xc170_b24f_81ef_f46a,
                26_496,
            ),
            (
                "minecraft:amplified",
                "minecraft:overworld",
                0,
                (-3, -2),
                0x8010_2e0b_c828_fc6e,
                26_496,
            ),
            (
                "minecraft:amplified",
                "minecraft:overworld",
                1_234_567,
                (0, 0),
                0x3949_b0d8_7637_98f1,
                26_496,
            ),
            (
                "minecraft:amplified",
                "minecraft:overworld",
                1_234_567,
                (-3, -2),
                0x27a6_e7c7_5db9_d302,
                26_496,
            ),
            (
                "minecraft:amplified",
                "minecraft:overworld",
                -42,
                (0, 0),
                0xa45b_7e06_154f_1a06,
                26_496,
            ),
            (
                "minecraft:amplified",
                "minecraft:overworld",
                -42,
                (-3, -2),
                0xba8a_3871_d7e7_f383,
                26_496,
            ),
            (
                "minecraft:large_biomes",
                "minecraft:overworld",
                0,
                (0, 0),
                0x0ab2_db17_de6f_d844,
                26_496,
            ),
            (
                "minecraft:large_biomes",
                "minecraft:overworld",
                0,
                (-3, -2),
                0x9d9c_5f43_9b74_8fb2,
                26_496,
            ),
            (
                "minecraft:large_biomes",
                "minecraft:overworld",
                1_234_567,
                (0, 0),
                0x7468_e966_6932_e704,
                26_496,
            ),
            (
                "minecraft:large_biomes",
                "minecraft:overworld",
                1_234_567,
                (-3, -2),
                0xc878_53c2_d20a_86cf,
                26_496,
            ),
            (
                "minecraft:large_biomes",
                "minecraft:overworld",
                -42,
                (0, 0),
                0x5367_a4f1_bd8f_6a6c,
                26_496,
            ),
            (
                "minecraft:large_biomes",
                "minecraft:overworld",
                -42,
                (-3, -2),
                0x3a54_5677_00be_987a,
                26_496,
            ),
        ];
        for (settings, dimension, seed, chunk, hash, count) in cases {
            assert_eq!(
                substance_hash(settings, dimension, seed, chunk),
                (hash, count),
                "{settings} seed {seed} chunk {chunk:?}"
            );
        }
        // No aquifer config: the global fluid at the position, so seed and chunk do not matter.
        for (settings, dimension, hash, count) in [
            (
                "minecraft:caves",
                "minecraft:overworld",
                0x144d_118c_5b78_0f25,
                13_248,
            ),
            (
                "minecraft:floating_islands",
                "minecraft:overworld",
                0xd6c7_79bb_36e5_4325,
                17_472,
            ),
            (
                "minecraft:nether",
                "minecraft:the_nether",
                0x883d_94ae_8af9_7c25,
                8_640,
            ),
            (
                "minecraft:end",
                "minecraft:the_end",
                0x8eed_8c64_678a_0325,
                8_640,
            ),
        ] {
            for seed in [0i64, 1_234_567, -42] {
                for chunk in [(0, 0), (-3, -2)] {
                    assert_eq!(
                        substance_hash(settings, dimension, seed, chunk),
                        (hash, count),
                        "{settings} seed {seed} chunk {chunk:?}"
                    );
                }
            }
        }
    }

    /// Hashes the substance sequence of one chunk in fill order (`z`, `x`, `y` from the top
    /// down), optionally clearing the candidate descriptors before every block so each block
    /// rebuilds them: the cached and the uncached search must agree.
    fn substance_hash_fill_order(
        settings_id: &str,
        dimension_id: &str,
        seed: i64,
        chunk: (i32, i32),
        clear_search: bool,
    ) -> (u64, usize) {
        let settings = DensityCompiler::new(seed)
            .compile_settings(settings_id)
            .unwrap();
        let dimension = dimension_type(dimension_id).unwrap();
        let pos = ChunkPos::new(chunk.0, chunk.1);
        let volume = settings
            .chunk_volume(pos, dimension.min_y, dimension.height)
            .unwrap();
        let noise = ChunkNoise::new(&settings, volume, DensityContext::EMPTY);
        let densities = noise.sample_volume(&settings.router.final_density, &volume);
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        let mut count = 0usize;
        for z in 0..volume.size_z() {
            for x in 0..volume.size_x() {
                for index in (0..volume.size_y()).rev() {
                    if clear_search && let Some(aquifer) = noise.aquifer.borrow_mut().as_mut() {
                        aquifer.search = AnchorCandidates::NONE;
                    }
                    let (fluid, schedule) = noise.compute_substance(
                        DensityPos::new(
                            volume.block_x(x),
                            volume.block_y(index),
                            volume.block_z(z),
                        ),
                        densities[volume.index(x, index, z)],
                    );
                    mix(&mut hash, encode_fluid(fluid));
                    mix(&mut hash, u64::from(schedule));
                    count += 1;
                }
            }
        }
        (hash, count)
    }

    #[test]
    fn fill_order_search_reuse_matches_the_uncached_search() {
        plank_mojang::testing::install_templates().expect("official server jar");
        for (settings, dimension, seed, chunk) in [
            ("minecraft:overworld", "minecraft:overworld", 0, (0, 0)),
            (
                "minecraft:overworld",
                "minecraft:overworld",
                1_234_567,
                (-3, -2),
            ),
            ("minecraft:amplified", "minecraft:overworld", -42, (2, 1)),
        ] {
            let cached = substance_hash_fill_order(settings, dimension, seed, chunk, false);
            let uncached = substance_hash_fill_order(settings, dimension, seed, chunk, true);
            assert_eq!(cached, uncached, "{settings} seed {seed} chunk {chunk:?}");
        }
    }

    #[test]
    fn integer_similarity_bounds_match_the_f64_tests() {
        for gap in 0..200 {
            let first = 7;
            let second = first + gap;
            assert_eq!(
                similarity(first, second) <= 0.0,
                gap >= 25,
                "sign at gap {gap}"
            );
            assert_eq!(
                similarity(first, second) >= FLOWING_UPDATE_SIMILARITY,
                gap <= 44,
                "flowing at gap {gap}"
            );
        }
    }

    #[test]
    fn two_pass_nearest_matches_the_four_slot_walk() {
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for round in 0..4000 {
            let mut cells = [AnchorCell {
                cell: 0,
                location_y: 0,
                distance_xz: 0,
            }; 12];
            for (index, cell) in cells.iter_mut().enumerate() {
                cell.cell = index;
                // Small ranges, so equal distances and equal cells are common.
                cell.location_y = i32::try_from(next() % 40).unwrap() - 20;
                cell.distance_xz = i32::try_from(next() % 30).unwrap();
            }
            let y = i32::try_from(next() % 60).unwrap() - 30;
            let candidates = AnchorCandidates {
                anchor: (0, 0, 0),
                x: 0,
                z: 0,
                cells,
            };
            let (first, second) = candidates.nearest_two(y);
            let (third, fourth) = candidates.next_two(y, first.1, second.1);

            let mut nearest = [(i32::MAX, 0usize); 4];
            for candidate in &candidates.cells {
                let dy = candidate.location_y - y;
                let distance = candidate.distance_xz + dy * dy;
                if distance <= nearest[0].0 {
                    nearest[3] = nearest[2];
                    nearest[2] = nearest[1];
                    nearest[1] = nearest[0];
                    nearest[0] = (distance, candidate.cell);
                } else if distance <= nearest[1].0 {
                    nearest[3] = nearest[2];
                    nearest[2] = nearest[1];
                    nearest[1] = (distance, candidate.cell);
                } else if distance <= nearest[2].0 {
                    nearest[3] = nearest[2];
                    nearest[2] = (distance, candidate.cell);
                } else if distance <= nearest[3].0 {
                    nearest[3] = (distance, candidate.cell);
                }
            }
            assert_eq!([first, second, third, fourth], nearest, "round {round}");
        }
    }
}

#[cfg(test)]
mod erosion_islands_tests {
    use super::*;
    use plank_data::{GameVersion, game_data};

    /// The End biome fill may sample `erosion` once per chunk only for the end router:
    /// its erosion is the Y-independent islands function in both versions, and the
    /// overworld and nether erosions are not.
    #[test]
    fn end_erosion_is_the_y_independent_islands_function() {
        plank_mojang::testing::install_templates().expect("official server jar");
        for version in [GameVersion::V26_3, GameVersion::V26_4] {
            game_data::with_version(version, || {
                let end = DensityCompiler::new(1_234_567)
                    .compile_settings("minecraft:end")
                    .unwrap();
                assert!(end.router().erosion_is_end_islands(), "{version}");
                for id in ["minecraft:overworld", "minecraft:nether"] {
                    let other = DensityCompiler::new(1_234_567)
                        .compile_settings(id)
                        .unwrap();
                    assert!(!other.router().erosion_is_end_islands(), "{version} {id}");
                }
            });
        }
    }
}

/// Bit-pattern hashes of the full final-density volumes of whole chunks, captured from
/// the pre-optimisation sampler. Every noise setting of every dimension, two seeds and
/// both game versions appear, at interior chunks and at region borders (chunk
/// coordinates 32 and -32). A different hash is a changed density value somewhere in
/// the volume. Do not regenerate: a difference is a behaviour change.
#[cfg(test)]
mod volume_reference {
    use super::*;
    use plank_data::GameVersion;
    use plank_data::game_data;

    /// `(is 26.4, settings id, seed, chunk x, chunk z)`: the case and the captured
    /// full-volume hash for it.
    type Case = ((bool, &'static str, i64, i32, i32), u64);

    #[allow(clippy::unreadable_literal, reason = "captured f32-bit mix hashes")]
    const EXPECTED: &[Case] = &[
        (
            (false, "minecraft:amplified", 0, 32, -1),
            0xbaddf7c2f0fbf260,
        ),
        (
            (false, "minecraft:amplified", 1234567, -32, 31),
            0xf8dc581fe207c1e6,
        ),
        ((false, "minecraft:caves", 0, 32, -1), 0x33bd0afb3059f48c),
        (
            (false, "minecraft:caves", 1234567, -32, 31),
            0x41132dc3edaf9536,
        ),
        ((false, "minecraft:end", 0, 0, 0), 0x60b689ca4367663f),
        (
            (false, "minecraft:end", 1234567, -32, 31),
            0x0d4e2d0591ea73af,
        ),
        (
            (false, "minecraft:end", 1234567, 32, -1),
            0x370fc6256411eecb,
        ),
        (
            (false, "minecraft:floating_islands", 0, 0, 0),
            0xc69c44b10e8d2fc5,
        ),
        (
            (false, "minecraft:floating_islands", 1234567, 32, -1),
            0x6308ee538f12ea50,
        ),
        (
            (false, "minecraft:large_biomes", 0, -32, 31),
            0xa32483d02dbd5de3,
        ),
        (
            (false, "minecraft:large_biomes", 1234567, 0, 0),
            0xd13ee28931929389,
        ),
        ((false, "minecraft:nether", 0, -32, 31), 0x83ec2f6f38a347a9),
        (
            (false, "minecraft:nether", 1234567, -32, 31),
            0x6bcaf08f98aad332,
        ),
        (
            (false, "minecraft:nether", 1234567, 0, 0),
            0x2e15b897e4e17a46,
        ),
        (
            (false, "minecraft:nether", 1234567, 32, -1),
            0xcd3c28362d7adb99,
        ),
        ((false, "minecraft:overworld", 0, 0, 0), 0xcf0767acbef30cc9),
        (
            (false, "minecraft:overworld", 1234567, -32, 31),
            0x41216441e03fecff,
        ),
        (
            (false, "minecraft:overworld", 1234567, 32, -1),
            0x870b033f8c25de6c,
        ),
        (
            (true, "minecraft:amplified", 0, -32, 31),
            0x9bcbe6a4cce45078,
        ),
        (
            (true, "minecraft:amplified", 1234567, 0, 0),
            0x43fcfa1be0bb9f68,
        ),
        ((true, "minecraft:caves", 0, -32, 31), 0x7af5e54ab9bdf163),
        ((true, "minecraft:caves", 1234567, 0, 0), 0x34ac6ff942612ce7),
        ((true, "minecraft:end", 0, 32, -1), 0xcfac65dfb15baa72),
        (
            (true, "minecraft:end", 1234567, -32, 31),
            0x0d4e2d0591ea73af,
        ),
        ((true, "minecraft:end", 1234567, 32, -1), 0x370fc6256411eecb),
        (
            (true, "minecraft:floating_islands", 0, 32, -1),
            0xd9b898aa9a2986ab,
        ),
        (
            (true, "minecraft:floating_islands", 1234567, -32, 31),
            0x56da160563e35d90,
        ),
        (
            (true, "minecraft:large_biomes", 0, 0, 0),
            0xe5fbb2a37cd7f7f1,
        ),
        (
            (true, "minecraft:large_biomes", 1234567, 32, -1),
            0xb649edabb9257510,
        ),
        ((true, "minecraft:nether", 0, 0, 0), 0xa45ae32e42c0a463),
        (
            (true, "minecraft:nether", 1234567, -32, 31),
            0x6bcaf08f98aad332,
        ),
        (
            (true, "minecraft:nether", 1234567, 0, 0),
            0x2e15b897e4e17a46,
        ),
        (
            (true, "minecraft:nether", 1234567, 32, -1),
            0xcd3c28362d7adb99,
        ),
        ((true, "minecraft:overworld", 0, 32, -1), 0x627f456821397f92),
        (
            (true, "minecraft:overworld", 1234567, -32, 31),
            0x41216441e03fecff,
        ),
        (
            (true, "minecraft:overworld", 1234567, 32, -1),
            0x870b033f8c25de6c,
        ),
    ];

    fn volume_hash(settings: &CompiledNoiseSettings, chunk: (i32, i32)) -> u64 {
        let pos = ChunkPos::new(chunk.0, chunk.1);
        let volume = settings
            .chunk_volume(pos, settings.min_y(), settings.height())
            .unwrap();
        let noise = ChunkNoise::new(settings, volume, DensityContext::EMPTY);
        let densities = noise.sample_volume(&settings.router.final_density, &volume);
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        let mut mix = |value: u64| {
            hash ^= value;
            hash = hash.wrapping_mul(0x100_0000_01b3);
        };
        mix(u64::try_from(volume.size_x()).unwrap_or(0));
        mix(u64::try_from(volume.size_y()).unwrap_or(0));
        mix(u64::try_from(volume.size_z()).unwrap_or(0));
        mix(u64::from(volume.min_x().cast_unsigned()));
        mix(u64::from(volume.min_y().cast_unsigned()));
        mix(u64::from(volume.min_z().cast_unsigned()));
        for value in &densities {
            mix(u64::from(value.to_bits()));
        }
        hash
    }

    fn hash_for(case: &(bool, &'static str, i64, i32, i32)) -> u64 {
        let (is_26_4, settings_id, seed, chunk_x, chunk_z) = *case;
        let version = if is_26_4 {
            GameVersion::V26_4
        } else {
            GameVersion::V26_3
        };
        game_data::with_version(version, || {
            let settings = DensityCompiler::new(seed)
                .compile_settings(settings_id)
                .unwrap();
            volume_hash(&settings, (chunk_x, chunk_z))
        })
    }

    #[test]
    fn full_density_volumes_match_the_captured_bits() {
        plank_mojang::testing::install_templates().expect("official server jar");
        for (case, expected) in EXPECTED {
            let (is_26_4, settings_id, seed, chunk_x, chunk_z) = *case;
            assert_eq!(
                hash_for(case),
                *expected,
                "26.4={is_26_4} {settings_id} seed {seed} chunk ({chunk_x}, {chunk_z})"
            );
        }
    }

    /// One shared chunk context must give the same volume bits as a fresh context for
    /// every volume shape, whatever it sampled before (sizes, steps and origins vary).
    #[test]
    fn sampled_volumes_reuse_one_context_without_changing_values() {
        plank_mojang::testing::install_templates().expect("official server jar");
        for version in [GameVersion::V26_3, GameVersion::V26_4] {
            game_data::with_version(version, || {
                let settings = DensityCompiler::new(1_234_567)
                    .compile_settings("minecraft:overworld")
                    .unwrap();
                let chunk_volume = settings
                    .chunk_volume(ChunkPos::new(0, 0), settings.min_y(), settings.height())
                    .unwrap();
                let shared = ChunkNoise::new(&settings, chunk_volume, DensityContext::EMPTY);
                let volumes = [
                    DensityVolume::with_steps([5, 49, 5], [0, settings.min_y(), 0], [4, 8, 4]),
                    chunk_volume,
                    DensityVolume::new([1, settings.height(), 1], [3, settings.min_y(), 5]),
                    DensityVolume::with_steps([3, 7, 2], [-9, -33, 11], [2, 3, 5]),
                    DensityVolume::new([16, 24, 16], [-16, -64, -16]),
                ];
                for (index, volume) in volumes.iter().enumerate() {
                    let got = shared.sample_volume(&settings.router.final_density, volume);
                    let fresh = ChunkNoise::new(&settings, chunk_volume, DensityContext::EMPTY);
                    let expected = fresh.sample_volume(&settings.router.final_density, volume);
                    assert_eq!(got.len(), expected.len(), "volume {index}");
                    for (sample, (got, expected)) in got.iter().zip(&expected).enumerate() {
                        assert_eq!(
                            got.to_bits(),
                            expected.to_bits(),
                            "version {version:?} volume {index} sample {sample}"
                        );
                    }
                }
            });
        }
    }
}
