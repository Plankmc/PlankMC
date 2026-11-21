//! The composter (design D29; package HO, GR §1.11): use with a `compostable` item below
//! level 7 adds the provider's layers (level event 1500, the fill sound), reaching level 7
//! schedules the 20-tick tick to level 8 (`block.composter.ready`), use at level 8 drops bone
//! meal and empties it; hopper input through the top below level 7 and output of bone meal
//! through the bottom at level 8 (D25).
//!
//! W0 stubs: nothing handles the clicks (the use falls through as in M9) and the tick does
//! nothing.

use plank_items::ItemStack;
use plank_types::BlockPos;

use crate::interaction::place_context::{Hand, Hit};
use crate::interaction::use_on::{UseContext, UseOutcome};
use crate::world::BlockWorld;

/// `ComposterBlock.useItemOn` (a compostable item); `None` when the click is not the
/// composter's. W0 stub: `None`.
pub fn use_item_on(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    hand: Hand,
    stack: &mut ItemStack,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    let _ = (world, context, hand, stack, state, hit);
    None
}

/// `ComposterBlock.useWithoutItem` (bone meal out at level 8); `None` when the click is not
/// the composter's. W0 stub: `None`.
pub fn use_without_item(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    let _ = (world, context, state, hit);
    None
}

/// The scheduled tick: level 7 becomes 8. W0 stub: nothing.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let _ = (world, state, pos);
}
