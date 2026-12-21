//! `minecraft:crevasse` (26.4 `CrevasseFeature`): a twisting crevasse branch carved into a
//! carvable surface, filled with a fluid below a fill level and sealed with the original
//! surface block where it opens into the surrounding terrain.

use std::collections::{HashMap, HashSet, VecDeque};

use plank_game::loot::random::RandomSource;
use plank_types::{BlockPos, ChunkPos};

use super::super::level::{FeatureLevel, offset, step};
use super::super::predicate::BlockPredicate;
use super::super::provider::{BlockStateProvider, IntProvider};
use super::super::{FeatureContext, FeatureError, Placer};
use super::{
    HORIZONTAL, Object, float_field, int_field, int_provider_field, is_air, known, provider_field,
    required, wrap,
};
use crate::random::Random;

/// One carved column of the crevasse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CarveColumn {
    surface: BlockPos,
    original_surface: u16,
    depth: i32,
}

impl CarveColumn {
    /// `getBottomY`.
    const fn bottom_y(self) -> i32 {
        self.surface.y - self.depth
    }

    /// `containsY`.
    const fn contains_y(self, y: i32) -> bool {
        y >= self.bottom_y() && y <= self.surface.y
    }
}

/// Vanilla's `compareTo`: X, then Z.
fn column_order(a: &CarveColumn, b: &CarveColumn) -> std::cmp::Ordering {
    (a.surface.x, a.surface.z).cmp(&(b.surface.x, b.surface.z))
}

#[derive(Debug)]
pub(super) struct Crevasse {
    max_width: i32,
    max_length: i32,
    min_footprint: i32,
    cursor_surface_search_range: i32,
    column_surface_search_range: i32,
    twistiness: f32,
    tapering: f32,
    turn_factor: f32,
    carve_depth: IntProvider,
    fill_depth: IntProvider,
    surface_block: BlockStateProvider,
    fill_block: BlockStateProvider,
    carvable_blocks: BlockPredicate,
    acceptable_barrier: BlockPredicate,
}

impl Crevasse {
    pub(super) fn decode(object: &Object) -> Result<Self, FeatureError> {
        let predicate = |name: &str| {
            BlockPredicate::decode(required(object, name)?).map_err(|error| wrap(&error))
        };
        Ok(Self {
            max_width: int_field(object, "max_width", None)?,
            max_length: int_field(object, "max_length", None)?,
            min_footprint: int_field(object, "min_footprint", None)?,
            cursor_surface_search_range: int_field(object, "cursor_surface_search_range", None)?,
            column_surface_search_range: int_field(object, "column_surface_search_range", None)?,
            twistiness: float_field(object, "twistiness", None)?,
            tapering: float_field(object, "tapering", None)?,
            turn_factor: float_field(object, "turn_factor", None)?,
            carve_depth: int_provider_field(object, "carve_depth")?,
            fill_depth: int_provider_field(object, "fill_depth")?,
            surface_block: provider_field(object, "surface_block")?,
            fill_block: provider_field(object, "fill_block")?,
            carvable_blocks: predicate("carvable_blocks")?,
            acceptable_barrier: predicate("acceptable_barrier")?,
        })
    }

    /// Whether any horizontal neighbour of a cell holds fluid.
    #[allow(
        clippy::unused_self,
        reason = "kept as a method beside the other cell tests"
    )]
    fn a_side_neighbour_holds_liquid(&self, level: &FeatureLevel<'_>, pos: BlockPos) -> bool {
        HORIZONTAL
            .into_iter()
            .any(|direction| !level.fluid(step(pos, direction)).is_empty())
    }

    /// The highest carvable block in a window that starts half the search range above
    /// the centre: a cell counts only while the cell above it was open, and the
    /// openness is refreshed from each tested cell as the scan descends.
    fn highest_carvable_block_in_window(
        &self,
        level: &FeatureLevel<'_>,
        centre: BlockPos,
        search_range: i32,
    ) -> Option<(BlockPos, u16)> {
        let window_top = offset(centre, 0, search_range / 2, 0);
        let lowest_y = level.min_y().max(window_top.y - search_range);
        let mut above_open = is_air(level.block(offset(window_top, 0, 1, 0)));
        for steps_down in 0..=(window_top.y - lowest_y) {
            let cell = offset(window_top, 0, -steps_down, 0);
            let block = level.block(cell);
            if self.carvable_blocks.test(level, cell) && above_open {
                return Some((cell, block));
            }
            above_open = is_air(block);
        }
        None
    }

    /// `findColumn`.
    #[allow(clippy::unused_self, reason = "mirrors vanilla's instance method")]
    fn find_column<'a>(
        &self,
        columns: &'a HashMap<i64, CarveColumn>,
        x: i32,
        z: i32,
    ) -> Option<&'a CarveColumn> {
        columns.get(&ChunkPos::new(x, z).pack())
    }

    /// `getFillLevel`.
    #[allow(clippy::unused_self, reason = "mirrors vanilla's instance method")]
    fn fill_level(
        &self,
        columns: &HashMap<i64, CarveColumn>,
        origin_surface_y: i32,
        fill_depth: i32,
    ) -> i32 {
        let lowest = columns
            .values()
            .map(|column| column.surface.y)
            .min()
            .unwrap_or(origin_surface_y);
        (origin_surface_y - fill_depth).min(lowest - 1)
    }

    /// `hasSteepNeighbor`: a horizontal neighbour whose surface is more than one block away.
    fn has_steep_neighbor(&self, columns: &HashMap<i64, CarveColumn>, column: CarveColumn) -> bool {
        HORIZONTAL.into_iter().any(|direction| {
            let neighbor = step(column.surface, direction);
            self.find_column(columns, neighbor.x, neighbor.z)
                .is_some_and(|other| (column.surface.y - other.surface.y).abs() > 1)
        })
    }

    /// The neighbours of one column that the connected walk may step onto: present
    /// in the map, not seen before, and flat against all of their own neighbours.
    /// Neighbours are marked seen as they are collected, in direction order.
    fn expandable_neighbours(
        &self,
        columns: &HashMap<i64, CarveColumn>,
        column: CarveColumn,
        seen: &mut HashSet<i64>,
    ) -> Vec<CarveColumn> {
        let mut expandable = Vec::new();
        for direction in HORIZONTAL {
            let neighbour_pos = step(column.surface, direction);
            let Some(neighbour) = self
                .find_column(columns, neighbour_pos.x, neighbour_pos.z)
                .copied()
            else {
                continue;
            };
            let index = ChunkPos::new(neighbour_pos.x, neighbour_pos.z).pack();
            if seen.contains(&index) || self.has_steep_neighbor(columns, neighbour) {
                continue;
            }
            seen.insert(index);
            expandable.push(neighbour);
        }
        expandable
    }

    /// Keeps only the columns reachable from the origin through flat neighbours;
    /// a missing or steep origin neighbour drops the whole set.
    fn keep_only_the_connected_columns(
        &self,
        columns: &mut HashMap<i64, CarveColumn>,
        origin: BlockPos,
    ) {
        let Some(origin_column) = self.find_column(columns, origin.x, origin.z).copied() else {
            columns.clear();
            return;
        };
        if self.has_steep_neighbor(columns, origin_column) {
            columns.clear();
            return;
        }
        let mut reached = vec![origin_column];
        let mut seen = HashSet::from([ChunkPos::new(origin.x, origin.z).pack()]);
        let mut pending = VecDeque::from([origin_column]);
        while let Some(column) = pending.pop_front() {
            for neighbour in self.expandable_neighbours(columns, column, &mut seen) {
                reached.push(neighbour);
                pending.push_back(neighbour);
            }
        }
        *columns = reached
            .into_iter()
            .map(|column| {
                (
                    ChunkPos::new(column.surface.x, column.surface.z).pack(),
                    column,
                )
            })
            .collect();
    }

    /// Moves the branch cursor one step and turns the heading. Draw order
    /// matters: the gaussian turn first, then the float it is scaled by; the
    /// cursor moves along the old heading before either draw.
    #[allow(
        clippy::too_many_arguments,
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        clippy::cast_sign_loss,
        reason = "float-heavy branch heading"
    )]
    fn advance_along_branch(
        &self,
        cursor_x: &mut f64,
        cursor_z: &mut f64,
        heading: &mut f32,
        heading_acceleration: &mut f32,
        random: &mut Random,
    ) -> (i32, i32) {
        *cursor_x += f64::from(*heading).cos();
        *cursor_z += f64::from(*heading).sin();
        let turn_direction = random.next_gaussian() as f32;
        let turn_magnitude = random.next_float();
        let half_acceleration = *heading_acceleration * 0.5;
        *heading_acceleration =
            half_acceleration + turn_direction * turn_magnitude * self.twistiness;
        *heading += *heading_acceleration * self.turn_factor;
        (cursor_x.floor() as i32, cursor_z.floor() as i32)
    }

    /// How many further carvable blocks lie below a column surface, capped so
    /// the stored depth (the carved cells below the surface) stays in bounds.
    fn carvable_depth_below(&self, level: &FeatureLevel<'_>, surface: BlockPos, limit: i32) -> i32 {
        let mut stored_depth = 0;
        let mut probe = offset(surface, 0, -1, 0);
        while stored_depth + 1 < limit && self.carvable_blocks.test(level, probe) {
            stored_depth += 1;
            probe = offset(probe, 0, -1, 0);
        }
        stored_depth
    }

    /// Stamps one step's tapered footprint: every cell inside the radius that
    /// is not already collected gets a column on its own carvable surface.
    #[allow(
        clippy::too_many_arguments,
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        clippy::cast_sign_loss,
        reason = "one footprint stamp needs its centre, radius and depth cap"
    )]
    fn stamp_the_tapered_footprint(
        &self,
        columns: &mut HashMap<i64, CarveColumn>,
        level: &FeatureLevel<'_>,
        centre_x: i32,
        centre_z: i32,
        guide_surface_y: i32,
        radius: f32,
        depth_limit: i32,
    ) {
        let radius_squared = radius * radius;
        let reach = radius.ceil() as i32;
        for x in centre_x - reach..=centre_x + reach {
            for z in centre_z - reach..=centre_z + reach {
                let dx = x - centre_x;
                let dz = z - centre_z;
                if ((dx * dx + dz * dz) as f32) > radius_squared {
                    continue;
                }
                let index = ChunkPos::new(x, z).pack();
                if columns.contains_key(&index) {
                    continue;
                }
                let Some((column_surface, column_block)) = self.highest_carvable_block_in_window(
                    level,
                    BlockPos::new(x, guide_surface_y, z),
                    self.column_surface_search_range,
                ) else {
                    continue;
                };
                columns.insert(
                    index,
                    CarveColumn {
                        surface: column_surface,
                        original_surface: column_block,
                        depth: self.carvable_depth_below(level, column_surface, depth_limit),
                    },
                );
            }
        }
    }

    /// Walks a branch from the origin, collecting the carvable columns under
    /// its tapering footprint; the heading update of each step happens before
    /// that step's surface is looked up under the cursor.
    #[allow(
        clippy::too_many_arguments,
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        clippy::cast_sign_loss,
        reason = "float-heavy branch walk"
    )]
    fn walk_a_branch_collecting_its_columns(
        &self,
        columns: &mut HashMap<i64, CarveColumn>,
        level: &FeatureLevel<'_>,
        origin: BlockPos,
        branch_length: i32,
        carve_depth: i32,
        heading: f32,
        random: &mut Random,
    ) {
        let mut cursor_x = f64::from(origin.x);
        let mut cursor_z = f64::from(origin.z);
        let mut last_surface_y = origin.y;
        let mut heading = heading;
        let mut heading_acceleration = 0.0f32;
        for step_index in 0..branch_length {
            let (block_x, block_z) = self.advance_along_branch(
                &mut cursor_x,
                &mut cursor_z,
                &mut heading,
                &mut heading_acceleration,
                random,
            );
            let Some((guide_pos, _)) = self.highest_carvable_block_in_window(
                level,
                BlockPos::new(block_x, last_surface_y, block_z),
                self.cursor_surface_search_range,
            ) else {
                continue;
            };
            let progress = step_index as f32 / branch_length as f32;
            let taper = 1.0 - progress * self.tapering;
            let radius = (self.max_width as f32 * 0.5 * taper).max(0.5);
            let depth_limit = ((carve_depth as f32 * taper) as i32).max(1);
            self.stamp_the_tapered_footprint(
                columns,
                level,
                block_x,
                block_z,
                guide_pos.y,
                radius,
                depth_limit,
            );
            last_surface_y = guide_pos.y;
        }
    }

    /// Whether one wall face of a carved cell wants its surface block back: not
    /// an acceptable barrier, not covered by a neighbouring column at this
    /// height, and not already holding the block being placed here.
    fn wall_face_wants_restoring(
        &self,
        level: &FeatureLevel<'_>,
        columns: &HashMap<i64, CarveColumn>,
        cell: BlockPos,
        neighbour: BlockPos,
        placement_block: Option<u32>,
    ) -> bool {
        if self.acceptable_barrier.test(level, neighbour) {
            return false;
        }
        let covered = self
            .find_column(columns, neighbour.x, neighbour.z)
            .is_some_and(|covering| covering.contains_y(cell.y));
        if covered {
            return false;
        }
        let neighbour_block = plank_data::blocks::block_index(level.block(neighbour))
            .and_then(|index| u32::try_from(index).ok());
        neighbour_block != placement_block
    }

    /// Restores the original surface block on every exposed wall face of a
    /// carved cell, in direction order.
    fn restore_the_exposed_wall_faces(
        &self,
        level: &mut FeatureLevel<'_>,
        columns: &HashMap<i64, CarveColumn>,
        column: CarveColumn,
        cell: BlockPos,
        placement_block: Option<u32>,
    ) {
        for direction in HORIZONTAL {
            let neighbour = step(cell, direction);
            if self.wall_face_wants_restoring(level, columns, cell, neighbour, placement_block) {
                level.set_block(neighbour, column.original_surface, 2);
            }
        }
    }

    /// Plugs the cell under a filled bottom with the original surface block,
    /// unless that cell is an acceptable barrier or already holds the fill.
    fn plug_below_the_fill(
        &self,
        level: &mut FeatureLevel<'_>,
        column: CarveColumn,
        cell: BlockPos,
        fill_block: Option<u32>,
    ) {
        let underside = offset(cell, 0, -1, 0);
        if !self.acceptable_barrier.test(level, underside)
            && plank_data::blocks::block_index(level.block(underside))
                .and_then(|index| u32::try_from(index).ok())
                != fill_block
        {
            level.set_block(underside, column.original_surface, 2);
        }
    }

    /// The fill state for one descended cell. Draw order matters: the provider
    /// is drawn for every cell before any liquid check, and the drawn state is
    /// kept only at or below the fill level (above it the cell is air).
    fn fill_state_for_cell(
        &self,
        level: &mut FeatureLevel<'_>,
        random: &mut Random,
        cell: BlockPos,
        fill_level: i32,
    ) -> Option<u16> {
        let drawn = self.fill_block.optional_state(level, random, cell);
        if cell.y <= fill_level { drawn } else { None }
    }

    /// Puts the surface block back on a column nothing stopped, drawing it only
    /// when at least one cell was actually carved.
    fn restore_the_column_top(
        &self,
        level: &mut FeatureLevel<'_>,
        random: &mut Random,
        column: CarveColumn,
        carved_any: bool,
    ) {
        if carved_any
            && let Some(state) = self
                .surface_block
                .optional_state(level, random, column.surface)
        {
            level.set_block(column.surface, state, 2);
        }
    }

    /// Excavates one column from its surface down to its bottom: fill at and
    /// below the fill level, air above it, walls sealed as each cell is placed,
    /// and the surface block restored on top afterwards.
    fn excavate_one_column(
        &self,
        level: &mut FeatureLevel<'_>,
        columns: &HashMap<i64, CarveColumn>,
        column: CarveColumn,
        fill_level: i32,
        random: &mut Random,
    ) {
        let resting_air = known().air;
        let bottom_y = column.bottom_y();
        let mut carved_any = false;
        for steps_down in 0..=(column.surface.y - bottom_y) {
            let cell = offset(column.surface, 0, -steps_down, 0);
            let fill = self.fill_state_for_cell(level, random, cell, fill_level);
            if fill.is_none() && self.a_side_neighbour_holds_liquid(level, cell) {
                break;
            }
            // Above the fill level the placement block passed to the wall
            // sealing is air: an open air neighbour must stay air, not a wall.
            let placement_block = plank_data::blocks::block_index(fill.unwrap_or(resting_air))
                .and_then(|index| u32::try_from(index).ok());
            self.restore_the_exposed_wall_faces(level, columns, column, cell, placement_block);
            level.set_block(cell, fill.unwrap_or(resting_air), 2);
            if fill.is_some() && cell.y == bottom_y {
                self.plug_below_the_fill(level, column, cell, placement_block);
            }
            carved_any = true;
        }
        self.restore_the_column_top(level, random, column, carved_any);
    }

    /// Rolls depth, heading and fill depth for both branches. Draw order
    /// matters: the carve depth first, the floor guard, then the heading
    /// float and the fill depth.
    fn branch_setup(
        &self,
        level: &FeatureLevel<'_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> Option<BranchSetup> {
        let depth = self.carve_depth.sample(random);
        if origin.y <= level.min_y() + depth {
            return None;
        }
        let heading = random.next_float() * (std::f32::consts::PI * 2.0);
        let fill_depth = self.fill_depth.sample(random);
        Some(BranchSetup {
            carve_depth: depth,
            branch_span: self.max_length / 2,
            heading,
            fill_depth,
        })
    }

    /// Grows the two opposite branches from the rolled heading and returns
    /// every column they collected.
    #[allow(clippy::cast_precision_loss, reason = "half-turn heading offset")]
    fn grow_pair(
        &self,
        level: &FeatureLevel<'_>,
        origin: BlockPos,
        setup: &BranchSetup,
        random: &mut Random,
    ) -> HashMap<i64, CarveColumn> {
        let mut columns: HashMap<i64, CarveColumn> = HashMap::with_capacity(50);
        for half in 0..2 {
            self.walk_a_branch_collecting_its_columns(
                &mut columns,
                level,
                origin,
                setup.branch_span,
                setup.carve_depth,
                setup.heading + half as f32 * std::f32::consts::PI,
                random,
            );
        }
        columns
    }

    /// Rolls a branch setup and grows both branches, returning the collected
    /// columns with the fill depth they were rolled with.
    fn prepare_branches(
        &self,
        level: &FeatureLevel<'_>,
        origin: BlockPos,
        random: &mut Random,
    ) -> Option<BranchWork> {
        let setup = self.branch_setup(level, random, origin)?;
        let columns = self.grow_pair(level, origin, &setup, random);
        Some(BranchWork {
            columns,
            fill_depth: setup.fill_depth,
        })
    }

    /// Keeps the connected columns of a prepared branch pair and excavates
    /// them in column order; too few connected columns place nothing.
    fn excavate(
        &self,
        work: &mut BranchWork,
        level: &mut FeatureLevel<'_>,
        origin: BlockPos,
        random: &mut Random,
    ) -> bool {
        self.keep_only_the_connected_columns(&mut work.columns, origin);
        if i32::try_from(work.columns.len()).unwrap_or(i32::MAX) < self.min_footprint {
            return false;
        }
        let waterline = self.fill_level(&work.columns, origin.y, work.fill_depth);
        let mut digging_order: Vec<CarveColumn> = work.columns.values().copied().collect();
        digging_order.sort_by(column_order);
        for column in digging_order {
            self.excavate_one_column(level, &work.columns, column, waterline, random);
        }
        true
    }
}

/// One crevasse's rolled branch dimensions.
#[derive(Debug, Clone, Copy)]
struct BranchSetup {
    carve_depth: i32,
    branch_span: i32,
    heading: f32,
    fill_depth: i32,
}

/// The columns both branches collected, with the fill depth rolled for them.
#[derive(Debug)]
struct BranchWork {
    columns: HashMap<i64, CarveColumn>,
    fill_depth: i32,
}

impl Placer for Crevasse {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        let Some(mut work) = self.prepare_branches(context.level, origin, random) else {
            return false;
        };
        self.excavate(&mut work, context.level, origin, random)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feature::level::ProtoChunk;
    use crate::random::Random;
    use plank_data::{GameVersion, game_data};
    use plank_types::ChunkPos;
    use plank_world::Chunk;
    use rustc_hash::FxHashMap;

    /// The 26.4 ice crevasse fills only at and below the fill level: air above it, water at
    /// and below it. The old code wrote water from the surface down, which this test catches
    /// at the first block above the fill level.
    #[test]
    fn ice_crevasse_fills_only_below_the_fill_level() {
        plank_mojang::testing::install_templates().expect("official server jar");
        game_data::with_version(GameVersion::V26_4, || {
            let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
            let pos = ChunkPos::new(0, 0);
            let mut chunks = FxHashMap::default();
            chunks.insert(pos, ProtoChunk::new(Chunk::empty(pos, dimension, 0)));
            let fallback = |_: i32, _: i32, _: i32| 0;
            let mut level = FeatureLevel::new(&mut chunks, pos, 1, 63, &fallback);
            let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
            for y in 0..=10 {
                level.set_block(BlockPos::new(8, y, 8), stone, 2);
            }

            let source = plank_data::worldgen::feature("minecraft:ice_crevasse").unwrap();
            let value: serde_json::Value = serde_json::from_str(source).unwrap();
            let crevasse = Crevasse::decode(value.as_object().unwrap()).unwrap();

            let column = CarveColumn {
                surface: BlockPos::new(8, 10, 8),
                original_surface: stone,
                depth: 5,
            };
            let columns = HashMap::from([(ChunkPos::new(8, 8).pack(), column)]);
            let mut random = Random::legacy(7);
            crevasse.excavate_one_column(&mut level, &columns, column, 5, &mut random);

            let water = known().water_state;
            let brittle = self::known().air;
            let _ = brittle;
            assert_eq!(
                level.block(BlockPos::new(8, 10, 8)),
                plank_data::blocks::default_state("minecraft:brittle_ice").unwrap(),
                "surface restored"
            );
            for y in 6..=9 {
                assert!(
                    is_air(level.block(BlockPos::new(8, y, 8))),
                    "y {y} above the fill level must be air"
                );
            }
            assert_eq!(
                level.block(BlockPos::new(8, 5, 8)),
                water,
                "the fill level is water"
            );
        });
    }

    /// Above the fill level the placement block is air, so an open air neighbour stays air;
    /// sealing it would build a wall vanilla does not.
    #[test]
    fn ice_crevasse_leaves_an_open_air_neighbour_above_the_fill_level() {
        plank_mojang::testing::install_templates().expect("official server jar");
        game_data::with_version(GameVersion::V26_4, || {
            let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
            let pos = ChunkPos::new(0, 0);
            let mut chunks = FxHashMap::default();
            chunks.insert(pos, ProtoChunk::new(Chunk::empty(pos, dimension, 0)));
            let fallback = |_: i32, _: i32, _: i32| 0;
            let mut level = FeatureLevel::new(&mut chunks, pos, 1, 63, &fallback);
            let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
            for y in 0..=10 {
                level.set_block(BlockPos::new(8, y, 8), stone, 2);
            }
            let source = plank_data::worldgen::feature("minecraft:ice_crevasse").unwrap();
            let value: serde_json::Value = serde_json::from_str(source).unwrap();
            let crevasse = Crevasse::decode(value.as_object().unwrap()).unwrap();
            let column = CarveColumn {
                surface: BlockPos::new(8, 10, 8),
                original_surface: stone,
                depth: 5,
            };
            let columns = HashMap::from([(ChunkPos::new(8, 8).pack(), column)]);
            let mut random = Random::legacy(7);
            crevasse.excavate_one_column(&mut level, &columns, column, 5, &mut random);
            // East of the column, above the fill level: vanilla leaves the air alone.
            assert!(
                is_air(level.block(BlockPos::new(9, 9, 8))),
                "the open air neighbour was sealed"
            );
        });
    }

    /// A feature level over `chunks`, taking blocks outside them from `fallback`.
    fn level_over<'a>(
        chunks: &'a mut FxHashMap<ChunkPos, ProtoChunk>,
        fallback: &'a dyn Fn(i32, i32, i32) -> u32,
    ) -> FeatureLevel<'a> {
        FeatureLevel::new(chunks, ChunkPos::new(0, 0), 1, 63, fallback)
    }

    /// The ice crevasse feature decoded from the shipped worldgen JSON.
    fn decoded_ice_crevasse() -> Crevasse {
        let source = plank_data::worldgen::feature("minecraft:ice_crevasse").unwrap();
        let value: serde_json::Value = serde_json::from_str(source).unwrap();
        Crevasse::decode(value.as_object().unwrap()).unwrap()
    }

    /// The surface search starts half a range above the centre, carries whether the
    /// block above was open into each cell test, and stops at the range floor.
    #[test]
    fn carvable_search_starts_half_a_range_up_and_stops_at_its_floor() {
        plank_mojang::testing::install_templates().expect("official server jar");
        game_data::with_version(GameVersion::V26_4, || {
            let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
            let pos = ChunkPos::new(0, 0);
            let mut chunks = FxHashMap::default();
            chunks.insert(pos, ProtoChunk::new(Chunk::empty(pos, dimension, 0)));
            let fallback = |_: i32, _: i32, _: i32| 0;
            let mut level = level_over(&mut chunks, &fallback);
            let ice = plank_data::blocks::default_state("minecraft:packed_ice").unwrap();
            for y in 0..=10 {
                level.set_block(BlockPos::new(8, y, 8), ice, 2);
            }
            let crevasse = decoded_ice_crevasse();
            let top = BlockPos::new(8, 10, 8);
            assert_eq!(
                crevasse.highest_carvable_block_in_window(&level, top, 6),
                Some((top, ice))
            );
            assert_eq!(
                crevasse.highest_carvable_block_in_window(&level, top, 2),
                Some((top, ice)),
                "a short range still reaches the top from half a range above"
            );
            assert_eq!(
                crevasse.highest_carvable_block_in_window(&level, BlockPos::new(8, 20, 8), 4),
                None,
                "cells below the range floor are not tested"
            );
            let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
            level.set_block(BlockPos::new(8, 11, 8), stone, 2);
            assert_eq!(
                crevasse.highest_carvable_block_in_window(&level, top, 0),
                None,
                "the first cell test uses whether the block above the start is open"
            );
        });
    }

    /// A column touching a steep neighbour is not expanded through, and a steep
    /// origin clears everything.
    #[test]
    fn disconnected_removal_keeps_only_flat_connected_columns() {
        plank_mojang::testing::install_templates().expect("official server jar");
        game_data::with_version(GameVersion::V26_4, || {
            let crevasse = decoded_ice_crevasse();
            let column = |x: i32, y: i32, z: i32| CarveColumn {
                surface: BlockPos::new(x, y, z),
                original_surface: 0,
                depth: 2,
            };
            let pack = |x: i32, z: i32| ChunkPos::new(x, z).pack();
            let mut columns: HashMap<i64, CarveColumn> = [
                (pack(0, 0), column(0, 10, 0)),
                (pack(1, 0), column(1, 10, 0)),
                (pack(2, 0), column(2, 10, 0)),
                (pack(2, 1), column(2, 20, 1)),
                (pack(2, 2), column(2, 20, 2)),
                (pack(9, 9), column(9, 10, 9)),
            ]
            .into_iter()
            .collect();
            crevasse.keep_only_the_connected_columns(&mut columns, BlockPos::new(0, 10, 0));
            let mut kept: Vec<i64> = columns.keys().copied().collect();
            kept.sort_unstable();
            assert_eq!(kept, vec![pack(0, 0), pack(1, 0)]);

            let mut steepened: HashMap<i64, CarveColumn> = [
                (pack(0, 0), column(0, 10, 0)),
                (pack(0, 1), column(0, 20, 1)),
            ]
            .into_iter()
            .collect();
            crevasse.keep_only_the_connected_columns(&mut steepened, BlockPos::new(0, 10, 0));
            assert!(
                steepened.is_empty(),
                "a steep origin neighbour keeps nothing"
            );
        });
    }

    /// Each branch step draws a gaussian then a float, even when the step finds
    /// no carvable surface and collects nothing.
    #[test]
    fn branch_walk_draws_gaussian_then_float_on_every_step() {
        plank_mojang::testing::install_templates().expect("official server jar");
        game_data::with_version(GameVersion::V26_4, || {
            let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
            let pos = ChunkPos::new(0, 0);
            let mut chunks = FxHashMap::default();
            chunks.insert(pos, ProtoChunk::new(Chunk::empty(pos, dimension, 0)));
            let fallback = |_: i32, _: i32, _: i32| 0;
            let level = level_over(&mut chunks, &fallback);
            let crevasse = decoded_ice_crevasse();
            let mut columns: HashMap<i64, CarveColumn> = HashMap::new();
            let mut random = Random::legacy(42);
            crevasse.walk_a_branch_collecting_its_columns(
                &mut columns,
                &level,
                BlockPos::new(8, 10, 8),
                3,
                5,
                0.7,
                &mut random,
            );
            let mut expected = Random::legacy(42);
            for _ in 0..3 {
                let _ = expected.next_gaussian();
                let _ = expected.next_float();
            }
            assert_eq!(random, expected);
            assert!(columns.is_empty());
        });
    }

    /// Placement draws the carve depth first and, near the floor, stops before
    /// the yaw and fill-depth draws.
    #[test]
    fn placement_near_the_floor_stops_after_the_depth_draw() {
        plank_mojang::testing::install_templates().expect("official server jar");
        game_data::with_version(GameVersion::V26_4, || {
            let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
            let pos = ChunkPos::new(0, 0);
            let mut chunks = FxHashMap::default();
            chunks.insert(pos, ProtoChunk::new(Chunk::empty(pos, dimension, 0)));
            let fallback = |_: i32, _: i32, _: i32| 0;
            let mut level = level_over(&mut chunks, &fallback);
            let crevasse = decoded_ice_crevasse();
            let mut context = FeatureContext {
                level: &mut level,
                heights: crate::feature::provider::HeightContext {
                    min_y: 0,
                    height: 64,
                    sea_level: 63,
                },
            };
            let mut random = Random::legacy(11);
            let placed = crevasse.place(&mut context, &mut random, BlockPos::new(8, -63, 8));
            assert!(!placed);
            let mut expected = Random::legacy(11);
            let _ = crevasse.carve_depth.sample(&mut expected);
            assert_eq!(random, expected);
        });
    }

    /// Side sealing distinguishes a barrier neighbour, a covered neighbour and
    /// the placement block itself; other neighbours get the surface block back.
    #[test]
    fn side_sealing_skips_barrier_covered_and_placement_neighbours() {
        plank_mojang::testing::install_templates().expect("official server jar");
        game_data::with_version(GameVersion::V26_4, || {
            let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
            let pos = ChunkPos::new(0, 0);
            let mut chunks = FxHashMap::default();
            chunks.insert(pos, ProtoChunk::new(Chunk::empty(pos, dimension, 0)));
            let fallback = |_: i32, _: i32, _: i32| 0;
            let mut level = level_over(&mut chunks, &fallback);
            let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
            let water = known().water_state;
            let brittle = plank_data::blocks::default_state("minecraft:brittle_ice").unwrap();
            level.set_block(BlockPos::new(7, 9, 8), stone, 2);
            level.set_block(BlockPos::new(8, 9, 7), water, 2);
            let crevasse = decoded_ice_crevasse();
            let column = CarveColumn {
                surface: BlockPos::new(8, 10, 8),
                original_surface: brittle,
                depth: 5,
            };
            let covering = CarveColumn {
                surface: BlockPos::new(8, 10, 9),
                original_surface: brittle,
                depth: 5,
            };
            let columns = HashMap::from([
                (ChunkPos::new(8, 8).pack(), column),
                (ChunkPos::new(8, 9).pack(), covering),
            ]);
            let placement =
                plank_data::blocks::block_index(water).and_then(|index| u32::try_from(index).ok());
            crevasse.restore_the_exposed_wall_faces(
                &mut level,
                &columns,
                column,
                BlockPos::new(8, 9, 8),
                placement,
            );
            assert_eq!(
                level.block(BlockPos::new(9, 9, 8)),
                brittle,
                "open east sealed"
            );
            assert_eq!(
                level.block(BlockPos::new(7, 9, 8)),
                stone,
                "barrier west kept"
            );
            assert_eq!(
                level.block(BlockPos::new(8, 9, 7)),
                water,
                "placement south kept"
            );
            assert!(
                is_air(level.block(BlockPos::new(8, 9, 9))),
                "covered north kept open"
            );
        });
    }

    /// The filled bottom is plugged with the surface block unless the cell below
    /// is a barrier or already holds the fill block.
    #[test]
    fn filled_bottom_plug_skips_barrier_and_fill_cells() {
        plank_mojang::testing::install_templates().expect("official server jar");
        game_data::with_version(GameVersion::V26_4, || {
            let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
            let pos = ChunkPos::new(0, 0);
            let mut chunks = FxHashMap::default();
            chunks.insert(pos, ProtoChunk::new(Chunk::empty(pos, dimension, 0)));
            let fallback = |_: i32, _: i32, _: i32| 0;
            let mut level = level_over(&mut chunks, &fallback);
            let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
            let water = known().water_state;
            let brittle = plank_data::blocks::default_state("minecraft:brittle_ice").unwrap();
            let crevasse = decoded_ice_crevasse();
            let column = CarveColumn {
                surface: BlockPos::new(8, 10, 8),
                original_surface: brittle,
                depth: 5,
            };
            let fill_block =
                plank_data::blocks::block_index(water).and_then(|index| u32::try_from(index).ok());
            let at = BlockPos::new(8, 5, 8);
            crevasse.plug_below_the_fill(&mut level, column, at, fill_block);
            assert_eq!(
                level.block(BlockPos::new(8, 4, 8)),
                brittle,
                "open below plugged"
            );
            level.set_block(BlockPos::new(8, 4, 8), stone, 2);
            crevasse.plug_below_the_fill(&mut level, column, at, fill_block);
            assert_eq!(
                level.block(BlockPos::new(8, 4, 8)),
                stone,
                "barrier below kept"
            );
            level.set_block(BlockPos::new(8, 4, 8), water, 2);
            crevasse.plug_below_the_fill(&mut level, column, at, fill_block);
            assert_eq!(
                level.block(BlockPos::new(8, 4, 8)),
                water,
                "fill below kept"
            );
        });
    }

    /// A side liquid above the fill level stops the carve before anything is
    /// placed or the surface block is drawn.
    #[test]
    fn carve_stops_before_placement_when_a_side_holds_liquid() {
        plank_mojang::testing::install_templates().expect("official server jar");
        game_data::with_version(GameVersion::V26_4, || {
            let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
            let pos = ChunkPos::new(0, 0);
            let mut chunks = FxHashMap::default();
            chunks.insert(pos, ProtoChunk::new(Chunk::empty(pos, dimension, 0)));
            let fallback = |_: i32, _: i32, _: i32| 0;
            let mut level = level_over(&mut chunks, &fallback);
            let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
            for y in 0..=10 {
                level.set_block(BlockPos::new(8, y, 8), stone, 2);
            }
            level.set_block(BlockPos::new(9, 10, 8), known().water_state, 2);
            let crevasse = decoded_ice_crevasse();
            let column = CarveColumn {
                surface: BlockPos::new(8, 10, 8),
                original_surface: stone,
                depth: 5,
            };
            let columns = HashMap::from([(ChunkPos::new(8, 8).pack(), column)]);
            let mut random = Random::legacy(7);
            crevasse.excavate_one_column(&mut level, &columns, column, 5, &mut random);
            for y in 5..=10 {
                assert_eq!(
                    level.block(BlockPos::new(8, y, 8)),
                    stone,
                    "y {y} was carved"
                );
            }
        });
    }

    /// An origin with no column clears the map: vanilla then places nothing.
    #[test]
    fn ice_crevasse_without_an_origin_column_places_nothing() {
        plank_mojang::testing::install_templates().expect("official server jar");
        game_data::with_version(GameVersion::V26_4, || {
            let source = plank_data::worldgen::feature("minecraft:ice_crevasse").unwrap();
            let value: serde_json::Value = serde_json::from_str(source).unwrap();
            let crevasse = Crevasse::decode(value.as_object().unwrap()).unwrap();
            let column = CarveColumn {
                surface: BlockPos::new(40, 10, 40),
                original_surface: 0,
                depth: 3,
            };
            let mut columns = HashMap::from([(ChunkPos::new(40, 40).pack(), column)]);
            crevasse.keep_only_the_connected_columns(&mut columns, BlockPos::new(0, 10, 0));
            assert!(columns.is_empty(), "columns without the origin were kept");
        });
    }
}
