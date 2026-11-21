//! Bamboo growth (design D12; package PL, GR §1.4): the sapling growing into bamboo and the
//! stalk growing in Paper's write order (the new top first), up to Paper's bamboo heights.
//!
//! W0 stub: the random tick does nothing.

use plank_types::BlockPos;

use crate::world::BlockWorld;
use crate::world::random::SimpleRandom;

/// The random tick of bamboo and the bamboo sapling. W0 stub: nothing.
pub fn random_tick(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    let _ = (world, state, pos, random);
}
