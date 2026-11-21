//! Mob-hatching blocks (design D14; package PL): turtle eggs crack by random tick and stay at
//! hatch 2; sniffer eggs crack on their scheduled ticks and re-schedule at the hatch step;
//! frogspawn re-schedules its hatch delay; dried ghasts run their hydration on the 5000-tick
//! schedule. No mob hatches (M10/M11).
//!
//! W0 stubs: nothing happens.

use plank_types::BlockPos;

use crate::world::BlockWorld;
use crate::world::random::SimpleRandom;

/// The random tick of turtle eggs. W0 stub: nothing.
pub fn random_tick(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    let _ = (world, state, pos, random);
}

/// The scheduled tick of sniffer eggs, frogspawn and dried ghasts. W0 stub: nothing.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let _ = (world, state, pos);
}

/// `onPlace` of sniffer eggs, frogspawn and dried ghasts (their first schedule; level event
/// 3009 for a boosted sniffer egg). W0 stub: nothing.
pub fn on_place(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    old_state: u16,
    moved_by_piston: bool,
) {
    let _ = (world, state, pos, old_state, moved_by_piston);
}
