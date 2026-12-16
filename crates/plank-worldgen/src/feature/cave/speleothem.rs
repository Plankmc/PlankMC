//! Speleothems: `minecraft:speleothem` (vanilla `SpeleothemFeature`, one pointed dripstone or
//! sulfur spike), `minecraft:speleothem_cluster` (`SpeleothemClusterFeature`) and
//! `minecraft:large_dripstone` (`LargeDripstoneFeature`), with the shared helpers of vanilla
//! `SpeleothemUtils`.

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

/// `getSpeleothemHeight`.
fn speleothem_height(distance: f64, radius: f64, scale: f64, bluntness: f64) -> f64 {
    let distance = if distance < bluntness {
        bluntness
    } else {
        distance
    };
    let r = distance / radius * 0.384;
    let part1 = 0.75 * r.powf(1.333_333_333_333_333_3);
    let part2 = r.powf(0.666_666_666_666_666_6);
    let part3 = 0.333_333_333_333_333_3 * r.ln();
    let height = scale * (part1 - part2 - part3);
    let height = height.max(0.0);
    height / 0.384 * radius
}

/// `isCircleMostlyEmbeddedInStone`.
#[allow(clippy::cast_possible_truncation, reason = "Java's (int) casts")]
fn is_circle_mostly_embedded(level: &FeatureLevel<'_>, center: BlockPos, radius: i32) -> bool {
    if is_empty_or_water_or_lava(level.block(center)) {
        return false;
    }
    #[allow(clippy::cast_precision_loss, reason = "small radius")]
    let radius_f = radius as f32;
    let increment = 6.0f32 / radius_f;
    let full_turn = (std::f64::consts::PI * 2.0) as f32;
    let mut angle = 0.0f32;
    while angle < full_turn {
        let dx = (mth_cos(f64::from(angle)) * radius_f) as i32;
        let dz = (mth_sin(f64::from(angle)) * radius_f) as i32;
        if is_empty_or_water_or_lava(level.block(offset(center, dx, 0, dz))) {
            return false;
        }
        angle += increment;
    }
    true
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

    fn patch_of_base_blocks(
        &self,
        level: &mut FeatureLevel<'_>,
        random: &mut Random,
        pos: BlockPos,
    ) {
        self.blocks.place_base(level, pos);
        for direction in HORIZONTAL {
            if random.next_float() > self.chance_of_directional_spread {
                continue;
            }
            let pos1 = step(pos, direction);
            self.blocks.place_base(level, pos1);
            if random.next_float() > self.chance_of_spread_radius2 {
                continue;
            }
            let pos2 = step(pos1, random_direction(random));
            self.blocks.place_base(level, pos2);
            if random.next_float() > self.chance_of_spread_radius3 {
                continue;
            }
            let pos3 = step(pos2, random_direction(random));
            self.blocks.place_base(level, pos3);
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
        self.patch_of_base_blocks(level, random, root);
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

    /// `getSpeleothemHeight` of the cluster: a biased height, or 0 when the density draw
    /// fails.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        reason = "Java's casts"
    )]
    fn speleothem_height(
        &self,
        random: &mut Random,
        dx: i32,
        dz: i32,
        density: f32,
        max_height: i32,
    ) -> i32 {
        if random.next_float() > density {
            return 0;
        }
        let distance = f64::from(dx.abs() + dz.abs());
        let from_max = f64::from(self.max_distance_from_center_affecting_height_bias);
        let to_min = f64::from(max_height) / 2.0;
        let t = distance / from_max;
        let mean = if t < 0.0 {
            to_min
        } else if t > 1.0 {
            0.0
        } else {
            to_min + t * (0.0 - to_min)
        } as f32;
        let deviation = self.height_deviation as f32;
        let sample = mean + random.next_gaussian() as f32 * deviation;
        let max = max_height as f32;
        // `Mth.clamp(float)`, which never panics on an empty range.
        (if sample < 0.0 { 0.0 } else { sample.min(max) }) as i32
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

    #[allow(
        clippy::too_many_arguments,
        clippy::too_many_lines,
        reason = "vanilla's placeColumn"
    )]
    fn place_column(
        &self,
        level: &mut FeatureLevel<'_>,
        random: &mut Random,
        pos: BlockPos,
        dx: i32,
        dz: i32,
        chance_of_water: f32,
        chance: f64,
        cluster_height: i32,
        density: f32,
    ) {
        if plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4) {
            self.place_column_26_4(
                level,
                random,
                pos,
                dx,
                dz,
                chance_of_water,
                chance,
                cluster_height,
                density,
            );
            return;
        }
        let Some(base_column) = Column::scan(
            level,
            pos,
            self.floor_to_ceiling_search_range,
            is_empty_or_water,
            is_neither_empty_nor_water,
        ) else {
            return;
        };
        let ceiling = base_column.ceiling;
        let base_floor = base_column.floor;
        if ceiling.is_none() && base_floor.is_none() {
            return;
        }
        let at = |y: i32| BlockPos::new(pos.x, y, pos.z);
        let want_pool = random.next_float() < chance_of_water;
        let column = match base_floor {
            Some(floor_y) if want_pool && self.can_place_pool(level, at(floor_y)) => {
                level.set_block(at(floor_y), known().water_state, 2);
                Column {
                    floor: Some(floor_y - 1),
                    ceiling,
                }
            }
            _ => base_column,
        };
        let floor = column.floor;
        let lava = known().lava;
        let want_stalactite = random.next_double() < chance;
        let stalactite_height = match ceiling {
            Some(ceiling_y) if want_stalactite && !is_block(level.block(at(ceiling_y)), lava) => {
                let thickness = self.layer_thickness.sample(random);
                self.replace_with_base(level, at(ceiling_y), thickness, Direction::Up);
                let max_height = match floor {
                    Some(floor_y) => cluster_height.min(ceiling_y - floor_y),
                    None => cluster_height,
                };
                self.speleothem_height(random, dx, dz, density, max_height)
            }
            _ => 0,
        };
        let want_stalagmite = random.next_double() < chance;
        let stalagmite_height = match floor {
            Some(floor_y) if want_stalagmite && !is_block(level.block(at(floor_y)), lava) => {
                let thickness = self.layer_thickness.sample(random);
                self.replace_with_base(level, at(floor_y), thickness, Direction::Down);
                if ceiling.is_some() {
                    let diff = self.max_stalagmite_stalactite_height_diff;
                    0.max(stalactite_height + random.next_int_bounded(2 * diff + 1) - diff)
                } else {
                    self.speleothem_height(random, dx, dz, density, cluster_height)
                }
            }
            _ => 0,
        };
        let (actual_stalactite, actual_stalagmite) = match (ceiling, floor) {
            (Some(ceiling_y), Some(floor_y))
                if ceiling_y - stalactite_height <= floor_y + stalagmite_height =>
            {
                let lowest_bottom = (ceiling_y - stalactite_height).max(floor_y + 1);
                let highest_top = (floor_y + stalagmite_height).min(ceiling_y - 1);
                let bottom =
                    random.next_int_bounded(highest_top + 1 - lowest_bottom + 1) + lowest_bottom;
                (ceiling_y - bottom, bottom - 1 - floor_y)
            }
            _ => (stalactite_height, stalagmite_height),
        };
        let merge_tips = random.next_boolean()
            && actual_stalactite > 0
            && actual_stalagmite > 0
            && column.height() == Some(actual_stalactite + actual_stalagmite);
        if let Some(ceiling_y) = ceiling {
            self.blocks.grow(
                level,
                at(ceiling_y - 1),
                Direction::Down,
                actual_stalactite,
                merge_tips,
                BaseBlockTransformer::None,
            );
        }
        if let Some(floor_y) = floor {
            self.blocks.grow(
                level,
                at(floor_y + 1),
                Direction::Up,
                actual_stalagmite,
                merge_tips,
                BaseBlockTransformer::None,
            );
        }
    }

    /// `placeColumn` with the 26.4 placement options, available-height clamp and height
    /// limits. The 26.3 path above stays verbatim.
    #[allow(
        clippy::too_many_arguments,
        clippy::too_many_lines,
        reason = "vanilla's placeColumn"
    )]
    fn place_column_26_4(
        &self,
        level: &mut FeatureLevel<'_>,
        random: &mut Random,
        pos: BlockPos,
        dx: i32,
        dz: i32,
        chance_of_water: f32,
        chance: f64,
        cluster_height: i32,
        density: f32,
    ) {
        let can_place = |state: u16| {
            if self.placement.allow_water {
                is_empty_or_water(state)
            } else {
                is_air(state)
            }
        };
        let Some(scanned) = Column::scan(
            level,
            pos,
            self.floor_to_ceiling_search_range,
            can_place,
            is_neither_empty_nor_water,
        ) else {
            return;
        };
        let placement = self.filter_placement_column(scanned);
        if placement.ceiling.is_none() && placement.floor.is_none() {
            return;
        }
        let at = |y: i32| BlockPos::new(pos.x, y, pos.z);
        let want_pool = random.next_float() < chance_of_water;
        let column = match placement.floor {
            Some(floor_y) if want_pool && self.can_place_pool(level, at(floor_y)) => {
                level.set_block(at(floor_y), known().water_state, 2);
                Column {
                    floor: Some(floor_y - 1),
                    ceiling: placement.ceiling,
                }
            }
            _ => placement,
        };
        let floor = column.floor;
        let lava = known().lava;
        let want_stalactite = random.next_double() < chance;
        let stalactite_height = match column.ceiling {
            Some(ceiling_y) if want_stalactite && !is_block(level.block(at(ceiling_y)), lava) => {
                let thickness = self.layer_thickness.sample(random);
                self.replace_with_base(level, at(ceiling_y), thickness, Direction::Up);
                let mut max_height = self.max_height_for_column(scanned, cluster_height);
                if self.placement.mode == PlacementMode::FloorAndCeiling {
                    if let Some(floor_y) = floor {
                        max_height = cluster_height.min(ceiling_y - floor_y);
                    }
                }
                self.speleothem_height(random, dx, dz, density, max_height)
            }
            _ => 0,
        };
        let want_stalagmite = random.next_double() < chance;
        let stalagmite_height = match floor {
            Some(floor_y) if want_stalagmite && !is_block(level.block(at(floor_y)), lava) => {
                let thickness = self.layer_thickness.sample(random);
                self.replace_with_base(level, at(floor_y), thickness, Direction::Down);
                if column.ceiling.is_some() {
                    let diff = self.max_stalagmite_stalactite_height_diff;
                    0.max(stalactite_height + random.next_int_bounded(2 * diff + 1) - diff)
                } else {
                    let max_height = self.max_height_for_column(scanned, cluster_height);
                    self.speleothem_height(random, dx, dz, density, max_height)
                }
            }
            _ => 0,
        };
        let (actual_stalactite, actual_stalagmite) = match (column.ceiling, floor) {
            (Some(ceiling_y), Some(floor_y))
                if ceiling_y - stalactite_height <= floor_y + stalagmite_height =>
            {
                let lowest_bottom = (ceiling_y - stalactite_height).max(floor_y + 1);
                let highest_top = (floor_y + stalagmite_height).min(ceiling_y - 1);
                let bottom =
                    random.next_int_bounded(highest_top + 1 - lowest_bottom + 1) + lowest_bottom;
                (ceiling_y - bottom, bottom - 1 - floor_y)
            }
            _ => (stalactite_height, stalagmite_height),
        };
        let actual_stalactite = match column.ceiling {
            Some(ceiling_y) => available_speleothem_height(
                level,
                at(ceiling_y - 1),
                Direction::Down,
                actual_stalactite,
                can_place,
            ),
            None => actual_stalactite,
        };
        let actual_stalagmite = match floor {
            Some(floor_y) => available_speleothem_height(
                level,
                at(floor_y + 1),
                Direction::Up,
                actual_stalagmite,
                can_place,
            ),
            None => actual_stalagmite,
        };
        let merge_tips = random.next_boolean()
            && actual_stalactite > 0
            && actual_stalagmite > 0
            && column.height() == Some(actual_stalactite + actual_stalagmite);
        if let Some(ceiling_y) = column.ceiling {
            self.blocks.grow(
                level,
                at(ceiling_y - 1),
                Direction::Down,
                actual_stalactite,
                merge_tips,
                self.placement.transformer,
            );
        }
        if let Some(floor_y) = floor {
            self.blocks.grow(
                level,
                at(floor_y + 1),
                Direction::Up,
                actual_stalagmite,
                merge_tips,
                self.placement.transformer,
            );
        }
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
        if self.placement.mode != PlacementMode::FloorAndCeiling {
            if let Some(height) = scanned.height() {
                return cluster_height.min(height);
            }
        }
        cluster_height
    }
}

impl Placer for SpeleothemCluster {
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
        let height = self.height.sample(random);
        let wetness = self.wetness.sample(random);
        let density = self.density.sample(random);
        let x_radius = self.radius.sample(random);
        let z_radius = self.radius.sample(random);
        for dx in -x_radius..=x_radius {
            for dz in -z_radius..=z_radius {
                let chance = self.chance(x_radius, z_radius, dx, dz);
                let pos = offset(origin, dx, 0, dz);
                self.place_column(level, random, pos, dx, dz, wetness, chance, height, density);
            }
        }
        true
    }
}

// ----- LargeDripstoneFeature ---------------------------------------------------------------

#[derive(Debug)]
pub(super) struct LargeDripstone {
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

impl LargeDripstone {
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
}

/// `LargeDripstoneFeature.WindOffsetter`.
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

/// `LargeDripstoneFeature.LargeDripstone`.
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
        speleothem_height(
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
                if is_circle_mostly_embedded(level, wind.offset(root), self.radius) {
                    self.root = root;
                    return true;
                }
                root = offset(root, 0, self.step_back(), 0);
            }
            self.radius /= 2;
        }
        false
    }

    /// `placeBlocks`.
    #[allow(clippy::cast_possible_truncation, reason = "Java's (int) casts")]
    fn place_blocks(&self, level: &mut FeatureLevel<'_>, random: &mut Random, wind: Wind) {
        let known = known();
        for dx in -self.radius..=self.radius {
            for dz in -self.radius..=self.radius {
                #[allow(clippy::cast_precision_loss, reason = "small radius")]
                let current = ((dx * dx + dz * dz) as f32).sqrt();
                #[allow(clippy::cast_precision_loss, reason = "small radius")]
                if current > self.radius as f32 {
                    continue;
                }
                let mut height = self.height_at_radius(current);
                if height <= 0 {
                    continue;
                }
                if f64::from(random.next_float()) < 0.2 {
                    let factor = random.next_float() * (1.0 - 0.8) + 0.8;
                    #[allow(clippy::cast_precision_loss, reason = "Java's int * float")]
                    {
                        height = (height as f32 * factor) as i32;
                    }
                }
                let mut pos = offset(self.root, dx, 0, dz);
                let mut out_of_stone = false;
                let max_y = if self.pointing_up {
                    level.height_at(HeightmapKind::WorldSurfaceWg, pos.x, pos.z)
                } else {
                    i32::MAX
                };
                let mut i = 0;
                while i < height && pos.y < max_y {
                    let adjusted = wind.offset(pos);
                    let state = level.block(adjusted);
                    if is_empty_or_water_or_lava(state) {
                        out_of_stone = true;
                        level.set_block(adjusted, self.base_state, 2);
                    } else if out_of_stone && known.base_stone_overworld.contains(state) {
                        break;
                    }
                    pos = offset(pos, 0, if self.pointing_up { 1 } else { -1 }, 0);
                    i += 1;
                }
            }
        }
    }

    fn suits_wind(&self, min_radius: i32, min_bluntness: f32) -> bool {
        self.radius >= min_radius && self.bluntness >= f64::from(min_bluntness)
    }
}

impl Placer for LargeDripstone {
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
        let known = known();
        let edge = |state: u16| {
            is_block(state, self.base_block)
                || self.replaceable.contains(state)
                || is_block(state, known.lava)
        };
        let Some(column) = Column::scan(
            level,
            origin,
            self.floor_to_ceiling_search_range,
            is_empty_or_water,
            edge,
        ) else {
            return false;
        };
        let (Some(floor), Some(ceiling), Some(height)) =
            (column.floor, column.ceiling, column.height())
        else {
            return false;
        };
        if height < 4 {
            return false;
        }
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_precision_loss,
            reason = "Java's int * float and (int)"
        )]
        let by_height = (height as f32 * self.max_column_radius_to_cave_height_ratio) as i32;
        let min_radius = int_min(&self.column_radius);
        let max_radius = by_height.clamp(min_radius, int_max(&self.column_radius).max(min_radius));
        let radius = random.next_int_bounded(max_radius - min_radius + 1) + min_radius;
        let mut stalactite = Dripstone {
            root: BlockPos::new(origin.x, ceiling - 1, origin.z),
            pointing_up: false,
            base_state: self.base_state,
            radius,
            bluntness: f64::from(self.stalactite_bluntness.sample(random)),
            scale: f64::from(self.height_scale.sample(random)),
        };
        let mut stalagmite = Dripstone {
            root: BlockPos::new(origin.x, floor + 1, origin.z),
            pointing_up: true,
            base_state: self.base_state,
            radius,
            bluntness: f64::from(self.stalagmite_bluntness.sample(random)),
            scale: f64::from(self.height_scale.sample(random)),
        };
        let wind = if stalactite.suits_wind(self.min_radius_for_wind, self.min_bluntness_for_wind)
            && stalagmite.suits_wind(self.min_radius_for_wind, self.min_bluntness_for_wind)
        {
            Wind::new(origin.y, random, &self.wind_speed, 16 - radius)
        } else {
            Wind::none()
        };
        let stalactite_ok = stalactite.settle(level, wind);
        let stalagmite_ok = stalagmite.settle(level, wind);
        if stalactite_ok {
            stalactite.place_blocks(level, random, wind);
        }
        if stalagmite_ok {
            stalagmite.place_blocks(level, random, wind);
        }
        true
    }
}
