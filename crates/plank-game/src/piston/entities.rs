//! Pistons moving entities (M10 design D40): `PistonMovingBlockEntity.moveCollidedEntities`
//! (the piston movement type with the ±0.51 clamp, Paper's activation keep-alive) and
//! `moveStuckEntities` (slime and honey stickiness), called from the moving piston's tick
//! with the progress it is about to reach.
//!
//! W0 stub: nothing moves. RS (W4) fills it.

use plank_types::BlockPos;

use super::moving::MovingPiston;
use crate::world::BlockWorld;

/// `moveCollidedEntities`: the entities in the moving block's swept shape are pushed (or
/// dragged by a sticky retraction).
pub fn move_collided_entities(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    progress: f32,
    piston: &MovingPiston,
) {
    let _ = (world, pos, progress, piston);
}

/// `moveStuckEntities`: entities on a moving slime or honey block ride along.
pub fn move_stuck_entities(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    progress: f32,
    piston: &MovingPiston,
) {
    let _ = (world, pos, progress, piston);
}
