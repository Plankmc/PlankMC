//! Copper weathering (design D33; package CA): the 0.05688889 roll, the Manhattan-4 scan of
//! same-kind weathering blocks, the chance table and the next stage from the probe's
//! `weathering_next` with the same properties; waxed blocks never tick; copper chests and
//! golem statues keep their block entity ([`super::keeps_block_entity`]).
//!
//! W0 stub: the random tick does nothing.

use plank_types::BlockPos;

use crate::world::BlockWorld;
use crate::world::random::SimpleRandom;

/// Whether `state` is a weathering copper block (a probe class `Weathering*`: the unwaxed
/// copper blocks of every shape).
pub fn is_weathering(state: u16) -> bool {
    plank_data::physics::block_of_state(state).is_some_and(|b| b.class.starts_with("Weathering"))
}

/// The random tick of a weathering copper block. W0 stub: nothing.
pub fn random_tick(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    let _ = (world, state, pos, random);
}

#[cfg(test)]
mod tests {
    use plank_data::blocks::default_state;

    use super::*;

    #[test]
    fn weathering_classes() {
        let s = |name| default_state(name).unwrap();
        assert!(is_weathering(s("minecraft:copper_block")));
        assert!(is_weathering(s("minecraft:exposed_copper_door")));
        assert!(is_weathering(s("minecraft:copper_chest")));
        assert!(!is_weathering(s("minecraft:waxed_copper_block")));
        assert!(!is_weathering(s("minecraft:stone")));
    }
}
