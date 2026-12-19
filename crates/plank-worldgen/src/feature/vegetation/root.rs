//! `root_system`: climbs from a cave ceiling to the first spot with room for a tree, places
//! the tree feature there, roots the column below with a provider and hangs roots from the
//! ceiling.

use std::sync::Arc;

use serde_json::{Map, Value};

use plank_game::loot::random::RandomSource;
use plank_game::world::Direction;
use plank_types::BlockPos;
use plank_world::HeightmapKind;

use super::super::blockset::BlockSet;
use super::super::level::{FeatureLevel, UPDATE_CLIENTS, offset};
use super::super::predicate::BlockPredicate;
use super::super::provider::BlockStateProvider;
use super::super::{FeatureContext, FeatureError, PlacedFeature, Placer, Resolver};
use super::{
    block_set, face_sturdy, field, int_field, is_air, is_lava_fluid, is_water_fluid, predicate,
    state_provider,
};
use crate::random::Random;

/// A compiled `root_system` feature.
#[derive(Debug)]
pub(super) struct RootSystem {
    tree_feature: Arc<PlacedFeature>,
    required_vertical_space_for_tree: i32,
    level_test_distance: i32,
    max_level_deviation: i32,
    root_radius: i32,
    root_replaceable: BlockSet,
    root_state_provider: BlockStateProvider,
    root_placement_attempts: i32,
    root_column_max_height: i32,
    hanging_root_radius: i32,
    hanging_roots_vertical_span: i32,
    hanging_root_state_provider: BlockStateProvider,
    hanging_root_placement_attempts: i32,
    allowed_vertical_water_for_tree: i32,
    allowed_tree_position: BlockPredicate,
}

/// What one climbed position decided: the tree grew (and its dirt is in), the seat
/// refused the tree outright, or the climb simply carries on upward.
enum SeatOutcome {
    Grown,
    Refused,
    NotYet,
}

impl RootSystem {
    pub(super) fn decode(
        object: &Map<String, Value>,
        resolver: &mut Resolver<'_>,
    ) -> Result<Self, FeatureError> {
        Ok(Self {
            tree_feature: resolver.placed(field(object, "feature")?)?,
            required_vertical_space_for_tree: int_field(
                object,
                "required_vertical_space_for_tree",
            )?,
            level_test_distance: int_field(object, "level_test_distance")?,
            max_level_deviation: int_field(object, "max_level_deviation")?,
            root_radius: int_field(object, "root_radius")?,
            root_replaceable: block_set(object, "root_replaceable")?,
            root_state_provider: state_provider(object, "root_state_provider")?,
            root_placement_attempts: int_field(object, "root_placement_attempts")?,
            root_column_max_height: int_field(object, "root_column_max_height")?,
            hanging_root_radius: int_field(object, "hanging_root_radius")?,
            hanging_roots_vertical_span: int_field(object, "hanging_roots_vertical_span")?,
            hanging_root_state_provider: state_provider(object, "hanging_root_state_provider")?,
            hanging_root_placement_attempts: int_field(object, "hanging_root_placement_attempts")?,
            allowed_vertical_water_for_tree: int_field(object, "allowed_vertical_water_for_tree")?,
            allowed_tree_position: predicate(object, "allowed_tree_position")?,
        })
    }

    fn space_for_tree(&self, level: &FeatureLevel<'_>, pos: BlockPos) -> bool {
        // First phase: the column above the position must be open (air, or water
        // within the allowed allowance), checked one level at a time.
        for rise in 1..=self.required_vertical_space_for_tree {
            let cell = level.block(offset(pos, 0, rise, 0));
            let open = is_air(cell)
                || (rise < self.allowed_vertical_water_for_tree && is_water_fluid(cell));
            if !open {
                return false;
            }
        }
        // Second phase: the corners at the test distance must be level here.
        if self.level_test_distance > 0 {
            return self.corners_are_level(level, pos);
        }
        true
    }

    /// The four corners at the level-test distance (south, west, north, east, in
    /// that order): each needs non-air ground within the allowed deviation below
    /// the position's level and air at the deviation above it.
    fn corners_are_level(&self, level: &FeatureLevel<'_>, pos: BlockPos) -> bool {
        for (step_x, step_z) in [(0, 1), (-1, 0), (0, -1), (1, 0)] {
            let probe = BlockPos::new(
                pos.x + step_x * self.level_test_distance,
                pos.y,
                pos.z + step_z * self.level_test_distance,
            );
            let below = level.block(offset(probe, 0, -self.max_level_deviation, 0));
            let above = level.block(offset(probe, 0, self.max_level_deviation, 0));
            if is_air(below) || !is_air(above) {
                return false;
            }
        }
        true
    }

    /// `placeDirtAndTree`: whether the tree was placed.
    fn place_dirt_and_tree(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        // The climb comes first at every step: the working position rises one level,
        // then the surface-height test decides whether the climb stops for good.
        let mut climbed = origin;
        for rise in 0..self.root_column_max_height {
            climbed = offset(climbed, 0, 1, 0);
            let level = &*context.level;
            if level.height_at(HeightmapKind::WorldSurface, climbed.x, climbed.z) < climbed.y {
                return false;
            }
            match self.try_tree_at(context, random, origin, climbed, rise) {
                SeatOutcome::Grown => return true,
                SeatOutcome::Refused => return false,
                SeatOutcome::NotYet => {}
            }
        }
        false
    }

    /// One climbed position: the tree grows here, the seat refuses it outright, or
    /// the climb carries on. The allowed-position test short-circuits the space
    /// test, and the seat below is checked before the tree (and its draws) run;
    /// the dirt column follows only a successful tree.
    fn try_tree_at(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
        seat: BlockPos,
        rise: i32,
    ) -> SeatOutcome {
        let level = &*context.level;
        if !self.allowed_tree_position.test(level, seat) || !self.space_for_tree(level, seat) {
            return SeatOutcome::NotYet;
        }
        let below_state = level.block(offset(seat, 0, -1, 0));
        let solid = plank_data::physics::state(below_state).is_some_and(|s| s.solid);
        if is_lava_fluid(below_state) || !solid {
            return SeatOutcome::Refused;
        }
        if self.tree_feature.place(context, random, seat) {
            self.place_dirt(origin, origin.y + rise, context.level, random);
            SeatOutcome::Grown
        } else {
            SeatOutcome::NotYet
        }
    }

    fn place_dirt(
        &self,
        origin: BlockPos,
        target_height: i32,
        level: &mut FeatureLevel<'_>,
        random: &mut Random,
    ) {
        for y in origin.y..target_height {
            self.place_rooted_dirt(level, random, BlockPos::new(origin.x, y, origin.z));
        }
    }

    fn place_rooted_dirt(&self, level: &mut FeatureLevel<'_>, random: &mut Random, base: BlockPos) {
        // Draw order matters: the across pair, then the along pair, per attempt; the
        // provider state is drawn only for a replaceable cell.
        for _ in 0..self.root_placement_attempts {
            let across = offset_pair(random, self.root_radius);
            let along = offset_pair(random, self.root_radius);
            let spot = offset(base, across, 0, along);
            if !self.root_replaceable.contains(level.block(spot)) {
                continue;
            }
            let state = self.root_state_provider.state(level, random, spot);
            level.set_block(spot, state, UPDATE_CLIENTS);
        }
    }

    fn place_roots(&self, level: &mut FeatureLevel<'_>, random: &mut Random, base: BlockPos) {
        // Draw order matters: the across, up and along offset pairs are drawn first,
        // in that order, per attempt; the provider state is drawn only for an empty
        // cell, and the sturdy-face test runs only when the survive test passes.
        for _ in 0..self.hanging_root_placement_attempts {
            let across = offset_pair(random, self.hanging_root_radius);
            let up = offset_pair(random, self.hanging_roots_vertical_span);
            let along = offset_pair(random, self.hanging_root_radius);
            let spot = offset(base, across, up, along);
            if !level.is_empty(spot) {
                continue;
            }
            let state = self.hanging_root_state_provider.state(level, random, spot);
            if level.can_survive(state, spot)
                && face_sturdy(level.block(offset(spot, 0, 1, 0)), Direction::Down)
            {
                level.set_block(spot, state, UPDATE_CLIENTS);
            }
        }
    }
}

impl Placer for RootSystem {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        if !is_air(context.level.block(origin)) {
            return false;
        }
        if self.place_dirt_and_tree(context, random, origin) {
            self.place_roots(context.level, random, origin);
        }
        true
    }
}

/// One centred offset along an axis: two bounded draws, the second subtracted
/// from the first. Draw order matters: the first draw of the pair comes first.
fn offset_pair(random: &mut Random, bound: i32) -> i32 {
    random.next_int_bounded(bound) - random.next_int_bounded(bound)
}

#[cfg(test)]
mod tests {
    use rustc_hash::FxHashMap;

    use plank_world::Chunk;

    use super::*;
    use crate::feature::FeatureCompiler;
    use crate::feature::level::ProtoChunk;
    use crate::feature::provider::{HeightContext, Weighted};

    fn test_system() -> RootSystem {
        let features = FeatureCompiler::overworld().unwrap();
        let tree = features
            .placed_arc("minecraft:trees_birch")
            .expect("a placed birch tree");
        let replaceable = BlockSet::decode(&Value::String("minecraft:air".to_owned())).unwrap();
        RootSystem {
            tree_feature: tree,
            required_vertical_space_for_tree: 1,
            level_test_distance: 0,
            max_level_deviation: 0,
            root_radius: 3,
            root_replaceable: replaceable,
            root_state_provider: BlockStateProvider::Simple(
                plank_data::blocks::default_state("minecraft:rooted_dirt").unwrap(),
            ),
            root_placement_attempts: 5,
            root_column_max_height: 10,
            hanging_root_radius: 2,
            hanging_roots_vertical_span: 2,
            hanging_root_state_provider: BlockStateProvider::Weighted(vec![
                Weighted {
                    value: BlockStateProvider::Simple(
                        plank_data::blocks::default_state("minecraft:hanging_roots").unwrap(),
                    ),
                    weight: 1,
                },
                Weighted {
                    value: BlockStateProvider::Simple(
                        plank_data::blocks::default_state("minecraft:hanging_roots").unwrap(),
                    ),
                    weight: 1,
                },
            ]),
            hanging_root_placement_attempts: 40,
            allowed_vertical_water_for_tree: 0,
            allowed_tree_position: BlockPredicate::True,
        }
    }

    fn with_level(run: impl FnOnce(&mut FeatureLevel<'_>, &RootSystem)) {
        plank_mojang::testing::install_templates().expect("official server jar");
        let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
        let chunk = plank_types::ChunkPos::new(0, 0);
        let mut chunks = FxHashMap::default();
        chunks.insert(chunk, ProtoChunk::new(Chunk::empty(chunk, dimension, 0)));
        let fallback = |_: i32, _: i32, _: i32| 0;
        let mut level = FeatureLevel::new(&mut chunks, chunk, 1, 63, &fallback);
        run(&mut level, &test_system());
    }

    fn state(name: &str) -> u16 {
        plank_data::blocks::default_state(name).unwrap()
    }

    #[test]
    fn space_for_tree_scans_upward_then_tests_the_four_corners() {
        with_level(|level, _system| {
            let mut system = test_system();
            system.required_vertical_space_for_tree = 2;
            system.level_test_distance = 2;
            system.max_level_deviation = 1;
            let stone = state("minecraft:stone");
            // A floor one below the position, at the corners too.
            for x in 0..16 {
                for z in 0..16 {
                    level.set_block(BlockPos::new(x, 9, z), stone, UPDATE_CLIENTS);
                }
            }
            let pos = BlockPos::new(8, 10, 8);
            assert!(system.space_for_tree(level, pos));

            // The upward scan refuses first: a block two above the position.
            level.set_block(BlockPos::new(8, 12, 8), stone, UPDATE_CLIENTS);
            assert!(!system.space_for_tree(level, pos));
            level.set_block(BlockPos::new(8, 12, 8), 0, UPDATE_CLIENTS);

            // Then the corners: open air above one corner (two south of the position).
            level.set_block(BlockPos::new(8, 11, 10), stone, UPDATE_CLIENTS);
            assert!(!system.space_for_tree(level, pos));
            level.set_block(BlockPos::new(8, 11, 10), 0, UPDATE_CLIENTS);

            // And air below one corner.
            level.set_block(BlockPos::new(6, 9, 8), 0, UPDATE_CLIENTS);
            assert!(!system.space_for_tree(level, pos));
        });
    }

    #[test]
    fn rooted_dirt_draws_offsets_first_and_the_provider_only_for_replaceable_cells() {
        // Nothing replaceable (the set holds only stone, the chunk is air): nothing is
        // placed and the provider is never drawn; only the offset pairs are consumed.
        with_level(|level, _system| {
            let mut system = test_system();
            system.root_replaceable =
                BlockSet::decode(&Value::String("minecraft:stone".to_owned())).unwrap();
            let mut random = Random::worldgen(11);
            system.place_rooted_dirt(level, &mut random, BlockPos::new(8, 10, 8));
            assert_eq!(level.block(BlockPos::new(8, 10, 8)), 0);
            let mut reference = Random::worldgen(11);
            for _ in 0..5 {
                let _ = reference.next_int_bounded(3) - reference.next_int_bounded(3);
                let _ = reference.next_int_bounded(3) - reference.next_int_bounded(3);
            }
            assert_eq!(random.next_long(), reference.next_long());
        });
        // Every cell replaceable: each attempt draws its offsets and then the provider,
        // in x then z pair order.
        with_level(|level, _system| {
            let system = test_system();
            let mut reference = Random::worldgen(11);
            let mut occupied = std::collections::HashSet::new();
            for _ in 0..5 {
                let dx = reference.next_int_bounded(3) - reference.next_int_bounded(3);
                let dz = reference.next_int_bounded(3) - reference.next_int_bounded(3);
                let pos = offset(BlockPos::new(8, 10, 8), dx, 0, dz);
                if !occupied.contains(&pos) && system.root_replaceable.contains(level.block(pos)) {
                    let _ = system.root_state_provider.state(level, &mut reference, pos);
                    occupied.insert(pos);
                }
            }
            let mut random = Random::worldgen(11);
            system.place_rooted_dirt(level, &mut random, BlockPos::new(8, 10, 8));
            assert_eq!(random.next_long(), reference.next_long());
        });
    }

    #[test]
    fn hanging_roots_draw_the_provider_only_for_empty_cells() {
        with_level(|level, _system| {
            let system = test_system();
            let stone = state("minecraft:stone");
            // A two-thick ceiling: roots can only hang from its underside.
            for x in 4..12 {
                for z in 4..12 {
                    for y in [64, 65] {
                        level.set_block(BlockPos::new(x, y, z), stone, UPDATE_CLIENTS);
                    }
                }
            }
            let base = BlockPos::new(8, 64, 8);
            let mut reference = Random::worldgen(5);
            // Roots placed by an earlier attempt occupy their cell for the later ones.
            let mut occupied = std::collections::HashSet::new();
            for _ in 0..40 {
                let dx = reference.next_int_bounded(2) - reference.next_int_bounded(2);
                let dy = reference.next_int_bounded(2) - reference.next_int_bounded(2);
                let dz = reference.next_int_bounded(2) - reference.next_int_bounded(2);
                let pos = offset(base, dx, dy, dz);
                if level.is_empty(pos) && !occupied.contains(&pos) {
                    let drawn =
                        system
                            .hanging_root_state_provider
                            .state(level, &mut reference, pos);
                    if level.can_survive(drawn, pos)
                        && face_sturdy(level.block(offset(pos, 0, 1, 0)), Direction::Down)
                    {
                        occupied.insert(pos);
                    }
                }
            }
            assert!(!occupied.is_empty(), "some roots hang from the ceiling");
            let mut random = Random::worldgen(5);
            system.place_roots(level, &mut random, base);
            assert_eq!(random.next_long(), reference.next_long());
            let roots = state("minecraft:hanging_roots");
            assert!(
                (6..=10).any(|x| (62..=66)
                    .any(|y| (6..=10).any(|z| level.block(BlockPos::new(x, y, z)) == roots))),
                "some roots hang from the ceiling"
            );
        });
    }

    #[test]
    fn dirt_and_tree_stops_at_the_surface_height_before_any_draw() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
        let chunk = plank_types::ChunkPos::new(0, 0);
        let mut chunks = FxHashMap::default();
        chunks.insert(chunk, ProtoChunk::new(Chunk::empty(chunk, dimension, 0)));
        let fallback = |_: i32, _: i32, _: i32| 0;
        let mut level = FeatureLevel::new(&mut chunks, chunk, 1, 63, &fallback);
        let system = test_system();
        let mut context = FeatureContext {
            level: &mut level,
            heights: HeightContext {
                min_y: -64,
                height: 384,
                sea_level: 63,
            },
        };
        // An all-air chunk: the surface height is the world bottom, below the first
        // climbed position, so the ascent stops at once and nothing is drawn.
        let mut random = Random::worldgen(3);
        assert!(!system.place_dirt_and_tree(&mut context, &mut random, BlockPos::new(8, 10, 8),));
        assert_eq!(random.next_long(), Random::worldgen(3).next_long());
    }

    #[test]
    fn dirt_and_tree_refuses_an_open_or_lava_seat_before_the_tree_draws() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
        let chunk = plank_types::ChunkPos::new(0, 0);
        let mut chunks = FxHashMap::default();
        chunks.insert(chunk, ProtoChunk::new(Chunk::empty(chunk, dimension, 0)));
        let fallback = |_: i32, _: i32, _: i32| 0;
        let mut level = FeatureLevel::new(&mut chunks, chunk, 1, 63, &fallback);
        // A floating block makes the surface height 30; the first climbed cell has air
        // below it, so the placement refuses before the tree (and its draws) are touched.
        level.set_block(
            BlockPos::new(8, 30, 8),
            state("minecraft:stone"),
            UPDATE_CLIENTS,
        );
        let system = test_system();
        let mut context = FeatureContext {
            level: &mut level,
            heights: HeightContext {
                min_y: -64,
                height: 384,
                sea_level: 63,
            },
        };
        let mut random = Random::worldgen(3);
        assert!(!system.place_dirt_and_tree(&mut context, &mut random, BlockPos::new(8, 10, 8),));
        assert_eq!(random.next_long(), Random::worldgen(3).next_long());
        assert_eq!(context.level.block(BlockPos::new(8, 11, 8)), 0);
    }
}
