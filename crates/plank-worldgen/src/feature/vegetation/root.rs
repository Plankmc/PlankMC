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
        for i in 1..=self.required_vertical_space_for_tree {
            let state = level.block(offset(pos, 0, i, 0));
            let allowed = is_air(state)
                || (i < self.allowed_vertical_water_for_tree && is_water_fluid(state));
            if !allowed {
                return false;
            }
        }
        if self.level_test_distance > 0 {
            // `Direction.from2DDataValue(0..4)`: south, west, north, east.
            for direction in [
                Direction::South,
                Direction::West,
                Direction::North,
                Direction::East,
            ] {
                let corner = super::super::level::step(pos, direction);
                let corner = BlockPos::new(
                    pos.x + (corner.x - pos.x) * self.level_test_distance,
                    pos.y,
                    pos.z + (corner.z - pos.z) * self.level_test_distance,
                );
                let below = level.block(offset(corner, 0, -self.max_level_deviation, 0));
                let above = level.block(offset(corner, 0, self.max_level_deviation, 0));
                if is_air(below) || !is_air(above) {
                    return false;
                }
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
        let mut working = origin;
        for y in 0..self.root_column_max_height {
            working = offset(working, 0, 1, 0);
            let level = &*context.level;
            if level.height_at(HeightmapKind::WorldSurface, working.x, working.z) < working.y {
                return false;
            }
            if self.allowed_tree_position.test(level, working)
                && self.space_for_tree(level, working)
            {
                let below = offset(working, 0, -1, 0);
                let below_state = level.block(below);
                let solid = plank_data::physics::state(below_state).is_some_and(|s| s.solid);
                if is_lava_fluid(below_state) || !solid {
                    return false;
                }
                if self.tree_feature.place(context, random, working) {
                    self.place_dirt(origin, origin.y + y, context.level, random);
                    return true;
                }
            }
        }
        false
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
        let r = self.root_radius;
        for _ in 0..self.root_placement_attempts {
            let dx = random.next_int_bounded(r) - random.next_int_bounded(r);
            let dz = random.next_int_bounded(r) - random.next_int_bounded(r);
            let pos = offset(base, dx, 0, dz);
            if self.root_replaceable.contains(level.block(pos)) {
                let state = self.root_state_provider.state(level, random, pos);
                level.set_block(pos, state, UPDATE_CLIENTS);
            }
        }
    }

    fn place_roots(&self, level: &mut FeatureLevel<'_>, random: &mut Random, pos: BlockPos) {
        let r = self.hanging_root_radius;
        let span = self.hanging_roots_vertical_span;
        for _ in 0..self.hanging_root_placement_attempts {
            let dx = random.next_int_bounded(r) - random.next_int_bounded(r);
            let dy = random.next_int_bounded(span) - random.next_int_bounded(span);
            let dz = random.next_int_bounded(r) - random.next_int_bounded(r);
            let working = offset(pos, dx, dy, dz);
            if level.is_empty(working) {
                let state = self
                    .hanging_root_state_provider
                    .state(level, random, working);
                if level.can_survive(state, working)
                    && face_sturdy(level.block(offset(working, 0, 1, 0)), Direction::Down)
                {
                    level.set_block(working, state, UPDATE_CLIENTS);
                }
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
