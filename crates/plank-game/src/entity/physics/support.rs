//! The supporting block and what it gives (M10 design D10): `Entity.checkSupportingBlock`,
//! the block 0.999999 below the position (supporting block first, the fence/wall/gate rule)
//! for friction, speed and jump factors from the probe's block movement values (W0-A).
//!
//! W0 stub: no supporting block; the defaults of `BlockBehaviour.Properties`.

use plank_data::shapes::Aabb;
use plank_types::BlockPos;

use crate::world::BlockWorld;

/// `BlockBehaviour.Properties` default friction.
pub const DEFAULT_FRICTION: f32 = 0.6;

/// `Entity.checkSupportingBlock`: the block an entity with box `aabb` stands on, if any.
pub fn supporting_block(world: &dyn BlockWorld, aabb: &Aabb) -> Option<BlockPos> {
    let _ = (world, aabb);
    None
}

/// `Entity.getBlockPosBelowThatAffectsMyMovement` of an entity at `pos` (feet) supported by
/// `support`.
pub fn block_below_affecting_movement(
    world: &dyn BlockWorld,
    pos: plank_types::Vec3,
    support: Option<BlockPos>,
) -> BlockPos {
    let _ = (world, support);
    #[allow(
        clippy::cast_possible_truncation,
        reason = "saturating, like Java's Mth.floor"
    )]
    BlockPos::new(
        pos.x.floor() as i32,
        (pos.y - 0.500_001).floor() as i32,
        pos.z.floor() as i32,
    )
}

/// `Block.getFriction` of `state`.
pub fn friction(state: u16) -> f32 {
    let _ = state;
    DEFAULT_FRICTION
}

/// `Block.getSpeedFactor` of `state`.
pub fn speed_factor(state: u16) -> f32 {
    let _ = state;
    1.0
}

/// `Block.getJumpFactor` of `state`.
pub fn jump_factor(state: u16) -> f32 {
    let _ = state;
    1.0
}
