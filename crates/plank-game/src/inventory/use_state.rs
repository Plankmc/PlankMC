//! The shared item-use state (M10 design D29, DM §1.7, PJ §1.10): start (the stack, remaining
//! = use duration, living flags bit 1 using and bit 2 off hand, `set_equipment`, game event),
//! the per-tick `on_use_tick` then completion at 0, release on `player_action`
//! `RELEASE_USE_ITEM`, stop, and the swap and drop rules. M10's users are consumables (and the
//! goat horn and spyglass); bows, crossbows, tridents, shields and spears join in M10b.
//!
//! The living tick runs [`updating_using_item`] after the effects (D33): while the used hand
//! still holds the same item the use goes on (the consumable's sounds, see
//! [`crate::interaction::consume::on_use_tick`]), and at 0 remaining it completes (entity
//! event 9 to the player, `Consumable.onConsume`, the hand's new stack); another item in the
//! hand stops it. Stopping clears the using bit only (vanilla keeps the off-hand bit). The
//! flags reach the trackers through [`UseState::take_flags_change`], read by the application
//! after a start, a release and each living tick (S15: the cleared flags arrive the tick after
//! completion, with the shrunk slot).
//!
//! What a completion leaves for the application is in [`UseState::after_use`]: a remainder
//! that did not replace the hand (added to the inventory or thrown), and, the tick after
//! (S15), chorus fruit's random teleport and the item's cooldown.
//!
//! M10b (design B32): the per-tick work and the release go through the item-use kinds
//! ([`crate::interaction::item_use`]): `update_using_item` runs its `on_use_tick`,
//! [`release_using_item`] its `release_using` when the hand still holds the same item (the
//! crossbow, used on release, ticks once more) and then stops the use.

use plank_items::ItemStack;
use plank_items::components::equippable::EquipmentSlot;

use crate::interaction::place_context::Hand;
use crate::interaction::{consume, item_use};
use crate::living::{LivingCtx, LivingEvent, LivingState};

/// Living flag bit: using an item.
pub const FLAG_USING: u8 = 1;
/// Living flag bit: the off hand is used.
pub const FLAG_OFF_HAND: u8 = 2;
/// `entity_event` 9: the item use finished (to the player only).
pub const USE_FINISHED_EVENT: i8 = 9;

/// Work a completed use leaves for the application.
#[derive(Debug, Clone, PartialEq)]
pub enum AfterUse {
    /// A remainder beyond the hand (`handleExtraItemsCreatedOnUse`): into the inventory, or
    /// thrown when it does not fit. At once.
    Give(ItemStack),
    /// `teleport_randomly` (chorus fruit).
    Teleport {
        /// The search area's size.
        diameter: f32,
        /// Whether the origin level event with the direction to the destination is sent
        /// (`directional_particles`).
        directional_particles: bool,
        /// 26.4: the user is silent, so the teleport sound is skipped (`isSilent`).
        silent: bool,
    },
    /// The packet of the item's `use_cooldown`, which the completion itself started: the
    /// countdown of the same tick counts already.
    Cooldown {
        /// The cooldown group.
        group: String,
        /// Its length in ticks.
        ticks: i32,
    },
}

/// `LivingEntity.useItem` and friends.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UseState {
    /// The stack in use (`useItem`), empty when not using.
    pub item: ItemStack,
    /// The hand it is used from.
    pub hand: Hand,
    /// `useItemRemaining`.
    pub remaining: i32,
    /// The living flags byte (synched index 8): bit 1 using, bit 2 off hand.
    pub flags: u8,
    /// The flags the trackers last got.
    sent_flags: u8,
    /// What completed uses left for the application, in order.
    pub after_use: Vec<AfterUse>,
    /// How many uses have started: what tells one use from the next.
    pub starts: u32,
}

impl UseState {
    /// `isUsingItem`: the using flag.
    pub fn is_using(&self) -> bool {
        self.flags & FLAG_USING != 0
    }

    /// `startUsingItem(hand)` with `stack` for `duration` ticks: nothing when the stack is
    /// empty or an item is already in use.
    pub fn start(&mut self, hand: Hand, stack: ItemStack, duration: i32) {
        if stack.is_empty() || self.is_using() {
            return;
        }
        self.starts = self.starts.wrapping_add(1);
        self.item = stack;
        self.hand = hand;
        self.remaining = duration;
        self.flags = FLAG_USING
            | if hand == Hand::Off {
                FLAG_OFF_HAND
            } else {
                self.flags & !FLAG_OFF_HAND
            };
    }

    /// `stopUsingItem`: the using bit cleared (the off-hand bit stays), the stack dropped.
    pub fn stop(&mut self) {
        self.flags &= !FLAG_USING;
        self.item = ItemStack::EMPTY;
        self.remaining = 0;
    }

    /// `releaseUsingItem` (`player_action` `RELEASE_USE_ITEM`): consumables do nothing on
    /// release, so the use stops with nothing consumed.
    pub fn release(&mut self) {
        self.stop();
    }

    /// The living flags byte (synched index 8): bit 1 using, bit 2 off hand.
    pub fn living_flags(&self) -> u8 {
        self.flags
    }

    /// The flags when they changed since the last call (for the trackers).
    pub fn take_flags_change(&mut self) -> Option<u8> {
        (self.flags != self.sent_flags).then(|| {
            self.sent_flags = self.flags;
            self.flags
        })
    }

    /// The equipment slot of the used hand.
    pub fn slot(&self) -> EquipmentSlot {
        slot_of(self.hand)
    }
}

/// The equipment slot of `hand`.
pub fn slot_of(hand: Hand) -> EquipmentSlot {
    match hand {
        Hand::Main => EquipmentSlot::Mainhand,
        Hand::Off => EquipmentSlot::Offhand,
    }
}

/// `updatingUsingItem`: while using, the used hand still holding the same item goes on
/// (`update_using_item`); another item stops the use.
pub fn updating_using_item(state: &mut LivingState, ctx: &mut dyn LivingCtx) {
    if !state.use_state.is_using() {
        return;
    }
    let held = ctx.equipment(state.use_state.slot()).clone();
    if held.is_same_item(&state.use_state.item) {
        state.use_state.item = held;
        update_using_item(state, ctx);
    } else {
        state.use_state.stop();
    }
}

/// `updateUsingItem`: the use tick ([`item_use::on_use_tick`]: a consumable's sounds, the
/// crossbow's charge, the spear's kinetic charge), then completion when the remaining time
/// reaches 0 (never for an item used on release).
fn update_using_item(state: &mut LivingState, ctx: &mut dyn LivingCtx) {
    let stack = state.use_state.item.clone();
    let remaining = state.use_state.remaining;
    item_use::on_use_tick(state, ctx, &stack, remaining);
    state.use_state.remaining -= 1;
    if state.use_state.remaining == 0 && !item_use::kind(&stack).use_on_release() {
        complete_using_item(state, ctx);
    }
}

/// `LivingEntity.releaseUsingItem` (`player_action` `RELEASE_USE_ITEM`, M10b B32): when the
/// used hand still holds the same item, its `releaseUsing` with the remaining ticks
/// ([`item_use::release_using`]: the bow shoots, the trident is thrown) and, for an item used
/// on release, one more use tick; then the use stops. A consumable stops with nothing
/// consumed.
pub fn release_using_item(state: &mut LivingState, ctx: &mut dyn LivingCtx) {
    if state.use_state.is_using() && !state.use_state.item.is_empty() {
        let held = ctx.equipment(state.use_state.slot()).clone();
        if held.is_same_item(&state.use_state.item) {
            state.use_state.item = held.clone();
            let remaining = state.use_state.remaining;
            item_use::release_using(state, ctx, &held, remaining);
            if item_use::kind(&held).use_on_release() && state.use_state.is_using() {
                updating_using_item(state, ctx);
            }
        }
    }
    state.use_state.release();
}

/// `ServerPlayer.completeUsingItem`: entity event 9 to the player, then, when the hand still
/// holds the stack in use, `finishUsingItem` and the hand's new stack; otherwise a release.
pub fn complete_using_item(state: &mut LivingState, ctx: &mut dyn LivingCtx) {
    if !state.use_state.is_using() || state.use_state.item.is_empty() {
        return;
    }
    if ctx.is_player() {
        ctx.events()
            .push(LivingEvent::OwnEntityEvent(USE_FINISHED_EVENT));
    }
    let slot = state.use_state.slot();
    let held = ctx.equipment(slot).clone();
    if held != state.use_state.item {
        state.use_state.release();
        return;
    }
    item_use::finish_using(ctx, &held);
    let result = consume::finish_consuming(state, ctx, held.clone());
    if result != held {
        ctx.set_equipment(slot, result);
    }
    state.use_state.stop();
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test data")]
mod tests {
    use plank_items::ItemId;

    use super::*;

    /// D29, S15: the start sets bit 1 (and bit 2 for the off hand); a second start while using
    /// does nothing; a release clears the using bit with nothing consumed; the flags are
    /// reported once per change.
    #[test]
    fn use_start_flags_equipment() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let bread = ItemStack::of(ItemId::from_name("minecraft:bread").unwrap(), 4);
        let mut state = UseState::default();
        state.start(Hand::Main, bread.clone(), 32);
        assert!(state.is_using());
        assert_eq!((state.living_flags(), state.remaining), (1, 32));
        assert_eq!(state.take_flags_change(), Some(1));
        assert_eq!(state.take_flags_change(), None);
        state.start(Hand::Off, bread.clone(), 10);
        assert_eq!((state.hand, state.remaining), (Hand::Main, 32));

        state.release();
        assert!(!state.is_using());
        assert_eq!(state.item, ItemStack::EMPTY);
        assert_eq!(state.take_flags_change(), Some(0));

        state.start(Hand::Off, bread, 32);
        assert_eq!(state.take_flags_change(), Some(3));
        state.stop();
        // Vanilla clears the using bit only.
        assert_eq!(state.take_flags_change(), Some(2));
        state.start(Hand::Main, ItemStack::EMPTY, 32);
        assert!(!state.is_using());
    }
}
