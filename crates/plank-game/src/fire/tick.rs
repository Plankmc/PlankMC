//! Fire's scheduled tick (design D20; package FI, GR §1.9): re-schedule (30 + `nextInt(10)`),
//! the player gate ([`crate::world::can_spread_fire_around`]), the survival removal, rain,
//! ageing with `UpdateFlags::NONE`, burn-out of the six neighbours and spread over the 3×3×6
//! box with the probe's odds.
//!
//! W0 stub: nothing happens.

use plank_types::BlockPos;

use crate::world::BlockWorld;

/// The scheduled tick of fire. W0 stub: nothing.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let _ = (world, state, pos);
}
