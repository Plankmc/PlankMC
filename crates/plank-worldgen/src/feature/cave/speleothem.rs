//! Speleothems: the single pointed spike (`minecraft:speleothem`), the clustered
//! formations (`minecraft:speleothem_cluster`) and the large paired columns
//! (`minecraft:large_dripstone`, `minecraft:large_speleothem` in the later
//! build), with the shared column, ring and profile helpers they all build on.

use serde_json::Value;

use plank_game::loot::random::RandomSource;
use plank_game::world::Direction;
use plank_types::BlockPos;
use plank_world::HeightmapKind;

use super::super::blockset::{BlockSet, block_index};
use super::super::level::{FeatureLevel, offset, step};
use super::super::provider::{FloatProvider, IntProvider, with_property};
use super::super::{FeatureContext, FeatureError, Placer, invalid};
use super::{
    Column, HORIZONTAL, Object, block_set_field, float_field, float_provider_field, int_field,
    int_max, int_min, int_provider_field, is_air, is_block, known, mth_cos, mth_sin,
    random_direction, state_field,
};
use crate::random::Random;

// ----- SpeleothemUtils ---------------------------------------------------------------------

/// The base block, pointed block and replaceable set of a speleothem kind.
#[derive(Debug, Clone)]
struct Blocks {
    /// Registry id of the base block.
    base: u32,
    /// Default state of the base block.
    base_state: u16,
    /// Registry id of the pointed block.
    pointed: u32,
    /// Default state of the pointed block.
    pointed_state: u16,
    replaceable: BlockSet,
}

impl Blocks {
    fn decode(object: &Object) -> Result<Self, FeatureError> {
        let base = state_field(object, "base_block")?;
        let pointed = state_field(object, "pointed_block")?;
        let default = |state: u16| {
            plank_data::blocks::block_of_state(state).map_or(state, |block| block.default_state)
        };
        Ok(Self {
            base: block_index(base),
            base_state: default(base),
            pointed: block_index(pointed),
            pointed_state: default(pointed),
            replaceable: block_set_field(object, "replaceable_blocks")?,
        })
    }

    /// `isBase`: the base block or a replaceable block.
    fn is_base(&self, state: u16) -> bool {
        is_block(state, self.base) || self.replaceable.contains(state)
    }

    /// `placeBaseBlockIfPossible`.
    fn place_base(&self, level: &mut FeatureLevel<'_>, pos: BlockPos) -> bool {
        if self.replaceable.contains(level.block(pos)) {
            level.set_block(pos, self.base_state, 2);
            true
        } else {
            false
        }
    }

    /// `createPointedBlock(direction, thickness)`.
    fn pointed(&self, direction: Direction, thickness: &str) -> u16 {
        let state = with_property(
            self.pointed_state,
            "vertical_direction",
            super::direction_name(direction),
        );
        with_property(state, "thickness", thickness)
    }

    /// `growSpeleothem`: a column of `height` pointed blocks from `start` towards `tip`, when
    /// the block behind `start` is a base.
    fn grow(
        &self,
        level: &mut FeatureLevel<'_>,
        start: BlockPos,
        tip: Direction,
        height: i32,
        merged_tip: bool,
        transformer: BaseBlockTransformer,
    ) {
        if !self.is_base(level.block(step(start, tip.opposite()))) {
            return;
        }
        let mut column = Vec::new();
        if height >= 3 {
            column.push("base");
            column.extend(std::iter::repeat_n(
                "middle",
                usize::try_from(height - 3).unwrap_or(0),
            ));
        }
        if height >= 2 {
            column.push("frustum");
        }
        if height >= 1 {
            column.push(if merged_tip { "tip_merge" } else { "tip" });
        }
        let mut pos = start;
        for (index, thickness) in column.into_iter().enumerate() {
            let mut state = self.pointed(tip, thickness);
            if is_block(state, self.pointed) {
                let water = level.fluid(pos).is_water();
                state = with_property(state, "waterlogged", if water { "true" } else { "false" });
            }
            if index == 0 && transformer == BaseBlockTransformer::SetAttached {
                state = with_property(state, "attached", "true");
            }
            level.set_block(pos, state, 2);
            pos = step(pos, tip);
        }
    }
}

/// `isEmptyOrWater`.
fn is_empty_or_water(state: u16) -> bool {
    is_air(state) || is_block(state, known().water)
}

/// `isNeitherEmptyNorWater`.
fn is_neither_empty_nor_water(state: u16) -> bool {
    !is_empty_or_water(state)
}

/// `isEmptyOrWaterOrLava`.
fn is_empty_or_water_or_lava(state: u16) -> bool {
    is_empty_or_water(state) || is_block(state, known().lava)
}

/// `getAvailableSpeleothemHeight`: how much of `desired` fits towards `direction`.
fn available_speleothem_height(
    level: &FeatureLevel<'_>,
    base: BlockPos,
    direction: Direction,
    desired: i32,
    can_place: impl Fn(u16) -> bool,
) -> i32 {
    let mut pos = base;
    let mut available = 0;
    while available < desired && can_place(level.block(pos)) {
        available += 1;
        pos = step(pos, direction);
    }
    available
}

/// The tapered profile of a wide dripstone column: a reach below the blunt
/// tip is read at the tip itself, the curve terms are the flare, the shoulder
/// and the logarithmic falloff of the normalised reach, and a negative result
/// reads as zero height. Term order matters as written.
fn dripstone_profile_height(
    reach: f64,
    full_radius: f64,
    height_scale: f64,
    blunt_tip: f64,
) -> f64 {
    let working_reach = if reach < blunt_tip { blunt_tip } else { reach };
    let normalised = working_reach / full_radius * 0.384;
    let (flare, shoulder, falloff) = profile_curve_terms(normalised);
    let raised = height_scale * (flare - shoulder - falloff);
    raised.max(0.0) / 0.384 * full_radius
}

/// The three terms of the taper curve at a normalised reach: the growing
/// flare, the shoulder it grows against, and the logarithmic falloff.
fn profile_curve_terms(normalised_reach: f64) -> (f64, f64, f64) {
    let flare = 0.75 * normalised_reach.powf(1.333_333_333_333_333_3);
    let shoulder = normalised_reach.powf(0.666_666_666_666_666_6);
    let falloff = 0.333_333_333_333_333_3 * normalised_reach.ln();
    (flare, shoulder, falloff)
}

/// Whether the ring of the given radius around `centre` sits in stone: the
/// centre and every sampled ring cell must be solid. Sampling order matters:
/// the centre is read first, then the ring is walked by repeated angle steps
/// (cosine offset before sine offset at each step), stopping at the first
/// open cell.
#[allow(clippy::cast_possible_truncation, reason = "the ring offsets truncate")]
fn ring_sits_in_stone(world: &FeatureLevel<'_>, centre: BlockPos, ring_radius: i32) -> bool {
    if is_empty_or_water_or_lava(world.block(centre)) {
        return false;
    }
    #[allow(clippy::cast_precision_loss, reason = "small radius")]
    let ring_span = ring_radius as f32;
    let angle_step = 6.0f32 / ring_span;
    let full_turn = (std::f64::consts::PI * 2.0) as f32;
    std::iter::successors(Some(0.0f32), |angle| Some(angle + angle_step))
        .take_while(|angle| *angle < full_turn)
        .all(|angle| {
            let east = (mth_cos(f64::from(angle)) * ring_span) as i32;
            let north = (mth_sin(f64::from(angle)) * ring_span) as i32;
            !is_empty_or_water_or_lava(world.block(offset(centre, east, 0, north)))
        })
}

// ----- SpeleothemFeature -------------------------------------------------------------------

#[derive(Debug)]
pub(super) struct Speleothem {
    blocks: Blocks,
    chance_of_taller_generation: f32,
    chance_of_directional_spread: f32,
    chance_of_spread_radius2: f32,
    chance_of_spread_radius3: f32,
}

impl Speleothem {
    pub(super) fn decode(object: &Object) -> Result<Self, FeatureError> {
        Ok(Self {
            blocks: Blocks::decode(object)?,
            chance_of_taller_generation: float_field(
                object,
                "chance_of_taller_generation",
                Some(0.2),
            )?,
            chance_of_directional_spread: float_field(
                object,
                "chance_of_directional_spread",
                Some(0.7),
            )?,
            chance_of_spread_radius2: float_field(object, "chance_of_spread_radius2", Some(0.5))?,
            chance_of_spread_radius3: float_field(object, "chance_of_spread_radius3", Some(0.5))?,
        })
    }

    fn tip_direction(
        &self,
        level: &FeatureLevel<'_>,
        pos: BlockPos,
        random: &mut Random,
    ) -> Option<Direction> {
        let above = self.blocks.is_base(level.block(offset(pos, 0, 1, 0)));
        let below = self.blocks.is_base(level.block(offset(pos, 0, -1, 0)));
        match (above, below) {
            (true, true) => Some(if random.next_boolean() {
                Direction::Down
            } else {
                Direction::Up
            }),
            (true, false) => Some(Direction::Down),
            (false, true) => Some(Direction::Up),
            (false, false) => None,
        }
    }

    /// One arm of the base patch past its first step: the second-step chance,
    /// then a random direction and a placement, then the third-step chance,
    /// then a random direction and a placement. Draw order matters exactly as
    /// written; a failed chance ends the arm.
    fn extend_patch_arm(
        &self,
        level: &mut FeatureLevel<'_>,
        random: &mut Random,
        first_step: BlockPos,
    ) {
        if random.next_float() > self.chance_of_spread_radius2 {
            return;
        }
        let second_step = step(first_step, random_direction(random));
        self.blocks.place_base(level, second_step);
        if random.next_float() > self.chance_of_spread_radius3 {
            return;
        }
        let third_step = step(second_step, random_direction(random));
        self.blocks.place_base(level, third_step);
    }

    /// The patch of base blocks around one spike root: the centre first, then
    /// one arm per horizontal direction in order. Draw order matters: each
    /// arm's directional chance is drawn before its first placement, and a
    /// failed chance skips the rest of that arm.
    fn spread_base_patch(
        &self,
        level: &mut FeatureLevel<'_>,
        random: &mut Random,
        patch_centre: BlockPos,
    ) {
        self.blocks.place_base(level, patch_centre);
        for arm_direction in HORIZONTAL {
            if random.next_float() > self.chance_of_directional_spread {
                continue;
            }
            let first_step = step(patch_centre, arm_direction);
            self.blocks.place_base(level, first_step);
            self.extend_patch_arm(level, random, first_step);
        }
    }
}

impl Placer for Speleothem {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        let level: &mut FeatureLevel<'_> = context.level;
        let Some(tip) = self.tip_direction(level, origin, random) else {
            return false;
        };
        let root = step(origin, tip.opposite());
        self.spread_base_patch(level, random, root);
        let taller = random.next_float() < self.chance_of_taller_generation
            && is_empty_or_water(level.block(step(origin, tip)));
        self.blocks.grow(
            level,
            origin,
            tip,
            if taller { 2 } else { 1 },
            false,
            BaseBlockTransformer::None,
        );
        true
    }
}

// ----- SpeleothemClusterFeature ------------------------------------------------------------

#[derive(Debug)]
pub(super) struct SpeleothemCluster {
    blocks: Blocks,
    floor_to_ceiling_search_range: i32,
    height: IntProvider,
    radius: IntProvider,
    max_stalagmite_stalactite_height_diff: i32,
    height_deviation: i32,
    layer_thickness: IntProvider,
    density: FloatProvider,
    wetness: FloatProvider,
    chance_at_max_distance_from_center: f32,
    max_distance_from_edge_affecting_chance: i32,
    max_distance_from_center_affecting_height_bias: i32,
    /// 26.4 placement options; the 26.3 behaviour is selected by version, not by these.
    placement: PlacementOptions,
}

/// `SpeleothemClusterFeature.PlacementMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum PlacementMode {
    #[default]
    FloorAndCeiling,
    FloorOnly,
    CeilingOnly,
}

/// `SpeleothemUtils.BaseBlockTransformer`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum BaseBlockTransformer {
    #[default]
    None,
    SetAttached,
}

/// `SpeleothemClusterFeature.PlacementOptions` (26.4, optional in the codec).
#[derive(Debug, Clone, Copy)]
struct PlacementOptions {
    mode: PlacementMode,
    transformer: BaseBlockTransformer,
    allow_water: bool,
}

impl Default for PlacementOptions {
    fn default() -> Self {
        Self {
            mode: PlacementMode::FloorAndCeiling,
            transformer: BaseBlockTransformer::None,
            allow_water: true,
        }
    }
}

impl PlacementOptions {
    fn decode(object: &Object) -> Result<Self, FeatureError> {
        let Some(value) = object.get("placement_options") else {
            return Ok(Self::default());
        };
        let options = value
            .as_object()
            .ok_or_else(|| invalid("placement_options must be an object"))?;
        let string = |name: &str| -> Result<&str, FeatureError> {
            options
                .get(name)
                .and_then(Value::as_str)
                .ok_or_else(|| invalid(format!("placement_options.{name} must be a string")))
        };
        let mode = match string("placement_mode")? {
            "floor_and_ceiling" => PlacementMode::FloorAndCeiling,
            "floor_only" => PlacementMode::FloorOnly,
            "ceiling_only" => PlacementMode::CeilingOnly,
            other => return Err(invalid(format!("unknown placement_mode '{other}'"))),
        };
        let transformer = match string("base_block_transformer")? {
            "none" => BaseBlockTransformer::None,
            "set_attached" => BaseBlockTransformer::SetAttached,
            other => return Err(invalid(format!("unknown base_block_transformer '{other}'"))),
        };
        let allow_water = options
            .get("allow_water_placement")
            .and_then(Value::as_bool)
            .ok_or_else(|| invalid("placement_options.allow_water_placement must be a bool"))?;
        Ok(Self {
            mode,
            transformer,
            allow_water,
        })
    }
}

/// The surveyed ends of one cluster column: the ground and roof cells of the
/// open run after placement filtering, the raw scan behind them (the later
/// build caps run heights by the scanned run), and which build's rules apply.
#[derive(Debug, Clone, Copy)]
struct ClusterColumnEnds {
    ground: Option<i32>,
    roof: Option<i32>,
    scanned: Column,
    refined: bool,
}

/// Splits two run heights that cross inside the column at a drawn meeting
/// level. The meeting draw runs only where the runs actually cross.
fn split_overlapping_heights(
    roof: Option<i32>,
    ground: Option<i32>,
    hanging: i32,
    rising: i32,
    random: &mut Random,
) -> (i32, i32) {
    let (Some(roof_y), Some(ground_y)) = (roof, ground) else {
        return (hanging, rising);
    };
    if roof_y - hanging > ground_y + rising {
        return (hanging, rising);
    }
    let lowest_meeting = (roof_y - hanging).max(ground_y + 1);
    let highest_meeting = (ground_y + rising).min(roof_y - 1);
    let meeting =
        random.next_int_bounded(highest_meeting + 1 - lowest_meeting + 1) + lowest_meeting;
    (roof_y - meeting, meeting - 1 - ground_y)
}

impl SpeleothemCluster {
    pub(super) fn decode(object: &Object) -> Result<Self, FeatureError> {
        Ok(Self {
            blocks: Blocks::decode(object)?,
            floor_to_ceiling_search_range: int_field(
                object,
                "floor_to_ceiling_search_range",
                None,
            )?,
            height: int_provider_field(object, "height")?,
            radius: int_provider_field(object, "radius")?,
            max_stalagmite_stalactite_height_diff: int_field(
                object,
                "max_stalagmite_stalactite_height_diff",
                None,
            )?,
            height_deviation: int_field(object, "height_deviation", None)?,
            layer_thickness: int_provider_field(object, "speleothem_block_layer_thickness")?,
            density: float_provider_field(object, "density")?,
            wetness: float_provider_field(object, "wetness")?,
            chance_at_max_distance_from_center: float_field(
                object,
                "chance_of_speleothem_at_max_distance_from_center",
                None,
            )?,
            max_distance_from_edge_affecting_chance: int_field(
                object,
                "max_distance_from_edge_affecting_chance_of_speleothem",
                None,
            )?,
            max_distance_from_center_affecting_height_bias: int_field(
                object,
                "max_distance_from_center_affecting_height_bias",
                None,
            )?,
            placement: PlacementOptions::decode(object)?,
        })
    }

    /// `getChanceOfStalagmiteOrStalactite` (the `float` overload of `Mth.clampedMap`).
    #[allow(clippy::cast_precision_loss, reason = "small distances")]
    fn chance(&self, x_radius: i32, z_radius: i32, dx: i32, dz: i32) -> f64 {
        let x_edge = x_radius - dx.abs();
        let z_edge = z_radius - dz.abs();
        let edge = x_edge.min(z_edge);
        let t = edge as f32 / self.max_distance_from_edge_affecting_chance as f32;
        let to_min = self.chance_at_max_distance_from_center;
        let value = if t < 0.0 {
            to_min
        } else if t > 1.0 {
            1.0
        } else {
            to_min + t * (1.0 - to_min)
        };
        f64::from(value)
    }

    /// The centre-biased mean height for an offset: half the tallest height at
    /// the centre, falling to zero at the outermost reach, and holding the
    /// nearer endpoint outside that reach. The mapped value keeps its
    /// endpoint precedence as written.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        reason = "the mean is read as a float"
    )]
    fn centre_biased_mean(&self, east: i32, north: i32, tallest: i32) -> f32 {
        let centre_distance = f64::from(east.abs() + north.abs());
        let outer_reach = f64::from(self.max_distance_from_center_affecting_height_bias);
        let centre_value = f64::from(tallest) / 2.0;
        let along = centre_distance / outer_reach;
        let mapped = if along < 0.0 {
            centre_value
        } else if along > 1.0 {
            0.0
        } else {
            centre_value + along * (0.0 - centre_value)
        };
        mapped as f32
    }

    /// A biased column height for this offset, or zero when the density draw
    /// fails. Draw order matters: the density draw runs before the gaussian
    /// deviation.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        reason = "the height is read as a float and truncated at the end"
    )]
    fn sampled_column_height(
        &self,
        random: &mut Random,
        east: i32,
        north: i32,
        density: f32,
        tallest: i32,
    ) -> i32 {
        if random.next_float() > density {
            return 0;
        }
        let mean_height = self.centre_biased_mean(east, north, tallest);
        let spread = self.height_deviation as f32;
        let drawn = mean_height + random.next_gaussian() as f32 * spread;
        if drawn < 0.0 {
            0
        } else {
            drawn.min(tallest as f32) as i32
        }
    }

    /// `canPlacePool`.
    fn can_place_pool(&self, level: &FeatureLevel<'_>, pos: BlockPos) -> bool {
        let state = level.block(pos);
        if is_block(state, known().water)
            || is_block(state, self.blocks.base)
            || is_block(state, self.blocks.pointed)
        {
            return false;
        }
        if level.fluid(offset(pos, 0, 1, 0)).is_water() {
            return false;
        }
        let adjacent_ok = |pos: BlockPos| {
            let state = level.block(pos);
            known().base_stone_overworld.contains(state) || level.fluid(pos).is_water()
        };
        HORIZONTAL
            .into_iter()
            .all(|direction| adjacent_ok(step(pos, direction)))
            && adjacent_ok(offset(pos, 0, -1, 0))
    }

    /// `replaceBlocksWithBaseBlocks`.
    fn replace_with_base(
        &self,
        level: &mut FeatureLevel<'_>,
        first: BlockPos,
        count: i32,
        direction: Direction,
    ) {
        let mut pos = first;
        for _ in 0..count {
            if !self.blocks.place_base(level, pos) {
                return;
            }
            pos = step(pos, direction);
        }
    }

    /// Surveys one cluster column: the open run between the first solid cells
    /// above and below, under this build's placement rules. The later build
    /// reads cells by its water option and drops the side its placement mode
    /// excludes; the raw scan is kept because its height caps later runs.
    fn survey_cluster_column(
        &self,
        level: &FeatureLevel<'_>,
        pos: BlockPos,
    ) -> Option<ClusterColumnEnds> {
        if plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4) {
            let open_cell = |block: u16| {
                if self.placement.allow_water {
                    is_empty_or_water(block)
                } else {
                    is_air(block)
                }
            };
            let scanned = Column::scan(
                level,
                pos,
                self.floor_to_ceiling_search_range,
                open_cell,
                is_neither_empty_nor_water,
            )?;
            let placed = self.filter_placement_column(scanned);
            Some(ClusterColumnEnds {
                ground: placed.floor,
                roof: placed.ceiling,
                scanned,
                refined: true,
            })
        } else {
            let scanned = Column::scan(
                level,
                pos,
                self.floor_to_ceiling_search_range,
                is_empty_or_water,
                is_neither_empty_nor_water,
            )?;
            Some(ClusterColumnEnds {
                ground: scanned.floor,
                roof: scanned.ceiling,
                scanned,
                refined: false,
            })
        }
    }

    /// Fills the ground cell with water when the wetness draw and the pool
    /// test both pass, returning the lowered ground. Draw order matters: the
    /// wetness draw runs before the pool test, even with no ground.
    fn fill_pool_if_wet(
        &self,
        level: &mut FeatureLevel<'_>,
        random: &mut Random,
        pos: BlockPos,
        ground: Option<i32>,
        wetness_chance: f32,
    ) -> Option<i32> {
        let wet_draw = random.next_float() < wetness_chance;
        let ground_y = ground?;
        if wet_draw && self.can_place_pool(level, BlockPos::new(pos.x, ground_y, pos.z)) {
            level.set_block(
                BlockPos::new(pos.x, ground_y, pos.z),
                known().water_state,
                2,
            );
            Some(ground_y - 1)
        } else {
            None
        }
    }

    /// The hanging run's height from the roof: zero unless the growth draw,
    /// a roof and a non-lava roof cell all pass. Draw order matters: the
    /// growth draw first, then the thickness sample and the base bedding,
    /// then the biased height draw.
    #[allow(
        clippy::too_many_arguments,
        reason = "one column's worth of placement inputs"
    )]
    fn hanging_height(
        &self,
        level: &mut FeatureLevel<'_>,
        random: &mut Random,
        pos: BlockPos,
        ends: &ClusterColumnEnds,
        ground: Option<i32>,
        east: i32,
        north: i32,
        growth_chance: f64,
        density: f32,
        tallest: i32,
    ) -> i32 {
        let growth_draw = random.next_double() < growth_chance;
        let Some(roof_y) = ends.roof else {
            return 0;
        };
        if !growth_draw
            || is_block(
                level.block(BlockPos::new(pos.x, roof_y, pos.z)),
                known().lava,
            )
        {
            return 0;
        }
        let bedding = self.layer_thickness.sample(random);
        self.replace_with_base(
            level,
            BlockPos::new(pos.x, roof_y, pos.z),
            bedding,
            Direction::Up,
        );
        let cap = if ends.refined {
            let mut cap = self.max_height_for_column(ends.scanned, tallest);
            if self.placement.mode == PlacementMode::FloorAndCeiling
                && let Some(ground_y) = ground
            {
                cap = tallest.min(roof_y - ground_y);
            }
            cap
        } else {
            match ground {
                Some(ground_y) => tallest.min(roof_y - ground_y),
                None => tallest,
            }
        };
        self.sampled_column_height(random, east, north, density, cap)
    }

    /// The rising run's height from the ground: zero unless the growth draw,
    /// a ground and a non-lava ground cell all pass. Draw order matters: the
    /// growth draw first, then the thickness sample and the base bedding,
    /// then either the height-difference draw (only with a roof) or the
    /// biased height draw.
    #[allow(
        clippy::too_many_arguments,
        reason = "one column's worth of placement inputs"
    )]
    fn rising_height(
        &self,
        level: &mut FeatureLevel<'_>,
        random: &mut Random,
        pos: BlockPos,
        ends: &ClusterColumnEnds,
        ground: Option<i32>,
        hanging: i32,
        east: i32,
        north: i32,
        growth_chance: f64,
        density: f32,
        tallest: i32,
    ) -> i32 {
        let growth_draw = random.next_double() < growth_chance;
        let Some(ground_y) = ground else {
            return 0;
        };
        if !growth_draw
            || is_block(
                level.block(BlockPos::new(pos.x, ground_y, pos.z)),
                known().lava,
            )
        {
            return 0;
        }
        let bedding = self.layer_thickness.sample(random);
        self.replace_with_base(
            level,
            BlockPos::new(pos.x, ground_y, pos.z),
            bedding,
            Direction::Down,
        );
        if ends.roof.is_some() {
            let allowance = self.max_stalagmite_stalactite_height_diff;
            0.max(hanging + random.next_int_bounded(2 * allowance + 1) - allowance)
        } else {
            let cap = if ends.refined {
                self.max_height_for_column(ends.scanned, tallest)
            } else {
                tallest
            };
            self.sampled_column_height(random, east, north, density, cap)
        }
    }

    /// Fits both run heights to the open cells actually available in the
    /// later build; the earlier build keeps its heights as drawn.
    fn fit_to_available_space(
        &self,
        level: &FeatureLevel<'_>,
        pos: BlockPos,
        ends: &ClusterColumnEnds,
        ground: Option<i32>,
        hanging: i32,
        rising: i32,
    ) -> (i32, i32) {
        if !ends.refined {
            return (hanging, rising);
        }
        let open_cell = |block: u16| {
            if self.placement.allow_water {
                is_empty_or_water(block)
            } else {
                is_air(block)
            }
        };
        let hanging = match ends.roof {
            Some(roof_y) => available_speleothem_height(
                level,
                BlockPos::new(pos.x, roof_y - 1, pos.z),
                Direction::Down,
                hanging,
                open_cell,
            ),
            None => hanging,
        };
        let rising = match ground {
            Some(ground_y) => available_speleothem_height(
                level,
                BlockPos::new(pos.x, ground_y + 1, pos.z),
                Direction::Up,
                rising,
                open_cell,
            ),
            None => rising,
        };
        (hanging, rising)
    }

    /// Grows both pointed runs of the column, ceiling run before floor run.
    #[allow(
        clippy::too_many_arguments,
        reason = "one column's worth of placement inputs"
    )]
    fn grow_both_ends(
        &self,
        level: &mut FeatureLevel<'_>,
        pos: BlockPos,
        roof: Option<i32>,
        ground: Option<i32>,
        hanging: i32,
        rising: i32,
        tips_merged: bool,
        transformer: BaseBlockTransformer,
    ) {
        if let Some(roof_y) = roof {
            self.blocks.grow(
                level,
                BlockPos::new(pos.x, roof_y - 1, pos.z),
                Direction::Down,
                hanging,
                tips_merged,
                transformer,
            );
        }
        if let Some(ground_y) = ground {
            self.blocks.grow(
                level,
                BlockPos::new(pos.x, ground_y + 1, pos.z),
                Direction::Up,
                rising,
                tips_merged,
                transformer,
            );
        }
    }

    /// Builds the pointed runs of one cluster column. Draw order matters
    /// throughout: pool chance, then each run's growth chance before its
    /// thickness and height draws, the overlap draw only where the runs
    /// cross, and the merge draw before growth.
    #[allow(
        clippy::too_many_arguments,
        reason = "one column's worth of placement inputs"
    )]
    fn grow_cluster_column(
        &self,
        level: &mut FeatureLevel<'_>,
        random: &mut Random,
        pos: BlockPos,
        east: i32,
        north: i32,
        wetness_chance: f32,
        growth_chance: f64,
        tallest: i32,
        density: f32,
    ) {
        let Some(ends) = self.survey_cluster_column(level, pos) else {
            return;
        };
        if ends.roof.is_none() && ends.ground.is_none() {
            return;
        }
        let ground = self
            .fill_pool_if_wet(level, random, pos, ends.ground, wetness_chance)
            .or(ends.ground);
        let hanging = self.hanging_height(
            level,
            random,
            pos,
            &ends,
            ground,
            east,
            north,
            growth_chance,
            density,
            tallest,
        );
        let rising = self.rising_height(
            level,
            random,
            pos,
            &ends,
            ground,
            hanging,
            east,
            north,
            growth_chance,
            density,
            tallest,
        );
        let (hanging, rising) =
            split_overlapping_heights(ends.roof, ground, hanging, rising, random);
        let (hanging, rising) =
            self.fit_to_available_space(level, pos, &ends, ground, hanging, rising);
        let tips_merged = random.next_boolean()
            && hanging > 0
            && rising > 0
            && Column {
                floor: ground,
                ceiling: ends.roof,
            }
            .height()
                == Some(hanging + rising);
        let transformer = if ends.refined {
            self.placement.transformer
        } else {
            BaseBlockTransformer::None
        };
        self.grow_both_ends(
            level,
            pos,
            ends.roof,
            ground,
            hanging,
            rising,
            tips_merged,
            transformer,
        );
    }

    /// `filterPlacementColumn`.
    fn filter_placement_column(&self, column: Column) -> Column {
        Column {
            floor: if self.placement.mode == PlacementMode::CeilingOnly {
                None
            } else {
                column.floor
            },
            ceiling: if self.placement.mode == PlacementMode::FloorOnly {
                None
            } else {
                column.ceiling
            },
        }
    }

    /// `getMaxHeightForThisColumn`.
    fn max_height_for_column(&self, scanned: Column, cluster_height: i32) -> i32 {
        if self.placement.mode != PlacementMode::FloorAndCeiling
            && let Some(height) = scanned.height()
        {
            return cluster_height.min(height);
        }
        cluster_height
    }

    /// The cluster-wide draws for one placement. Draw order matters: tallest
    /// height, wetness share, fill density, east reach, north reach.
    fn draw_cluster_sweep(&self, random: &mut Random) -> ClusterSweep {
        ClusterSweep {
            tallest: self.height.sample(random),
            wetness_share: self.wetness.sample(random),
            fill_density: self.density.sample(random),
            east_reach: self.radius.sample(random),
            north_reach: self.radius.sample(random),
        }
    }

    /// Sweeps the drawn reaches column by column around `anchor`. Column
    /// order matters: east offsets sweep outer, north offsets inner.
    fn sweep_cluster_columns(
        &self,
        level: &mut FeatureLevel<'_>,
        draws: &mut Random,
        anchor: BlockPos,
        sweep: ClusterSweep,
    ) {
        for east in -sweep.east_reach..=sweep.east_reach {
            for north in -sweep.north_reach..=sweep.north_reach {
                let growth_chance = self.chance(sweep.east_reach, sweep.north_reach, east, north);
                let column_pos = offset(anchor, east, 0, north);
                self.grow_cluster_column(
                    level,
                    draws,
                    column_pos,
                    east,
                    north,
                    sweep.wetness_share,
                    growth_chance,
                    sweep.tallest,
                    sweep.fill_density,
                );
            }
        }
    }
}

/// The values drawn once for a whole cluster placement, before the column
/// sweep starts.
#[derive(Debug, Clone, Copy)]
struct ClusterSweep {
    tallest: i32,
    wetness_share: f32,
    fill_density: f32,
    east_reach: i32,
    north_reach: i32,
}

impl Placer for SpeleothemCluster {
    fn place(
        &self,
        placement_context: &mut FeatureContext<'_, '_>,
        draws: &mut Random,
        anchor: BlockPos,
    ) -> bool {
        let feature_level: &mut FeatureLevel<'_> = placement_context.level;
        if !is_empty_or_water(feature_level.block(anchor)) {
            return false;
        }
        let sweep = self.draw_cluster_sweep(draws);
        self.sweep_cluster_columns(feature_level, draws, anchor, sweep);
        true
    }
}

// ----- LargeDripstoneFeature ---------------------------------------------------------------

#[derive(Debug)]
pub(super) struct LargeColumnPair {
    replaceable: BlockSet,
    /// The block the column is embedded in: `dripstone_block` in 26.3, configurable from
    /// 26.4 (`large_speleothem`).
    base_block: u32,
    /// Default state of `base_block`, what the column is made of.
    base_state: u16,
    floor_to_ceiling_search_range: i32,
    column_radius: IntProvider,
    height_scale: FloatProvider,
    max_column_radius_to_cave_height_ratio: f32,
    stalactite_bluntness: FloatProvider,
    stalagmite_bluntness: FloatProvider,
    wind_speed: FloatProvider,
    min_radius_for_wind: i32,
    min_bluntness_for_wind: f32,
}

impl LargeColumnPair {
    pub(super) fn decode(object: &Object) -> Result<Self, FeatureError> {
        Ok(Self {
            replaceable: block_set_field(object, "replaceable_blocks")?,
            base_block: if object.contains_key("base_block") {
                block_index(state_field(object, "base_block")?)
            } else {
                known().dripstone_block
            },
            base_state: if object.contains_key("base_block") {
                state_field(object, "base_block")?
            } else {
                plank_data::blocks::default_state("minecraft:dripstone_block").unwrap_or_default()
            },
            floor_to_ceiling_search_range: int_field(
                object,
                "floor_to_ceiling_search_range",
                Some(30),
            )?,
            column_radius: int_provider_field(object, "column_radius")?,
            height_scale: float_provider_field(object, "height_scale")?,
            max_column_radius_to_cave_height_ratio: float_field(
                object,
                "max_column_radius_to_cave_height_ratio",
                None,
            )?,
            stalactite_bluntness: float_provider_field(object, "stalactite_bluntness")?,
            stalagmite_bluntness: float_provider_field(object, "stalagmite_bluntness")?,
            wind_speed: float_provider_field(object, "wind_speed")?,
            min_radius_for_wind: int_field(object, "min_radius_for_wind", None)?,
            min_bluntness_for_wind: float_field(object, "min_bluntness_for_wind", None)?,
        })
    }

    /// Measures the cave span at `origin`: the ground and roof cells and the
    /// clear height between them, or none when the origin is not inside a
    /// bounded open run.
    fn measure_cave_span(&self, level: &FeatureLevel<'_>, origin: BlockPos) -> Option<CaveSpan> {
        let known_blocks = known();
        let edge = |block: u16| {
            is_block(block, self.base_block)
                || self.replaceable.contains(block)
                || is_block(block, known_blocks.lava)
        };
        let column = Column::scan(
            level,
            origin,
            self.floor_to_ceiling_search_range,
            is_empty_or_water,
            edge,
        )?;
        Some(CaveSpan {
            ground_y: column.floor?,
            roof_y: column.ceiling?,
            clear_height: column.height()?,
        })
    }

    /// Draws the column radius for a cave of the given clear height: the
    /// height-scaled bound clamped into the provider's range, then one draw.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        reason = "the height scales as a float and truncates"
    )]
    fn draw_column_radius(&self, clear_height: i32, random: &mut Random) -> i32 {
        let by_height = (clear_height as f32 * self.max_column_radius_to_cave_height_ratio) as i32;
        let narrowest = int_min(&self.column_radius);
        let widest_allowed =
            by_height.clamp(narrowest, int_max(&self.column_radius).max(narrowest));
        random.next_int_bounded(widest_allowed - narrowest + 1) + narrowest
    }

    /// Builds the hanging and rising pair for a drawn radius. Draw order
    /// matters: each side draws its bluntness then its scale, hanging side
    /// first.
    fn span_pair(
        &self,
        origin: BlockPos,
        span: &CaveSpan,
        radius: i32,
        random: &mut Random,
    ) -> (Dripstone, Dripstone) {
        let hanging = Dripstone {
            root: BlockPos::new(origin.x, span.roof_y - 1, origin.z),
            pointing_up: false,
            base_state: self.base_state,
            radius,
            bluntness: f64::from(self.stalactite_bluntness.sample(random)),
            scale: f64::from(self.height_scale.sample(random)),
        };
        let rising = Dripstone {
            root: BlockPos::new(origin.x, span.ground_y + 1, origin.z),
            pointing_up: true,
            base_state: self.base_state,
            radius,
            bluntness: f64::from(self.stalagmite_bluntness.sample(random)),
            scale: f64::from(self.height_scale.sample(random)),
        };
        (hanging, rising)
    }

    /// The shared wind for the pair, drawn only when both sides suit it.
    fn shared_wind(
        &self,
        hanging: &Dripstone,
        rising: &Dripstone,
        origin_y: i32,
        radius: i32,
        random: &mut Random,
    ) -> Wind {
        if hanging.suits_wind(self.min_radius_for_wind, self.min_bluntness_for_wind)
            && rising.suits_wind(self.min_radius_for_wind, self.min_bluntness_for_wind)
        {
            Wind::new(origin_y, random, &self.wind_speed, 16 - radius)
        } else {
            Wind::none()
        }
    }
}

/// The measured cave span at one origin: ground cell, roof cell, and the
/// clear height between them.
#[derive(Debug, Clone, Copy)]
struct CaveSpan {
    ground_y: i32,
    roof_y: i32,
    clear_height: i32,
}

/// The sideways drift applied to a large column as it hangs or rises.
#[derive(Debug, Clone, Copy)]
struct Wind {
    origin_y: i32,
    /// `None` for no wind.
    speed: Option<(f64, f64)>,
    max_offset: i32,
}

impl Wind {
    fn new(origin_y: i32, random: &mut Random, speed: &FloatProvider, max_offset: i32) -> Self {
        let speed = speed.sample(random);
        #[allow(clippy::cast_possible_truncation, reason = "Java's (float) Math.PI")]
        let direction = random.next_float() * (std::f64::consts::PI as f32);
        Self {
            origin_y,
            speed: Some((
                f64::from(mth_cos(f64::from(direction)) * speed),
                f64::from(mth_sin(f64::from(direction)) * speed),
            )),
            max_offset,
        }
    }

    const fn none() -> Self {
        Self {
            origin_y: 0,
            speed: None,
            max_offset: 0,
        }
    }

    #[allow(clippy::cast_possible_truncation, reason = "Mth.floor")]
    fn offset(self, pos: BlockPos) -> BlockPos {
        let Some((x, z)) = self.speed else {
            return pos;
        };
        let dy = f64::from(self.origin_y - pos.y);
        let dx = ((x * dy).floor() as i32).clamp(-self.max_offset, self.max_offset);
        let dz = ((z * dy).floor() as i32).clamp(-self.max_offset, self.max_offset);
        offset(pos, dx, 0, dz)
    }
}

/// One side of the large column pair: hanging from the roof or rising from
/// the ground, with the radius, bluntness and scale its profile was drawn with.
#[derive(Debug)]
struct Dripstone {
    root: BlockPos,
    pointing_up: bool,
    /// The block state the column is made of: `dripstone_block` in 26.3, `base_block` from 26.4.
    base_state: u16,
    radius: i32,
    bluntness: f64,
    scale: f64,
}

impl Dripstone {
    #[allow(clippy::cast_possible_truncation, reason = "Java's (int) cast")]
    fn height_at_radius(&self, radius: f32) -> i32 {
        dripstone_profile_height(
            f64::from(radius),
            f64::from(self.radius),
            self.scale,
            self.bluntness,
        ) as i32
    }

    fn step_back(&self) -> i32 {
        if self.pointing_up { -1 } else { 1 }
    }

    /// `moveBackUntilBaseIsInsideStoneAndShrinkRadiusIfNecessary`.
    fn settle(&mut self, level: &FeatureLevel<'_>, wind: Wind) -> bool {
        let lava = known().lava;
        while self.radius > 1 {
            let mut root = self.root;
            let tries = 10.min(self.height_at_radius(0.0));
            for _ in 0..tries {
                if is_block(level.block(root), lava) {
                    return false;
                }
                if ring_sits_in_stone(level, wind.offset(root), self.radius) {
                    self.root = root;
                    return true;
                }
                root = offset(root, 0, self.step_back(), 0);
            }
            self.radius /= 2;
        }
        false
    }

    /// The thinned height for one cell, or zero when the cell builds nothing.
    /// Draw order matters: the thinning chance first, and the thinning factor
    /// only under it.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the thinned height truncates"
    )]
    fn thinned_height_at(&self, distance: f32, random: &mut Random) -> i32 {
        let mut cell_height = self.height_at_radius(distance);
        if cell_height <= 0 {
            return 0;
        }
        if f64::from(random.next_float()) < 0.2 {
            let factor = random.next_float() * (1.0 - 0.8) + 0.8;
            #[allow(clippy::cast_precision_loss, reason = "the height scales as a float")]
            {
                cell_height = (cell_height as f32 * factor) as i32;
            }
        }
        cell_height
    }

    /// Walks one cell column from `start`, laying base blocks wherever the
    /// wind-settled cell is open. The wind offset is recomputed per step, and
    /// the walk breaks only after leaving stone onto base stone.
    fn walk_cell_column(
        &self,
        level: &mut FeatureLevel<'_>,
        start: BlockPos,
        cell_height: i32,
        wind: Wind,
    ) {
        let known_blocks = known();
        let top_y = if self.pointing_up {
            level.height_at(HeightmapKind::WorldSurfaceWg, start.x, start.z)
        } else {
            i32::MAX
        };
        let mut cursor = start;
        let mut left_stone = false;
        let mut climbed = 0;
        while climbed < cell_height && cursor.y < top_y {
            let settled = wind.offset(cursor);
            let there = level.block(settled);
            if is_empty_or_water_or_lava(there) {
                left_stone = true;
                level.set_block(settled, self.base_state, 2);
            } else if left_stone && known_blocks.base_stone_overworld.contains(there) {
                break;
            }
            cursor = offset(cursor, 0, if self.pointing_up { 1 } else { -1 }, 0);
            climbed += 1;
        }
    }

    /// Lays the whole column cell by cell, east offsets outer and north
    /// offsets inner. Cells past the radius and cells with no height are
    /// skipped before any draw.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the cell distance truncates"
    )]
    fn lay_column_blocks(&self, level: &mut FeatureLevel<'_>, random: &mut Random, wind: Wind) {
        for east in -self.radius..=self.radius {
            for north in -self.radius..=self.radius {
                #[allow(clippy::cast_precision_loss, reason = "small radius")]
                let distance = ((east * east + north * north) as f32).sqrt();
                #[allow(clippy::cast_precision_loss, reason = "small radius")]
                if distance > self.radius as f32 {
                    continue;
                }
                let cell_height = self.thinned_height_at(distance, random);
                if cell_height <= 0 {
                    continue;
                }
                let start = offset(self.root, east, 0, north);
                self.walk_cell_column(level, start, cell_height, wind);
            }
        }
    }

    fn suits_wind(&self, min_radius: i32, min_bluntness: f32) -> bool {
        self.radius >= min_radius && self.bluntness >= f64::from(min_bluntness)
    }
}

impl Placer for LargeColumnPair {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        let level: &mut FeatureLevel<'_> = context.level;
        if !is_empty_or_water(level.block(origin)) {
            return false;
        }
        let Some(span) = self.measure_cave_span(level, origin) else {
            return false;
        };
        if span.clear_height < 4 {
            return false;
        }
        let radius = self.draw_column_radius(span.clear_height, random);
        let (mut hanging, mut rising) = self.span_pair(origin, &span, radius, random);
        let wind = self.shared_wind(&hanging, &rising, origin.y, radius, random);
        // Both sides settle before either is built.
        let hanging_settled = hanging.settle(level, wind);
        let rising_settled = rising.settle(level, wind);
        if hanging_settled {
            hanging.lay_column_blocks(level, random, wind);
        }
        if rising_settled {
            rising.lay_column_blocks(level, random, wind);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feature::blockset::{BlockSet, block_named};
    use crate::feature::level::ProtoChunk;
    use crate::feature::provider::HeightContext;
    use crate::random::Random;
    use plank_data::{GameVersion, game_data};
    use plank_types::ChunkPos;
    use plank_world::Chunk;
    use rustc_hash::FxHashMap;

    fn state(name: &str) -> u16 {
        plank_data::blocks::default_state(name).unwrap()
    }

    fn one_chunk() -> FxHashMap<ChunkPos, ProtoChunk> {
        let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
        let pos = ChunkPos::new(0, 0);
        let mut chunks = FxHashMap::default();
        chunks.insert(pos, ProtoChunk::new(Chunk::empty(pos, dimension, 0)));
        chunks
    }

    fn fill_box(
        level: &mut FeatureLevel<'_>,
        x: std::ops::RangeInclusive<i32>,
        y: std::ops::RangeInclusive<i32>,
        z: std::ops::RangeInclusive<i32>,
        block: u16,
    ) {
        for yy in y {
            for zz in z.clone() {
                for xx in x.clone() {
                    level.set_block(BlockPos::new(xx, yy, zz), block, 2);
                }
            }
        }
    }

    fn region_counts(
        level: &FeatureLevel<'_>,
        x: std::ops::RangeInclusive<i32>,
        y: std::ops::RangeInclusive<i32>,
        z: std::ops::RangeInclusive<i32>,
    ) -> (i64, Vec<(u16, usize)>) {
        let mut counts: FxHashMap<u16, usize> = FxHashMap::default();
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        for yy in y {
            for zz in z.clone() {
                for xx in x.clone() {
                    let block = level.block(BlockPos::new(xx, yy, zz));
                    *counts.entry(block).or_insert(0) += 1;
                    hash ^= u64::from(block);
                    hash = hash.wrapping_mul(0x0100_0000_01b3);
                }
            }
        }
        let mut list: Vec<(u16, usize)> = counts.into_iter().collect();
        list.sort_unstable();
        (hash.cast_signed(), list)
    }

    fn decoded(id: &str) -> serde_json::Map<String, Value> {
        let source = plank_data::worldgen::feature(id).unwrap();
        let value: Value = serde_json::from_str(source).unwrap();
        value.as_object().unwrap().clone()
    }

    fn heights() -> HeightContext {
        HeightContext {
            min_y: -64,
            height: 384,
            sea_level: 63,
        }
    }

    /// The tapered profile: a reach below the blunt tip is read at the tip, the
    /// curve terms keep their powers and logarithm in order, and a negative
    /// result is floored at zero before the final rescale.
    #[test]
    fn profile_height_pins_clamp_curve_and_zero_floor() {
        let cases = [
            ((0.0, 4.0, 1.0, 0.5), 4_621_427_345_084_774_567_u64),
            ((2.0, 4.0, 1.5, 0.5), 4_616_969_775_196_985_285),
            ((4.0, 4.0, 1.0, 0.3), 4_559_048_708_440_952_789),
            ((10.0, 3.0, 2.0, 0.9), 0),
            ((1.0, 8.0, 0.4, 2.0), 4_617_357_215_237_624_544),
            ((3.0, 3.0, 1.2, 0.1), 4_558_457_759_924_014_656),
        ];
        for ((distance, radius, scale, bluntness), bits) in cases {
            assert_eq!(
                dripstone_profile_height(distance, radius, scale, bluntness).to_bits(),
                bits,
                "distance={distance} radius={radius} scale={scale} bluntness={bluntness}"
            );
        }
    }

    /// The ring test reads the centre first, then walks the samples in turn
    /// order: an open centre, the first sample and a later sample each fail.
    #[test]
    fn circle_embedding_checks_centre_then_samples_in_turn_order() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let mut chunks = one_chunk();
        let fallback = |_: i32, _: i32, _: i32| 0;
        let mut level = FeatureLevel::new(&mut chunks, ChunkPos::new(0, 0), 0, 63, &fallback);
        fill_box(&mut level, 0..=15, 0..=20, 0..=15, state("minecraft:stone"));
        let centre = BlockPos::new(8, 8, 8);
        assert!(ring_sits_in_stone(&level, centre, 3));
        level.set_block(centre, state("minecraft:air"), 2);
        assert!(!ring_sits_in_stone(&level, centre, 3));
        level.set_block(centre, state("minecraft:stone"), 2);
        level.set_block(BlockPos::new(11, 8, 8), state("minecraft:air"), 2);
        assert!(!ring_sits_in_stone(&level, centre, 3));
        level.set_block(BlockPos::new(11, 8, 8), state("minecraft:stone"), 2);
        level.set_block(BlockPos::new(7, 8, 10), state("minecraft:air"), 2);
        assert!(!ring_sits_in_stone(&level, centre, 3));
    }

    /// The cluster height draws the density test first (a failed density ends
    /// the height at zero after that one draw), then one gaussian deviation
    /// around the centre-biased mean; the random tail pins both.
    #[test]
    fn cluster_biased_height_draws_density_before_gaussian() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let cluster = SpeleothemCluster::decode(&decoded("minecraft:dripstone_cluster")).unwrap();
        let cases = [
            (42_i64, 2, -1, 1.0_f32, 6, 2, 1_684_641_590_762_760_125_i64),
            (7, -3, 3, 0.5, 9, 0, -6_667_803_446_692_178_854),
            (123, 0, 0, 0.0, 5, 0, 4_376_377_975_854_828_753),
            (999, 8, -8, 0.9, 4, 2, 7_009_828_536_806_865_997),
        ];
        for (seed, dx, dz, density, max_height, value, tail) in cases {
            let mut random = Random::legacy(seed);
            assert_eq!(
                cluster.sampled_column_height(&mut random, dx, dz, density, max_height),
                value,
                "seed {seed}"
            );
            assert_eq!(random.next_long(), tail, "seed {seed}");
        }
    }

    fn air_patch_speleothem(directional: f32, radius2: f32, radius3: f32) -> Speleothem {
        Speleothem {
            blocks: Blocks {
                base: block_named("minecraft:dripstone_block").unwrap(),
                base_state: state("minecraft:dripstone_block"),
                pointed: block_named("minecraft:pointed_dripstone").unwrap(),
                pointed_state: state("minecraft:pointed_dripstone"),
                replaceable: BlockSet::of(&["minecraft:air", "minecraft:water"]),
            },
            chance_of_taller_generation: 0.2,
            chance_of_directional_spread: directional,
            chance_of_spread_radius2: radius2,
            chance_of_spread_radius3: radius3,
        }
    }

    /// The base patch: per direction, the directional chance is drawn before
    /// the first placement, the second-step chance before its random direction
    /// and placement, and the third-step chance likewise; a failed chance
    /// skips the rest of that direction. Placements and the tail pin it.
    #[test]
    #[allow(clippy::type_complexity, reason = "the pinned case table")]
    fn base_patch_spreads_outward_in_direction_order() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let cases: [(f32, f32, f32, i64, &[(i32, i32, i32)], i64); 3] = [
            (
                1.0,
                1.0,
                1.0,
                99,
                &[
                    (8, 9, 8),
                    (7, 9, 9),
                    (8, 10, 7),
                    (9, 10, 7),
                    (10, 10, 7),
                    (7, 10, 8),
                    (8, 10, 8),
                    (9, 10, 8),
                    (7, 10, 9),
                    (8, 10, 9),
                    (9, 10, 9),
                ],
                -2_104_985_039_332_312_209,
            ),
            (0.0, 0.5, 0.5, 99, &[(8, 10, 8)], -3_400_242_696_512_574_491),
            (
                0.7,
                0.5,
                0.5,
                42,
                &[
                    (7, 9, 7),
                    (7, 10, 7),
                    (7, 10, 8),
                    (8, 10, 8),
                    (9, 10, 8),
                    (8, 10, 9),
                    (8, 11, 8),
                    (8, 11, 9),
                ],
                7_040_072_382_879_853_816,
            ),
        ];
        for (directional, radius2, radius3, seed, placed_expected, tail) in cases {
            let mut chunks = one_chunk();
            let fallback = |_: i32, _: i32, _: i32| 0;
            let mut level = FeatureLevel::new(&mut chunks, ChunkPos::new(0, 0), 0, 63, &fallback);
            let feature = air_patch_speleothem(directional, radius2, radius3);
            let mut random = Random::legacy(seed);
            feature.spread_base_patch(&mut level, &mut random, BlockPos::new(8, 10, 8));
            let base = state("minecraft:dripstone_block");
            let mut placed = Vec::new();
            for y in 6..=14 {
                for z in 4..=12 {
                    for x in 4..=12 {
                        if level.block(BlockPos::new(x, y, z)) == base {
                            placed.push((x, y, z));
                        }
                    }
                }
            }
            assert_eq!(placed, placed_expected, "seed {seed}");
            assert_eq!(random.next_long(), tail, "seed {seed}");
        }
    }

    /// One cluster column, in both builds: the pool draw comes before its
    /// placement test, each stalactite and stalagmite chance draw comes before
    /// its thickness sample and height draws, the height-difference draw runs
    /// only with a ceiling, and the tail plus region counts pin the sequence.
    /// The refined placement options (floor only, ceiling only, no water) get
    /// their own rows under the later build.
    #[test]
    #[allow(
        clippy::too_many_lines,
        clippy::type_complexity,
        reason = "the pinned case table"
    )]
    fn cluster_column_draws_pool_chance_thickness_and_heights_in_order() {
        plank_mojang::testing::install_templates().expect("official server jar");
        // version, placement options, wetness chance, seed, tail, region hash, state counts
        let cases: [(
            GameVersion,
            Option<serde_json::Value>,
            f32,
            i64,
            i64,
            i64,
            &[(u16, usize)],
        ); 9] = [
            (
                GameVersion::V26_3,
                None,
                0.0,
                42,
                5_086_654_115_216_342_560,
                -7_724_920_354_699_908_664,
                &[
                    (0, 965),
                    (1, 1897),
                    (35642, 8),
                    (35688, 1),
                    (35690, 1),
                    (35694, 1),
                ],
            ),
            (
                GameVersion::V26_4,
                None,
                0.0,
                42,
                5_086_654_115_216_342_560,
                -7_724_920_354_699_908_664,
                &[
                    (0, 965),
                    (1, 1897),
                    (35642, 8),
                    (35688, 1),
                    (35690, 1),
                    (35694, 1),
                ],
            ),
            (
                GameVersion::V26_3,
                None,
                1.0,
                42,
                5_086_654_115_216_342_560,
                3_672_433_820_198_169_533,
                &[
                    (0, 966),
                    (1, 1897),
                    (35642, 7),
                    (35687, 1),
                    (35690, 1),
                    (35694, 1),
                ],
            ),
            (
                GameVersion::V26_3,
                None,
                0.5,
                7,
                -2_768_614_539_681_141_252,
                -5_136_084_053_357_964_513,
                &[(0, 967), (1, 1900), (35642, 5), (35690, 1)],
            ),
            (
                GameVersion::V26_4,
                None,
                0.5,
                7,
                -2_768_614_539_681_141_252,
                -5_136_084_053_357_964_513,
                &[(0, 967), (1, 1900), (35642, 5), (35690, 1)],
            ),
            (
                GameVersion::V26_4,
                Some(serde_json::json!({
                    "placement_mode": "floor_only",
                    "base_block_transformer": "set_attached",
                    "allow_water_placement": false,
                })),
                1.0,
                42,
                6_802_844_026_563_419_272,
                9_166_473_335_138_628_587,
                &[(0, 968), (1, 1901), (89, 1), (35642, 3)],
            ),
            (
                GameVersion::V26_4,
                Some(serde_json::json!({
                    "placement_mode": "ceiling_only",
                    "base_block_transformer": "set_attached",
                    "allow_water_placement": false,
                })),
                1.0,
                42,
                6_802_844_026_563_419_272,
                -2_761_890_435_705_251_100,
                &[(0, 966), (1, 1901), (35642, 4), (35690, 1), (35694, 1)],
            ),
            (
                GameVersion::V26_4,
                Some(serde_json::json!({
                    "placement_mode": "floor_and_ceiling",
                    "base_block_transformer": "set_attached",
                    "allow_water_placement": false,
                })),
                1.0,
                42,
                5_086_654_115_216_342_560,
                4_501_171_973_583_860_799,
                &[
                    (0, 966),
                    (1, 1897),
                    (89, 1),
                    (35642, 7),
                    (35690, 1),
                    (35694, 1),
                ],
            ),
            (
                GameVersion::V26_3,
                Some(serde_json::json!({
                    "placement_mode": "floor_only",
                    "base_block_transformer": "set_attached",
                    "allow_water_placement": false,
                })),
                1.0,
                42,
                5_086_654_115_216_342_560,
                3_672_433_820_198_169_533,
                &[
                    (0, 966),
                    (1, 1897),
                    (35642, 7),
                    (35687, 1),
                    (35690, 1),
                    (35694, 1),
                ],
            ),
        ];
        for (version, options, wetness, seed, tail, hash, counts) in cases {
            game_data::with_version(version, || {
                let mut map = decoded("minecraft:dripstone_cluster");
                if let Some(options) = options {
                    map.insert("placement_options".to_string(), options);
                }
                let cluster = SpeleothemCluster::decode(&map).unwrap();
                let mut chunks = one_chunk();
                let fallback = |_: i32, _: i32, _: i32| 0;
                let mut level =
                    FeatureLevel::new(&mut chunks, ChunkPos::new(0, 0), 0, 63, &fallback);
                fill_box(&mut level, 0..=15, 0..=24, 0..=15, state("minecraft:stone"));
                fill_box(&mut level, 3..=13, 8..=15, 3..=13, state("minecraft:air"));
                let mut random = Random::legacy(seed);
                cluster.grow_cluster_column(
                    &mut level,
                    &mut random,
                    BlockPos::new(8, 11, 8),
                    1,
                    -2,
                    wetness,
                    0.9,
                    5,
                    0.9,
                );
                let (region_hash, region_counts_list) =
                    region_counts(&level, 2..=14, 4..=20, 2..=14);
                assert_eq!(region_hash, hash, "{version:?} seed {seed}");
                assert_eq!(region_counts_list, counts, "{version:?} seed {seed}");
                assert_eq!(random.next_long(), tail, "{version:?} seed {seed}");
            });
        }
    }

    /// The whole cluster: height, wetness, density and both radius draws run
    /// once up front, then every column in east-then-north order. The tail and
    /// the region counts pin the sweep in both builds.
    #[test]
    fn cluster_place_draws_cluster_wide_values_once_then_sweeps_columns() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let cases = [
            (
                42_i64,
                7_586_507_490_123_442_552_i64,
                -7_229_709_990_715_014_129_i64,
                &[
                    (0, 1302),
                    (1, 2606),
                    (89, 6),
                    (35642, 388),
                    (35684, 1),
                    (35686, 1),
                    (35688, 20),
                    (35690, 6),
                    (35692, 6),
                    (35694, 5),
                    (35696, 2),
                    (35698, 2),
                    (35700, 4),
                    (35702, 3),
                ][..],
            ),
            (
                7,
                -5_379_180_711_083_860_966,
                283_002_985_561_255_790,
                &[
                    (0, 1300),
                    (1, 2889),
                    (35642, 111),
                    (35684, 1),
                    (35686, 1),
                    (35688, 11),
                    (35690, 8),
                    (35692, 4),
                    (35694, 8),
                    (35696, 2),
                    (35698, 7),
                    (35700, 4),
                    (35702, 6),
                ][..],
            ),
        ];
        for version in [GameVersion::V26_3, GameVersion::V26_4] {
            for (seed, tail, hash, counts) in &cases {
                game_data::with_version(version, || {
                    let cluster =
                        SpeleothemCluster::decode(&decoded("minecraft:dripstone_cluster")).unwrap();
                    let mut chunks = one_chunk();
                    let fallback = |_: i32, _: i32, _: i32| 0;
                    let mut level =
                        FeatureLevel::new(&mut chunks, ChunkPos::new(0, 0), 0, 63, &fallback);
                    fill_box(&mut level, 0..=15, 0..=24, 0..=15, state("minecraft:stone"));
                    fill_box(&mut level, 2..=14, 8..=15, 2..=14, state("minecraft:air"));
                    let mut context = FeatureContext {
                        level: &mut level,
                        heights: heights(),
                    };
                    let mut random = Random::legacy(*seed);
                    assert!(cluster.place(&mut context, &mut random, BlockPos::new(8, 11, 8)));
                    let (region_hash, region_counts_list) =
                        region_counts(context.level, 0..=15, 4..=20, 0..=15);
                    assert_eq!(region_hash, *hash, "{version:?} seed {seed}");
                    assert_eq!(region_counts_list, *counts, "{version:?} seed {seed}");
                    assert_eq!(random.next_long(), *tail, "{version:?} seed {seed}");
                });
            }
        }
    }

    /// The large column pair: the radius draw, then each side's bluntness and
    /// scale draws, wind only when both sides suit it (seed 3 draws wind,
    /// seed 42 does not), both sides settled before either is built. The tail
    /// and region counts pin the order.
    #[test]
    fn large_pair_draws_radius_bluntness_scale_then_wind_only_when_both_suit() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let cases = [
            (
                3_i64,
                4_796_285_118_727_730_068_i64,
                -4_501_387_589_422_227_361_i64,
                &[(0, 3129), (1, 2738), (35642, 21)][..],
            ),
            (
                42,
                689_403_605_264_498_974,
                7_966_551_010_907_621_829,
                &[(0, 3014), (1, 2738), (35642, 136)][..],
            ),
        ];
        for (seed, tail, hash, counts) in cases {
            let large = LargeColumnPair::decode(&decoded("minecraft:large_dripstone")).unwrap();
            let mut chunks = one_chunk();
            let fallback = |_: i32, _: i32, _: i32| 0;
            let mut level = FeatureLevel::new(&mut chunks, ChunkPos::new(0, 0), 0, 63, &fallback);
            fill_box(&mut level, 0..=15, 0..=30, 0..=15, state("minecraft:stone"));
            fill_box(&mut level, 1..=15, 8..=21, 1..=15, state("minecraft:air"));
            let mut context = FeatureContext {
                level: &mut level,
                heights: heights(),
            };
            let mut random = Random::legacy(seed);
            assert!(large.place(&mut context, &mut random, BlockPos::new(8, 14, 8)));
            let (region_hash, region_counts_list) =
                region_counts(context.level, 0..=15, 4..=26, 0..=15);
            assert_eq!(region_hash, hash, "seed {seed}");
            assert_eq!(region_counts_list, counts, "seed {seed}");
            assert_eq!(random.next_long(), tail, "seed {seed}");
        }
    }

    /// Laying one hanging column: columns run outer-east then inner-north, the
    /// thinning draw runs only under its chance test, the wind offset is
    /// recomputed per step, and building stops only after leaving stone onto
    /// base stone. Placements and the tail pin it, with and without wind.
    #[test]
    #[allow(clippy::type_complexity, reason = "the pinned case table")]
    fn laying_a_column_thins_walks_and_stops_after_base_stone() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let cases: [(Wind, &[(i32, i32, i32)], i64); 2] = [
            (
                Wind::none(),
                &[(8, 16, 8), (8, 17, 8)],
                2_082_642_105_935_547_412,
            ),
            (
                Wind {
                    origin_y: 20,
                    speed: Some((0.5, -0.25)),
                    max_offset: 3,
                },
                &[(10, 16, 7), (9, 17, 7)],
                2_421_446_803_681_722_460,
            ),
        ];
        for (wind, placed_expected, hash) in cases {
            let mut chunks = one_chunk();
            let fallback = |_: i32, _: i32, _: i32| 0;
            let mut level = FeatureLevel::new(&mut chunks, ChunkPos::new(0, 0), 0, 63, &fallback);
            fill_box(&mut level, 0..=15, 0..=30, 0..=15, state("minecraft:stone"));
            fill_box(&mut level, 2..=14, 10..=17, 2..=14, state("minecraft:air"));
            let drip = Dripstone {
                root: BlockPos::new(8, 18, 8),
                pointing_up: false,
                base_state: state("minecraft:dripstone_block"),
                radius: 2,
                bluntness: 0.5,
                scale: 1.0,
            };
            let mut random = Random::legacy(5);
            drip.lay_column_blocks(&mut level, &mut random, wind);
            let base = state("minecraft:dripstone_block");
            let mut placed = Vec::new();
            for y in 8..=24 {
                for z in 2..=14 {
                    for x in 2..=14 {
                        if level.block(BlockPos::new(x, y, z)) == base {
                            placed.push((x, y, z));
                        }
                    }
                }
            }
            let (region_hash, _) = region_counts(&level, 2..=14, 8..=24, 2..=14);
            assert_eq!(placed, placed_expected, "{wind:?}");
            assert_eq!(region_hash, hash, "{wind:?}");
            assert_eq!(random.next_long(), 8_519_392_794_254_051_655, "{wind:?}");
        }
    }
}
