//! Compilation of extracted 26.3 material rules and conditions.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

use plank_data::{blocks, registry, worldgen};
use plank_game::environment::{
    biome_zoom::{ColumnZoom, ZoomCache, hashed_seed},
    climate,
};
use plank_types::BlockPos;
use plank_world::block_flags::{FLUID, NOT_AIR};
use plank_world::{Chunk, ContainerKind, HeightmapKind};
use serde_json::{Map, Value};

use crate::carver::CarvingMask;
use crate::density::{
    ChunkNoise, CompiledNoiseSettings, DensityCompiler, DensityContext, DensityPos, DensityVolume,
    Fluid,
};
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

/// One step of a [`MaterialProgram`].
#[derive(Debug, Clone, Copy)]
enum Operation {
    /// Evaluates the condition; on false jumps past its child subtree.
    Condition { condition: usize, else_pc: usize },
    /// Returns the block state.
    Block(u16),
    /// Returns a badlands band of the current height.
    Bandlands,
    /// Evaluates ore vein `vein` (index into the program's veins); falls through when it
    /// does not apply.
    OreVein(usize),
}

/// The rule tree flattened into a linear program: a sequence is its children in a row, and a
/// condition's false branch jumps past its child, so evaluation is one loop over a slice
/// instead of a recursive walk of the tree. The steps visit exactly the rules the tree does,
/// in the same order, so conditions see the same state and draw the same randoms.
#[derive(Debug)]
struct MaterialProgram {
    ops: Vec<Operation>,
    conditions: Vec<Arc<MaterialCondition>>,
    /// The distinct ore vein rules, in first-seen order.
    veins: Vec<OreVeinRule>,
    /// The tree rule address of each vein and its slot in `veins`, so a repeated rule is
    /// sampled once.
    vein_slots: Vec<(usize, usize)>,
}

impl MaterialProgram {
    /// Flattens `rule` into a program.
    fn compile(rule: &MaterialRule) -> Self {
        let mut program = Self {
            ops: Vec::new(),
            conditions: Vec::new(),
            veins: Vec::new(),
            vein_slots: Vec::new(),
        };
        program.push(rule);
        program
    }

    fn push(&mut self, rule: &MaterialRule) {
        match rule {
            MaterialRule::Block(state) => self.ops.push(Operation::Block(*state)),
            MaterialRule::Sequence(rules) => {
                for rule in rules {
                    self.push(rule);
                }
            }
            MaterialRule::Condition(condition, rule) => {
                let index = self.conditions.len();
                self.conditions.push(Arc::clone(condition));
                let at = self.ops.len();
                self.ops.push(Operation::Condition {
                    condition: index,
                    else_pc: 0,
                });
                self.push(rule);
                let else_pc = self.ops.len();
                self.ops[at] = Operation::Condition {
                    condition: index,
                    else_pc,
                };
            }
            MaterialRule::Bandlands => self.ops.push(Operation::Bandlands),
            MaterialRule::OreVein(vein) => {
                let key = std::ptr::from_ref(vein) as usize;
                let slot = if let Some((_, slot)) = self
                    .vein_slots
                    .iter()
                    .find(|(existing, _)| *existing == key)
                {
                    *slot
                } else {
                    let slot = self.veins.len();
                    self.veins.push(vein.clone());
                    self.vein_slots.push((key, slot));
                    slot
                };
                self.ops.push(Operation::OreVein(slot));
            }
        }
    }

    /// The slot of `vein` when it is part of the program (the test reference evaluator).
    #[cfg(test)]
    fn slot_of(&self, vein: &OreVeinRule) -> Option<usize> {
        let key = std::ptr::from_ref(vein) as usize;
        self.vein_slots
            .iter()
            .find(|(existing, _)| *existing == key)
            .map(|(_, slot)| *slot)
    }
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
    Biome(BiomeMembership),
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

/// Membership test of a biome condition: one listed biome compares directly, several use
/// one bit per registry id.
#[derive(Debug, Clone)]
pub enum BiomeMembership {
    /// The condition lists exactly this biome.
    One(u32),
    /// One bit per biome id, set for the listed biomes.
    Many(Box<[u64]>),
}

impl BiomeMembership {
    /// Builds the membership of `ids`.
    fn new(ids: &[u32]) -> Self {
        if let [id] = ids {
            return Self::One(*id);
        }
        let words = ids
            .iter()
            .copied()
            .max()
            .map_or(0, |id| usize::try_from(id).unwrap_or(0) / 64 + 1);
        let mut bits = vec![0u64; words];
        for id in ids {
            let index = usize::try_from(*id).unwrap_or(0);
            bits[index / 64] |= 1 << (index % 64);
        }
        Self::Many(bits.into_boxed_slice())
    }

    /// Whether biome `id` is listed.
    fn contains(&self, id: u32) -> bool {
        match self {
            Self::One(only) => *only == id,
            Self::Many(bits) => {
                let index = usize::try_from(id).unwrap_or(usize::MAX);
                bits.get(index / 64)
                    .is_some_and(|word| word >> (index % 64) & 1 != 0)
            }
        }
    }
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

/// The density values a material rule pass reads (vanilla's `MaterialRuleContext` fields): the
/// preliminary surface over the pass's columns, sampled as one volume the first time a rule
/// needs it, and the ore vein densities and richness prefilled over the pass's volume when the
/// rules are compiled. Other positions are sampled on their own through the noise chunk.
struct MaterialSamples<'c, 'a> {
    noise: &'c ChunkNoise<'a>,
    program: &'c MaterialProgram,
    surface_volume: DensityVolume,
    surface: RefCell<Option<Vec<f32>>>,
    ore_volume: DensityVolume,
    ores: Vec<OreVeinSamples>,
}

/// The prefilled densities of one ore vein rule.
struct OreVeinSamples {
    /// The pass's volume cut above the highest row the density can be positive in: a prefix
    /// of it, so every prefilled value equals the full-volume one.
    density_volume: DensityVolume,
    /// Density over [`Self::density_volume`].
    density: Vec<f32>,
    /// Richness over [`Self::richness_volume`].
    richness: Vec<f32>,
    /// [`Self::density_volume`] cut above the highest row whose density is positive: rows
    /// above are only read when the density is positive, which cannot happen there.
    richness_volume: DensityVolume,
    /// The inclusive y interval outside which every prefilled density is non-positive
    /// (`None` when the density could not be prefilled); empty when no row has one.
    positive: Option<(i32, i32)>,
}

impl OreVeinSamples {
    /// Whether the vein cannot apply at block `y`: every density value of that row is
    /// non-positive, so the evaluator would return before drawing any random.
    fn cannot_apply(&self, volume: &DensityVolume, y: i32) -> bool {
        let Some((min_y, max_y)) = self.positive else {
            return false;
        };
        y >= volume.min_y() && y <= volume.max_y() && (y < min_y || y > max_y)
    }
}

// Test switch: when set, the ore vein extent shortcut is off, so a test can compare the
// fast pass with the plain evaluator.
#[cfg(test)]
thread_local! {
    static ORE_EXTENT_OFF: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

// Test-only: read the surface walk through `Chunk::block` instead of the per-column
// section cache, as the walk did before the cache, so a test can compare the two.
#[cfg(test)]
thread_local! {
    static BLOCK_WALK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The inclusive y interval of the rows of `density` (over `volume`, one block per step)
/// that hold a value above zero or a NaN; empty (`i32::MAX..=i32::MIN`) when none does.
/// `-0.0` counts as non-positive, like the evaluator's `value <= 0.0` test.
fn positive_y_extent(volume: &DensityVolume, density: &[f32]) -> (i32, i32) {
    let mut min_y = i32::MAX;
    let mut max_y = i32::MIN;
    let size_y = usize::try_from(volume.size_y()).unwrap_or(0);
    if size_y == 0 {
        return (min_y, max_y);
    }
    for column in density.chunks_exact(size_y) {
        if column.iter().all(|value| *value <= 0.0) {
            continue;
        }
        for (offset, value) in column.iter().enumerate() {
            if *value > 0.0 || value.is_nan() {
                let y = volume.min_y() + i32::try_from(offset).unwrap_or(0);
                min_y = min_y.min(y);
                max_y = max_y.max(y);
            }
        }
    }
    (min_y, max_y)
}

/// The density reads of a rule pass, as the rule evaluator sees them.
trait RuleSamples {
    /// `getMinSurfaceLevel` of column `(x, z)`.
    fn min_surface_level(&self, x: i32, z: i32, surface_depth: i32) -> i32;
    /// The density (or richness) of ore vein `vein` at `pos`.
    fn ore(&self, vein: usize, richness: bool, pos: DensityPos) -> Option<f32>;
    /// Whether ore vein `vein` cannot apply at block `y`, so its random draws are not
    /// reached (the density test would return first).
    fn ore_cannot_apply(&self, vein: usize, y: i32) -> bool;
    /// One named density function at `pos`.
    fn point(&self, name: &str, pos: DensityPos) -> Option<f32>;
}

impl<'c, 'a> MaterialSamples<'c, 'a> {
    /// The samples of a pass over `volume`; the program's ore vein rules are prefilled in
    /// slot order.
    fn new(noise: &'c ChunkNoise<'a>, program: &'c MaterialProgram, volume: DensityVolume) -> Self {
        let router = noise.settings().router();
        let mut ores: Vec<OreVeinSamples> = Vec::with_capacity(program.veins.len());
        for vein in &program.veins {
            let sampler = |name: &str| router.density_sampler(name);
            let density_sampler = sampler(&vein.density);
            // The density only needs the rows where it can be positive; the structural
            // extent is a superset, so the prefix keeps every value the pass can read.
            let structural = density_sampler.map_or((volume.min_y(), volume.max_y()), |sampler| {
                sampler.positive_y_extent((volume.min_y(), volume.max_y()))
            });
            let top = structural.1.max(volume.min_y() - 1);
            let density_volume = DensityVolume::new(
                [
                    volume.size_x(),
                    (top - volume.min_y() + 1).clamp(1, volume.size_y()),
                    volume.size_z(),
                ],
                [volume.min_x(), volume.min_y(), volume.min_z()],
            );
            let density = density_sampler.map_or_else(Vec::new, |sampler| {
                noise.sample_volume(sampler, &density_volume)
            });
            let positive = density_sampler.map(|_| {
                let (min_y, max_y) = positive_y_extent(&density_volume, &density);
                (min_y.max(structural.0), max_y.min(structural.1))
            });
            // The richness is only read where the density is positive, so sampling it over
            // the volume cut above that row is enough; a prefix of the volume keeps every
            // interpolated value identical.
            let top = positive.map_or(volume.max_y(), |(_, max_y)| max_y.max(volume.min_y()));
            let richness_volume = DensityVolume::new(
                [
                    volume.size_x(),
                    (top - volume.min_y() + 1).min(volume.size_y()),
                    volume.size_z(),
                ],
                [volume.min_x(), volume.min_y(), volume.min_z()],
            );
            let richness = sampler(&vein.richness).map_or_else(Vec::new, |sampler| {
                noise.sample_volume(sampler, &richness_volume)
            });
            ores.push(OreVeinSamples {
                density_volume,
                density,
                richness,
                richness_volume,
                positive,
            });
        }
        Self {
            noise,
            program,
            surface_volume: DensityVolume::new(
                [volume.size_x(), 1, volume.size_z()],
                [volume.min_x(), 0, volume.min_z()],
            ),
            surface: RefCell::new(None),
            ore_volume: volume,
            ores,
        }
    }
}

impl RuleSamples for MaterialSamples<'_, '_> {
    /// `getMinSurfaceLevel`: the floored preliminary surface plus the surface depth, minus 8.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "Java Mth.floor narrows the bounded preliminary surface"
    )]
    fn min_surface_level(&self, x: i32, z: i32, surface_depth: i32) -> i32 {
        let router = self.noise.settings().router();
        let preliminary = if let Some(index) = self.surface_volume.index_of_block(x, 0, z) {
            let mut surface = self.surface.borrow_mut();
            let buffer = surface.get_or_insert_with(|| {
                self.noise
                    .sample_volume(router.chunk_surface_sampler(), &self.surface_volume)
            });
            buffer[index]
        } else {
            self.noise
                .sample_value(router.chunk_surface_sampler(), DensityPos::new(x, 0, z))
        };
        preliminary.floor() as i32 + surface_depth - 8
    }

    /// The density (or richness) of ore vein `vein` at `pos`: the prefilled value inside the
    /// pass's volume, else a single sample.
    fn ore(&self, vein: usize, richness: bool, pos: DensityPos) -> Option<f32> {
        if let Some(ore) = self.ores.get(vein) {
            let volume = if richness {
                &ore.richness_volume
            } else {
                &ore.density_volume
            };
            if let Some(index) = volume.index_of_block(pos.x, pos.y, pos.z) {
                let buffer = if richness {
                    &ore.richness
                } else {
                    &ore.density
                };
                if let Some(value) = buffer.get(index) {
                    return Some(*value);
                }
            }
        }
        let rule = &self.program.veins[vein];
        let name = if richness {
            &rule.richness
        } else {
            &rule.density
        };
        self.point(name, pos)
    }

    fn ore_cannot_apply(&self, vein: usize, y: i32) -> bool {
        #[cfg(test)]
        if ORE_EXTENT_OFF.with(std::cell::Cell::get) {
            return false;
        }
        self.ores
            .get(vein)
            .is_some_and(|ore| ore.cannot_apply(&self.ore_volume, y))
    }

    /// One named density function sampled at `pos` through the noise chunk.
    fn point(&self, name: &str, pos: DensityPos) -> Option<f32> {
        let sampler = self.noise.settings().router().density_sampler(name)?;
        Some(self.noise.sample_value(sampler, pos))
    }
}

/// One row of [`ColumnBiomes`]: the biomes of the four (x, z) corners of a cell Y.
#[derive(Clone, Copy)]
struct BiomeRow {
    cell_y: i32,
    /// One bit per resolved corner.
    known: u8,
    values: [u32; 4],
}

/// The biome reads of one column: the zoom keeps picking the same few quart cells for many
/// blocks, so each cell's biome (a palette read, or a neighbouring chunk through the
/// resolver) is resolved once per column instead of once per block.
struct ColumnBiomes {
    parent_x: i32,
    parent_z: i32,
    rows: [BiomeRow; 32],
}

impl ColumnBiomes {
    fn new(x: i32, z: i32) -> Self {
        Self {
            parent_x: x.wrapping_sub(2) >> 2,
            parent_z: z.wrapping_sub(2) >> 2,
            rows: [BiomeRow {
                cell_y: i32::MIN,
                known: 0,
                values: [0; 4],
            }; 32],
        }
    }

    /// The biome of `quart` (already clamped to the chunk), resolving it once per corner.
    fn get(
        &mut self,
        (quart_x, quart_y, quart_z): (i32, i32, i32),
        resolve: impl FnOnce() -> u32,
    ) -> u32 {
        #[allow(clippy::cast_sign_loss, reason = "the slot is the low five bits")]
        let row = &mut self.rows[(quart_y & 31) as usize];
        if row.cell_y != quart_y {
            *row = BiomeRow {
                cell_y: quart_y,
                known: 0,
                values: [0; 4],
            };
        }
        let corner =
            usize::from(quart_x != self.parent_x) * 2 + usize::from(quart_z != self.parent_z);
        if row.known & (1 << corner) == 0 {
            row.values[corner] = resolve();
            row.known |= 1 << corner;
        }
        row.values[corner]
    }
}

/// The section-aligned top of a chunk's highest non-empty section (vanilla's
/// `getHighestFilledSectionIndex`), one below the chunk when all sections are empty.
fn highest_filled_y(chunk: &Chunk) -> i32 {
    let index = chunk
        .sections()
        .iter()
        .rposition(|section| section.non_air_count() > 0)
        .map_or(-1, |index| i32::try_from(index).unwrap_or(-1));
    (chunk.min_section_y() + index) * 16 + 15
}

/// The fluid blocks the noise fill marked for post-processing, taken out of the chunk: the
/// 26.4 terrain pass marks them again in its own order.
struct ScheduledFluids {
    min_y: i32,
    bits: Vec<u64>,
}

impl ScheduledFluids {
    fn take(chunk: &mut Chunk) -> Self {
        let mut bits = vec![0; chunk.height() * 4];
        for (section, list) in chunk.take_post_processing().sections().iter().enumerate() {
            for packed in list {
                // Packed as x, y, z from the lowest four bits up.
                let packed = usize::from(*packed);
                let offset = section * 16 + (packed >> 4 & 15);
                let column = (packed & 15) << 4 | packed >> 8 & 15;
                if let Some(word) = bits.get_mut(offset * 4 + column / 64) {
                    *word |= 1u64 << (column % 64);
                }
            }
        }
        Self {
            min_y: chunk.min_y(),
            bits,
        }
    }

    fn contains(&self, x: usize, y: i32, z: usize) -> bool {
        let column = x << 4 | z;
        usize::try_from(y - self.min_y)
            .ok()
            .and_then(|offset| self.bits.get(offset * 4 + column / 64))
            .is_some_and(|word| word >> (column % 64) & 1 != 0)
    }
}

/// What the 26.4 terrain pass knows about a column before it walks it.
struct TerrainColumn {
    x: usize,
    z: usize,
    world_x: i32,
    world_z: i32,
    min_y: i32,
    max_y: i32,
    surface_depth: i32,
    surface_secondary: f64,
    gradient_x: i32,
    gradient_z: i32,
}

/// Seed-bound 26.3 surface rule evaluator.
#[derive(Debug, Clone)]
pub struct SurfaceGenerator<'a> {
    settings: &'a CompiledNoiseSettings,
    program: Arc<MaterialProgram>,
    /// The tree the program was compiled from, for the test that compares the two
    /// evaluators.
    #[cfg(test)]
    rule: Arc<MaterialRule>,
    noises: HashMap<String, Arc<NoiseStack>>,
    positional: PositionalRandomFactory,
    random_factories: HashMap<String, PositionalRandomFactory>,
    biome_zoom_seed: i64,
    clay_bands: Vec<u16>,
    eroded_badlands: u32,
    frozen_ocean: u32,
    deep_frozen_ocean: u32,
    air: u16,
    bedrock: u16,
    dirt: u16,
    lava: u16,
    default_fluid: u16,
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

#[derive(Clone, Copy)]
struct MaterialContext<'c> {
    x: i32,
    y: i32,
    z: i32,
    min_y: i32,
    height: i32,
    surface_depth: i32,
    surface_secondary: f64,
    samples: &'c dyn RuleSamples,
    stone_depth_above: i32,
    stone_depth_below: i32,
    water_height: i32,
    gradient_x: i32,
    gradient_z: i32,
    biome: u32,
}

/// One condition prepared for a column: every value that does not depend on the block
/// (its y, stone depths, water height or biome) is folded in when the condition is first
/// read in the column, and the per-block remainder is the small comparison each variant
/// names. Conditions whose result itself does not depend on the block become
/// [`PreparedCondition::Decided`].
///
/// Per kind, from the builder and the plain evaluator:
///
/// - stone depth: the limit `1 + offset + surface depth + secondary` is column-fixed
///   (surface depth and secondary noise are per column); the stone depth it is compared
///   against varies per block.
/// - water: `surface depth * multiplier` is column-fixed; water height, y and the stone
///   depth term vary per block.
/// - y-above: the anchor resolves from the column-fixed min y and height, plus the
///   column-fixed surface-depth term; y and the stone depth term vary per block.
/// - vertical gradient: both anchors resolve column-fixed; y varies, and the random
///   draw happens only between the anchors, as in the plain evaluator.
/// - biome: the block biome varies per block; a one-biome membership is held directly,
///   a many-biome one is read back through its condition index.
/// - noise threshold: a 2D sample is taken at `(x, 0, z)`, so its comparison is decided
///   for the column; a 3D sample varies with y and is read back through its index.
/// - hole and steep read only the surface depth and the column gradients, both
///   column-fixed, so they are decided for the column.
/// - above preliminary surface: the level is the column's minimum surface level; y
///   varies per block.
///
/// A `not` folds into the parity flag, so a negated dynamic condition still draws its
/// random exactly when the plain evaluator would.
#[derive(Clone, Copy)]
enum PreparedCondition {
    /// The condition's result in this column, already negated if it was under a `not`.
    Decided(bool),
    /// Stone depth at most `limit`; `ceiling` selects the depth below instead of above.
    StoneDepth {
        limit: i32,
        ceiling: bool,
        negated: bool,
    },
    /// Water comparison with its column-fixed surface-depth term.
    Water {
        offset: i32,
        surface_term: i32,
        add_stone_depth: bool,
        negated: bool,
    },
    /// Y at least `threshold`, with the optional stone depth term.
    YAbove {
        threshold: i32,
        add_stone_depth: bool,
        negated: bool,
    },
    /// Between the resolved anchors the draw is made through condition `index`.
    Gradient {
        lower: i32,
        upper: i32,
        index: usize,
        negated: bool,
    },
    /// The block biome is exactly this biome.
    BiomeOne { id: u32, negated: bool },
    /// The block biome is a member of condition `index`'s biome set.
    BiomeIndex { index: usize, negated: bool },
    /// A 3D noise sample compared for condition `index` at the block position.
    Noise3D { index: usize, negated: bool },
    /// The block y is at least the column's minimum surface level.
    AbovePreliminary { level: i32, negated: bool },
}

/// One step of a column's residual program: the surface program with its decided
/// conditions removed and each remaining condition carrying the values folded in for
/// the column. `else_pc` is the residual step a false condition jumps to.
#[derive(Clone, Copy)]
enum ResidualOp {
    /// Returns the block state.
    Block(u16),
    /// Returns a badlands band of the current height.
    Bandlands,
    /// Evaluates ore vein `vein`; falls through when it does not apply.
    OreVein(usize),
    /// Stone depth at most `limit`; `ceiling` selects the depth below instead of above.
    StoneDepth {
        limit: i32,
        ceiling: bool,
        negated: bool,
        else_pc: u32,
    },
    /// Water comparison with its column-fixed surface-depth term.
    Water {
        offset: i32,
        surface_term: i32,
        add_stone_depth: bool,
        negated: bool,
        else_pc: u32,
    },
    /// Y at least `threshold`, with the optional stone depth term.
    YAbove {
        threshold: i32,
        add_stone_depth: bool,
        negated: bool,
        else_pc: u32,
    },
    /// Between the resolved anchors the draw is made through condition `index`.
    Gradient {
        lower: i32,
        upper: i32,
        index: u32,
        negated: bool,
        else_pc: u32,
    },
    /// The block biome is exactly this biome.
    BiomeOne {
        id: u32,
        negated: bool,
        else_pc: u32,
    },
    /// The block biome is a member of condition `index`'s biome set.
    BiomeIndex {
        index: u32,
        negated: bool,
        else_pc: u32,
    },
    /// A 3D noise sample compared for condition `index` at the block position.
    Noise3D {
        index: u32,
        negated: bool,
        else_pc: u32,
    },
    /// The block y is at least the column's minimum surface level.
    AbovePreliminary {
        level: i32,
        negated: bool,
        else_pc: u32,
    },
}

/// What building the residual program makes of one condition: its result for the
/// whole column, or its prepared dynamic form.
enum ResidualOutcome {
    /// The condition's result in this column, already negated if it was under a `not`.
    Decided(bool),
    /// The condition still depends on the block; this is its prepared form.
    Dynamic(PreparedCondition),
}

/// The per-column state of the surface pass: the residual program built for the
/// current column and the column's minimum surface level. It is reused from column
/// to column: a stamp, not a clear, marks the built residual, so the program is
/// specialised once per column and then walked for every block of the column.
struct ColumnConditions {
    stamp: u32,
    /// The residual program of the column named by `residual_stamp`.
    residual: Vec<ResidualOp>,
    residual_stamp: u32,
    /// `getMinSurfaceLevel` of the column, sampled once.
    min_surface_level: Option<i32>,
}

impl ColumnConditions {
    /// An empty state; `conditions` is accepted for the call sites that size their
    /// per-column memo by the program (the residual holds at most that many steps
    /// plus the returning steps, and grows into its capacity on first use).
    fn new(_conditions: usize) -> Self {
        Self {
            stamp: 0,
            residual: Vec::new(),
            residual_stamp: 0,
            min_surface_level: None,
        }
    }

    /// Starts a new column.
    fn reset(&mut self) {
        self.stamp = self.stamp.wrapping_add(1);
        if self.stamp == 0 {
            self.residual_stamp = 0;
            self.stamp = 1;
        }
        self.min_surface_level = None;
    }

    /// The minimum surface level of the column, sampled once per column.
    fn min_surface_level(&mut self, context: &MaterialContext<'_>) -> i32 {
        if let Some(level) = self.min_surface_level {
            return level;
        }
        let level = context
            .samples
            .min_surface_level(context.x, context.z, context.surface_depth);
        self.min_surface_level = Some(level);
        level
    }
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
                let ids = names
                    .into_iter()
                    .map(|name| {
                        biomes
                            .id_of(name)
                            .ok_or_else(|| error(format!("unknown biome '{name}'")))
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                MaterialCondition::Biome(BiomeMembership::new(&ids))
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
        let program = Arc::new(MaterialProgram::compile(&rule));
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
            program,
            #[cfg(test)]
            rule,
            noises,
            positional,
            random_factories,
            biome_zoom_seed: hashed_seed(seed),
            clay_bands,
            eroded_badlands: required_registry_id(biomes, "minecraft:eroded_badlands")?,
            frozen_ocean: required_registry_id(biomes, "minecraft:frozen_ocean")?,
            deep_frozen_ocean: required_registry_id(biomes, "minecraft:deep_frozen_ocean")?,
            air: required_block("minecraft:air")?,
            bedrock: required_block("minecraft:bedrock")?,
            dirt: required_block("minecraft:dirt")?,
            lava: required_block("minecraft:lava")?,
            default_fluid: required_block(settings.default_fluid())?,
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

    /// Applies the complete material tree to a base-noise chunk, with a fresh noise state for
    /// the chunk.
    pub fn apply(&self, chunk: &mut Chunk) {
        let height = i32::try_from(chunk.height()).unwrap_or(0);
        let Some(volume) = self
            .settings
            .chunk_volume(chunk.pos(), chunk.min_y(), height)
        else {
            return;
        };
        let noise = ChunkNoise::new(self.settings, volume, DensityContext::EMPTY);
        self.apply_with(chunk, &noise);
    }

    /// Applies the complete material tree to a base-noise chunk, sampling densities through
    /// the chunk's noise state (vanilla's surface pass over the noise chunk).
    pub fn apply_with(&self, chunk: &mut Chunk, noise: &ChunkNoise<'_>) {
        let min_y = chunk.min_y().max(self.settings.min_y());
        let max_y = (chunk.min_y() + i32::try_from(chunk.height()).unwrap_or(0))
            .min(self.settings.min_y() + self.settings.height());
        let full = *noise.volume();
        let narrowed = DensityVolume::new(
            [
                full.size_x(),
                (highest_filled_y(chunk) - full.min_y() + 1).max(1),
                full.size_z(),
            ],
            [full.min_x(), full.min_y(), full.min_z()],
        );
        let samples = MaterialSamples::new(noise, &self.program, narrowed);

        let mut column = ColumnConditions::new(self.program.conditions.len());
        let mut zoom_cache = ZoomCache::new();
        // The flags of the column being walked, section by section: the main walk and its
        // lookahead read the same column and only ever descend, so each section is read once.
        let mut column_flags = vec![0u8; chunk.height()];
        for x in 0..16 {
            for z in 0..16 {
                column.reset();
                let world_x = chunk.pos().x * 16 + i32::try_from(x).unwrap_or(0);
                let world_z = chunk.pos().z * 16 + i32::try_from(z).unwrap_or(0);
                let starting_height = column_height(chunk, x, z, min_y, max_y);
                let mut zoom =
                    ColumnZoom::with_cache(self.biome_zoom_seed, world_x, world_z, &mut zoom_cache);
                let mut biomes = ColumnBiomes::new(world_x, world_z);
                let surface_biome =
                    self.block_biome(chunk, &mut zoom, &mut biomes, starting_height);
                if surface_biome == self.eroded_badlands {
                    self.eroded_badlands_extension::<false>(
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
                let mut stone_depth_above = 0;
                let mut water_height = i32::MIN;
                let mut next_ceiling_stone_y = i32::MAX;
                // The walk descends one column: each section is read once for its 16 blocks
                // (a single-valued one costs one lookup), instead of resolving every block.
                // Sections above the first visited one are never read; `height` can be one
                // above the chunk's top block, which is not a section.
                let mut lowest_loaded =
                    (usize::try_from((height - chunk.min_y()) / 16).unwrap_or(0) + 1)
                        .min(chunk.sections().len());
                for y in (min_y..=height).rev() {
                    let old_flags =
                        column_flags_at(chunk, x, z, y, &mut column_flags, &mut lowest_loaded);
                    if old_flags & NOT_AIR == 0 {
                        stone_depth_above = 0;
                        water_height = i32::MIN;
                        continue;
                    }
                    if old_flags & FLUID != 0 {
                        if water_height == i32::MIN {
                            water_height = y + 1;
                        }
                        continue;
                    }

                    if next_ceiling_stone_y >= y {
                        next_ceiling_stone_y = i32::MIN / 2;
                        for lookahead_y in ((min_y - 1)..y).rev() {
                            let next_flags = if lookahead_y < min_y {
                                0
                            } else {
                                column_flags_at(
                                    chunk,
                                    x,
                                    z,
                                    lookahead_y,
                                    &mut column_flags,
                                    &mut lowest_loaded,
                                )
                            };
                            if next_flags & NOT_AIR == 0 || next_flags & FLUID != 0 {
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
                        samples: &samples,
                        stone_depth_above,
                        stone_depth_below: y - next_ceiling_stone_y + 1,
                        water_height,
                        gradient_x,
                        gradient_z,
                        biome: self.block_biome(chunk, &mut zoom, &mut biomes, y),
                    };
                    #[cfg(test)]
                    assert_eq!(
                        self.evaluate_tree(&self.rule, &context),
                        self.evaluate_program(&context),
                        "tree and program disagree at {world_x} {y} {world_z}"
                    );
                    if let Some(state) =
                        self.evaluate_program_prepared::<false>(&context, &mut column)
                    {
                        chunk.set_block_unmapped(x, y, z, state);
                        // Surface fluids (swamp water) settle once the chunk is complete.
                        if blocks::has_fluid(state) {
                            chunk.mark_post_processing(x, y, z);
                        }
                    }
                }
                if surface_biome == self.frozen_ocean || surface_biome == self.deep_frozen_ocean {
                    let min_surface_level =
                        samples.min_surface_level(world_x, world_z, surface_depth);
                    self.frozen_ocean_extension::<false>(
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
                        None,
                    );
                }
            }
        }
        chunk.prime_heightmaps(&HeightmapKind::FINAL);
        chunk.fill_simple_light(true);
    }

    /// The 26.4 terrain pass: surface and carving in one walk per column, from the top down,
    /// over a chunk that still holds the base noise (stone, fluids, air) and its fluid marks.
    ///
    /// What differs from 26.3's two passes ([`Self::apply_with`], then the carvers):
    /// - a carved fluid block keeps its noise state and is marked once, not a second time by
    ///   the carver, and the marks follow the columns (x, then z) instead of the passes;
    /// - the block under a carved surface is evaluated again as a surface block when its
    ///   material is dirt, whatever the carved block was, with the column's own fluid height
    ///   and depth below;
    /// - the gradients come from the noise heights, before any badlands pillar is added;
    /// - a column that is solid down to its last block has no ceiling above the void there;
    /// - the rule supplies every solid block: where it gives none, the block stays air;
    /// - icebergs are added after carving and never fill a carved block.
    ///
    /// Kept out of line, with its column walk: inlined into the caller it costs 26.3 generation
    /// up to 1 % CPU.
    #[inline(never)]
    pub(crate) fn build_terrain_26_4(
        &self,
        chunk: &mut Chunk,
        noise: &ChunkNoise<'_>,
        mask: Option<&CarvingMask>,
    ) {
        let min_y = chunk.min_y().max(self.settings.min_y());
        let max_y = (chunk.min_y() + i32::try_from(chunk.height()).unwrap_or(0))
            .min(self.settings.min_y() + self.settings.height());
        let scheduled = ScheduledFluids::take(chunk);
        let mut heights = [[0i32; 16]; 16];
        for (x, row) in heights.iter_mut().enumerate() {
            for (z, height) in row.iter_mut().enumerate() {
                *height = column_height(chunk, x, z, min_y, max_y);
            }
        }
        let top = heights.iter().flatten().copied().max().unwrap_or(min_y);
        let full = *noise.volume();
        let narrowed = DensityVolume::new(
            [full.size_x(), (top - full.min_y()).max(1), full.size_z()],
            [full.min_x(), full.min_y(), full.min_z()],
        );
        let samples = MaterialSamples::new(noise, &self.program, narrowed);
        let mut conditions = ColumnConditions::new(self.program.conditions.len());
        let mut zoom_cache = ZoomCache::new();
        let mut column_flags = vec![0u8; chunk.height()];
        for x in 0..16 {
            for z in 0..16 {
                conditions.reset();
                let world_x = chunk.pos().x * 16 + i32::try_from(x).unwrap_or(0);
                let world_z = chunk.pos().z * 16 + i32::try_from(z).unwrap_or(0);
                let initial_height = heights[x][z];
                let mut zoom =
                    ColumnZoom::with_cache(self.biome_zoom_seed, world_x, world_z, &mut zoom_cache);
                let mut biomes = ColumnBiomes::new(world_x, world_z);
                let surface_biome = self.block_biome(chunk, &mut zoom, &mut biomes, initial_height);
                if surface_biome == self.eroded_badlands {
                    self.eroded_badlands_extension::<true>(
                        chunk,
                        x,
                        z,
                        world_x,
                        world_z,
                        initial_height,
                        min_y,
                        max_y,
                    );
                }
                let surface_depth = self.surface_depth(world_x, world_z);
                let column = TerrainColumn {
                    x,
                    z,
                    world_x,
                    world_z,
                    min_y,
                    max_y,
                    surface_depth,
                    surface_secondary: f64::from(self.noise("minecraft:surface_secondary").get(
                        f64::from(world_x),
                        0.0,
                        f64::from(world_z),
                    )),
                    gradient_x: heights[x.min(14) + 1][z] - heights[x.saturating_sub(1)][z],
                    gradient_z: heights[x][z.min(14) + 1] - heights[x][z.saturating_sub(1)],
                };
                self.fill_column_26_4(
                    chunk,
                    noise,
                    mask,
                    &scheduled,
                    &column,
                    &samples,
                    &mut conditions,
                    &mut zoom,
                    &mut biomes,
                    &mut column_flags,
                );
                if surface_biome == self.frozen_ocean || surface_biome == self.deep_frozen_ocean {
                    self.frozen_ocean_extension::<true>(
                        chunk,
                        x,
                        z,
                        world_x,
                        world_z,
                        initial_height,
                        samples.min_surface_level(world_x, world_z, surface_depth),
                        min_y,
                        max_y,
                        surface_biome,
                        mask,
                    );
                }
            }
        }
        chunk.prime_heightmaps(&HeightmapKind::FINAL);
        chunk.fill_simple_light(true);
    }

    /// One column of [`Self::build_terrain_26_4`]. Reads go through `flags`, which keeps the
    /// noise state of a section from before the walk writes into it.
    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    fn fill_column_26_4(
        &self,
        chunk: &mut Chunk,
        noise: &ChunkNoise<'_>,
        mask: Option<&CarvingMask>,
        scheduled: &ScheduledFluids,
        column: &TerrainColumn,
        samples: &MaterialSamples<'_, '_>,
        conditions: &mut ColumnConditions,
        zoom: &mut ColumnZoom<'_>,
        biomes: &mut ColumnBiomes,
        flags: &mut [u8],
    ) {
        let &TerrainColumn { x, z, min_y, .. } = column;
        let top = column_height(chunk, x, z, min_y, column.max_y) - 1;
        let mut lowest_loaded = (usize::try_from((top - chunk.min_y()) / 16).unwrap_or(0) + 1)
            .min(chunk.sections().len());
        let mut depth_above = 0;
        let mut fluid_height = i32::MIN;
        let mut next_ceiling = i32::MAX;
        let mut carved_top = false;
        for y in (min_y..=top).rev() {
            let carved = mask.is_some_and(|mask| mask.is_carved(x, y, z));
            let old = column_flags_at(chunk, x, z, y, flags, &mut lowest_loaded);
            if old & NOT_AIR == 0 {
                depth_above = 0;
                fluid_height = i32::MIN;
                carved_top &= carved;
                continue;
            }
            if old & FLUID != 0 {
                if fluid_height == i32::MIN {
                    fluid_height = y + 1;
                }
                if scheduled.contains(x, y, z) {
                    chunk.mark_post_processing(x, y, z);
                }
                carved_top &= carved;
                continue;
            }
            if y <= next_ceiling {
                next_ceiling = i32::MIN / 2;
                for below in (min_y..y).rev() {
                    let next = column_flags_at(chunk, x, z, below, flags, &mut lowest_loaded);
                    if next & NOT_AIR == 0 || next & FLUID != 0 {
                        next_ceiling = below + 1;
                        break;
                    }
                }
            }
            depth_above += 1;
            let mut context = MaterialContext {
                x: column.world_x,
                y,
                z: column.world_z,
                min_y,
                height: column.max_y - min_y,
                surface_depth: column.surface_depth,
                surface_secondary: column.surface_secondary,
                samples,
                stone_depth_above: depth_above,
                stone_depth_below: y - next_ceiling + 1,
                water_height: fluid_height,
                gradient_x: column.gradient_x,
                gradient_z: column.gradient_z,
                biome: self.block_biome(chunk, zoom, biomes, y),
            };
            let mut state = self.evaluate_program_prepared::<true>(&context, conditions);
            if carved && state != Some(self.bedrock) {
                let pos = DensityPos::new(column.world_x, y, column.world_z);
                let (substance, schedule) = noise.compute_substance(pos, 0.0);
                if let Some(fluid) = substance {
                    carved_top |= depth_above == 1;
                    let state = match fluid {
                        Fluid::Air => self.air,
                        Fluid::Lava => self.lava,
                        Fluid::Default => self.default_fluid,
                    };
                    chunk.set_block_unmapped(x, y, z, state);
                    if schedule && fluid != Fluid::Air {
                        chunk.mark_post_processing(x, y, z);
                    }
                    continue;
                }
            }
            if carved_top {
                if state == Some(self.dirt) {
                    context.stone_depth_above = 1;
                    state = self.evaluate_program_prepared::<true>(&context, conditions);
                }
                carved_top = false;
            }
            chunk.set_block_unmapped(x, y, z, state.unwrap_or(self.air));
            if state.is_some_and(blocks::has_fluid) {
                chunk.mark_post_processing(x, y, z);
            }
        }
    }

    /// Re-evaluates the material exposed below a carved grass or mycelium block, as a rule
    /// pass over that one block of the chunk's noise state (`topMaterial`).
    #[allow(clippy::too_many_arguments)]
    pub fn top_material(
        &self,
        chunk: &Chunk,
        x: usize,
        y: i32,
        z: usize,
        under_fluid: bool,
        noise: &ChunkNoise<'_>,
    ) -> Option<u16> {
        let min_y = chunk.min_y().max(self.settings.min_y());
        let max_y = (chunk.min_y() + i32::try_from(chunk.height()).unwrap_or(0))
            .min(self.settings.min_y() + self.settings.height());
        let world_x = chunk.pos().x * 16 + i32::try_from(x).unwrap_or(0);
        let world_z = chunk.pos().z * 16 + i32::try_from(z).unwrap_or(0);
        let samples = MaterialSamples::new(
            noise,
            &self.program,
            DensityVolume::new([1, 1, 1], [world_x, y, world_z]),
        );
        let surface_depth = self.surface_depth(world_x, world_z);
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
            samples: &samples,
            stone_depth_above: 1,
            stone_depth_below: 1,
            water_height: if under_fluid { y + 1 } else { i32::MIN },
            gradient_x: column_height(chunk, x.min(14) + 1, z, min_y, max_y)
                - column_height(chunk, x.saturating_sub(1), z, min_y, max_y),
            gradient_z: column_height(chunk, x, z.min(14) + 1, min_y, max_y)
                - column_height(chunk, x, z.saturating_sub(1), min_y, max_y),
            biome: self.block_biome(
                chunk,
                &mut ColumnZoom::new(self.biome_zoom_seed, world_x, world_z),
                &mut ColumnBiomes::new(world_x, world_z),
                y,
            ),
        };
        self.evaluate_program(&context)
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "the bounded extension heights intentionally use Java numeric narrowing"
    )]
    fn eroded_badlands_extension<const V26_4: bool>(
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
            chunk.set_block_unmapped(x, y, z, stone);
        }
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "the bounded iceberg heights intentionally use Java numeric narrowing"
    )]
    fn frozen_ocean_extension<const V26_4: bool>(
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
        mask: Option<&CarvingMask>,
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
                let state = if snow_depth <= max_snow_depth && y > min_snow_height {
                    snow_depth += 1;
                    snow
                } else {
                    packed_ice
                };
                // 26.4 builds icebergs after carving: a carved block stays as it is, but it
                // counts for the snow depth.
                if !mask.is_some_and(|mask| mask.is_carved(x, y, z)) {
                    chunk.set_block_unmapped(x, y, z, state);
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

    /// Runs the flattened rule program with a plain condition evaluator.
    fn evaluate_program(&self, context: &MaterialContext<'_>) -> Option<u16> {
        self.run_program(context, |index| {
            self.evaluate_condition(&self.program.conditions[index], context)
        })
    }

    /// Runs the flattened rule program specialised for this column: the residual
    /// program is built on the column's first read and then walked for every block,
    /// evaluating only the conditions that still depend on the block.
    ///
    /// `V26_4` changes nothing in the result. It gives each version's pass its own copy of the
    /// helpers only that pass used to call, so that the optimizer treats the 26.3 pass as it did
    /// before the 26.4 one existed. A shared copy costs 26.3 generation about 2 % CPU; forcing
    /// the helpers inline costs far more.
    fn evaluate_program_prepared<const V26_4: bool>(
        &self,
        context: &MaterialContext<'_>,
        column: &mut ColumnConditions,
    ) -> Option<u16> {
        if column.residual_stamp != column.stamp {
            self.build_residual(context, column);
        }
        self.run_residual::<V26_4>(context, &column.residual)
    }

    /// Specialises the program for the column of `context`: decided conditions (hole,
    /// steep, 2D noise thresholds, and `not`s of them) drop out with their subtrees,
    /// and every remaining condition becomes a residual step carrying its folded
    /// column values. False jumps are remapped through the old-to-new step table:
    /// every reachable old position resolves to the first kept step at or after it,
    /// which is where the walk resumes. Only column-fixed context fields are read,
    /// so the residual is valid for every block of the column.
    fn build_residual(&self, context: &MaterialContext<'_>, column: &mut ColumnConditions) {
        let ops = &self.program.ops;
        // Per old step: 0 kept, 1 decided-true (omitted), 2 decided-false (omitted,
        // `map` holds its else target), 3 inside a decided-false subtree (omitted).
        let mut kind = vec![0u8; ops.len()];
        let mut map = vec![u32::MAX; ops.len() + 1];
        let mut patches: Vec<(usize, usize)> = Vec::new();
        let mut residual: Vec<ResidualOp> = Vec::with_capacity(ops.len());
        let mut noise_cache: Vec<(String, f64)> = Vec::new();
        let mut old_pc = 0;
        while old_pc < ops.len() {
            match ops[old_pc] {
                Operation::Condition {
                    condition: index,
                    else_pc,
                } => match self.residual_outcome(index, context, column, &mut noise_cache) {
                    ResidualOutcome::Decided(true) => {
                        kind[old_pc] = 1;
                        old_pc += 1;
                    }
                    ResidualOutcome::Decided(false) => {
                        kind[old_pc] = 2;
                        map[old_pc] = u32::try_from(else_pc).unwrap_or(u32::MAX);
                        kind[(old_pc + 1)..else_pc].fill(3);
                        old_pc = else_pc;
                    }
                    ResidualOutcome::Dynamic(prepared) => {
                        map[old_pc] = u32::try_from(residual.len()).unwrap_or(u32::MAX);
                        patches.push((residual.len(), else_pc));
                        residual.push(Self::residual_op(prepared));
                        old_pc += 1;
                    }
                },
                Operation::Block(state) => {
                    map[old_pc] = u32::try_from(residual.len()).unwrap_or(u32::MAX);
                    residual.push(ResidualOp::Block(state));
                    old_pc += 1;
                }
                Operation::Bandlands => {
                    map[old_pc] = u32::try_from(residual.len()).unwrap_or(u32::MAX);
                    residual.push(ResidualOp::Bandlands);
                    old_pc += 1;
                }
                Operation::OreVein(vein) => {
                    map[old_pc] = u32::try_from(residual.len()).unwrap_or(u32::MAX);
                    residual.push(ResidualOp::OreVein(vein));
                    old_pc += 1;
                }
            }
        }
        map[ops.len()] = u32::try_from(residual.len()).unwrap_or(u32::MAX);
        let mut resolved = vec![0u32; ops.len() + 1];
        resolved[ops.len()] = map[ops.len()];
        for pc in (0..ops.len()).rev() {
            resolved[pc] = match kind[pc] {
                0 => map[pc],
                2 => resolved[usize::try_from(map[pc]).unwrap_or(ops.len())],
                _ => resolved[pc + 1],
            };
        }
        for (new_pc, old_else) in patches {
            set_else_pc(&mut residual[new_pc], resolved[old_else]);
        }
        column.residual = residual;
        column.residual_stamp = column.stamp;
    }

    /// What condition `index` makes of the residual program for this column.
    fn residual_outcome(
        &self,
        index: usize,
        context: &MaterialContext<'_>,
        column: &mut ColumnConditions,
        noise_cache: &mut Vec<(String, f64)>,
    ) -> ResidualOutcome {
        let mut condition = &*self.program.conditions[index];
        let mut negated = false;
        while let MaterialCondition::Not(inner) = condition {
            condition = inner;
            negated = !negated;
        }
        match condition {
            MaterialCondition::Hole => {
                ResidualOutcome::Decided((context.surface_depth <= 0) ^ negated)
            }
            MaterialCondition::Steep => ResidualOutcome::Decided(
                (context.gradient_x <= -4 || context.gradient_z >= 4) ^ negated,
            ),
            MaterialCondition::NoiseThreshold {
                noise,
                min_threshold,
                max_threshold,
                is_3d,
            } if !*is_3d => {
                let value =
                    if let Some((_, value)) = noise_cache.iter().find(|(name, _)| name == noise) {
                        *value
                    } else {
                        let value = f64::from(self.noise(noise).get(
                            f64::from(context.x),
                            0.0,
                            f64::from(context.z),
                        ));
                        noise_cache.push((noise.clone(), value));
                        value
                    };
                ResidualOutcome::Decided(
                    (value >= *min_threshold && value <= *max_threshold) ^ negated,
                )
            }
            _ => ResidualOutcome::Dynamic(self.prepare_condition(index, context, column)),
        }
    }

    /// The residual step for one prepared dynamic condition, its jump still to patch.
    fn residual_op(prepared: PreparedCondition) -> ResidualOp {
        match prepared {
            PreparedCondition::StoneDepth {
                limit,
                ceiling,
                negated,
            } => ResidualOp::StoneDepth {
                limit,
                ceiling,
                negated,
                else_pc: 0,
            },
            PreparedCondition::Water {
                offset,
                surface_term,
                add_stone_depth,
                negated,
            } => ResidualOp::Water {
                offset,
                surface_term,
                add_stone_depth,
                negated,
                else_pc: 0,
            },
            PreparedCondition::YAbove {
                threshold,
                add_stone_depth,
                negated,
            } => ResidualOp::YAbove {
                threshold,
                add_stone_depth,
                negated,
                else_pc: 0,
            },
            PreparedCondition::Gradient {
                lower,
                upper,
                index,
                negated,
            } => ResidualOp::Gradient {
                lower,
                upper,
                index: u32::try_from(index).unwrap_or(u32::MAX),
                negated,
                else_pc: 0,
            },
            PreparedCondition::BiomeOne { id, negated } => ResidualOp::BiomeOne {
                id,
                negated,
                else_pc: 0,
            },
            PreparedCondition::BiomeIndex { index, negated } => ResidualOp::BiomeIndex {
                index: u32::try_from(index).unwrap_or(u32::MAX),
                negated,
                else_pc: 0,
            },
            PreparedCondition::Noise3D { index, negated } => ResidualOp::Noise3D {
                index: u32::try_from(index).unwrap_or(u32::MAX),
                negated,
                else_pc: 0,
            },
            PreparedCondition::AbovePreliminary { level, negated } => {
                ResidualOp::AbovePreliminary {
                    level,
                    negated,
                    else_pc: 0,
                }
            }
            PreparedCondition::Decided(value) => {
                unreachable!("decided conditions leave no residual step ({value})")
            }
        }
    }

    /// The residual walk: the same forward-only step pattern as [`Self::run_program`],
    /// over steps that already carry their column values. Kept out of line so the
    /// passes that call it per block keep their shape.
    #[inline(never)]
    fn run_residual<const V26_4: bool>(
        &self,
        context: &MaterialContext<'_>,
        ops: &[ResidualOp],
    ) -> Option<u16> {
        let mut rest = ops;
        let mut pc = 0usize;
        loop {
            match rest {
                [
                    ResidualOp::StoneDepth {
                        limit,
                        ceiling,
                        negated,
                        else_pc,
                    },
                    ..,
                ] => {
                    let (limit, ceiling, negated, else_pc) = (*limit, *ceiling, *negated, *else_pc);
                    let stone_depth = if ceiling {
                        context.stone_depth_below
                    } else {
                        context.stone_depth_above
                    };
                    if (stone_depth <= limit) ^ negated {
                        rest = &rest[1..];
                        pc += 1;
                    } else {
                        let target = usize::try_from(else_pc).unwrap_or(usize::MAX);
                        rest = &rest[target - pc..];
                        pc = target;
                    }
                }
                [
                    ResidualOp::Water {
                        offset,
                        surface_term,
                        add_stone_depth,
                        negated,
                        else_pc,
                    },
                    ..,
                ] => {
                    let (offset, surface_term, add_stone_depth, negated, else_pc) =
                        (*offset, *surface_term, *add_stone_depth, *negated, *else_pc);
                    let passed = context.water_height == i32::MIN
                        || context.y + i32::from(add_stone_depth) * context.stone_depth_above
                            >= context.water_height + offset + surface_term;
                    if passed ^ negated {
                        rest = &rest[1..];
                        pc += 1;
                    } else {
                        let target = usize::try_from(else_pc).unwrap_or(usize::MAX);
                        rest = &rest[target - pc..];
                        pc = target;
                    }
                }
                [
                    ResidualOp::YAbove {
                        threshold,
                        add_stone_depth,
                        negated,
                        else_pc,
                    },
                    ..,
                ] => {
                    let (threshold, add_stone_depth, negated, else_pc) =
                        (*threshold, *add_stone_depth, *negated, *else_pc);
                    let passed = context.y + i32::from(add_stone_depth) * context.stone_depth_above
                        >= threshold;
                    if passed ^ negated {
                        rest = &rest[1..];
                        pc += 1;
                    } else {
                        let target = usize::try_from(else_pc).unwrap_or(usize::MAX);
                        rest = &rest[target - pc..];
                        pc = target;
                    }
                }
                [
                    ResidualOp::Gradient {
                        lower,
                        upper,
                        index,
                        negated,
                        else_pc,
                    },
                    ..,
                ] => {
                    let (lower, upper, index, negated, else_pc) =
                        (*lower, *upper, *index, *negated, *else_pc);
                    let value = if context.y <= lower {
                        true
                    } else if context.y >= upper {
                        false
                    } else {
                        let at = usize::try_from(index).unwrap_or(usize::MAX);
                        self.gradient_between(at, context, lower, upper)
                    };
                    if value ^ negated {
                        rest = &rest[1..];
                        pc += 1;
                    } else {
                        let target = usize::try_from(else_pc).unwrap_or(usize::MAX);
                        rest = &rest[target - pc..];
                        pc = target;
                    }
                }
                [
                    ResidualOp::BiomeOne {
                        id,
                        negated,
                        else_pc,
                    },
                    ..,
                ] => {
                    let (id, negated, else_pc) = (*id, *negated, *else_pc);
                    if (context.biome == id) ^ negated {
                        rest = &rest[1..];
                        pc += 1;
                    } else {
                        let target = usize::try_from(else_pc).unwrap_or(usize::MAX);
                        rest = &rest[target - pc..];
                        pc = target;
                    }
                }
                [
                    ResidualOp::BiomeIndex {
                        index,
                        negated,
                        else_pc,
                    },
                    ..,
                ] => {
                    let (index, negated, else_pc) = (*index, *negated, *else_pc);
                    let at = usize::try_from(index).unwrap_or(usize::MAX);
                    if self.biome_member(at, context.biome) ^ negated {
                        rest = &rest[1..];
                        pc += 1;
                    } else {
                        let target = usize::try_from(else_pc).unwrap_or(usize::MAX);
                        rest = &rest[target - pc..];
                        pc = target;
                    }
                }
                [
                    ResidualOp::Noise3D {
                        index,
                        negated,
                        else_pc,
                    },
                    ..,
                ] => {
                    let (index, negated, else_pc) = (*index, *negated, *else_pc);
                    let at = usize::try_from(index).unwrap_or(usize::MAX);
                    if self.noise3d_value(at, context) ^ negated {
                        rest = &rest[1..];
                        pc += 1;
                    } else {
                        let target = usize::try_from(else_pc).unwrap_or(usize::MAX);
                        rest = &rest[target - pc..];
                        pc = target;
                    }
                }
                [
                    ResidualOp::AbovePreliminary {
                        level,
                        negated,
                        else_pc,
                    },
                    ..,
                ] => {
                    let (level, negated, else_pc) = (*level, *negated, *else_pc);
                    if (context.y >= level) ^ negated {
                        rest = &rest[1..];
                        pc += 1;
                    } else {
                        let target = usize::try_from(else_pc).unwrap_or(usize::MAX);
                        rest = &rest[target - pc..];
                        pc = target;
                    }
                }
                [ResidualOp::Block(state), ..] => return Some(*state),
                [ResidualOp::Bandlands, ..] => {
                    return Some(self.band(context.x, context.y, context.z));
                }
                [ResidualOp::OreVein(vein), ..] => {
                    let vein = *vein;
                    if let Some(state) =
                        self.evaluate_ore_vein(vein, &self.program.veins[vein], context)
                    {
                        return Some(state);
                    }
                    rest = &rest[1..];
                    pc += 1;
                }
                [] => return None,
            }
        }
    }

    /// The program loop: the first returning step wins, with `condition` answering one
    /// condition step. The walk moves only forward over the ops: a true condition or a
    /// missed ore vein falls through one step, a false condition jumps to its `else_pc`,
    /// which the builder sets just past the condition's subtree, so every reachable
    /// position is the start of the remaining slice (or its end, which ends the walk).
    /// Matching the slice head lets the compiler drop the per-step bounds check on the
    /// op fetch without any unchecked access.
    fn run_program(
        &self,
        context: &MaterialContext<'_>,
        mut condition: impl FnMut(usize) -> bool,
    ) -> Option<u16> {
        let program = &*self.program;
        let mut rest = &program.ops[..];
        let mut pc = 0;
        loop {
            match rest {
                [
                    Operation::Condition {
                        condition: index,
                        else_pc,
                    },
                    ..,
                ] => {
                    let (index, else_pc) = (*index, *else_pc);
                    if condition(index) {
                        rest = &rest[1..];
                        pc += 1;
                    } else {
                        rest = &rest[else_pc - pc..];
                        pc = else_pc;
                    }
                }
                [Operation::Block(state), ..] => return Some(*state),
                [Operation::Bandlands, ..] => {
                    return Some(self.band(context.x, context.y, context.z));
                }
                [Operation::OreVein(vein), ..] => {
                    let vein = *vein;
                    if let Some(state) = self.evaluate_ore_vein(vein, &program.veins[vein], context)
                    {
                        return Some(state);
                    }
                    rest = &rest[1..];
                    pc += 1;
                }
                [] => return None,
            }
        }
    }

    /// The recursive tree evaluator, kept to check the flattened program against it.
    #[cfg(test)]
    fn evaluate_tree(&self, rule: &MaterialRule, context: &MaterialContext<'_>) -> Option<u16> {
        match rule {
            MaterialRule::Block(state) => Some(*state),
            MaterialRule::Sequence(rules) => rules
                .iter()
                .find_map(|rule| self.evaluate_tree(rule, context)),
            MaterialRule::Condition(condition, rule) => self
                .evaluate_condition(condition, context)
                .then(|| self.evaluate_tree(rule, context))
                .flatten(),
            MaterialRule::Bandlands => Some(self.band(context.x, context.y, context.z)),
            MaterialRule::OreVein(rule) => self.evaluate_ore_vein(
                self.program.slot_of(rule).expect("vein in program"),
                rule,
                context,
            ),
        }
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::manual_midpoint,
        reason = "surface conditions retain Java numeric narrowing and operation order"
    )]
    fn evaluate_condition(
        &self,
        condition: &MaterialCondition,
        context: &MaterialContext<'_>,
    ) -> bool {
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
            MaterialCondition::Biome(biomes) => biomes.contains(context.biome),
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
            MaterialCondition::AbovePreliminarySurface => {
                context.y
                    >= context.samples.min_surface_level(
                        context.x,
                        context.z,
                        context.surface_depth,
                    )
            }
        }
    }

    /// Folds the column-fixed parts of condition `index` (under any `not`s) into its
    /// prepared form. Every branch computes the same arithmetic as the plain evaluator.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::manual_midpoint,
        reason = "surface conditions retain Java numeric narrowing and operation order"
    )]
    fn prepare_condition(
        &self,
        index: usize,
        context: &MaterialContext<'_>,
        column: &mut ColumnConditions,
    ) -> PreparedCondition {
        self.prepare_into(
            index,
            &self.program.conditions[index],
            false,
            context,
            column,
        )
    }

    /// [`Self::prepare_condition`] working through the `not` chain of one condition.
    #[allow(
        clippy::too_many_arguments,
        clippy::cast_possible_truncation,
        clippy::manual_midpoint,
        reason = "surface conditions retain Java numeric narrowing and operation order"
    )]
    fn prepare_into(
        &self,
        index: usize,
        condition: &MaterialCondition,
        negated: bool,
        context: &MaterialContext<'_>,
        column: &mut ColumnConditions,
    ) -> PreparedCondition {
        match condition {
            MaterialCondition::StoneDepth {
                offset,
                add_surface_depth,
                secondary_depth_range,
                surface_type,
            } => {
                let surface_depth = i32::from(*add_surface_depth) * context.surface_depth;
                let secondary = if *secondary_depth_range == 0 {
                    0
                } else {
                    (((context.surface_secondary + 1.0) / 2.0) * f64::from(*secondary_depth_range))
                        as i32
                };
                PreparedCondition::StoneDepth {
                    limit: 1 + *offset + surface_depth + secondary,
                    ceiling: *surface_type == SurfaceType::Ceiling,
                    negated,
                }
            }
            MaterialCondition::Water {
                offset,
                surface_depth_multiplier,
                add_stone_depth,
            } => PreparedCondition::Water {
                offset: *offset,
                surface_term: context.surface_depth * *surface_depth_multiplier,
                add_stone_depth: *add_stone_depth,
                negated,
            },
            MaterialCondition::YAbove {
                anchor,
                surface_depth_multiplier,
                add_stone_depth,
            } => PreparedCondition::YAbove {
                threshold: resolve_anchor(*anchor, context)
                    + context.surface_depth * *surface_depth_multiplier,
                add_stone_depth: *add_stone_depth,
                negated,
            },
            MaterialCondition::VerticalGradient {
                true_at_and_below,
                false_at_and_above,
                ..
            } => PreparedCondition::Gradient {
                lower: resolve_anchor(*true_at_and_below, context),
                upper: resolve_anchor(*false_at_and_above, context),
                index,
                negated,
            },
            MaterialCondition::Biome(BiomeMembership::One(id)) => {
                PreparedCondition::BiomeOne { id: *id, negated }
            }
            MaterialCondition::Biome(BiomeMembership::Many(_)) => {
                PreparedCondition::BiomeIndex { index, negated }
            }
            MaterialCondition::NoiseThreshold {
                noise,
                min_threshold,
                max_threshold,
                is_3d,
            } => {
                if *is_3d {
                    PreparedCondition::Noise3D { index, negated }
                } else {
                    let value = f64::from(self.noise(noise).get(
                        f64::from(context.x),
                        0.0,
                        f64::from(context.z),
                    ));
                    PreparedCondition::Decided(
                        (value >= *min_threshold && value <= *max_threshold) ^ negated,
                    )
                }
            }
            MaterialCondition::Not(condition) => {
                self.prepare_into(index, condition, !negated, context, column)
            }
            MaterialCondition::Hole => {
                PreparedCondition::Decided((context.surface_depth <= 0) ^ negated)
            }
            MaterialCondition::Steep => PreparedCondition::Decided(
                (context.gradient_x <= -4 || context.gradient_z >= 4) ^ negated,
            ),
            MaterialCondition::AbovePreliminarySurface => PreparedCondition::AbovePreliminary {
                level: column.min_surface_level(context),
                negated,
            },
        }
    }

    /// The vertical-gradient draw between its anchors, reached only there.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::manual_midpoint,
        reason = "surface conditions retain Java numeric narrowing and operation order"
    )]
    fn gradient_between(
        &self,
        index: usize,
        context: &MaterialContext<'_>,
        lower: i32,
        upper: i32,
    ) -> bool {
        let probability = (f64::from(upper - context.y) / f64::from(upper - lower)) as f32;
        let MaterialCondition::VerticalGradient { random_name, .. } =
            base_condition(&self.program.conditions[index])
        else {
            unreachable!("vertical gradient condition");
        };
        self.random_factory(random_name)
            .at(context.x, context.y, context.z)
            .next_float()
            < probability
    }

    /// Whether biome `biome` is a member of condition `index`'s set.
    fn biome_member(&self, index: usize, biome: u32) -> bool {
        let MaterialCondition::Biome(biomes) = base_condition(&self.program.conditions[index])
        else {
            unreachable!("biome condition");
        };
        biomes.contains(biome)
    }

    /// The 3D noise comparison of condition `index` at the block position.
    fn noise3d_value(&self, index: usize, context: &MaterialContext<'_>) -> bool {
        let MaterialCondition::NoiseThreshold {
            noise,
            min_threshold,
            max_threshold,
            ..
        } = base_condition(&self.program.conditions[index])
        else {
            unreachable!("3D noise condition");
        };
        let value = f64::from(self.noise(noise).get(
            f64::from(context.x),
            f64::from(context.y),
            f64::from(context.z),
        ));
        value >= *min_threshold && value <= *max_threshold
    }

    fn evaluate_ore_vein(
        &self,
        vein: usize,
        rule: &OreVeinRule,
        context: &MaterialContext<'_>,
    ) -> Option<u16> {
        if context.samples.ore_cannot_apply(vein, context.y) {
            return None;
        }
        let pos = DensityPos::new(context.x, context.y, context.z);
        let density = context.samples.ore(vein, false, pos)?;
        if density <= 0.0 {
            return None;
        }
        let mut random = self
            .random_factory("minecraft:ore")
            .at(context.x, context.y, context.z);
        if random.next_float() > density {
            return None;
        }
        let richness = context.samples.ore(vein, true, pos)?;
        if random.next_float() < richness && context.samples.point(&rule.filler_gap, pos)? < 0.0 {
            Some(if random.next_float() < rule.raw_ore_chance {
                rule.raw_ore_block
            } else {
                rule.ore_block
            })
        } else {
            Some(rule.filler_block)
        }
    }

    /// The biome of the block at `y` of `zoom`'s column. A 26.4 chunk stores one biome per
    /// block, so it reads the block itself (`ChunkAccess.getBiome`); a 26.3 chunk reads
    /// `BiomeManager.getBiome`: the stored biome of the cell the zoom picks, through the
    /// resolver when it lies in another chunk.
    fn block_biome(
        &self,
        chunk: &Chunk,
        zoom: &mut ColumnZoom<'_>,
        biomes: &mut ColumnBiomes,
        y: i32,
    ) -> u32 {
        if chunk.has_block_biomes() {
            return chunk.biome_at(zoom.x(), y, zoom.z());
        }
        let (quart_x, quart_y, quart_z) = zoom.cell(y);
        let min_quart_y = chunk.min_section_y() * 4;
        let max_quart_y = min_quart_y + i32::try_from(chunk.sections().len() * 4).unwrap_or(0) - 1;
        let quart_y = quart_y.clamp(min_quart_y, max_quart_y);
        biomes.get((quart_x, quart_y, quart_z), || {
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
        })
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

/// Sets the jump target of a condition step patched during residual building.
fn set_else_pc(op: &mut ResidualOp, else_pc: u32) {
    match op {
        ResidualOp::StoneDepth {
            else_pc: target, ..
        }
        | ResidualOp::Water {
            else_pc: target, ..
        }
        | ResidualOp::YAbove {
            else_pc: target, ..
        }
        | ResidualOp::Gradient {
            else_pc: target, ..
        }
        | ResidualOp::BiomeOne {
            else_pc: target, ..
        }
        | ResidualOp::BiomeIndex {
            else_pc: target, ..
        }
        | ResidualOp::Noise3D {
            else_pc: target, ..
        }
        | ResidualOp::AbovePreliminary {
            else_pc: target, ..
        } => *target = else_pc,
        ResidualOp::Block(_) | ResidualOp::Bandlands | ResidualOp::OreVein(_) => {
            unreachable!("only condition steps carry a jump target")
        }
    }
}

/// The condition under any `not`s of `condition`.
fn base_condition(condition: &MaterialCondition) -> &MaterialCondition {
    let mut condition = condition;
    while let MaterialCondition::Not(inner) = condition {
        condition = inner;
    }
    condition
}

fn resolve_anchor(anchor: VerticalAnchor, context: &MaterialContext<'_>) -> i32 {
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

/// The flags of the block at `y` in column `(x, z)`, reading its section into `flags` the
/// first time: `lowest_loaded` is the lowest section index read so far, and the walk only
/// ever descends, so the loaded sections are a suffix and each is read once per column.
fn column_flags_at(
    chunk: &Chunk,
    x: usize,
    z: usize,
    y: i32,
    flags: &mut [u8],
    lowest_loaded: &mut usize,
) -> u8 {
    #[cfg(test)]
    if BLOCK_WALK.with(std::cell::Cell::get) {
        return plank_world::block_flags::block_flags(chunk.block(x, y, z));
    }
    // Outside the chunk (the walk starts one above the top block when the top one is
    // solid) the answer is air, like `Chunk::block`, and nothing is loaded.
    let Ok(offset) = usize::try_from(y - chunk.min_y()) else {
        return 0;
    };
    if offset >= flags.len() {
        return 0;
    }
    let section = offset / 16;
    while *lowest_loaded > section {
        *lowest_loaded -= 1;
        let index = *lowest_loaded;
        let mut loaded = [0u8; 16];
        if let Some(section) = chunk.sections().get(index) {
            section.column_flags(x, z, &mut loaded);
        }
        flags[index * 16..index * 16 + 16].copy_from_slice(&loaded);
    }
    flags[offset]
}

fn column_height(chunk: &Chunk, x: usize, z: usize, min_y: i32, max_y: i32) -> i32 {
    // Downwards from the top, stepping over sections with only air (no block of theirs can
    // be the first non-air one) and reading the rest a column at a time.
    let min_section_y = chunk.min_section_y();
    let mut y = max_y - 1;
    while y >= min_y {
        let section_y = y.div_euclid(16);
        let section_bottom = section_y * 16;
        let section = usize::try_from(section_y - min_section_y)
            .ok()
            .and_then(|index| chunk.sections().get(index));
        let Some(section) = section.filter(|section| !section.is_empty()) else {
            y = section_bottom - 1;
            continue;
        };
        let mut flags = [0u8; 16];
        section.column_flags(x, z, &mut flags);
        let top = usize::try_from(y - section_bottom).unwrap_or(15).min(15);
        // The scan never goes below `min_y`, like the block-by-block walk it replaces.
        let bottom = usize::try_from((min_y - section_bottom).max(0)).unwrap_or(0);
        for local in (bottom..=top).rev() {
            if flags[local] & NOT_AIR != 0 {
                return section_bottom + i32::try_from(local).unwrap_or(0) + 1;
            }
        }
        y = section_bottom - 1;
    }
    min_y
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

#[cfg(test)]
mod column_height_tests {
    use plank_data::dimension::dimension_type;
    use plank_types::ChunkPos;

    use super::*;

    /// The first non-air block from the top, found block by block.
    fn scanned(chunk: &Chunk, x: usize, z: usize, min_y: i32, max_y: i32) -> i32 {
        (min_y..max_y)
            .rev()
            .find(|y| !blocks::is_air(chunk.block(x, *y, z)))
            .map_or(min_y, |y| y + 1)
    }

    #[test]
    fn skipping_air_sections_finds_the_same_height() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let overworld = dimension_type("minecraft:overworld").unwrap();
        let mut chunk = Chunk::empty(ChunkPos::new(-3, 7), overworld, 0);
        let stone = blocks::default_state("minecraft:stone").unwrap();
        let cave_air = blocks::default_state("minecraft:cave_air").unwrap();
        let water = blocks::default_state("minecraft:water").unwrap();
        for (x, y, z, state) in [
            (0, -64, 0, stone),
            (1, -49, 0, stone),
            (2, -48, 0, stone),
            (3, 63, 4, water),
            (4, 64, 4, cave_air),
            (5, 319, 15, stone),
            (6, 100, 6, stone),
            (6, 200, 6, cave_air),
            (15, 15, 15, stone),
            (15, 16, 15, stone),
        ] {
            chunk.set_block(x, y, z, state);
        }
        for (min_y, max_y) in [(-64, 320), (-64, 256), (-40, 300), (0, 128)] {
            for x in 0..16 {
                for z in 0..16 {
                    assert_eq!(
                        column_height(&chunk, x, z, min_y, max_y),
                        scanned(&chunk, x, z, min_y, max_y),
                        "{x} {z} in {min_y}..{max_y}"
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod ore_extent_tests {
    use plank_data::dimension::dimension_type;
    use plank_types::ChunkPos;

    use super::*;
    use crate::biome::BiomeSource;
    use crate::density::{DensityContext, NoiseGenerator};

    #[test]
    fn the_positive_extent_covers_every_row_that_is_not_non_positive() {
        let volume = DensityVolume::new([2, 5, 2], [0, -3, 0]);
        let mut values = vec![-1.0f32; volume.size()];
        // No positive value: the extent is empty.
        assert_eq!(positive_y_extent(&volume, &values), (i32::MAX, i32::MIN));
        // One positive value at y = 1 (x = 1, z = 1).
        values[volume.index(1, 4, 1)] = 0.5;
        assert_eq!(positive_y_extent(&volume, &values), (1, 1));
        // NaN is not non-positive: it must stay in the extent.
        values[volume.index(0, 0, 0)] = f32::NAN;
        assert_eq!(positive_y_extent(&volume, &values), (-3, 1));
        // -0.0 is non-positive, like the evaluator's `<= 0.0`.
        values[volume.index(0, 0, 0)] = -0.0;
        values[volume.index(1, 0, 1)] = 0.0;
        assert_eq!(positive_y_extent(&volume, &values), (1, 1));
    }

    #[test]
    fn the_shortcut_only_skips_rows_the_density_rejects() {
        plank_mojang::testing::install_templates().expect("official server jar");
        for (seed, settings_id) in [
            (0, "minecraft:overworld"),
            (1_234_567, "minecraft:overworld"),
            (0, "minecraft:nether"),
            (1_234_567, "minecraft:end"),
        ] {
            for (chunk_x, chunk_z) in [(0, 0), (-5, 7)] {
                let pos = ChunkPos::new(chunk_x, chunk_z);
                let generator = NoiseGenerator::new(seed, settings_id).unwrap();
                let settings = generator.settings();
                let dimension = dimension_type(dimension_id(settings_id)).unwrap();
                let volume = settings
                    .chunk_volume(pos, dimension.min_y, dimension.height)
                    .unwrap();
                let noise = ChunkNoise::new(settings, volume, DensityContext::EMPTY);
                let rule = MaterialCompiler::new(seed)
                    .compile_rule(settings_id)
                    .unwrap();
                let program = Arc::new(MaterialProgram::compile(&rule));
                let samples = MaterialSamples::new(&noise, &program, volume);
                for (slot, ore) in samples.ores.iter().enumerate() {
                    let density_volume = ore.density_volume;
                    let row_positive = |volume: &DensityVolume, buffer: &[f32], y: i32| {
                        let mut positive = false;
                        for z in volume.min_z()..=volume.max_z() {
                            for x in volume.min_x()..=volume.max_x() {
                                let index = volume.index(
                                    x - volume.min_x(),
                                    y - volume.min_y(),
                                    z - volume.min_z(),
                                );
                                let value = buffer[index];
                                positive |= value > 0.0 || value.is_nan();
                            }
                        }
                        positive
                    };
                    for y in density_volume.min_y()..=density_volume.max_y() {
                        let positive = row_positive(&density_volume, &ore.density, y);
                        if ore.cannot_apply(&volume, y) {
                            assert!(
                                !positive,
                                "{settings_id} {seed} {chunk_x},{chunk_z}: skipped positive density at {y}"
                            );
                        }
                        // The richness volume must cover every row the density can accept.
                        if positive {
                            assert!(
                                y <= ore.richness_volume.max_y(),
                                "{settings_id} {seed} {chunk_x},{chunk_z}: richness volume misses positive row {y}"
                            );
                        }
                    }

                    // The structural cut is a superset of the true positive rows and the
                    // prefilled prefix holds exactly the full-volume values.
                    let vein = &program.veins[slot];
                    let router = settings.router();
                    let full = noise
                        .sample_volume(router.density_sampler(&vein.density).unwrap(), &volume);
                    for y in volume.min_y()..=volume.max_y() {
                        let in_prefix = y <= density_volume.max_y();
                        if in_prefix {
                            for z in 0..volume.size_z() {
                                for x in 0..volume.size_x() {
                                    assert_eq!(
                                        ore.density[density_volume.index(x, y - volume.min_y(), z)],
                                        full[volume.index(x, y - volume.min_y(), z)],
                                        "{settings_id} {seed} {chunk_x},{chunk_z}: prefix value at {x} {y} {z}"
                                    );
                                }
                            }
                        }
                        if row_positive(&volume, &full, y) {
                            assert!(
                                ore.positive
                                    .is_some_and(|(min_y, max_y)| y >= min_y && y <= max_y),
                                "{settings_id} {seed} {chunk_x},{chunk_z}: missed positive row {y}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn the_ore_shortcut_does_not_change_a_surfaced_chunk() {
        plank_mojang::testing::install_templates().expect("official server jar");
        for (seed, settings_id, chunk) in [
            (0, "minecraft:overworld", (0, 0)),
            (1_234_567, "minecraft:overworld", (-27, -27)),
            (1_234_567, "minecraft:overworld", (8, -45)),
            (0, "minecraft:nether", (0, 0)),
            (1_234_567, "minecraft:nether", (-3, 5)),
            (0, "minecraft:end", (0, 0)),
            (1_234_567, "minecraft:end", (-7, 9)),
        ] {
            let fast = surfaced(seed, settings_id, chunk, false);
            let slow = surfaced(seed, settings_id, chunk, true);
            for y in fast.min_y()..fast.min_y() + i32::try_from(fast.height()).unwrap() {
                for z in 0..16 {
                    for x in 0..16 {
                        assert_eq!(
                            fast.block(x, y, z),
                            slow.block(x, y, z),
                            "{settings_id} {seed} {chunk:?}: {x} {y} {z}"
                        );
                    }
                }
            }
        }
    }

    fn dimension_id(settings_id: &str) -> &'static str {
        match settings_id {
            "minecraft:nether" => "minecraft:the_nether",
            "minecraft:end" => "minecraft:the_end",
            _ => "minecraft:overworld",
        }
    }

    fn biome_source(settings_id: &str) -> BiomeSource {
        match settings_id {
            "minecraft:nether" => BiomeSource::multi_noise("minecraft:nether").unwrap(),
            "minecraft:end" => BiomeSource::the_end().unwrap(),
            _ => BiomeSource::multi_noise("minecraft:overworld").unwrap(),
        }
    }

    /// A chunk with the terrain and biomes filled and the surface pass applied, with the ore
    /// vein shortcut on (`slow` false) or off.
    fn surfaced(seed: i64, settings_id: &str, chunk: (i32, i32), slow: bool) -> Chunk {
        let dimension = dimension_type(dimension_id(settings_id)).unwrap();
        let generator = NoiseGenerator::new(seed, settings_id).unwrap();
        let settings = generator.settings();
        let pos = ChunkPos::new(chunk.0, chunk.1);
        let volume = settings
            .chunk_volume(pos, dimension.min_y, dimension.height)
            .unwrap();
        let noise = ChunkNoise::new(settings, volume, DensityContext::EMPTY);
        let mut filled = generator.fill(&noise, pos, dimension);
        biome_source(settings_id).fill_chunk(settings.router(), &mut filled);
        let surface = SurfaceGenerator::new(seed, settings_id, settings).unwrap();
        ORE_EXTENT_OFF.with(|flag| flag.set(slow));
        surface.apply_with(&mut filled, &noise);
        ORE_EXTENT_OFF.with(|flag| flag.set(false));
        filled
    }
}

#[cfg(test)]
mod column_biome_tests {
    use super::*;

    #[test]
    fn each_column_biome_cell_is_resolved_once() {
        let mut biomes = ColumnBiomes::new(-7, 9);
        let parent_x = (-7i32 - 2) >> 2;
        let parent_z = (9i32 - 2) >> 2;
        let mut calls = 0;
        for y in (-40i32..40).rev() {
            // The same block row is read twice, like a rule tree that asks the biome in
            // several conditions.
            for _ in 0..2 {
                for (dx, dz) in [(0u32, 0u32), (0, 1), (1, 0), (1, 1)] {
                    let expected = y.cast_unsigned().wrapping_mul(31) ^ dx ^ dz.wrapping_mul(256);
                    let (cell_x, cell_z) = (
                        parent_x + i32::try_from(dx).unwrap(),
                        parent_z + i32::try_from(dz).unwrap(),
                    );
                    let value = biomes.get((cell_x, y, cell_z), || {
                        calls += 1;
                        expected
                    });
                    assert_eq!(value, expected, "{dx} {y} {dz}");
                }
            }
        }
        // One resolve per (corner, cell Y), not per read.
        assert_eq!(calls, 80 * 4);
        // A row revisited after the ring moved past it resolves again, to the same value.
        let expected = 39u32.wrapping_mul(31);
        let value = biomes.get((parent_x, 39, parent_z), || {
            calls += 1;
            expected
        });
        assert_eq!(value, expected);
        assert_eq!(calls, 80 * 4 + 1);
    }
}

#[cfg(test)]
mod column_walk_tests {
    use plank_data::dimension::dimension_type;
    use plank_types::ChunkPos;

    use super::*;
    use crate::density::NoiseGenerator;

    /// A chunk whose columns are solid to the very top block for some columns and lower for
    /// others, with air and fluid pockets in the top section of one column.
    fn tall_chunk() -> Chunk {
        let dimension = dimension_type("minecraft:overworld").unwrap();
        let mut chunk = Chunk::empty(ChunkPos::new(0, 0), dimension, 0);
        let top = chunk.min_y() + i32::try_from(chunk.height()).unwrap();
        let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
        let water = plank_data::blocks::default_state("minecraft:water").unwrap();
        for z in 0..16 {
            for x in 0..16 {
                let solid_top = match (x + z) % 3 {
                    0 => top,
                    1 => top - 17,
                    _ => top - 64,
                };
                for y in chunk.min_y()..solid_top {
                    chunk.set_block_unmapped(x, y, z, stone);
                }
            }
        }
        for (y, state) in [
            (top - 1, water),
            (top - 3, 0),
            (top - 5, water),
            (top - 6, 0),
        ] {
            chunk.set_block_unmapped(5, y, 5, state);
        }
        chunk.prime_heightmaps(&plank_world::HeightmapKind::FINAL);
        chunk
    }

    /// The walk reads a column through a section cache; the oracle reads every block
    /// through [`Chunk::block`], as the walk did before. Both runs must leave the chunk
    /// (sections, counts, random-tick lists, heightmaps, post-processing) equal, including
    /// columns that are solid up to the chunk's last block.
    #[test]
    fn the_cached_walk_reads_what_the_block_by_block_walk_reads() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let generator = NoiseGenerator::new(1_234_567, "minecraft:overworld").unwrap();
        let settings = generator.settings();
        let surface = SurfaceGenerator::new(1_234_567, "minecraft:overworld", settings).unwrap();
        let mut cached = tall_chunk();
        let mut oracle = cached.clone();
        BLOCK_WALK.with(|flag| flag.set(true));
        surface.apply(&mut oracle);
        BLOCK_WALK.with(|flag| flag.set(false));
        surface.apply(&mut cached);
        assert_eq!(cached, oracle);
        for (a, b) in cached.sections().iter().zip(oracle.sections()) {
            assert_eq!(a.random_ticks(), b.random_ticks(), "random-tick order");
        }
    }
}
#[cfg(test)]
mod prepared_walk_tests {
    use std::collections::BTreeSet;

    use plank_data::dimension::dimension_type;
    use plank_data::{GameVersion, game_data, registry};
    use plank_types::ChunkPos;

    use super::*;
    use crate::biome::BiomeSource;
    use crate::density::NoiseGenerator;

    /// A fixed-seed picker for the per-block fields a context can carry.
    struct Picker(u64);

    impl Picker {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            self.0 >> 11
        }

        fn between(&mut self, lo: i32, hi: i32) -> i32 {
            let span = u64::try_from(hi - lo + 1).unwrap_or(1);
            lo + i32::try_from(self.next() % span).unwrap_or(0)
        }
    }

    fn dimension_id(settings_id: &str) -> &'static str {
        match settings_id {
            "minecraft:nether" => "minecraft:the_nether",
            "minecraft:end" => "minecraft:the_end",
            _ => "minecraft:overworld",
        }
    }

    fn biome_source(settings_id: &str) -> BiomeSource {
        match settings_id {
            "minecraft:nether" => BiomeSource::multi_noise("minecraft:nether").unwrap(),
            "minecraft:end" => BiomeSource::the_end().unwrap(),
            _ => BiomeSource::multi_noise("minecraft:overworld").unwrap(),
        }
    }

    /// The specialised (prepared) walk, the plain program walk and the tree walk agree on
    /// many columns and block heights of real generated chunks, in both versions and every
    /// dimension's surface rules. The per-block fields (stone depths, water height,
    /// biome) are varied from sample to sample within a column, so a prepared entry must
    /// never have captured one of them; the column fields (surface depth, secondary
    /// noise, gradients) are held at the pass's own values for the column.
    #[test]
    fn the_prepared_walk_matches_the_plain_and_tree_walks() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let biome_count = i32::try_from(
            registry::synced_registry("minecraft:worldgen/biome")
                .expect("biome registry")
                .len(),
        )
        .unwrap_or(1);
        for version in [GameVersion::V26_3, GameVersion::V26_4] {
            game_data::with_version(version, || {
                for (seed, settings_id, chunk) in [
                    (0, "minecraft:overworld", (0, 0)),
                    (1_234_567, "minecraft:overworld", (-5, 7)),
                    (0, "minecraft:nether", (0, 0)),
                    (1_234_567, "minecraft:nether", (-3, 5)),
                    (0, "minecraft:end", (0, 0)),
                    (1_234_567, "minecraft:end", (-7, 9)),
                ] {
                    check_chunk(version, seed, settings_id, chunk, biome_count);
                }
            });
        }
    }

    fn check_chunk(
        version: GameVersion,
        seed: i64,
        settings_id: &str,
        chunk: (i32, i32),
        biome_count: i32,
    ) {
        let dimension = dimension_type(dimension_id(settings_id)).unwrap();
        let generator = NoiseGenerator::new(seed, settings_id).unwrap();
        let settings = generator.settings();
        let pos = ChunkPos::new(chunk.0, chunk.1);
        let volume = settings
            .chunk_volume(pos, dimension.min_y, dimension.height)
            .unwrap();
        let noise = ChunkNoise::new(settings, volume, DensityContext::EMPTY);
        let mut filled = generator.fill(&noise, pos, dimension);
        biome_source(settings_id).fill_chunk(settings.router(), &mut filled);
        let surface = SurfaceGenerator::new(seed, settings_id, settings).unwrap();
        let samples = MaterialSamples::new(&noise, &surface.program, volume);
        let min_y = filled.min_y().max(settings.min_y());
        let max_y = (filled.min_y() + i32::try_from(filled.height()).unwrap_or(0))
            .min(settings.min_y() + settings.height());
        // Heights to read in every column: a stride plus the anchor heights the rules use.
        let mut heights: BTreeSet<i32> = (min_y..max_y).step_by(5).collect();
        for y in [min_y, min_y + 1, 0, 1, 32, 35, 63, 64, 74, 97, max_y - 1] {
            if y >= min_y && y < max_y {
                heights.insert(y);
            }
        }
        let mut column = ColumnConditions::new(surface.program.conditions.len());
        let mut picker = Picker(0x9E37_79B9_7F4A_7C15 ^ seed.cast_unsigned());
        for x in 0..16 {
            for z in 0..16 {
                column.reset();
                let world_x = pos.x * 16 + i32::try_from(x).unwrap_or(0);
                let world_z = pos.z * 16 + i32::try_from(z).unwrap_or(0);
                let surface_depth = surface.surface_depth(world_x, world_z);
                let surface_secondary =
                    f64::from(surface.noise("minecraft:surface_secondary").get(
                        f64::from(world_x),
                        0.0,
                        f64::from(world_z),
                    ));
                let gradient_x = column_height(&filled, x.min(14) + 1, z, min_y, max_y)
                    - column_height(&filled, x.saturating_sub(1), z, min_y, max_y);
                let gradient_z = column_height(&filled, x, z.min(14) + 1, min_y, max_y)
                    - column_height(&filled, x, z.saturating_sub(1), min_y, max_y);
                for &y in &heights {
                    let stone_depth_above = picker.between(0, 400);
                    let stone_depth_below = picker.between(0, 400);
                    let water_height = if picker.next().is_multiple_of(3) {
                        i32::MIN
                    } else {
                        y + picker.between(-12, 48)
                    };
                    let biome = picker.between(0, biome_count - 1).cast_unsigned();
                    let context = MaterialContext {
                        x: world_x,
                        y,
                        z: world_z,
                        min_y,
                        height: max_y - min_y,
                        surface_depth,
                        surface_secondary,
                        samples: &samples,
                        stone_depth_above,
                        stone_depth_below,
                        water_height,
                        gradient_x,
                        gradient_z,
                        biome,
                    };
                    let prepared = match version {
                        GameVersion::V26_3 => {
                            surface.evaluate_program_prepared::<false>(&context, &mut column)
                        }
                        GameVersion::V26_4 => {
                            surface.evaluate_program_prepared::<true>(&context, &mut column)
                        }
                    };
                    let plain = surface.evaluate_program(&context);
                    let tree = surface.evaluate_tree(&surface.rule, &context);
                    let whereabouts = format!(
                        "{version:?} {settings_id} seed {seed} chunk {chunk:?} at {world_x} {y} {world_z} \
                         stone {stone_depth_above}/{stone_depth_below} water {water_height} biome {biome}"
                    );
                    assert_eq!(prepared, plain, "prepared != plain: {whereabouts}");
                    assert_eq!(prepared, tree, "prepared != tree: {whereabouts}");
                }
            }
        }
    }
}
