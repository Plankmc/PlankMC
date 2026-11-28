//! Compilation of extracted 26.3 material rules and conditions.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

use plank_data::{blocks, registry, worldgen};
use plank_game::environment::{
    biome_zoom::{hashed_seed, zoomed_cell},
    climate,
};
use plank_types::BlockPos;
use plank_world::{Chunk, ContainerKind, HeightmapKind};
use serde_json::{Map, Value};

use crate::density::{CompiledNoiseSettings, DensityCompiler, DensityPos};
use crate::noise::{Noise, NoiseStack};
use crate::random::{PositionalRandomFactory, Random, RandomSource};

/// A compiled material rule.
#[derive(Debug)]
pub enum MaterialRule {
    /// Returns one block state.
    Block(u16),
    /// Returns the first child result.
    Sequence(Vec<Arc<Self>>),
    /// Runs a child when its condition passes.
    Condition(Arc<MaterialCondition>, Arc<Self>),
    /// Badlands terracotta bands.
    Bandlands,
    /// Copper or iron ore-vein material selection.
    OreVein(OreVeinRule),
}

/// A compiled material condition.
#[derive(Debug)]
pub enum MaterialCondition {
    /// Stone depth from a floor or ceiling.
    StoneDepth {
        /// Fixed comparison offset.
        offset: i32,
        /// Whether generated surface depth participates.
        add_surface_depth: bool,
        /// Secondary-noise depth range.
        secondary_depth_range: i32,
        /// Floor or ceiling.
        surface_type: SurfaceType,
    },
    /// Water-height comparison.
    Water {
        /// Fixed comparison offset.
        offset: i32,
        /// Surface-depth multiplier.
        surface_depth_multiplier: i32,
        /// Whether stone depth participates.
        add_stone_depth: bool,
    },
    /// Y-anchor comparison.
    YAbove {
        /// Compared anchor.
        anchor: VerticalAnchor,
        /// Surface-depth multiplier.
        surface_depth_multiplier: i32,
        /// Whether stone depth participates.
        add_stone_depth: bool,
    },
    /// Random transition between Y anchors.
    VerticalGradient {
        /// Positional random factory identifier.
        random_name: String,
        /// Always true at or below this anchor.
        true_at_and_below: VerticalAnchor,
        /// Always false at or above this anchor.
        false_at_and_above: VerticalAnchor,
    },
    /// Current biome membership.
    Biome(Vec<u32>),
    /// Named noise interval.
    NoiseThreshold {
        /// Noise registry identifier.
        noise: String,
        /// Inclusive minimum.
        min_threshold: f64,
        /// Inclusive maximum.
        max_threshold: f64,
        /// Whether Y participates in sampling.
        is_3d: bool,
    },
    /// Logical negation.
    Not(Arc<Self>),
    /// Surface hole state.
    Hole,
    /// Steep terrain state.
    Steep,
    /// Above preliminary surface state.
    AbovePreliminarySurface,
}

/// Floor/ceiling side used by stone depth.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurfaceType {
    /// Floor.
    Floor,
    /// Ceiling.
    Ceiling,
}

/// Dimension-relative vertical anchor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerticalAnchor {
    /// Absolute block Y.
    Absolute(i32),
    /// Offset above the dimension bottom.
    AboveBottom(i32),
    /// Offset below the dimension top.
    BelowTop(i32),
}

/// Compiled ore-vein fields.
#[derive(Debug, Clone)]
pub struct OreVeinRule {
    /// Vein density function.
    pub density: String,
    /// Richness density function.
    pub richness: String,
    /// Gap density function.
    pub filler_gap: String,
    /// Ore block state.
    pub ore_block: u16,
    /// Raw ore block state.
    pub raw_ore_block: u16,
    /// Filler block state.
    pub filler_block: u16,
    /// Chance of a raw ore block.
    pub raw_ore_chance: f32,
}

/// Material compilation failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaterialError(String);

impl fmt::Display for MaterialError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for MaterialError {}

/// Seed-bound compiler for named and inline material trees.
#[derive(Debug)]
pub struct MaterialCompiler {
    seed: i64,
    rules: HashMap<String, Arc<MaterialRule>>,
    conditions: HashMap<String, Arc<MaterialCondition>>,
    active_rules: HashSet<String>,
    active_conditions: HashSet<String>,
}

/// Surface construction failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SurfaceError(String);

impl fmt::Display for SurfaceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for SurfaceError {}

/// Seed-bound 26.3 surface rule evaluator.
#[derive(Debug, Clone)]
pub struct SurfaceGenerator<'a> {
    settings: &'a CompiledNoiseSettings,
    rule: Arc<MaterialRule>,
    noises: HashMap<String, Arc<NoiseStack>>,
    positional: PositionalRandomFactory,
    random_factories: HashMap<String, PositionalRandomFactory>,
    biome_zoom_seed: i64,
    clay_bands: Vec<u16>,
    eroded_badlands: u32,
    frozen_ocean: u32,
    deep_frozen_ocean: u32,
    resolver: Option<BiomeResolver<'a>>,
}

/// A noise-biome lookup for cells outside the chunk being surfaced.
#[derive(Clone, Copy)]
struct BiomeResolver<'a>(&'a (dyn Fn(i32, i32, i32) -> u32 + Sync));

impl std::fmt::Debug for BiomeResolver<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("BiomeResolver")
    }
}

#[derive(Debug, Clone, Copy)]
struct MaterialContext {
    x: i32,
    y: i32,
    z: i32,
    min_y: i32,
    height: i32,
    surface_depth: i32,
    surface_secondary: f64,
    min_surface_level: i32,
    stone_depth_above: i32,
    stone_depth_below: i32,
    water_height: i32,
    gradient_x: i32,
    gradient_z: i32,
    biome: u32,
}

impl MaterialCompiler {
    /// Creates a compiler for one world seed.
    pub fn new(seed: i64) -> Self {
        Self {
            seed,
            rules: HashMap::new(),
            conditions: HashMap::new(),
            active_rules: HashSet::new(),
            active_conditions: HashSet::new(),
        }
    }

    /// World seed retained for evaluator positional factories.
    pub const fn seed(&self) -> i64 {
        self.seed
    }

    /// Compiles one named material rule.
    pub fn compile_rule(&mut self, id: &str) -> Result<Arc<MaterialRule>, MaterialError> {
        if let Some(rule) = self.rules.get(id) {
            return Ok(Arc::clone(rule));
        }
        if !self.active_rules.insert(id.to_owned()) {
            return Err(error(format!("cyclic material rule reference '{id}'")));
        }
        let source = worldgen::material_rule(id)
            .ok_or_else(|| error(format!("unknown material rule '{id}'")))?;
        let value: Value = serde_json::from_str(source)
            .map_err(|cause| error(format!("{id}: invalid JSON: {cause}")))?;
        let result = self.rule(&value);
        self.active_rules.remove(id);
        let rule = result?;
        self.rules.insert(id.to_owned(), Arc::clone(&rule));
        Ok(rule)
    }

    /// Compiles one named material condition.
    pub fn compile_condition(&mut self, id: &str) -> Result<Arc<MaterialCondition>, MaterialError> {
        if let Some(condition) = self.conditions.get(id) {
            return Ok(Arc::clone(condition));
        }
        if !self.active_conditions.insert(id.to_owned()) {
            return Err(error(format!("cyclic material condition reference '{id}'")));
        }
        let source = worldgen::material_condition(id)
            .ok_or_else(|| error(format!("unknown material condition '{id}'")))?;
        let value: Value = serde_json::from_str(source)
            .map_err(|cause| error(format!("{id}: invalid JSON: {cause}")))?;
        let result = self.condition(&value);
        self.active_conditions.remove(id);
        let condition = result?;
        self.conditions
            .insert(id.to_owned(), Arc::clone(&condition));
        Ok(condition)
    }

    fn rule(&mut self, value: &Value) -> Result<Arc<MaterialRule>, MaterialError> {
        if let Some(reference) = value.as_str() {
            return self.compile_rule(reference);
        }
        let object = object(value, "material rule")?;
        let rule = match string(object, "type")? {
            "minecraft:block" => MaterialRule::Block(block(object, "result_state")?),
            "minecraft:sequence" => MaterialRule::Sequence(
                array(object, "sequence")?
                    .iter()
                    .map(|child| self.rule(child))
                    .collect::<Result<_, _>>()?,
            ),
            "minecraft:condition" => MaterialRule::Condition(
                self.condition(field(object, "if_true")?)?,
                self.rule(field(object, "then_run")?)?,
            ),
            "minecraft:bandlands" => MaterialRule::Bandlands,
            "minecraft:ore_vein" => MaterialRule::OreVein(OreVeinRule {
                density: string(object, "density")?.to_owned(),
                richness: string(object, "richness")?.to_owned(),
                filler_gap: string(object, "filler_gap")?.to_owned(),
                ore_block: block(object, "ore_block")?,
                raw_ore_block: block(object, "raw_ore_block")?,
                filler_block: block(object, "filler_block")?,
                raw_ore_chance: float(object, "raw_ore_chance")?,
            }),
            kind => return Err(error(format!("unsupported material rule type '{kind}'"))),
        };
        Ok(Arc::new(rule))
    }

    #[allow(
        clippy::too_many_lines,
        reason = "the exhaustive dispatcher mirrors the finite 26.3 material condition codec"
    )]
    fn condition(&mut self, value: &Value) -> Result<Arc<MaterialCondition>, MaterialError> {
        if let Some(reference) = value.as_str() {
            return self.compile_condition(reference);
        }
        let object = object(value, "material condition")?;
        let condition = match string(object, "type")? {
            "minecraft:stone_depth" => MaterialCondition::StoneDepth {
                offset: integer(object, "offset")?,
                add_surface_depth: boolean(object, "add_surface_depth")?,
                secondary_depth_range: integer(object, "secondary_depth_range")?,
                surface_type: match string(object, "surface_type")? {
                    "floor" => SurfaceType::Floor,
                    "ceiling" => SurfaceType::Ceiling,
                    value => return Err(error(format!("unknown surface type '{value}'"))),
                },
            },
            "minecraft:water" => MaterialCondition::Water {
                offset: integer(object, "offset")?,
                surface_depth_multiplier: integer(object, "surface_depth_multiplier")?,
                add_stone_depth: boolean(object, "add_stone_depth")?,
            },
            "minecraft:y_above" => MaterialCondition::YAbove {
                anchor: vertical_anchor(field(object, "anchor")?)?,
                surface_depth_multiplier: integer(object, "surface_depth_multiplier")?,
                add_stone_depth: boolean(object, "add_stone_depth")?,
            },
            "minecraft:vertical_gradient" => MaterialCondition::VerticalGradient {
                random_name: string(object, "random_name")?.to_owned(),
                true_at_and_below: vertical_anchor(field(object, "true_at_and_below")?)?,
                false_at_and_above: vertical_anchor(field(object, "false_at_and_above")?)?,
            },
            "minecraft:biome" => {
                let value = field(object, "biome_is")?;
                let names = if let Some(name) = value.as_str() {
                    vec![name]
                } else {
                    array_value(value, "biome_is")?
                        .iter()
                        .map(|value| {
                            value
                                .as_str()
                                .ok_or_else(|| error("biome name must be a string"))
                        })
                        .collect::<Result<Vec<_>, _>>()?
                };
                let biomes = registry::synced_registry("minecraft:worldgen/biome")
                    .ok_or_else(|| error("missing biome registry"))?;
                MaterialCondition::Biome(
                    names
                        .into_iter()
                        .map(|name| {
                            biomes
                                .id_of(name)
                                .ok_or_else(|| error(format!("unknown biome '{name}'")))
                        })
                        .collect::<Result<_, _>>()?,
                )
            }
            "minecraft:noise_threshold" => MaterialCondition::NoiseThreshold {
                noise: string(object, "noise")?.to_owned(),
                min_threshold: number(object, "min_threshold")?,
                max_threshold: number(object, "max_threshold")?,
                is_3d: optional_boolean(object, "is_3d")?.unwrap_or(false),
            },
            "minecraft:not" => MaterialCondition::Not(self.condition(field(object, "invert")?)?),
            "minecraft:hole" => MaterialCondition::Hole,
            "minecraft:steep" => MaterialCondition::Steep,
            "minecraft:above_preliminary_surface" => MaterialCondition::AbovePreliminarySurface,
            kind => {
                return Err(error(format!(
                    "unsupported material condition type '{kind}'"
                )));
            }
        };
        Ok(Arc::new(condition))
    }
}

#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "surface traversal retains the fixed vanilla column-state and extension shapes"
)]
impl<'a> SurfaceGenerator<'a> {
    /// Compiles one settings material rule and every normal noise it references.
    pub fn new(
        seed: i64,
        rule_id: &str,
        settings: &'a CompiledNoiseSettings,
    ) -> Result<Self, SurfaceError> {
        let mut compiler = MaterialCompiler::new(seed);
        let rule = compiler
            .compile_rule(rule_id)
            .map_err(|cause| SurfaceError(cause.to_string()))?;
        let density_compiler = DensityCompiler::new(seed);
        let mut noise_ids = HashSet::from([
            "minecraft:surface".to_owned(),
            "minecraft:surface_secondary".to_owned(),
            "minecraft:clay_bands_offset".to_owned(),
            "minecraft:badlands_pillar".to_owned(),
            "minecraft:badlands_pillar_roof".to_owned(),
            "minecraft:badlands_surface".to_owned(),
            "minecraft:iceberg_pillar".to_owned(),
            "minecraft:iceberg_pillar_roof".to_owned(),
            "minecraft:iceberg_surface".to_owned(),
        ]);
        collect_noise_ids(&rule, &mut noise_ids);
        let mut noises = HashMap::new();
        for id in noise_ids {
            let noise = density_compiler
                .compile_noise(&id, settings.legacy_random_source())
                .map_err(|cause| SurfaceError(cause.to_string()))?;
            noises.insert(id, noise);
        }

        let mut root = if settings.legacy_random_source() {
            Random::legacy(seed)
        } else {
            Random::xoroshiro(seed)
        };
        let positional = root.fork_positional();
        let mut random_names = HashSet::from(["minecraft:ore".to_owned()]);
        collect_random_names(&rule, &mut random_names);
        let random_factories = random_names
            .into_iter()
            .map(|name| {
                let mut random = positional.from_hash_of(&name);
                (name, random.fork_positional())
            })
            .collect();
        let mut clay_random = positional.from_hash_of("minecraft:clay_bands");
        let clay_bands = generate_bands(&mut clay_random)?;
        let biomes = registry::synced_registry("minecraft:worldgen/biome")
            .ok_or_else(|| SurfaceError("missing biome registry".to_owned()))?;

        Ok(Self {
            settings,
            rule,
            noises,
            positional,
            random_factories,
            biome_zoom_seed: hashed_seed(seed),
            clay_bands,
            eroded_badlands: required_registry_id(biomes, "minecraft:eroded_badlands")?,
            frozen_ocean: required_registry_id(biomes, "minecraft:frozen_ocean")?,
            deep_frozen_ocean: required_registry_id(biomes, "minecraft:deep_frozen_ocean")?,
            resolver: None,
        })
    }

    /// Reads the noise biomes of neighbouring chunks from `resolver` (quart coordinates), as
    /// the vanilla pipeline does through its region: the zoom at a chunk's edge columns can
    /// pick a cell of the next chunk. Without it, cells outside the chunk wrap into it.
    #[must_use]
    pub fn with_biome_resolver(
        mut self,
        resolver: &'a (dyn Fn(i32, i32, i32) -> u32 + Sync),
    ) -> Self {
        self.resolver = Some(BiomeResolver(resolver));
        self
    }

    /// Applies the complete material tree to a base-noise chunk.
    pub fn apply(&self, chunk: &mut Chunk) {
        let min_y = chunk.min_y().max(self.settings.min_y());
        let max_y = (chunk.min_y() + i32::try_from(chunk.height()).unwrap_or(0))
            .min(self.settings.min_y() + self.settings.height());

        for x in 0..16 {
            for z in 0..16 {
                let world_x = chunk.pos().x * 16 + i32::try_from(x).unwrap_or(0);
                let world_z = chunk.pos().z * 16 + i32::try_from(z).unwrap_or(0);
                let starting_height = column_height(chunk, x, z, min_y, max_y);
                let surface_biome = self.block_biome(chunk, world_x, starting_height, world_z);
                if surface_biome == self.eroded_badlands {
                    self.eroded_badlands_extension(
                        chunk,
                        x,
                        z,
                        world_x,
                        world_z,
                        starting_height,
                        min_y,
                        max_y,
                    );
                }
                let height = column_height(chunk, x, z, min_y, max_y);
                let gradient_x = column_height(chunk, x.min(14) + 1, z, min_y, max_y)
                    - column_height(chunk, x.saturating_sub(1), z, min_y, max_y);
                let gradient_z = column_height(chunk, x, z.min(14) + 1, min_y, max_y)
                    - column_height(chunk, x, z.saturating_sub(1), min_y, max_y);
                let surface_depth = self.surface_depth(world_x, world_z);
                let surface_secondary = f64::from(self.noise("minecraft:surface_secondary").get(
                    f64::from(world_x),
                    0.0,
                    f64::from(world_z),
                ));
                let preliminary = self
                    .settings
                    .router()
                    .chunk_surface_level(DensityPos::new(world_x, 0, world_z));
                #[allow(
                    clippy::cast_possible_truncation,
                    reason = "Java Mth.floor narrows the bounded preliminary surface"
                )]
                let min_surface_level = preliminary.floor() as i32 + surface_depth - 8;

                let mut stone_depth_above = 0;
                let mut water_height = i32::MIN;
                let mut next_ceiling_stone_y = i32::MAX;
                for y in (min_y..=height).rev() {
                    let old = chunk.block(x, y, z);
                    if blocks::is_air(old) {
                        stone_depth_above = 0;
                        water_height = i32::MIN;
                        continue;
                    }
                    if blocks::has_fluid(old) {
                        if water_height == i32::MIN {
                            water_height = y + 1;
                        }
                        continue;
                    }

                    if next_ceiling_stone_y >= y {
                        next_ceiling_stone_y = i32::MIN / 2;
                        for lookahead_y in ((min_y - 1)..y).rev() {
                            let next = if lookahead_y < min_y {
                                0
                            } else {
                                chunk.block(x, lookahead_y, z)
                            };
                            if blocks::is_air(next) || blocks::has_fluid(next) {
                                next_ceiling_stone_y = lookahead_y + 1;
                                break;
                            }
                        }
                    }
                    stone_depth_above += 1;
                    let context = MaterialContext {
                        x: world_x,
                        y,
                        z: world_z,
                        min_y,
                        height: max_y - min_y,
                        surface_depth,
                        surface_secondary,
                        min_surface_level,
                        stone_depth_above,
                        stone_depth_below: y - next_ceiling_stone_y + 1,
                        water_height,
                        gradient_x,
                        gradient_z,
                        biome: self.block_biome(chunk, world_x, y, world_z),
                    };
                    if let Some(state) = self.evaluate_rule(&self.rule, &context) {
                        chunk.set_block(x, y, z, state);
                        // Surface fluids (swamp water) settle once the chunk is complete.
                        if blocks::has_fluid(state) {
                            chunk.mark_post_processing(x, y, z);
                        }
                    }
                }
                if surface_biome == self.frozen_ocean || surface_biome == self.deep_frozen_ocean {
                    self.frozen_ocean_extension(
                        chunk,
                        x,
                        z,
                        world_x,
                        world_z,
                        starting_height,
                        min_surface_level,
                        min_y,
                        max_y,
                        surface_biome,
                    );
                }
            }
        }
        chunk.prime_heightmaps(&HeightmapKind::FINAL);
        chunk.fill_simple_light(true);
    }

    /// Re-evaluates the material exposed below a carved grass or mycelium block.
    pub fn top_material(
        &self,
        chunk: &Chunk,
        x: usize,
        y: i32,
        z: usize,
        under_fluid: bool,
    ) -> Option<u16> {
        let min_y = chunk.min_y().max(self.settings.min_y());
        let max_y = (chunk.min_y() + i32::try_from(chunk.height()).unwrap_or(0))
            .min(self.settings.min_y() + self.settings.height());
        let world_x = chunk.pos().x * 16 + i32::try_from(x).unwrap_or(0);
        let world_z = chunk.pos().z * 16 + i32::try_from(z).unwrap_or(0);
        let surface_depth = self.surface_depth(world_x, world_z);
        let preliminary = self
            .settings
            .router()
            .chunk_surface_level(DensityPos::new(world_x, 0, world_z));
        #[allow(
            clippy::cast_possible_truncation,
            reason = "Java Mth.floor narrows the bounded preliminary surface"
        )]
        let min_surface_level = preliminary.floor() as i32 + surface_depth - 8;
        let context = MaterialContext {
            x: world_x,
            y,
            z: world_z,
            min_y,
            height: max_y - min_y,
            surface_depth,
            surface_secondary: f64::from(self.noise("minecraft:surface_secondary").get(
                f64::from(world_x),
                0.0,
                f64::from(world_z),
            )),
            min_surface_level,
            stone_depth_above: 1,
            stone_depth_below: 1,
            water_height: if under_fluid { y + 1 } else { i32::MIN },
            gradient_x: column_height(chunk, x.min(14) + 1, z, min_y, max_y)
                - column_height(chunk, x.saturating_sub(1), z, min_y, max_y),
            gradient_z: column_height(chunk, x, z.min(14) + 1, min_y, max_y)
                - column_height(chunk, x, z.saturating_sub(1), min_y, max_y),
            biome: self.block_biome(chunk, world_x, y, world_z),
        };
        self.evaluate_rule(&self.rule, &context)
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "the bounded extension heights intentionally use Java numeric narrowing"
    )]
    fn eroded_badlands_extension(
        &self,
        chunk: &mut Chunk,
        x: usize,
        z: usize,
        world_x: i32,
        world_z: i32,
        height: i32,
        min_y: i32,
        max_y: i32,
    ) {
        let pillar_buffer = (f64::from(self.noise("minecraft:badlands_surface").get(
            f64::from(world_x),
            0.0,
            f64::from(world_z),
        )) * 8.25)
            .abs()
            .min(
                // A float noise times a float constant: the product is a float.
                f64::from(
                    self.noise("minecraft:badlands_pillar").get(
                        f64::from(world_x) * 0.2,
                        0.0,
                        f64::from(world_z) * 0.2,
                    ) * 15.0,
                ),
            );
        if pillar_buffer <= 0.0 {
            return;
        }
        let pillar_floor = (f64::from(self.noise("minecraft:badlands_pillar_roof").get(
            f64::from(world_x) * 0.75,
            0.0,
            f64::from(world_z) * 0.75,
        )) * 1.5)
            .abs();
        let start_y = (64.0
            + (pillar_buffer * pillar_buffer * 2.5).min((pillar_floor * 50.0).ceil() + 24.0))
        .floor() as i32;
        if height > start_y || start_y >= max_y {
            return;
        }
        let stone = blocks::default_state(self.settings.default_block()).unwrap_or(0);
        let water = blocks::default_state("minecraft:water").unwrap_or(0);
        for y in (min_y..=start_y).rev() {
            let old = chunk.block(x, y, z);
            if old == stone {
                break;
            }
            if old == water {
                return;
            }
        }
        for y in (min_y..=start_y).rev() {
            if !blocks::is_air(chunk.block(x, y, z)) {
                break;
            }
            chunk.set_block(x, y, z, stone);
        }
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "the bounded iceberg heights intentionally use Java numeric narrowing"
    )]
    fn frozen_ocean_extension(
        &self,
        chunk: &mut Chunk,
        x: usize,
        z: usize,
        world_x: i32,
        world_z: i32,
        height: i32,
        min_surface_level: i32,
        min_y: i32,
        max_y: i32,
        surface_biome: u32,
    ) {
        let iceberg = (f64::from(self.noise("minecraft:iceberg_surface").get(
            f64::from(world_x),
            0.0,
            f64::from(world_z),
        )) * 8.25)
            .abs()
            .min(
                // A float noise times a float constant: the product is a float.
                f64::from(
                    self.noise("minecraft:iceberg_pillar").get(
                        f64::from(world_x) * 1.28,
                        0.0,
                        f64::from(world_z) * 1.28,
                    ) * 15.0,
                ),
            );
        if iceberg <= 1.8 {
            return;
        }
        let roof = (f64::from(self.noise("minecraft:iceberg_pillar_roof").get(
            f64::from(world_x) * 1.17,
            0.0,
            f64::from(world_z) * 1.17,
        )) * 1.5)
            .abs();
        let mut top = (iceberg * iceberg * 1.2).min((roof * 40.0).ceil() + 14.0);
        let temperature = climate::height_adjusted_temperature(
            climate::climate(surface_biome),
            BlockPos::new(world_x, self.settings.sea_level(), world_z),
            self.settings.sea_level(),
        );
        if temperature > 0.1 {
            top -= 2.0;
        }
        if top <= 2.0 {
            return;
        }
        let bottom = f64::from(self.settings.sea_level()) - top - 7.0;
        top += f64::from(self.settings.sea_level());
        let mut random = self.positional.at(world_x, 0, world_z);
        let max_snow_depth = 2 + random.next_int_bounded(4);
        let min_snow_height = self.settings.sea_level() + 18 + random.next_int_bounded(10);
        let mut snow_depth = 0;
        let snow = blocks::default_state("minecraft:snow_block").unwrap_or(0);
        let packed_ice = blocks::default_state("minecraft:packed_ice").unwrap_or(0);
        let water = blocks::default_state("minecraft:water").unwrap_or(0);
        let start = height.max(top as i32 + 1).min(max_y - 1);
        for y in (min_surface_level.max(min_y)..=start).rev() {
            let old = chunk.block(x, y, z);
            let replace_air = blocks::is_air(old) && y < top as i32 && random.next_double() > 0.01;
            let replace_water = old == water
                && y > bottom as i32
                && y < self.settings.sea_level()
                && random.next_double() > 0.15;
            if replace_air || replace_water {
                if snow_depth <= max_snow_depth && y > min_snow_height {
                    chunk.set_block(x, y, z, snow);
                    snow_depth += 1;
                } else {
                    chunk.set_block(x, y, z, packed_ice);
                }
            }
        }
    }

    fn band(&self, x: i32, y: i32, z: i32) -> u16 {
        let sample = self
            .noise("minecraft:clay_bands_offset")
            .get(f64::from(x), 0.0, f64::from(z))
            * 4.0;
        #[allow(
            clippy::cast_possible_truncation,
            reason = "Java Math.round narrows a bounded clay-band offset"
        )]
        let offset = (sample + 0.5).floor() as i32;
        let index = (y + offset + 192).rem_euclid(192);
        self.clay_bands[usize::try_from(index).unwrap_or(0)]
    }

    fn surface_depth(&self, x: i32, z: i32) -> i32 {
        let noise = f64::from(
            self.noise("minecraft:surface")
                .get(f64::from(x), 0.0, f64::from(z)),
        );
        let random = self.positional.at(x, 0, z).next_double();
        #[allow(
            clippy::cast_possible_truncation,
            reason = "Java double-to-int narrowing truncates the bounded surface depth"
        )]
        {
            (noise * 2.75 + 3.0 + random * 0.25) as i32
        }
    }

    fn evaluate_rule(&self, rule: &MaterialRule, context: &MaterialContext) -> Option<u16> {
        match rule {
            MaterialRule::Block(state) => Some(*state),
            MaterialRule::Sequence(rules) => rules
                .iter()
                .find_map(|rule| self.evaluate_rule(rule, context)),
            MaterialRule::Condition(condition, rule) => self
                .evaluate_condition(condition, context)
                .then(|| self.evaluate_rule(rule, context))
                .flatten(),
            MaterialRule::Bandlands => Some(self.band(context.x, context.y, context.z)),
            MaterialRule::OreVein(rule) => self.evaluate_ore_vein(rule, context),
        }
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::manual_midpoint,
        reason = "surface conditions retain Java numeric narrowing and operation order"
    )]
    fn evaluate_condition(&self, condition: &MaterialCondition, context: &MaterialContext) -> bool {
        match condition {
            MaterialCondition::StoneDepth {
                offset,
                add_surface_depth,
                secondary_depth_range,
                surface_type,
            } => {
                let stone_depth = match surface_type {
                    SurfaceType::Floor => context.stone_depth_above,
                    SurfaceType::Ceiling => context.stone_depth_below,
                };
                let surface_depth = i32::from(*add_surface_depth) * context.surface_depth;
                let secondary = if *secondary_depth_range == 0 {
                    0
                } else {
                    (((context.surface_secondary + 1.0) / 2.0) * f64::from(*secondary_depth_range))
                        as i32
                };
                stone_depth <= 1 + *offset + surface_depth + secondary
            }
            MaterialCondition::Water {
                offset,
                surface_depth_multiplier,
                add_stone_depth,
            } => {
                context.water_height == i32::MIN
                    || context.y + i32::from(*add_stone_depth) * context.stone_depth_above
                        >= context.water_height
                            + *offset
                            + context.surface_depth * *surface_depth_multiplier
            }
            MaterialCondition::YAbove {
                anchor,
                surface_depth_multiplier,
                add_stone_depth,
            } => {
                context.y + i32::from(*add_stone_depth) * context.stone_depth_above
                    >= resolve_anchor(*anchor, context)
                        + context.surface_depth * *surface_depth_multiplier
            }
            MaterialCondition::VerticalGradient {
                random_name,
                true_at_and_below,
                false_at_and_above,
            } => {
                let lower = resolve_anchor(*true_at_and_below, context);
                let upper = resolve_anchor(*false_at_and_above, context);
                if context.y <= lower {
                    true
                } else if context.y >= upper {
                    false
                } else {
                    let probability =
                        (f64::from(upper - context.y) / f64::from(upper - lower)) as f32;
                    self.random_factory(random_name)
                        .at(context.x, context.y, context.z)
                        .next_float()
                        < probability
                }
            }
            MaterialCondition::Biome(biomes) => biomes.contains(&context.biome),
            MaterialCondition::NoiseThreshold {
                noise,
                min_threshold,
                max_threshold,
                is_3d,
            } => {
                let y = if *is_3d { context.y } else { 0 };
                let value = f64::from(self.noise(noise).get(
                    f64::from(context.x),
                    f64::from(y),
                    f64::from(context.z),
                ));
                value >= *min_threshold && value <= *max_threshold
            }
            MaterialCondition::Not(condition) => !self.evaluate_condition(condition, context),
            MaterialCondition::Hole => context.surface_depth <= 0,
            MaterialCondition::Steep => context.gradient_x <= -4 || context.gradient_z >= 4,
            MaterialCondition::AbovePreliminarySurface => context.y >= context.min_surface_level,
        }
    }

    fn evaluate_ore_vein(&self, rule: &OreVeinRule, context: &MaterialContext) -> Option<u16> {
        let pos = DensityPos::new(context.x, context.y, context.z);
        let density = self.settings.router().sample_density(&rule.density, pos)?;
        if density <= 0.0 {
            return None;
        }
        let mut random = self
            .random_factory("minecraft:ore")
            .at(context.x, context.y, context.z);
        if random.next_float() > density {
            return None;
        }
        let richness = self.settings.router().sample_density(&rule.richness, pos)?;
        let gap = self
            .settings
            .router()
            .sample_density(&rule.filler_gap, pos)?;
        if random.next_float() < richness && gap < 0.0 {
            Some(if random.next_float() < rule.raw_ore_chance {
                rule.raw_ore_block
            } else {
                rule.ore_block
            })
        } else {
            Some(rule.filler_block)
        }
    }

    fn block_biome(&self, chunk: &Chunk, x: i32, y: i32, z: i32) -> u32 {
        let (quart_x, quart_y, quart_z) = zoomed_cell(self.biome_zoom_seed, x, y, z);
        let min_quart_y = chunk.min_section_y() * 4;
        let max_quart_y = min_quart_y + i32::try_from(chunk.sections().len() * 4).unwrap_or(0) - 1;
        let quart_y = quart_y.clamp(min_quart_y, max_quart_y);
        if let Some(resolver) = self.resolver {
            let pos = chunk.pos();
            if quart_x >> 2 != pos.x || quart_z >> 2 != pos.z {
                return (resolver.0)(quart_x, quart_y, quart_z);
            }
        }
        let section = usize::try_from((quart_y >> 2) - chunk.min_section_y()).unwrap_or(0);
        let local_x = usize::try_from(quart_x & 3).unwrap_or(0);
        let local_y = usize::try_from(quart_y & 3).unwrap_or(0);
        let local_z = usize::try_from(quart_z & 3).unwrap_or(0);
        chunk.sections()[section]
            .biomes()
            .get(ContainerKind::Biomes.index(local_x, local_y, local_z))
    }

    fn noise(&self, id: &str) -> &NoiseStack {
        self.noises
            .get(id)
            .unwrap_or_else(|| panic!("compiled material noise '{id}'"))
    }

    fn random_factory(&self, id: &str) -> &PositionalRandomFactory {
        self.random_factories
            .get(id)
            .unwrap_or_else(|| panic!("compiled positional random factory '{id}'"))
    }
}

fn resolve_anchor(anchor: VerticalAnchor, context: &MaterialContext) -> i32 {
    match anchor {
        VerticalAnchor::Absolute(y) => y,
        VerticalAnchor::AboveBottom(offset) => context.min_y + offset,
        VerticalAnchor::BelowTop(offset) => context.min_y + context.height - 1 - offset,
    }
}

fn collect_noise_ids(rule: &MaterialRule, ids: &mut HashSet<String>) {
    match rule {
        MaterialRule::Sequence(rules) => {
            for rule in rules {
                collect_noise_ids(rule, ids);
            }
        }
        MaterialRule::Condition(condition, rule) => {
            collect_condition_noise_ids(condition, ids);
            collect_noise_ids(rule, ids);
        }
        MaterialRule::Block(_) | MaterialRule::Bandlands | MaterialRule::OreVein(_) => {}
    }
}

fn collect_condition_noise_ids(condition: &MaterialCondition, ids: &mut HashSet<String>) {
    match condition {
        MaterialCondition::NoiseThreshold { noise, .. } => {
            ids.insert(noise.clone());
        }
        MaterialCondition::Not(condition) => collect_condition_noise_ids(condition, ids),
        MaterialCondition::StoneDepth { .. }
        | MaterialCondition::Water { .. }
        | MaterialCondition::YAbove { .. }
        | MaterialCondition::VerticalGradient { .. }
        | MaterialCondition::Biome(_)
        | MaterialCondition::Hole
        | MaterialCondition::Steep
        | MaterialCondition::AbovePreliminarySurface => {}
    }
}

fn collect_random_names(rule: &MaterialRule, names: &mut HashSet<String>) {
    match rule {
        MaterialRule::Sequence(rules) => {
            for rule in rules {
                collect_random_names(rule, names);
            }
        }
        MaterialRule::Condition(condition, rule) => {
            collect_condition_random_names(condition, names);
            collect_random_names(rule, names);
        }
        MaterialRule::Block(_) | MaterialRule::Bandlands | MaterialRule::OreVein(_) => {}
    }
}

fn collect_condition_random_names(condition: &MaterialCondition, names: &mut HashSet<String>) {
    match condition {
        MaterialCondition::VerticalGradient { random_name, .. } => {
            names.insert(random_name.clone());
        }
        MaterialCondition::Not(condition) => collect_condition_random_names(condition, names),
        MaterialCondition::StoneDepth { .. }
        | MaterialCondition::Water { .. }
        | MaterialCondition::YAbove { .. }
        | MaterialCondition::Biome(_)
        | MaterialCondition::NoiseThreshold { .. }
        | MaterialCondition::Hole
        | MaterialCondition::Steep
        | MaterialCondition::AbovePreliminarySurface => {}
    }
}

fn column_height(chunk: &Chunk, x: usize, z: usize, min_y: i32, max_y: i32) -> i32 {
    (min_y..max_y)
        .rev()
        .find(|y| !blocks::is_air(chunk.block(x, *y, z)))
        .map_or(min_y, |y| y + 1)
}

fn required_registry_id(
    registry: &plank_data::registry::Registry,
    name: &str,
) -> Result<u32, SurfaceError> {
    registry
        .id_of(name)
        .ok_or_else(|| SurfaceError(format!("unknown biome '{name}'")))
}

fn generate_bands(random: &mut Random) -> Result<Vec<u16>, SurfaceError> {
    let terracotta = required_block("minecraft:terracotta")?;
    let orange = required_block("minecraft:orange_terracotta")?;
    let yellow = required_block("minecraft:yellow_terracotta")?;
    let brown = required_block("minecraft:brown_terracotta")?;
    let red = required_block("minecraft:red_terracotta")?;
    let white = required_block("minecraft:white_terracotta")?;
    let light_gray = required_block("minecraft:light_gray_terracotta")?;
    let mut bands = vec![terracotta; 192];
    let mut index = 0usize;
    while index < bands.len() {
        index += usize::try_from(random.next_int_bounded(5) + 1).unwrap_or(0);
        if index < bands.len() {
            bands[index] = orange;
        }
        index += 1;
    }
    make_bands(random, &mut bands, 1, yellow);
    make_bands(random, &mut bands, 2, brown);
    make_bands(random, &mut bands, 1, red);
    let white_count = 9 + random.next_int_bounded(7);
    let mut made = 0;
    let mut start = 0usize;
    while made < white_count && start < bands.len() {
        bands[start] = white;
        if start > 1 && random.next_boolean() {
            bands[start - 1] = light_gray;
        }
        if start + 1 < bands.len() && random.next_boolean() {
            bands[start + 1] = light_gray;
        }
        made += 1;
        start += usize::try_from(random.next_int_bounded(16) + 4).unwrap_or(0);
    }
    Ok(bands)
}

fn make_bands(random: &mut Random, bands: &mut [u16], base_width: usize, state: u16) {
    let count = 6 + random.next_int_bounded(10);
    for _ in 0..count {
        let width = base_width + usize::try_from(random.next_int_bounded(3)).unwrap_or(0);
        let start = usize::try_from(
            random.next_int_bounded(i32::try_from(bands.len()).unwrap_or(i32::MAX)),
        )
        .unwrap_or(0);
        for value in bands.iter_mut().skip(start).take(width) {
            *value = state;
        }
    }
}

fn required_block(name: &str) -> Result<u16, SurfaceError> {
    blocks::default_state(name).ok_or_else(|| SurfaceError(format!("unknown block '{name}'")))
}

fn error(message: impl Into<String>) -> MaterialError {
    MaterialError(message.into())
}

fn object<'a>(value: &'a Value, label: &str) -> Result<&'a Map<String, Value>, MaterialError> {
    value
        .as_object()
        .ok_or_else(|| error(format!("{label} must be an object or reference")))
}

fn field<'a>(object: &'a Map<String, Value>, name: &str) -> Result<&'a Value, MaterialError> {
    object
        .get(name)
        .ok_or_else(|| error(format!("missing material field '{name}'")))
}

fn string<'a>(object: &'a Map<String, Value>, name: &str) -> Result<&'a str, MaterialError> {
    field(object, name)?
        .as_str()
        .ok_or_else(|| error(format!("material field '{name}' must be a string")))
}

fn array<'a>(object: &'a Map<String, Value>, name: &str) -> Result<&'a [Value], MaterialError> {
    array_value(field(object, name)?, name)
}

fn array_value<'a>(value: &'a Value, name: &str) -> Result<&'a [Value], MaterialError> {
    value
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| error(format!("material field '{name}' must be an array")))
}

fn boolean(object: &Map<String, Value>, name: &str) -> Result<bool, MaterialError> {
    field(object, name)?
        .as_bool()
        .ok_or_else(|| error(format!("material field '{name}' must be a boolean")))
}

fn optional_boolean(
    object: &Map<String, Value>,
    name: &str,
) -> Result<Option<bool>, MaterialError> {
    object
        .get(name)
        .map(|value| {
            value
                .as_bool()
                .ok_or_else(|| error(format!("material field '{name}' must be a boolean")))
        })
        .transpose()
}

fn integer(object: &Map<String, Value>, name: &str) -> Result<i32, MaterialError> {
    field(object, name)?
        .as_i64()
        .and_then(|value| i32::try_from(value).ok())
        .ok_or_else(|| error(format!("material field '{name}' must be a 32-bit integer")))
}

fn number(object: &Map<String, Value>, name: &str) -> Result<f64, MaterialError> {
    field(object, name)?
        .as_f64()
        .ok_or_else(|| error(format!("material field '{name}' must be a number")))
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "the material codec narrows this bounded JSON number to Java float"
)]
fn float(object: &Map<String, Value>, name: &str) -> Result<f32, MaterialError> {
    number(object, name).map(|value| value as f32)
}

fn block(object: &Map<String, Value>, name: &str) -> Result<u16, MaterialError> {
    let name = string(object, name)?;
    blocks::default_state(name).ok_or_else(|| error(format!("unknown block '{name}'")))
}

fn vertical_anchor(value: &Value) -> Result<VerticalAnchor, MaterialError> {
    let object = object(value, "vertical anchor")?;
    for (name, constructor) in [
        (
            "absolute",
            VerticalAnchor::Absolute as fn(i32) -> VerticalAnchor,
        ),
        ("above_bottom", VerticalAnchor::AboveBottom),
        ("below_top", VerticalAnchor::BelowTop),
    ] {
        if let Some(value) = object.get(name) {
            let value = value
                .as_i64()
                .and_then(|value| i32::try_from(value).ok())
                .ok_or_else(|| error("vertical anchor must be a 32-bit integer"))?;
            return Ok(constructor(value));
        }
    }
    Err(error("unknown vertical anchor"))
}
