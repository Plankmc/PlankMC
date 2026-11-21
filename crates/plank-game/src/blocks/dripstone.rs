//! Pointed dripstone and sulfur spike growth and drips (design D33; package CA): one
//! `next_float` decides a drip into the first fillable cauldron below the tip within 11 (level
//! event 1504 and the cauldron's tick at 50 + fall distance, mud above becoming clay); growth
//! with p 0.011377778 up to 7, stalagmites within 10. Placement and survival are
//! [`crate::blocks::families::dripstone`]'s.
//!
//! W0 stub: the random tick does nothing.

use plank_types::BlockPos;

use crate::world::BlockWorld;
use crate::world::random::SimpleRandom;

/// The random tick of pointed dripstone and sulfur spikes. W0 stub: nothing.
pub fn random_tick(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    let _ = (world, state, pos, random);
}
