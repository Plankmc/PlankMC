//! `Entity.collide` (M10 design D10): entity colliders (none in M10), the world border and the
//! block collision shapes with the entity's collision context, axis order Y first then the
//! lateral axis with the larger magnitude, and the step-up candidates for `max_up_step > 0`.
//! Moonrise's collision code is assumed equal to vanilla's (after S7).
//!
//! W0 stub: the movement is returned unchanged. MV (W1) ports it.

use plank_data::shapes::Aabb;
use plank_types::Vec3;

use super::shapes::CollisionContext;
use crate::world::BlockWorld;

/// `Entity.collide(movement)` for a box: the part of `movement` the box can travel.
pub fn collide(
    world: &dyn BlockWorld,
    aabb: &Aabb,
    movement: Vec3,
    context: &CollisionContext,
    max_up_step: f32,
) -> Vec3 {
    let _ = (world, aabb, context, max_up_step);
    movement
}

/// `Level.noCollision(entity, box)`: whether `aabb` intersects no block collision shape.
pub fn no_collision(world: &dyn BlockWorld, aabb: &Aabb, context: &CollisionContext) -> bool {
    let _ = (world, aabb, context);
    true
}
