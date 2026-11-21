//! Grass, mycelium and nylium (design D15, D9; package DC, GR §1.6): decay under a full fluid
//! or a block that dampens 15 into the top face (nylium to netherrack), spread with max-local
//! light above at least 9 onto dirt that could stay grass, unloaded targets skipped.
//!
//! W0 stub: the random tick does nothing.

use plank_types::BlockPos;

use crate::world::BlockWorld;
use crate::world::random::SimpleRandom;

/// The random tick of grass blocks, mycelium and nylium. W0 stub: nothing.
pub fn random_tick(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    let _ = (world, state, pos, random);
}
