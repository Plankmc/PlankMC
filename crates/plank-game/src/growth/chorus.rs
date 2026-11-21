//! Chorus flowers (design D12; package PL, GR §1.5): growing, branching and dying in Paper's
//! order (the flower above first), with level events 1033 and 1034.
//!
//! W0 stub: the random tick does nothing.

use plank_types::BlockPos;

use crate::world::BlockWorld;
use crate::world::random::SimpleRandom;

/// The random tick of chorus plants and flowers (only flowers grow). W0 stub: nothing.
pub fn random_tick(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    let _ = (world, state, pos, random);
}
