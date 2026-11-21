//! Sweet berry bushes (design D11; package CR): growth by random tick, and the harvest by use
//! at age > 1 (berries dropped with `popResource`'s rules,
//! `block.sweet_berry_bush.pick_berries`, age 1).
//!
//! W0 stubs: the random tick does nothing and the use falls through.

use plank_types::BlockPos;

use crate::interaction::place_context::Hit;
use crate::interaction::use_on::{UseContext, UseOutcome};
use crate::world::BlockWorld;
use crate::world::random::SimpleRandom;

/// The random tick of a sweet berry bush. W0 stub: nothing.
pub fn random_tick(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    let _ = (world, state, pos, random);
}

/// `SweetBerryBushBlock.useWithoutItem`: the harvest; `None` when the click is not the bush's.
/// W0 stub: `None`.
pub fn use_without_item(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    let _ = (world, context, state, hit);
    None
}
