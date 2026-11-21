//! Campfires (M9b design D23, D27; structs and codecs package BE, the tick and the food
//! package FU): the live state (`Items`, `CookingTimes`, `CookingTotalTimes`, Paper's
//! `Paper.StopCooking`), the ticker (cooking while lit, cooling while not) and food placed by
//! use.
//!
//! # Keys and types (spike S3)
//!
//! Four slots in `Items` (written even when empty), the progress and the totals as two
//! `IntArray`s of four, and Paper's `Paper.StopCooking`, a `ByteArray` of four (1 stops a slot),
//! always written. Soul campfires share the type `minecraft:campfire`.
//!
//! A campfire is no container: its items are its own ([`CampfireLive::items`]), and its
//! `setChanged` calls (every tick it holds food or cools) are counted with
//! [`super::BlockEntityStore::set_changed`].
//!
//! The ticker and the food are W0 stubs (package FU).

use plank_items::slot::{decode_slot_list, encode_slot_list};
use plank_items::{ItemSlot, ItemStack};
use plank_nbt::{Compound, Tag};
use plank_types::BlockPos;

use crate::interaction::place_context::{Hand, Hit};
use crate::interaction::use_on::{UseContext, UseOutcome};
use crate::world::BlockWorld;

/// Number of slots.
pub const SLOTS: usize = 4;

/// `Items`.
pub const ITEMS: &str = "Items";
/// `CookingTimes`: each slot's progress.
pub const COOKING_TIMES: &str = "CookingTimes";
/// `CookingTotalTimes`: each slot's total.
pub const COOKING_TOTAL_TIMES: &str = "CookingTotalTimes";
/// Paper's `Paper.StopCooking` (its campfire API).
pub const PAPER_STOP_COOKING: &str = "Paper.StopCooking";

/// A campfire's own live keys, its `Items` included (the store's
/// [`super::LiveState::Campfire`]).
#[derive(Debug, Clone, PartialEq)]
pub struct CampfireLive {
    /// The four slots (undecodable entries stay locked in theirs).
    pub items: Vec<ItemSlot>,
    /// `CookingTimes` (vanilla's `cookingProgress`).
    pub cooking_progress: [i32; SLOTS],
    /// `CookingTotalTimes` (vanilla's `cookingTime`).
    pub cooking_total: [i32; SLOTS],
    /// Paper's `Paper.StopCooking`.
    pub stop_cooking: [bool; SLOTS],
}

impl Default for CampfireLive {
    /// A fresh campfire: four empty slots, everything 0.
    fn default() -> Self {
        Self {
            items: vec![ItemSlot::Empty; SLOTS],
            cooking_progress: [0; SLOTS],
            cooking_total: [0; SLOTS],
            stop_cooking: [false; SLOTS],
        }
    }
}

/// `System.arraycopy` of the first four values of an `IntArray` over zeros (a missing array
/// gives zeros).
fn four_ints(values: Option<&[i32]>) -> [i32; SLOTS] {
    let mut out = [0; SLOTS];
    for (target, value) in out.iter_mut().zip(values.unwrap_or(&[])) {
        *target = *value;
    }
    out
}

impl CampfireLive {
    /// Decodes the keys this kind owns from a block entity's NBT (`loadAdditional` with
    /// Paper's `Paper.StopCooking`).
    pub fn decode(nbt: &Compound) -> Self {
        Self::decode_counting(nbt).0
    }

    /// [`CampfireLive::decode`], with the number of `Items` entries kept locked.
    pub fn decode_counting(nbt: &Compound) -> (Self, usize) {
        let (items, locked) = nbt.list(ITEMS).map_or_else(
            || (vec![ItemSlot::Empty; SLOTS], 0),
            |list| decode_slot_list(list, SLOTS),
        );
        let mut stop_cooking = [false; SLOTS];
        for (target, byte) in stop_cooking
            .iter_mut()
            .zip(nbt.byte_array(PAPER_STOP_COOKING).unwrap_or(&[]))
        {
            *target = *byte == 1;
        }
        (
            Self {
                items,
                cooking_progress: four_ints(nbt.int_array(COOKING_TIMES)),
                cooking_total: four_ints(nbt.int_array(COOKING_TOTAL_TIMES)),
                stop_cooking,
            },
            locked,
        )
    }

    /// Writes the keys this kind owns into `nbt` (`saveAdditional` with Paper's key): `Items`
    /// even when empty.
    ///
    /// # Errors
    ///
    /// When a stack does not encode (the compound keeps its previous `Items`).
    pub fn encode(&self, nbt: &mut Compound) -> Result<(), plank_items::Error> {
        let items = encode_slot_list(&self.items)?;
        nbt.insert(ITEMS, Tag::List(items));
        nbt.insert(COOKING_TIMES, Tag::IntArray(self.cooking_progress.to_vec()));
        nbt.insert(
            COOKING_TOTAL_TIMES,
            Tag::IntArray(self.cooking_total.to_vec()),
        );
        nbt.insert(
            PAPER_STOP_COOKING,
            Tag::ByteArray(
                self.stop_cooking
                    .iter()
                    .map(|&stop| i8::from(stop))
                    .collect(),
            ),
        );
        Ok(())
    }
}

/// The ticker of campfires and soul campfires. W0 stub: nothing (package FU).
pub fn ticker(world: &mut dyn BlockWorld, pos: BlockPos) {
    let _ = (world, pos);
}

/// `CampfireBlock.useItemOn`'s cooking: food with a `campfire_cooking` recipe goes into the
/// first empty slot; `None` when the click is not for cooking (a shovel still douses through
/// [`crate::blocks::families::tier2_campfire::use_item_on`]). W0 stub: `None` (package FU).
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
