//! Fire starters (design D22; package FI): flint and steel and fire charges used on a block
//! (lighting campfires, candles and candle cakes, or placing fire where it can be placed), and
//! TNT clicked with either (the click is consumed, nothing happens, M10).
//!
//! W0 stubs: nothing handles these clicks (they fall through as in M9).

use plank_items::ItemStack;

use crate::interaction::place_context::{Hand, Hit};
use crate::interaction::use_on::{UseContext, UseOutcome};
use crate::world::BlockWorld;

/// `FlintAndSteelItem.useOn` and `FireChargeItem.useOn` (the use dispatch asks only for those
/// two items); `None` when nothing was done. W0 stub: `None`.
pub fn use_on(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    hand: Hand,
    stack: &mut ItemStack,
    hit: Hit,
) -> Option<UseOutcome> {
    let _ = (world, context, hand, stack, hit);
    None
}

/// `TntBlock.useItemOn` with flint and steel or a fire charge (the use dispatch asks only for
/// TNT); `None` when the click is not TNT's. W0 stub: `None`.
pub fn tnt_use_item_on(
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
