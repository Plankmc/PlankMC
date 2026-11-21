//! Sugar cane, cactus and cactus flowers growth (design D12; package PL, GR §1.4): age every
//! random tick written with `UpdateFlags::NONE`, a new block every 16 up to Paper's maximum
//! heights; the cactus age-8 flower branch falling through to the age increment.
//!
//! W0 stub: the random tick does nothing.

use plank_types::BlockPos;

use crate::world::BlockWorld;
use crate::world::random::SimpleRandom;

/// The random tick of sugar cane, cactus and cactus flowers. W0 stub: nothing.
pub fn random_tick(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    let _ = (world, state, pos, random);
}
