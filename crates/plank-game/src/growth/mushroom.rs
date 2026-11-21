//! Mushroom spread (design D12, D13; package PL, GR §1.5): the limit and walk of GR §1.5 with
//! flags 2; mushrooms never grow huge in M9b (world-generation features, M12).
//!
//! W0 stub: the random tick does nothing.

use plank_types::BlockPos;

use crate::world::BlockWorld;
use crate::world::random::SimpleRandom;

/// The random tick of brown and red mushrooms. W0 stub: nothing.
pub fn random_tick(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    let _ = (world, state, pos, random);
}
