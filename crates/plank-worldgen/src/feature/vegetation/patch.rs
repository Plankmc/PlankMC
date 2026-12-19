//! `vegetation_patch` and `waterlogged_vegetation_patch`: replace the ground of a rough
//! rectangle on a floor or ceiling with a provider's blocks, then place a feature on part of
//! the new surface (the waterlogged kind floods the enclosed surface blocks first).

use std::sync::Arc;

use serde_json::{Map, Value};

use plank_game::loot::random::RandomSource;
use plank_game::world::Direction;
use plank_types::BlockPos;

use super::super::blockset::BlockSet;
use super::super::level::{FeatureLevel, UPDATE_CLIENTS, step};
use super::super::provider::{BlockStateProvider, IntProvider, property, with_property};
use super::super::{FeatureContext, FeatureError, PlacedFeature, Placer, Resolver, invalid};
use super::{block_set, default_state, face_sturdy, field, float_field, int_field, is_air};
use crate::feature::hashset::JavaHashSet;
use crate::random::Random;

/// A compiled vegetation patch.
#[derive(Debug)]
pub(super) struct VegetationPatch {
    replaceable: BlockSet,
    ground_state: BlockStateProvider,
    vegetation_feature: Arc<PlacedFeature>,
    /// The direction into the ground: down for a floor, up for a ceiling.
    inwards: Direction,
    depth: IntProvider,
    extra_bottom_block_chance: f32,
    vertical_range: i32,
    vegetation_chance: f32,
    xz_radius: IntProvider,
    extra_edge_column_chance: f32,
    waterlogged: bool,
}

impl VegetationPatch {
    pub(super) fn decode(
        object: &Map<String, Value>,
        resolver: &mut Resolver<'_>,
        waterlogged: bool,
    ) -> Result<Self, FeatureError> {
        let inwards = match field(object, "surface")?.as_str() {
            Some("floor") => Direction::Down,
            Some("ceiling") => Direction::Up,
            _ => return Err(invalid("vegetation patch surface must be floor or ceiling")),
        };
        Ok(Self {
            replaceable: block_set(object, "replaceable")?,
            ground_state: super::state_provider(object, "ground_state")?,
            vegetation_feature: resolver.placed(field(object, "vegetation_feature")?)?,
            inwards,
            depth: super::int_provider(object, "depth")?,
            extra_bottom_block_chance: float_field(object, "extra_bottom_block_chance")?,
            vertical_range: int_field(object, "vertical_range")?,
            vegetation_chance: float_field(object, "vegetation_chance")?,
            xz_radius: super::int_provider(object, "xz_radius")?,
            extra_edge_column_chance: float_field(object, "extra_edge_column_chance")?,
            waterlogged,
        })
    }

    /// `placeGroundPatch`: the surface positions whose ground was replaced.
    fn place_ground_patch(
        &self,
        level: &mut FeatureLevel<'_>,
        random: &mut Random,
        origin: BlockPos,
        x_radius: i32,
        z_radius: i32,
    ) -> JavaHashSet {
        let inwards = self.inwards;
        let outwards = inwards.opposite();
        let mut surface = JavaHashSet::new();
        for dx in -x_radius..=x_radius {
            let x_edge = dx == -x_radius || dx == x_radius;
            for dz in -z_radius..=z_radius {
                let z_edge = dz == -z_radius || dz == z_radius;
                let edge = x_edge || z_edge;
                let corner = x_edge && z_edge;
                let edge_not_corner = edge && !corner;
                if corner {
                    continue;
                }
                if edge_not_corner
                    && (self.extra_edge_column_chance == 0.0
                        || random.next_float() > self.extra_edge_column_chance)
                {
                    continue;
                }
                let mut pos = BlockPos::new(origin.x + dx, origin.y, origin.z + dz);
                let mut offset = 0;
                while is_air(level.block(pos)) && offset < self.vertical_range {
                    pos = step(pos, inwards);
                    offset += 1;
                }
                let mut offset = 0;
                while !is_air(level.block(pos)) && offset < self.vertical_range {
                    pos = step(pos, outwards);
                    offset += 1;
                }
                let below = step(pos, inwards);
                let below_state = level.block(below);
                if level.is_empty(pos) && face_sturdy(below_state, outwards) {
                    let extra = self.extra_bottom_block_chance > 0.0
                        && random.next_float() < self.extra_bottom_block_chance;
                    let depth = self.depth.sample(random) + i32::from(extra);
                    if self.place_ground(level, random, below, depth) {
                        surface.insert(below);
                    }
                }
            }
        }
        if self.waterlogged {
            let mut water_surface = JavaHashSet::new();
            for pos in surface.to_vec() {
                if !is_exposed(level, pos) {
                    water_surface.insert(pos);
                }
            }
            let water = default_state("minecraft:water");
            for pos in water_surface.to_vec() {
                level.set_block(pos, water, UPDATE_CLIENTS);
            }
            return water_surface;
        }
        surface
    }

    /// `placeGround`: up to `depth` blocks inwards from the given position.
    fn place_ground(
        &self,
        level: &mut FeatureLevel<'_>,
        random: &mut Random,
        ground_pos: BlockPos,
        depth: i32,
    ) -> bool {
        let mut cursor = ground_pos;
        for depth_index in 0..depth {
            let sampled_state = self.ground_state.state(level, random, cursor);
            let current_state = level.block(cursor);
            match super::super::blockset::block_index(sampled_state)
                .cmp(&super::super::blockset::block_index(current_state))
            {
                std::cmp::Ordering::Equal => {}
                _ => {
                    if !self.replaceable.contains(current_state) {
                        return depth_index != 0;
                    }
                    level.set_block(cursor, sampled_state, UPDATE_CLIENTS);
                    cursor = step(cursor, self.inwards);
                }
            }
        }
        true
    }

    /// `placeVegetation` (with the waterlogged override).
    fn place_vegetation(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        surface: BlockPos,
    ) {
        let outwards = self.inwards.opposite();
        if self.waterlogged {
            // The override passes the block below the surface position to the base method,
            // which steps back out to the surface position itself.
            let placement = surface;
            let base = step(surface, Direction::Down);
            if self
                .vegetation_feature
                .place(context, random, step(base, outwards))
            {
                let placed = context.level.block(placement);
                if property(placed, "waterlogged") == Some("false") {
                    let flooded = with_property(placed, "waterlogged", "true");
                    context.level.set_block(placement, flooded, UPDATE_CLIENTS);
                }
            }
        } else {
            self.vegetation_feature
                .place(context, random, step(surface, outwards));
        }
    }
}

/// `WaterloggedVegetationPatchFeature.isExposed`: a side or the bottom lacks a sturdy face.
fn is_exposed(level: &FeatureLevel<'_>, pos: BlockPos) -> bool {
    [
        Direction::North,
        Direction::East,
        Direction::South,
        Direction::West,
        Direction::Down,
    ]
    .into_iter()
    .any(|direction| !face_sturdy(level.block(step(pos, direction)), direction.opposite()))
}

impl Placer for VegetationPatch {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        let x_radius = self.xz_radius.sample(random) + 1;
        let z_radius = self.xz_radius.sample(random) + 1;
        let surface = self.place_ground_patch(context.level, random, origin, x_radius, z_radius);
        for pos in surface.to_vec() {
            if self.vegetation_chance > 0.0 && random.next_float() < self.vegetation_chance {
                self.place_vegetation(context, random, pos);
            }
        }
        !surface.is_empty()
    }
}
