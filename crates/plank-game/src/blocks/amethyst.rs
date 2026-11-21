//! Budding amethyst (design D33; package CA): 1/5 per random tick, a random direction; air or
//! a water source becomes a small bud, a bud facing that way grows a size (waterlogged from the
//! fluid, `setBlockAndUpdate`).
//!
//! W0 stub: nothing happens.

use plank_types::BlockPos;

use crate::world::BlockWorld;
use crate::world::random::SimpleRandom;

/// The random tick of budding amethyst. W0 stub: nothing.
pub fn random_tick(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    let _ = (world, state, pos, random);
}
