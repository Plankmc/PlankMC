//! Farmland moisture (design D11, D9; package CR): the 9×2×9 water search over loaded chunks
//! or rain at the block above → moisture 7 (flags 2); dry → moisture −1 (flags 2), and at 0
//! dirt unless `#maintains_farmland` stands above. Dirt paths have no random tick.
//!
//! W0 stub: the random tick does nothing.

use plank_types::BlockPos;

use crate::world::BlockWorld;
use crate::world::random::SimpleRandom;

/// The random tick of farmland (and dirt paths, which ignore it). W0 stub: nothing.
pub fn random_tick(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    let _ = (world, state, pos, random);
}
