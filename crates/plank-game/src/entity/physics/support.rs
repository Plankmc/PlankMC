//! The supporting block and what it gives (M10 design D10): `Entity.checkSupportingBlock`,
//! `getOnPos` (the supporting block first, with the fence/wall/gate rule) and the block
//! movement values the data probe reads (W0-A): friction, speed and jump factors.
//!
//! The supporting block is the block whose collision shape meets a 1e-6-thin slab under the
//! entity's box, the one whose centre is nearest the entity's position (ties: the greater
//! position by Y, then Z, then X); when there is none and the entity was not already standing
//! on "no block", the slab is tried again moved back by the lateral movement. Moonrise's search
//! (Paper) visits the same blocks with the same outer-ring rules as the collision gathering.

#![allow(
    clippy::float_cmp,
    clippy::neg_cmp_op_on_partial_ord,
    reason = "vanilla's and Moonrise's exact comparisons (NaN included)"
)]

use plank_data::shapes::Aabb;
use plank_types::{BlockPos, Vec3};

use super::collide::{Voxels, for_each_block_shape, voxel_intersect};
use super::shapes::CollisionContext;
use crate::blocks::families::state::in_static_tag;
use crate::world::BlockWorld;

/// `BlockBehaviour.Properties` default friction.
pub const DEFAULT_FRICTION: f32 = 0.6;

/// `getOnPos()`'s offset (a float literal).
pub const ON_POS_OFFSET: f32 = 1.0e-5;
/// `getOnPosLegacy()`'s offset: the block whose `stepOn` and bounce apply.
pub const LEGACY_OFFSET: f32 = 0.2;
/// `getBlockPosBelowThatAffectsMyMovement()`'s offset for most entities.
pub const BELOW_OFFSET: f32 = 0.500_001;
/// The same offset for items and experience orbs (their override).
pub const ITEM_BELOW_OFFSET: f32 = 0.999_999;

/// The supporting-block memory of an entity (`mainSupportingBlockPos`, `onGroundNoBlocks`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Support {
    /// `mainSupportingBlockPos`.
    pub block: Option<BlockPos>,
    /// `onGroundNoBlocks`: on the ground last time with no block found.
    pub on_ground_no_blocks: bool,
}

/// `Entity.checkSupportingBlock(onGround, movement)` for an entity at `position` with box
/// `aabb`, updating `support`.
pub fn check_supporting_block(
    world: &dyn BlockWorld,
    context: &CollisionContext,
    support: &mut Support,
    aabb: &Aabb,
    position: Vec3,
    on_ground: bool,
    movement: Option<Vec3>,
) {
    if !on_ground {
        support.on_ground_no_blocks = false;
        support.block = None;
        return;
    }
    let area = [
        aabb[0],
        aabb[1] - 1.0e-6,
        aabb[2],
        aabb[3],
        aabb[1],
        aabb[5],
    ];
    let mut found = find_supporting_block(world, context, position, &area);
    if found.is_some() || support.on_ground_no_blocks {
        support.block = found;
    } else if let Some(movement) = movement {
        let shifted = [
            area[0] - movement.x,
            area[1],
            area[2] - movement.z,
            area[3] - movement.x,
            area[4],
            area[5] - movement.z,
        ];
        found = find_supporting_block(world, context, position, &shifted);
        support.block = found;
    }
    support.on_ground_no_blocks = found.is_none();
}

/// `Level.findSupportingBlock(entity, area)`: the colliding block of `area` nearest to
/// `position` (block centres; ties to the greater position).
pub fn find_supporting_block(
    world: &dyn BlockWorld,
    context: &CollisionContext,
    position: Vec3,
    area: &Aabb,
) -> Option<BlockPos> {
    let mut selected: Option<(f64, BlockPos)> = None;
    for_each_block_shape(world, context, area, |pos, _, shape| {
        let distance = distance_to_centre_sqr(pos, position);
        if let Some((best, best_pos)) = selected
            && (distance > best || (distance == best && !position_less(best_pos, pos)))
        {
            return;
        }
        let offset = [f64::from(pos.x), f64::from(pos.y), f64::from(pos.z)];
        let hit = if let [single] = shape {
            let absolute = super::collide::moved(single, offset);
            voxel_intersect(&absolute, area)
        } else {
            Voxels::from_boxes(shape, offset)
                .boxes()
                .iter()
                .any(|b| voxel_intersect(b, area))
        };
        if hit {
            selected = Some((distance, pos));
        }
    });
    selected.map(|(_, pos)| pos)
}

/// `Vec3i.compareTo(a, b) < 0`: Y first, then Z, then X.
fn position_less(a: BlockPos, b: BlockPos) -> bool {
    (a.y, a.z, a.x) < (b.y, b.z, b.x)
}

/// `BlockPos.distToCenterSqr(position)`.
fn distance_to_centre_sqr(pos: BlockPos, position: Vec3) -> f64 {
    let dx = f64::from(pos.x) + 0.5 - position.x;
    let dy = f64::from(pos.y) + 0.5 - position.y;
    let dz = f64::from(pos.z) + 0.5 - position.z;
    dx * dx + dy * dy + dz * dz
}

/// `Entity.checkSupportingBlock` for a bare box (no entity, no movement memory): the block an
/// entity with box `aabb` (position at its bottom centre) stands on, if any.
pub fn supporting_block(world: &dyn BlockWorld, aabb: &Aabb) -> Option<BlockPos> {
    let mut support = Support::default();
    let position = Vec3::new(
        f64::midpoint(aabb[0], aabb[3]),
        aabb[1],
        f64::midpoint(aabb[2], aabb[5]),
    );
    check_supporting_block(
        world,
        &CollisionContext::empty(),
        &mut support,
        aabb,
        position,
        true,
        None,
    );
    support.block
}

/// `Entity.getOnPos(offset)` of an entity at `pos` (feet) supported by `support`: the
/// supporting block itself for a tiny offset, or a fence (offset up to 0.5), wall or fence
/// gate; otherwise the supporting block's column at `floor(y − offset)`; with no supporting
/// block (or one in an unloaded chunk, Paper) the floored position `offset` below.
pub fn on_pos(
    world: &dyn BlockWorld,
    pos: Vec3,
    support: Option<BlockPos>,
    offset: f32,
) -> BlockPos {
    let below = super::collide::floor(pos.y - f64::from(offset));
    if let Some(block) = support
        && world.is_loaded(block)
    {
        if offset <= ON_POS_OFFSET {
            return block;
        }
        let state = world.state(block);
        let keeps = (offset <= 0.5 && in_static_tag(state, "minecraft:fences"))
            || in_static_tag(state, "minecraft:walls")
            || plank_data::physics::block_of_state(state)
                .is_some_and(|b| b.class == "FenceGateBlock");
        return if keeps {
            block
        } else {
            BlockPos::new(block.x, below, block.z)
        };
    }
    BlockPos::new(
        super::collide::floor(pos.x),
        below,
        super::collide::floor(pos.z),
    )
}

/// `Entity.getBlockPosBelowThatAffectsMyMovement` of an entity at `pos` (feet) supported by
/// `support`, with the default offset 0.500001 (items and orbs use [`ITEM_BELOW_OFFSET`]
/// through [`on_pos`]).
pub fn block_below_affecting_movement(
    world: &dyn BlockWorld,
    pos: plank_types::Vec3,
    support: Option<BlockPos>,
) -> BlockPos {
    on_pos(world, pos, support, BELOW_OFFSET)
}

/// `Block.getFriction` of `state` (0.6 for most blocks; ice 0.98, blue ice 0.989, slime 0.8).
pub fn friction(state: u16) -> f32 {
    plank_data::physics::block_of_state(state).map_or(DEFAULT_FRICTION, |b| b.friction)
}

/// `Block.getSpeedFactor` of `state` (soul sand and honey 0.4).
pub fn speed_factor(state: u16) -> f32 {
    plank_data::physics::block_of_state(state).map_or(1.0, |b| b.speed_factor)
}

/// `Block.getJumpFactor` of `state` (honey 0.5).
pub fn jump_factor(state: u16) -> f32 {
    plank_data::physics::block_of_state(state).map_or(1.0, |b| b.jump_factor)
}

/// `Block.getBounceRestitution` of `state` (slime 1.0, beds and shelf mushrooms 0.75).
pub fn bounce_restitution(state: u16) -> f32 {
    plank_data::physics::block_of_state(state).map_or(0.0, |b| b.bounce_restitution)
}
