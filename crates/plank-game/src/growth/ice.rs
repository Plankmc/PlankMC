//! Ice, snow layers and frosted ice (design D17; package DC, GR §1.8): ice melts when block
//! light exceeds 11 minus its dampening (removed where water evaporates, else water flowing
//! through M9's engine), snow layers melt above 11; frosted ice schedules 60..120 on every
//! state change, ages and melts on its tick with Paper's 20..40 re-schedule, and a frosted
//! neighbour's change melts it with fewer than two frosted neighbours.
//!
//! W0 stubs: nothing happens.

use plank_types::BlockPos;

use crate::world::BlockWorld;
use crate::world::random::SimpleRandom;

/// The random tick of ice, snow layers and frosted ice. W0 stub: nothing.
pub fn random_tick(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    let _ = (world, state, pos, random);
}

/// The scheduled tick of frosted ice. W0 stub: nothing.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let _ = (world, state, pos);
}

/// `onPlace` of frosted ice. W0 stub: nothing.
pub fn on_place(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    old_state: u16,
    moved_by_piston: bool,
) {
    let _ = (world, state, pos, old_state, moved_by_piston);
}

/// `neighborChanged` of frosted ice. W0 stub: nothing.
pub fn neighbor_changed(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    source_block: u32,
    moved_by_piston: bool,
) {
    let _ = (world, state, pos, source_block, moved_by_piston);
}
