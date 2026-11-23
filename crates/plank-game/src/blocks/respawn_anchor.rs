//! Respawn anchors (M10 design D32): charging with glowstone (level event and sound), setting
//! the spawn where vanilla allows it, and in the overworld a charged anchor's use explodes
//! (power 5, fire, through [`crate::world::explosion`]).
//!
//! W0 stub: clicks pass to the M9 path. DR (W3) fills it.

use plank_items::ItemStack;

use crate::interaction::place_context::{Hand, Hit};
use crate::interaction::use_on::{UseContext, UseOutcome};
use crate::world::BlockWorld;

/// `RespawnAnchorBlock.useItemOn` (glowstone charges it); `None` for a click it does not
/// take.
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

/// `RespawnAnchorBlock.useWithoutItem` (set the spawn, or explode outside the nether);
/// `None` for a click it does not take.
pub fn use_without_item(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    let _ = (world, context, state, hit);
    None
}
