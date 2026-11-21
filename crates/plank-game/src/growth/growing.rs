//! Growing plants (design D12; package PL, GR §1.4, §1.5): the heads of kelp (p = 0.14, into
//! water sources only), twisting, weeping and cave vines (p = 0.1; cave vines' new head with
//! berries at 0.11, from the level random), and the glow berry harvest by use on cave vines
//! (`block.cave_vines.pick_berries`, `berries` cleared).
//!
//! W0 stubs: nothing grows and the use falls through.

use plank_types::BlockPos;

use crate::blocks::reactor::GrowingKind;
use crate::interaction::place_context::Hit;
use crate::interaction::use_on::{UseContext, UseOutcome};
use crate::world::BlockWorld;
use crate::world::random::SimpleRandom;

/// The random tick of a growing plant's head of `kind`. W0 stub: nothing.
pub fn head_random_tick(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
    kind: GrowingKind,
) {
    let _ = (world, state, pos, random, kind);
}

/// `CaveVines.use`: the glow berry harvest from cave vines (head or body); `None` when the
/// click is not theirs. W0 stub: `None`.
pub fn use_without_item(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    let _ = (world, context, state, hit);
    None
}
