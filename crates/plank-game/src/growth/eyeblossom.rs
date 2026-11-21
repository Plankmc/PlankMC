//! Eyeblossoms (design D12; package PL): on a random or scheduled tick, the
//! `gameplay/eyeblossom_open` attribute ([`crate::world::Environment::eyeblossom_open`]) is
//! compared with the block; a difference swaps it (`setBlockAndUpdate`), sends the trail
//! particle ([`crate::world::events::WorldEvent::Particles`]), plays the long or short switch
//! sound and schedules the identical states in the 7×5×7 box. Potted eyeblossoms too.
//!
//! W0 stubs: nothing happens.

use plank_types::BlockPos;

use crate::world::BlockWorld;
use crate::world::random::SimpleRandom;

/// The random tick of eyeblossoms and potted eyeblossoms. W0 stub: nothing.
pub fn random_tick(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    let _ = (world, state, pos, random);
}

/// The scheduled tick of eyeblossoms and potted eyeblossoms (a cascade). W0 stub: nothing.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let _ = (world, state, pos);
}
