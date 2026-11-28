//! Compilation and point sampling of the data-driven 26.3 density graph.
//!
//! This module is the scalar foundation used by the cell interpolator and terrain filler. It
//! decodes the committed data-pack trees, resolves registry references, and binds named noise
//! parameters to the world's positional random factory. Cache nodes preserve their mathematical
//! input for scalar sampling, while interpolated nodes reproduce vanilla's cell-local trilinear
//! sampling. Chunk-local storage is layered on top rather than changing the expression graph.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::{Arc, Mutex};

use plank_data::blocks;
use plank_data::dimension::DimensionType;
use plank_data::worldgen;
use plank_ports::ChunkGenerator;
use plank_types::ChunkPos;
use plank_world::{Chunk, HeightmapKind};
use rustc_hash::FxHashMap;
use serde_json::{Map, Value};

use crate::climate::TargetPoint;
use crate::noise::{BlendedNoise, BlendedSampler, Noise, NoiseStack, NormalNoise};
use crate::plains_biome_id;
use crate::random::{PositionalRandomFactory, Random, RandomSource};
use crate::structure::beard::Beardifier;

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

    fn coordinate(self, axis: Axis) -> i32 {
        match axis {
            Axis::X => self.x,
            Axis::Y => self.y,
            Axis::Z => self.z,
        }
    }

    fn with_coordinate(mut self, axis: Axis, coordinate: i32) -> Self {
        match axis {
            Axis::X => self.x = coordinate,
            Axis::Y => self.y = coordinate,
            Axis::Z => self.z = coordinate,
        }
        self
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

impl DensityCompiler {
    /// Creates a compiler for `seed`.
    pub const fn new(seed: i64) -> Self {
        Self { seed }
    }

    /// Number of extracted density-function definitions.
    pub const fn density_function_count(&self) -> usize {
        worldgen::DENSITY_FUNCTIONS.len()
    }

    /// Number of extracted noise parameter definitions.
    pub const fn noise_count(&self) -> usize {
        worldgen::NOISES.len()
    }

    /// Compiles one named normal-noise stack with the settings' random algorithm.
    pub(crate) fn compile_noise(
        self,
        id: &str,
        legacy_random_source: bool,
    ) -> Result<Arc<NoiseStack>, DensityError> {
        Builder::new(self.seed, legacy_random_source).noise(id)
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
        for (name, _) in worldgen::DENSITY_FUNCTIONS {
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
        let aquifer = object
            .get("aquifers")
            .map(|value| {
                let config = value.as_object().ok_or_else(|| {
                    DensityError::new(format!("{id}: aquifers must be an object"))
                })?;
                Ok(AquiferConfig {
                    barrier: builder.field_expr(config, "barrier")?,
                    floodedness: builder.field_expr(config, "fluid_level_floodedness")?,
                    spread: builder.field_expr(config, "fluid_level_spread")?,
                    lava: builder.field_expr(config, "lava")?,
                    exclusion: builder.field_expr(config, "exclusion")?,
                    surface_level: builder.field_expr(config, "surface_level")?,
                })
            })
            .transpose()?;
        let densities = builder.named.clone();

        Ok(CompiledNoiseSettings {
            min_y,
            height,
            sea_level: i32_field(object, "sea_level")?,
            default_block: string_field(object, "default_block")?.to_owned(),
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

    pub(crate) fn carving_aquifer(&self, pos: ChunkPos) -> Option<NoiseAquifer<'_>> {
        self.aquifer.as_ref().map(|config| {
            NoiseAquifer::new(
                config,
                self.seed,
                self.legacy_random_source,
                self.sea_level,
                pos,
                self.min_y,
                self.height,
            )
        })
    }
}

#[derive(Debug)]
struct AquiferConfig {
    barrier: Expr,
    floodedness: Expr,
    spread: Expr,
    lava: Expr,
    exclusion: Expr,
    surface_level: Expr,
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

    /// Final density at chunk-local `x`/`z` and world `y`.
    ///
    /// Trilinear interpolation belongs to each `interpolated` graph node. Sampling the complete
    /// result from cached corners would move later non-linear operations inside that interpolation.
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
    /// clamped to `min_y..min_y + height`. `visit` gets each Y and state and stops the walk by
    /// returning `true`; returns the Y it stopped at.
    pub fn walk_base_column(
        &self,
        x: i32,
        z: i32,
        min_y: i32,
        height: i32,
        mut visit: impl FnMut(i32, u16) -> bool,
    ) -> Option<i32> {
        let settings = &self.settings;
        let bottom = settings.min_y.max(min_y);
        let top = (settings.min_y + settings.height).min(min_y + height);
        if top <= bottom {
            return None;
        }
        let mut aquifer = settings.aquifer.as_ref().map(|config| {
            NoiseAquifer::for_area(
                config,
                settings.seed,
                settings.legacy_random_source,
                settings.sea_level,
                (x, z, x, z),
                bottom,
                top - bottom,
            )
        });
        let air = 0;
        for y in (bottom..top).rev() {
            let pos = DensityPos::new(x, y, z);
            let density = settings.router.final_density(pos);
            let substance = if let Some(aquifer) = aquifer.as_mut() {
                aquifer.compute_substance(pos, density)
            } else if density > 0.0 {
                None
            } else {
                Some(if y < (-54).min(settings.sea_level) {
                    Fluid::Lava
                } else if y < settings.sea_level {
                    Fluid::Default
                } else {
                    Fluid::Air
                })
            };
            let state = match substance {
                None => self.default_block,
                Some(Fluid::Default) => self.default_fluid,
                Some(Fluid::Lava) => self.lava,
                Some(Fluid::Air) => air,
            };
            if visit(y, state) {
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
        let mut chunk = Chunk::empty(pos, dimension, plains_biome_id());
        let min_y = self.settings.min_y.max(dimension.min_y);
        let top =
            (self.settings.min_y + self.settings.height).min(dimension.min_y + dimension.height);
        let noise = NoiseChunk::new(
            &self.settings.router,
            pos,
            self.settings.min_y,
            self.settings.height,
            4,
            8,
        )
        .with_context(context);
        let mut aquifer = self.settings.aquifer.as_ref().map(|config| {
            NoiseAquifer::new(
                config,
                self.settings.seed,
                self.settings.legacy_random_source,
                self.settings.sea_level,
                pos,
                self.settings.min_y,
                self.settings.height,
            )
        });
        for z in 0usize..16 {
            for x in 0usize..16 {
                for y in (min_y..top).rev() {
                    let local_x = i32::try_from(x).unwrap_or(0);
                    let local_z = i32::try_from(z).unwrap_or(0);
                    let density = noise.final_density(local_x, y, local_z);
                    let world = DensityPos::new(pos.x * 16 + local_x, y, pos.z * 16 + local_z);
                    let substance = if let Some(aquifer) = aquifer.as_mut() {
                        aquifer.compute_substance(world, density)
                    } else if density > 0.0 {
                        None
                    } else {
                        Some(if y < (-54).min(self.settings.sea_level) {
                            Fluid::Lava
                        } else if y < self.settings.sea_level {
                            Fluid::Default
                        } else {
                            Fluid::Air
                        })
                    };
                    let state = match substance {
                        None => self.default_block,
                        Some(Fluid::Default) => self.default_fluid,
                        Some(Fluid::Lava) => self.lava,
                        Some(Fluid::Air) => continue,
                    };
                    chunk.set_block(x, y, z, state);
                    if aquifer
                        .as_ref()
                        .is_some_and(NoiseAquifer::should_schedule_fluid_update)
                        && blocks::has_fluid(state)
                    {
                        chunk.mark_post_processing(x, y, z);
                    }
                }
            }
        }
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

/// Named outputs of a compiled noise router.
#[derive(Debug)]
pub struct NoiseRouter {
    fields: HashMap<String, Expr>,
    densities: HashMap<String, Expr>,
    final_density: Expr,
    chunk_surface_level: Expr,
}

impl NoiseRouter {
    /// Samples the final terrain density.
    pub fn final_density(&self, pos: DensityPos) -> f32 {
        self.final_density.sample(pos)
    }

    /// Samples the final terrain density with per-chunk inputs (the chunk's beardifier).
    pub fn final_density_in(&self, pos: DensityPos, context: DensityContext<'_>) -> f32 {
        self.final_density.sample_in(pos, context)
    }

    /// Samples the preliminary chunk surface level.
    pub fn chunk_surface_level(&self, pos: DensityPos) -> f32 {
        self.chunk_surface_level.sample(pos)
    }

    /// Samples another named router output.
    pub fn sample(&self, name: &str, pos: DensityPos) -> Option<f32> {
        self.fields.get(name).map(|node| node.sample(pos))
    }

    /// Samples one named density-function definition.
    pub fn sample_density(&self, name: &str, pos: DensityPos) -> Option<f32> {
        self.densities.get(name).map(|node| node.sample(pos))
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

#[derive(Debug)]
struct AquiferCell {
    location: DensityPos,
    status: Option<FluidStatus>,
}

/// Chunk-local 26.3 noise aquifer. Hash maps replace vanilla's flat cache arrays without changing
/// the keyed values or their deterministic sampling order.
#[derive(Debug)]
pub(crate) struct NoiseAquifer<'a> {
    config: &'a AquiferConfig,
    factory: PositionalRandomFactory,
    sea_level: i32,
    skip_sampling_above_y: i32,
    cells: FxHashMap<(i32, i32, i32), AquiferCell>,
    surfaces: FxHashMap<(i32, i32), i32>,
    schedule_fluid_update: bool,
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

    fn new(
        config: &'a AquiferConfig,
        seed: i64,
        legacy: bool,
        sea_level: i32,
        chunk: ChunkPos,
        min_y: i32,
        height: i32,
    ) -> Self {
        let (min_x, min_z) = (chunk.x * 16, chunk.z * 16);
        Self::for_area(
            config,
            seed,
            legacy,
            sea_level,
            (min_x, min_z, min_x + 15, min_z + 15),
            min_y,
            height,
        )
    }

    /// The aquifer of the columns from `(min_x, min_z)` to `(max_x, max_z)`: the area decides
    /// above which Y the aquifer stops sampling, as vanilla's volume does.
    fn for_area(
        config: &'a AquiferConfig,
        seed: i64,
        legacy: bool,
        sea_level: i32,
        (min_x, min_z, max_x, max_z): (i32, i32, i32, i32),
        min_y: i32,
        height: i32,
    ) -> Self {
        let mut root = if legacy {
            Random::legacy(seed)
        } else {
            Random::xoroshiro(seed)
        };
        let root_factory = root.fork_positional();
        let mut aquifer_random = root_factory.from_hash_of("minecraft:aquifer");
        let factory = aquifer_random.fork_positional();
        let min_grid_x = (min_x - 5).div_euclid(16);
        let max_grid_x = (max_x - 5).div_euclid(16) + 1;
        let min_grid_z = (min_z - 5).div_euclid(16);
        let max_grid_z = (max_z - 5).div_euclid(16) + 1;
        let mut aquifer = Self {
            config,
            factory,
            sea_level,
            skip_sampling_above_y: min_y + height,
            cells: FxHashMap::default(),
            surfaces: FxHashMap::default(),
            schedule_fluid_update: false,
        };
        let surface_max = aquifer.max_surface_level(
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
    fn surface_level(&mut self, x: i32, z: i32) -> i32 {
        let quantized_x = x.div_euclid(4) * 4;
        let quantized_z = z.div_euclid(4) * 4;
        *self
            .surfaces
            .entry((quantized_x, quantized_z))
            .or_insert_with(|| {
                self.config
                    .surface_level
                    .sample(DensityPos::new(quantized_x, 0, quantized_z))
                    .floor() as i32
            })
    }

    fn max_surface_level(&mut self, min_x: i32, min_z: i32, max_x: i32, max_z: i32) -> i32 {
        let mut result = i32::MIN;
        for quart_z in min_z.div_euclid(4)..=max_z.div_euclid(4) {
            for quart_x in min_x.div_euclid(4)..=max_x.div_euclid(4) {
                result = result.max(self.surface_level(quart_x * 4, quart_z * 4));
            }
        }
        result
    }

    fn location(&mut self, grid: (i32, i32, i32)) -> DensityPos {
        if let Some(cell) = self.cells.get(&grid) {
            return cell.location;
        }
        let mut random = self.factory.at(grid.0, grid.1, grid.2);
        let location = DensityPos::new(
            grid.0 * 16 + random.next_int_bounded(10),
            grid.1 * 12 + random.next_int_bounded(9),
            grid.2 * 16 + random.next_int_bounded(10),
        );
        self.cells.insert(
            grid,
            AquiferCell {
                location,
                status: None,
            },
        );
        location
    }

    fn status(&mut self, grid: (i32, i32, i32)) -> FluidStatus {
        if let Some(status) = self.cells.get(&grid).and_then(|cell| cell.status) {
            return status;
        }
        let location = self.location(grid);
        let status = self.compute_fluid(location);
        if let Some(cell) = self.cells.get_mut(&grid) {
            cell.status = Some(status);
        } else {
            self.cells.insert(
                grid,
                AquiferCell {
                    location,
                    status: Some(status),
                },
            );
        }
        status
    }

    /// Whether the last `compute_substance` result is a fluid at a boundary between aquifer
    /// cells, which generation marks for post-processing so the fluid updates once the chunk
    /// is complete (vanilla `shouldScheduleFluidUpdate`).
    pub(crate) const fn should_schedule_fluid_update(&self) -> bool {
        self.schedule_fluid_update
    }

    pub(crate) fn compute_substance(&mut self, pos: DensityPos, density: f32) -> Option<Fluid> {
        let (substance, schedule) = self.substance(pos, density);
        self.schedule_fluid_update = schedule;
        substance
    }

    fn substance(&mut self, pos: DensityPos, density: f32) -> (Option<Fluid>, bool) {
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
        let mut nearest = [(i32::MAX, (0, 0, 0)); 4];
        for x_offset in 0..=1 {
            for y_offset in -1..=1 {
                for z_offset in 0..=1 {
                    let grid = (
                        anchor.0 + x_offset,
                        anchor.1 + y_offset,
                        anchor.2 + z_offset,
                    );
                    let location = self.location(grid);
                    let dx = location.x - pos.x;
                    let dy = location.y - pos.y;
                    let dz = location.z - pos.z;
                    let distance = dx * dx + dy * dy + dz * dz;
                    if distance <= nearest[0].0 {
                        nearest[3] = nearest[2];
                        nearest[2] = nearest[1];
                        nearest[1] = nearest[0];
                        nearest[0] = (distance, grid);
                    } else if distance <= nearest[1].0 {
                        nearest[3] = nearest[2];
                        nearest[2] = nearest[1];
                        nearest[1] = (distance, grid);
                    } else if distance <= nearest[2].0 {
                        nearest[3] = nearest[2];
                        nearest[2] = (distance, grid);
                    } else if distance <= nearest[3].0 {
                        nearest[3] = (distance, grid);
                    }
                }
            }
        }

        let flowing = flowing_update_similarity();
        let first = self.status(nearest[0].1);
        let similarity_12 = similarity(nearest[0].0, nearest[1].0);
        let fluid = first.at(pos.y);
        if similarity_12 <= 0.0 {
            let schedule = similarity_12 >= flowing && first != self.status(nearest[1].1);
            return (Some(fluid), schedule);
        }
        if fluid == Fluid::Default && self.global_fluid(pos.y - 1).at(pos.y - 1) == Fluid::Lava {
            return (Some(fluid), true);
        }

        let second = self.status(nearest[1].1);
        let mut barrier_noise = None;
        let pressure_12 = self.pressure(pos, first, second, &mut barrier_noise);
        if f64::from(density) + similarity_12 * pressure_12 > 0.0 {
            return (None, false);
        }

        let third = self.status(nearest[2].1);
        let similarity_13 = similarity(nearest[0].0, nearest[2].0);
        if similarity_13 > 0.0 {
            let pressure_13 = self.pressure(pos, first, third, &mut barrier_noise);
            if f64::from(density) + similarity_12 * similarity_13 * pressure_13 > 0.0 {
                return (None, false);
            }
        }
        let similarity_23 = similarity(nearest[1].0, nearest[2].0);
        if similarity_23 > 0.0 {
            let pressure_23 = self.pressure(pos, second, third, &mut barrier_noise);
            if f64::from(density) + similarity_12 * similarity_23 * pressure_23 > 0.0 {
                return (None, false);
            }
        }
        let may_flow_12 = first != second;
        let may_flow_23 = similarity_23 >= flowing && second != third;
        let may_flow_13 = similarity_13 >= flowing && first != third;
        let schedule = if may_flow_12 || may_flow_23 || may_flow_13 {
            true
        } else {
            similarity_13 >= flowing
                && similarity(nearest[0].0, nearest[3].0) >= flowing
                && first != self.status(nearest[3].1)
        };
        (Some(fluid), schedule)
    }

    fn pressure(
        &self,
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
            *barrier_noise.get_or_insert_with(|| f64::from(self.config.barrier.sample(pos)))
        } else {
            0.0
        };
        2.0 * (noise + gradient)
    }

    fn compute_fluid(&mut self, pos: DensityPos) -> FluidStatus {
        let global = self.global_fluid(pos.y);
        let mut lowest_surface = i32::MAX;
        let top = pos.y + 12;
        let bottom = pos.y - 12;
        let mut center_under_global_fluid = false;
        for (offset_x, offset_z) in Self::SURFACE_OFFSETS {
            let sample_x = pos.x + offset_x * 16;
            let sample_z = pos.z + offset_z * 16;
            let surface = self.surface_level(sample_x, sample_z);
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
            self.compute_surface_level(pos, global, lowest_surface, center_under_global_fluid);
        FluidStatus {
            level,
            fluid: self.compute_fluid_type(pos, global, level),
        }
    }

    fn compute_surface_level(
        &self,
        pos: DensityPos,
        global: FluidStatus,
        lowest_surface: i32,
        center_under_global_fluid: bool,
    ) -> i32 {
        let (partial, full) = if self.config.exclusion.sample(pos) > 0.0 {
            (-1.0, -1.0)
        } else {
            let distance_below = lowest_surface + 8 - pos.y;
            let flood_factor = if center_under_global_fluid {
                (1.0 - f64::from(distance_below).clamp(0.0, 64.0) / 64.0).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let floodedness = f64::from(self.config.floodedness.sample(pos)).clamp(-1.0, 1.0);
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
            self.randomized_surface_level(pos, lowest_surface)
        } else {
            -32_512
        }
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "vanilla quantizes the bounded spread noise by flooring to a Java int"
    )]
    fn randomized_surface_level(&self, pos: DensityPos, lowest_surface: i32) -> i32 {
        let cell_x = pos.x.div_euclid(16);
        let cell_y = pos.y.div_euclid(40);
        let cell_z = pos.z.div_euclid(16);
        let middle_y = cell_y * 40 + 20;
        let spread = self
            .config
            .spread
            .sample(DensityPos::new(cell_x, cell_y, cell_z))
            * 10.0;
        let quantized = (f64::from(spread) / 3.0).floor() as i32 * 3;
        lowest_surface.min(middle_y + quantized)
    }

    fn compute_fluid_type(
        &self,
        pos: DensityPos,
        global: FluidStatus,
        surface_level: i32,
    ) -> Fluid {
        if surface_level <= -10 && surface_level != -32_512 && global.fluid != Fluid::Lava {
            let sample = DensityPos::new(
                pos.x.div_euclid(64),
                pos.y.div_euclid(40),
                pos.z.div_euclid(64),
            );
            if self.config.lava.sample(sample).abs() > 0.3 {
                return Fluid::Lava;
            }
        }
        global.fluid
    }
}

/// The similarity of two cells 10 and 12 blocks away: closer pairs may let fluid flow.
fn flowing_update_similarity() -> f64 {
    similarity(10 * 10, 12 * 12)
}

fn similarity(first_distance: i32, second_distance: i32) -> f64 {
    1.0 - f64::from(second_distance - first_distance) / 25.0
}

#[derive(Debug, Clone, Copy)]
enum Axis {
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
enum DistanceMetric {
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
    },
    Shift {
        sampler: Arc<NoiseStack>,
        kind: ShiftKind,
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
        corners: Mutex<FxHashMap<DensityPos, f32>>,
    },
    Spline {
        coordinate: Expr,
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
    // End-island parity is implemented by the terrain stage; keeping the node distinct avoids
    // confusing it with a data constant while all settings can still compile.
    EndOuterIslands,
}

#[derive(Debug, Clone, Copy)]
enum ShiftKind {
    A,
    B,
}

impl Node {
    /// Samples without per-chunk context: context-bound functions take their defaults.
    fn sample(&self, pos: DensityPos) -> f32 {
        self.sample_in(pos, DensityContext::EMPTY)
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        clippy::float_cmp,
        clippy::too_many_lines,
        reason = "the exhaustive node dispatcher mirrors Java's float/int density semantics"
    )]
    fn sample_in(&self, pos: DensityPos, cx: DensityContext<'_>) -> f32 {
        match self {
            Self::Constant(value) => *value,
            Self::Unary(operation, input) => {
                let value = input.sample_in(pos, cx);
                match operation {
                    Unary::Abs => value.abs(),
                    Unary::Cube => value * value * value,
                    Unary::HalfNegative => {
                        if value < 0.0 {
                            value * 0.5
                        } else {
                            value
                        }
                    }
                    Unary::Negate => -value,
                    Unary::QuarterNegative => {
                        if value < 0.0 {
                            value * 0.25
                        } else {
                            value
                        }
                    }
                    Unary::Square => value * value,
                    Unary::Squeeze => {
                        let value = value.clamp(-1.0, 1.0);
                        value * 0.5 - value * value * value / 24.0
                    }
                }
            }
            Self::Binary(operation, left, right) => {
                let left = left.sample_in(pos, cx);
                let right = right.sample_in(pos, cx);
                match operation {
                    Binary::Add => left + right,
                    Binary::Div => left / right,
                    Binary::Max => left.max(right),
                    Binary::Min => left.min(right),
                    Binary::Mul => left * right,
                    Binary::Sub => left - right,
                }
            }
            Self::Clamp { input, min, max } => input.sample_in(pos, cx).clamp(*min, *max),
            Self::Gradient {
                axis,
                from_coordinate,
                to_coordinate,
                from_value,
                to_value,
            } => {
                let coordinate = pos.coordinate(*axis);
                if coordinate <= *from_coordinate {
                    *from_value
                } else if coordinate >= *to_coordinate {
                    *to_value
                } else {
                    let alpha = (coordinate - from_coordinate) as f32
                        / (to_coordinate - from_coordinate) as f32;
                    from_value + alpha * (to_value - from_value)
                }
            }
            Self::Noise {
                sampler,
                xz_scale,
                y_scale,
                shift_x,
                shift_z,
            } => sampler.get(
                f64::from(pos.x) * xz_scale + f64::from(shift_x.sample_in(pos, cx)),
                f64::from(pos.y) * y_scale,
                f64::from(pos.z) * xz_scale + f64::from(shift_z.sample_in(pos, cx)),
            ),
            Self::Shift { sampler, kind } => match kind {
                ShiftKind::A => {
                    sampler.get(f64::from(pos.x) * 0.25, 0.0, f64::from(pos.z) * 0.25) * 4.0
                }
                ShiftKind::B => {
                    sampler.get(f64::from(pos.z) * 0.25, f64::from(pos.x) * 0.25, 0.0) * 4.0
                }
            },
            Self::Blended(sampler) => sampler.sample(pos.x, pos.y, pos.z),
            Self::RangeChoice {
                input,
                min,
                max,
                inside,
                outside,
            } => {
                let value = input.sample_in(pos, cx);
                if value >= *min && value < *max {
                    inside.sample_in(pos, cx)
                } else {
                    outside.sample_in(pos, cx)
                }
            }
            Self::Lerp {
                alpha,
                first,
                second,
            } => {
                let alpha = alpha.sample_in(pos, cx);
                if alpha == 0.0 {
                    first.sample_in(pos, cx)
                } else if alpha == 1.0 {
                    second.sample_in(pos, cx)
                } else {
                    let first = first.sample_in(pos, cx);
                    first + alpha * (second.sample_in(pos, cx) - first)
                }
            }
            Self::Interpolated {
                input,
                cell_size_xz,
                cell_size_y,
                corners,
            } => {
                let x_in_cell = pos.x.rem_euclid(*cell_size_xz);
                let y_in_cell = pos.y.rem_euclid(*cell_size_y);
                let z_in_cell = pos.z.rem_euclid(*cell_size_xz);
                if x_in_cell == 0 && y_in_cell == 0 && z_in_cell == 0 {
                    return sample_interpolated_corner(input, corners, pos, cx);
                }
                let x0 = pos.x - x_in_cell;
                let y0 = pos.y - y_in_cell;
                let z0 = pos.z - z_in_cell;
                let x1 = x0 + cell_size_xz;
                let y1 = y0 + cell_size_y;
                let z1 = z0 + cell_size_xz;
                let alpha_x = x_in_cell as f32 / *cell_size_xz as f32;
                let alpha_y = y_in_cell as f32 / *cell_size_y as f32;
                let alpha_z = z_in_cell as f32 / *cell_size_xz as f32;
                let values = [
                    sample_interpolated_corner(input, corners, DensityPos::new(x0, y0, z0), cx),
                    sample_interpolated_corner(input, corners, DensityPos::new(x1, y0, z0), cx),
                    sample_interpolated_corner(input, corners, DensityPos::new(x0, y1, z0), cx),
                    sample_interpolated_corner(input, corners, DensityPos::new(x1, y1, z0), cx),
                    sample_interpolated_corner(input, corners, DensityPos::new(x0, y0, z1), cx),
                    sample_interpolated_corner(input, corners, DensityPos::new(x1, y0, z1), cx),
                    sample_interpolated_corner(input, corners, DensityPos::new(x0, y1, z1), cx),
                    sample_interpolated_corner(input, corners, DensityPos::new(x1, y1, z1), cx),
                ];
                let lerp = |alpha: f32, first: f32, second: f32| first + alpha * (second - first);
                let near = lerp(
                    alpha_y,
                    lerp(alpha_x, values[0], values[1]),
                    lerp(alpha_x, values[2], values[3]),
                );
                let far = lerp(
                    alpha_y,
                    lerp(alpha_x, values[4], values[5]),
                    lerp(alpha_x, values[6], values[7]),
                );
                lerp(alpha_z, near, far)
            }
            Self::Spline { coordinate, points } => {
                sample_spline(coordinate.sample_in(pos, cx), points, pos, cx)
            }
            Self::Slice {
                axis,
                coordinate,
                input,
            } => input.sample_in(pos.with_coordinate(*axis, *coordinate), cx),
            Self::Distance { metric, point } => {
                let dx = (pos.x - point.x).unsigned_abs() as f32;
                let dy = (pos.y - point.y).unsigned_abs() as f32;
                let dz = (pos.z - point.z).unsigned_abs() as f32;
                match metric {
                    DistanceMetric::Euclidean => (dx * dx + dy * dy + dz * dz).sqrt(),
                    DistanceMetric::Manhattan => dx + dy + dz,
                    DistanceMetric::Chebyshev => dx.max(dy).max(dz),
                }
            }
            Self::IntervalSelect {
                input,
                thresholds,
                functions,
            } => {
                let value = input.sample_in(pos, cx);
                let index = thresholds
                    .iter()
                    .position(|threshold| value < *threshold)
                    .unwrap_or(functions.len() - 1);
                functions[index].sample_in(pos, cx)
            }
            Self::FindTopSurface {
                density,
                lower,
                upper,
                cell_height,
            } => {
                let lower = lower.sample_in(pos, cx).floor() as i32;
                let upper = upper.sample_in(pos, cx);
                let mut y = (upper / *cell_height as f32).floor() as i32 * *cell_height;
                if y <= lower {
                    return lower as f32;
                }
                while y >= lower {
                    if density.sample_in(DensityPos::new(pos.x, y, pos.z), cx) > 0.0 {
                        return y as f32;
                    }
                    y -= *cell_height;
                }
                lower as f32
            }
            Self::Beardifier => cx
                .beardifier
                .map_or(0.0, |beardifier| beardifier.sample(pos.x, pos.y, pos.z)),
            Self::FreshBlendAlpha => 1.0,
            Self::FreshZero | Self::EndOuterIslands => 0.0,
        }
    }
}

fn sample_interpolated_corner(
    input: &Expr,
    corners: &Mutex<FxHashMap<DensityPos, f32>>,
    pos: DensityPos,
    cx: DensityContext<'_>,
) -> f32 {
    if let Some(value) = corners
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&pos)
        .copied()
    {
        return value;
    }
    let value = input.sample_in(pos, cx);
    let mut corners = corners
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if corners.len() >= 4_096 {
        corners.clear();
    }
    corners.insert(pos, value);
    value
}

fn sample_spline(
    coordinate: f32,
    points: &[SplinePoint],
    pos: DensityPos,
    cx: DensityContext<'_>,
) -> f32 {
    let Some(first) = points.first() else {
        return 0.0;
    };
    if coordinate <= first.location {
        return first.value.sample_in(pos, cx) + first.derivative * (coordinate - first.location);
    }
    let last = points.last().unwrap_or(first);
    if coordinate >= last.location {
        return last.value.sample_in(pos, cx) + last.derivative * (coordinate - last.location);
    }
    let upper = points
        .iter()
        .position(|point| coordinate < point.location)
        .unwrap_or(points.len() - 1);
    let left = &points[upper - 1];
    let right = &points[upper];
    let width = right.location - left.location;
    let alpha = (coordinate - left.location) / width;
    let left_value = left.value.sample_in(pos, cx);
    let right_value = right.value.sample_in(pos, cx);
    let linear = left_value + alpha * (right_value - left_value);
    let left_slope = left.derivative * width - (right_value - left_value);
    let right_slope = -right.derivative * width + (right_value - left_value);
    linear + alpha * (1.0 - alpha) * (left_slope * (1.0 - alpha) + right_slope * alpha)
}

struct Builder {
    seed: i64,
    legacy: bool,
    named: HashMap<String, Expr>,
    compiling: HashSet<String>,
    noises: HashMap<String, Arc<NoiseStack>>,
}

impl Builder {
    fn new(seed: i64, legacy: bool) -> Self {
        Self {
            seed,
            legacy,
            named: HashMap::new(),
            compiling: HashSet::new(),
            noises: HashMap::new(),
        }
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
            "minecraft:cache" | "minecraft:blend_density" => {
                return self.input(object);
            }
            "minecraft:interpolated" => Node::Interpolated {
                input: self.input(object)?,
                cell_size_xz: i32_field(object, "cell_size_xz")?,
                cell_size_y: i32_field(object, "cell_size_y")?,
                corners: Mutex::new(FxHashMap::default()),
            },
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
            "minecraft:noise" => Node::Noise {
                sampler: self.noise(string_field(object, "noise")?)?,
                xz_scale: f64_field(object, "xz_scale")?,
                y_scale: f64_field(object, "y_scale")?,
                shift_x: self.optional_expr(object, "shift_x")?,
                shift_z: self.optional_expr(object, "shift_z")?,
            },
            "minecraft:shift_a" | "minecraft:shift_b" => Node::Shift {
                sampler: self.noise(string_field(object, "noise")?)?,
                kind: if kind.ends_with("_a") {
                    ShiftKind::A
                } else {
                    ShiftKind::B
                },
            },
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
            "minecraft:end_outer_islands" => Node::EndOuterIslands,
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
        Ok(Node::Spline { coordinate, points })
    }

    fn noise(&mut self, id: &str) -> Result<Arc<NoiseStack>, DensityError> {
        if let Some(noise) = self.noises.get(id) {
            return Ok(Arc::clone(noise));
        }
        let json = worldgen::noise(id)
            .ok_or_else(|| DensityError::new(format!("unknown noise '{id}'")))?;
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
        let parameters = NormalNoise::new(
            base_amplitude,
            base_octave,
            octave_count,
            normalize,
            &modifiers,
        );
        let mut root = if self.legacy {
            Random::legacy(self.seed)
        } else {
            Random::xoroshiro(self.seed)
        };
        let factory = root.fork_positional();
        let mut random = factory.from_hash_of(id);
        let noise = Arc::new(parameters.create(&mut random));
        self.noises.insert(id.to_owned(), Arc::clone(&noise));
        Ok(noise)
    }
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
mod tests {
    use super::{DensityPos, FxHashMap, Mutex, Node, sample_interpolated_corner};
    use std::sync::Arc;

    #[test]
    fn interpolated_corner_cache_is_bounded() {
        let input = Arc::new(Node::Constant(1.0));
        let corners = Mutex::new(FxHashMap::default());
        for x in 0..5_000 {
            sample_interpolated_corner(
                &input,
                &corners,
                DensityPos::new(x, 0, 0),
                super::DensityContext::EMPTY,
            );
        }
        assert!(
            corners
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .len()
                <= 4_096
        );
    }
}
