//! Cakes and candle cakes (M10 design D30): eating a slice (2 food, 0.1 saturation modifier)
//! by use when the player can eat, the `bites` property, the `eat_cake_slice` award, the
//! candles a candle cake drops.
//!
//! W0 stub: clicks pass to the M9 path. FO (W3) fills it.

use plank_items::ItemStack;

use crate::interaction::place_context::{Hand, Hit};
use crate::interaction::use_on::{UseContext, UseOutcome};
use crate::world::BlockWorld;

/// `CakeBlock.useItemOn` / `CandleCakeBlock.useItemOn` (a candle on a cake, flint and steel
/// on a candle cake); `None` for a click it does not take.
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

/// `CakeBlock.useWithoutItem` (eat a slice) / `CandleCakeBlock.useWithoutItem`; `None` for a
/// click it does not take.
pub fn use_without_item(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    let _ = (world, context, state, hit);
    None
}
