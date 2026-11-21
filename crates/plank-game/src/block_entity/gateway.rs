//! End gateways (M9b design D35; package ST): the age and the beam block event every 2400 game
//! ticks with its 40-tick cooldown (teleporting is M10).
//!
//! W0 stubs.

use plank_types::BlockPos;

use crate::world::BlockWorld;

/// The ticker of end gateways. W0 stub: nothing.
pub fn ticker(world: &mut dyn BlockWorld, pos: BlockPos) {
    let _ = (world, pos);
}

/// `triggerEvent` (the beam, event 1); `true` sends the block event. W0 stub: `false`.
pub fn trigger_event(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    b0: i32,
    b1: i32,
) -> bool {
    let _ = (world, state, pos, b0, b1);
    false
}
