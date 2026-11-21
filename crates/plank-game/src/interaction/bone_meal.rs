//! Bone meal (M9b design D34; package BM): used on a valid target, the class's success roll,
//! its growth, level event 1505 and one item used unless creative; feature-backed targets are
//! refused (D13).
//!
//! W0 stub: nothing handles the click (it falls through as in M9).

use plank_items::ItemStack;

use super::place_context::{Hand, Hit};
use super::use_on::{UseContext, UseOutcome};
use crate::world::BlockWorld;

/// `BoneMealItem.useOn` (the use dispatch asks only for bone meal); `None` when nothing was
/// done. W0 stub: `None`.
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
