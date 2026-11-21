//! Saplings and propagules (design D13; package PL): a sapling advances stage 0 → 1 with
//! `UpdateFlags::NONE`, and at stage 1 the tree grower fails as an obstructed tree does
//! (trees are M12); planted propagules use the sapling path, hanging ones age up to 4.
//!
//! W0 stub: the random tick does nothing.

use plank_types::BlockPos;

use crate::world::BlockWorld;
use crate::world::random::SimpleRandom;

/// The random tick of saplings and mangrove propagules. W0 stub: nothing.
pub fn random_tick(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    let _ = (world, state, pos, random);
}
