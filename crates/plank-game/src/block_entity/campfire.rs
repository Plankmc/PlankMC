//! Campfires (M9b design D23, D27; structs and codecs package BE, the tick and the food
//! package FU): the live state (`CookingTimes`, `CookingTotalTimes`, Paper's
//! `Paper.StopCooking`), the ticker (cooking while lit, cooling while not) and food placed by
//! use.
//!
//! W0 stubs.

use plank_items::ItemStack;
use plank_nbt::Compound;
use plank_types::BlockPos;

use crate::interaction::place_context::{Hand, Hit};
use crate::interaction::use_on::{UseContext, UseOutcome};
use crate::world::BlockWorld;

/// A campfire's own live keys (its `Items` too) (the store's variant, its keys and codec: package BE or the owner, D23). W0 stub:
/// no fields.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CampfireLive {}

impl CampfireLive {
    /// Decodes the keys this kind owns from a block entity's NBT. W0 stub: the default.
    pub fn decode(nbt: &Compound) -> Self {
        let _ = nbt;
        Self::default()
    }

    /// Writes the keys this kind owns into `nbt`. W0 stub: nothing.
    pub fn encode(&self, nbt: &mut Compound) {
        let _ = nbt;
    }
}

/// The ticker of campfires and soul campfires. W0 stub: nothing.
pub fn ticker(world: &mut dyn BlockWorld, pos: BlockPos) {
    let _ = (world, pos);
}

/// `CampfireBlock.useItemOn`'s cooking: food with a `campfire_cooking` recipe goes into the
/// first empty slot; `None` when the click is not for cooking (a shovel still douses through
/// [`crate::blocks::families::tier2_campfire::use_item_on`]). W0 stub: `None`.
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
