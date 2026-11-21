//! Leaf decay (design D16; package DC, GR §1.7): a random tick of a decaying state (distance
//! 7, not persistent) drops the loot table ([`crate::world::events::WorldEvent::DropResources`])
//! and removes the block (flags 3).
//!
//! W0 stub: the random tick does nothing.

use plank_types::BlockPos;

use crate::world::BlockWorld;
use crate::world::random::SimpleRandom;

/// The random tick of leaves. W0 stub: nothing.
pub fn random_tick(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    let _ = (world, state, pos, random);
}
