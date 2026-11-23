//! The shared item-use state (M10 design D29, DM §1.7, PJ §1.10): start (the stack, remaining
//! = use duration, living flags bit 1 using and bit 2 off hand, `set_equipment`, game event),
//! the per-tick `on_use_tick` then completion at 0, release on `player_action`
//! `RELEASE_USE_ITEM`, stop, and the swap and drop rules. M10's users are consumables (and the
//! goat horn and spyglass); bows, crossbows, tridents, shields and spears join in M10b.
//!
//! W0 stub: nothing is ever in use. FO (W3) fills it.

use plank_items::ItemStack;

use crate::interaction::place_context::Hand;

/// `LivingEntity.useItem` and friends.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UseState {
    /// The stack in use (`useItem`), empty when not using.
    pub item: ItemStack,
    /// The hand it is used from.
    pub hand: Hand,
    /// `useItemRemaining`.
    pub remaining: i32,
}

impl UseState {
    /// `isUsingItem`.
    pub fn is_using(&self) -> bool {
        !self.item.is_empty()
    }

    /// `startUsingItem(hand)` with `stack` for `duration` ticks.
    pub fn start(&mut self, hand: Hand, stack: ItemStack, duration: i32) {
        let _ = (hand, stack, duration);
    }

    /// `stopUsingItem`.
    pub fn stop(&mut self) {
        self.item = ItemStack::EMPTY;
        self.remaining = 0;
    }

    /// The living flags byte (synched index 8): bit 1 using, bit 2 off hand.
    pub fn living_flags(&self) -> u8 {
        if self.is_using() {
            1 | if self.hand == Hand::Off { 2 } else { 0 }
        } else {
            0
        }
    }
}
