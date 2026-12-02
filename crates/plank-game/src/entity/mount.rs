//! Narrow mob-on-mob mount seam for M11b jockeys.

use crate::entity::Entity;
use crate::world::BlockWorld;

/// Mounts `passenger` on `vehicle`. Package BJ supplies the atomic relation.
pub fn mount(_world: &mut dyn BlockWorld, _passenger: i32, _vehicle: i32) -> bool {
    false
}

/// Removes `passenger` from its vehicle.
pub fn dismount(_world: &mut dyn BlockWorld, _passenger: i32) -> bool {
    false
}

/// The vehicle id of `entity`.
pub fn vehicle(_entity: &Entity) -> Option<i32> {
    None
}

/// The passenger ids of `entity`.
pub fn passengers(_entity: &Entity) -> &[i32] {
    &[]
}

/// Positions and ticks the passengers of `vehicle`.
pub fn tick_passengers(_world: &mut dyn BlockWorld, _vehicle: i32) {}
