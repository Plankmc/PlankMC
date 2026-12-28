//! The merchant menu (`MerchantMenu`, M11e ME): the two inputs and the result over the
//! merchant's own trade container, then the player's inventory.
//!
//! | Menu slot | Content |
//! |---|---|
//! | 0 | first input (`SLOT_PAYMENT_1`) |
//! | 1 | second input (`SLOT_PAYMENT_2`) |
//! | 2 | result (`SLOT_MERCHANT_RESULT`) |
//! | 3 .. 39 | main inventory (9-35), then hotbar (0-8) |
//!
//! The menu type is `minecraft:merchant`. The three merchant slots are the menu's own local
//! slots (vanilla's `MerchantContainer`): a merchant's 8-slot `Inventory` is elsewhere and not
//! shown. The menu holds a copy of the merchant's offers, its level and experience; the
//! application keeps that copy in sync with the entity and owns the session, the offers
//! packet and the Paper events ([`crate::menu::merchant::MerchantMenu::take_pending`]).
//!
//! **Result.** [`MerchantMenu::update_sell_item`] (`MerchantContainer.updateSellItem`) is the
//! menu's slot listener: it recomputes the active offer and the result stack from the two
//! payment slots, preferring the selected offer. The result slot accepts nothing and is
//! emptied whenever no in-stock offer matches.
//!
//! **Trades.** Taking the result does not mutate anything here: it records a
//! [`PendingTrade`] that the application finishes after firing Paper's trade event (take the
//! payment, count the use, award the experience) or cancels. A quick move of the result first
//! checks that the whole stack fits the player's slots without moving anything, then records
//! the same pending trade.

use plank_items::{ItemSlot, ItemStack};

use super::chest::menu_type_id as registry_menu_type;
use super::quick_move::move_item_stack_to;
use super::slot::{Slot, SlotKind, Source};
use super::{Access, Menu, MenuCore, MenuLogic, MenuOutput, PlayerState, TakeCraft};
use crate::village::offers::{MerchantOffers, Offer};

/// The first input slot (`MerchantMenu.SLOT_PAYMENT_1`).
pub const SLOT_INPUT_1: usize = 0;
/// The second input slot (`MerchantMenu.SLOT_PAYMENT_2`).
pub const SLOT_INPUT_2: usize = 1;
/// The result slot (`MerchantMenu.SLOT_MERCHANT_RESULT`).
pub const SLOT_RESULT: usize = 2;
/// The first player slot: after the three merchant slots (`SLOT_COUNT`).
pub const PLAYER_START: usize = 3;
/// The menu's slot count: three merchant slots and the player's 36.
pub const SLOT_COUNT: usize = PLAYER_START + 36;

/// The `minecraft:merchant` menu id.
pub fn menu_type_id() -> Option<i32> {
    registry_menu_type("minecraft:merchant")
}

/// The merchant facts the menu shows, kept in sync with the entity by the application: the
/// offers, the villager level and experience of the offers packet, and its two flags.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MerchantData {
    /// The merchant's offers.
    pub offers: MerchantOffers,
    /// The villager level (1 for a wandering trader).
    pub level: i32,
    /// The villager experience (0 for a wandering trader).
    pub xp: i32,
    /// Whether the merchant can restock (false for a wandering trader).
    pub can_restock: bool,
    /// Whether the client shows the level progress bar (false for a wandering trader).
    pub show_progress: bool,
}

/// A result take the application must finish (Paper fires the trade event around it): fire
/// the hook, then either [complete][MerchantMenu::complete_trade] or
/// [cancel][MerchantMenu::cancel_trade] it.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingTrade {
    /// The active offer's index in the menu's decoded offer list.
    pub offer: usize,
    /// The click was a quick move of the result: the result stack is still in its slot and
    /// belongs in the player's inventory once the trade is applied.
    pub quick_move: bool,
    /// The slot's `removeCount`: what the take adds to the `minecraft:crafted` statistic.
    pub crafted: i32,
}

/// What a completed trade did, for the application's entity updates.
#[derive(Debug, Clone, PartialEq)]
pub struct CompletedTrade {
    /// The executed offer's index.
    pub offer: usize,
    /// The offer's experience reward.
    pub xp: i32,
    /// Whether the trade rewards experience (`rewardExp` of the trade event).
    pub reward_exp: bool,
    /// Whether the executed offer itself rewards experience orbs (`MerchantOffer.rewardExp`).
    pub orb: bool,
    /// Whether the use was counted.
    pub counted_use: bool,
    /// The stack the trade sold.
    pub result: ItemStack,
}

/// The merchant menu's rules and trade state.
#[derive(Debug)]
pub struct MerchantMenu {
    data: MerchantData,
    selection_hint: i32,
    active_offer: Option<usize>,
    future_xp: i32,
    pending: Option<PendingTrade>,
    /// The last result sync asked for a trade-updated sound: `Some(true)` yes, `Some(false)`
    /// no, taken by the application.
    trade_updated: Option<bool>,
}

impl MerchantMenu {
    /// A menu over `data`, with no selected offer.
    pub fn new(data: MerchantData) -> Self {
        Self {
            data,
            selection_hint: 0,
            active_offer: None,
            future_xp: 0,
            pending: None,
            trade_updated: None,
        }
    }

    /// The merchant facts shown.
    pub const fn data(&self) -> &MerchantData {
        &self.data
    }

    /// Replaces the merchant facts (after the application updated the entity).
    pub fn set_data(&mut self, data: MerchantData) {
        self.data = data;
    }

    /// The offers.
    pub const fn offers(&self) -> &MerchantOffers {
        &self.data.offers
    }

    /// The villager level shown.
    pub const fn level(&self) -> i32 {
        self.data.level
    }

    /// The villager experience shown.
    pub const fn xp(&self) -> i32 {
        self.data.xp
    }

    /// The experience the active offer would award.
    pub const fn future_xp(&self) -> i32 {
        self.future_xp
    }

    /// The active offer's index.
    pub const fn active_offer(&self) -> Option<usize> {
        self.active_offer
    }

    /// The active offer.
    pub fn active(&self) -> Option<&Offer> {
        self.active_offer.and_then(|index| self.offer(index))
    }

    /// The selection hint.
    pub const fn selection_hint(&self) -> i32 {
        self.selection_hint
    }

    /// The pending result take, if any.
    pub const fn pending(&self) -> Option<&PendingTrade> {
        self.pending.as_ref()
    }

    /// Takes the pending result take.
    pub fn take_pending(&mut self) -> Option<PendingTrade> {
        self.pending.take()
    }

    /// Takes the trade-updated sound request (true: yes, false: no).
    pub fn take_trade_updated(&mut self) -> Option<bool> {
        self.trade_updated.take()
    }

    /// The decoded offer at `index`.
    fn offer(&self, index: usize) -> Option<&Offer> {
        self.data.offers.offers().nth(index)
    }

    /// The decoded offer at `index`, mutable.
    fn offer_mut(&mut self, index: usize) -> Option<&mut Offer> {
        self.data.offers.offers_mut().nth(index)
    }

    /// The number of decoded offers (raw stored recipes are skipped; their index differs from
    /// vanilla's when the merchant has unreadable offers).
    fn offer_count(&self) -> usize {
        self.data.offers.offers().count()
    }

    /// `MerchantOffers.getRecipeFor(buyA, buyB, selectionHint)`: the hinted offer only when it
    /// satisfies (no fallback scan), else the first satisfying offer.
    fn recipe_for(&self, buy_a: &ItemStack, buy_b: &ItemStack) -> Option<usize> {
        let count = self.offer_count();
        if self.selection_hint > 0
            && let Ok(hint) = usize::try_from(self.selection_hint)
            && hint < count
        {
            return self
                .offer(hint)
                .filter(|offer| offer.satisfied_by(buy_a, buy_b))
                .map(|_| hint);
        }
        (0..count).find(|&index| {
            self.offer(index)
                .is_some_and(|offer| offer.satisfied_by(buy_a, buy_b))
        })
    }

    /// `MerchantContainer.updateSellItem`: recomputes the active offer and the result from the
    /// payment slots. The caller is the menu's slot listener or a handler inside an operation.
    pub fn update_sell_item(&mut self, access: &mut Access<'_>) {
        self.active_offer = None;
        let input_a = access.local[SLOT_INPUT_1]
            .stack()
            .cloned()
            .unwrap_or_default();
        let input_b = access.local[SLOT_INPUT_2]
            .stack()
            .cloned()
            .unwrap_or_default();
        let (buy_a, buy_b) = if input_a.is_empty() {
            (input_b, ItemStack::EMPTY)
        } else {
            (input_a, input_b)
        };
        if buy_a.is_empty() {
            access.local[SLOT_RESULT] = ItemSlot::Empty;
            self.future_xp = 0;
            return;
        }
        if self.offer_count() == 0 {
            return;
        }
        let mut found = self.recipe_for(&buy_a, &buy_b);
        if found.is_none_or(|index| self.offer(index).is_some_and(Offer::is_out_of_stock)) {
            self.active_offer = found;
            found = self.recipe_for(&buy_b, &buy_a);
        }
        let valid = found.filter(|&index| {
            self.offer(index)
                .is_some_and(|offer| !offer.is_out_of_stock())
        });
        if let Some(index) = valid {
            self.active_offer = Some(index);
            if let Some(offer) = self.offer(index) {
                access.local[SLOT_RESULT] = ItemSlot::from_stack(offer.result.clone());
                self.future_xp = offer.xp;
            }
        } else {
            access.local[SLOT_RESULT] = ItemSlot::Empty;
            self.future_xp = 0;
        }
        self.trade_updated = Some(
            access.local[SLOT_RESULT]
                .stack()
                .is_some_and(|s| !s.is_empty()),
        );
    }

    /// `MerchantResultSlot.mayPickup`: there is an active offer, and the payment slots satisfy
    /// it in either order.
    fn may_take_result(&self, access: &Access<'_>) -> bool {
        let payment = |slot: usize| access.local[slot].stack().cloned().unwrap_or_default();
        let (buy_a, buy_b) = (payment(SLOT_INPUT_1), payment(SLOT_INPUT_2));
        self.active().is_some_and(|offer| {
            offer.satisfied_by(&buy_a, &buy_b) || offer.satisfied_by(&buy_b, &buy_a)
        })
    }

    /// `MerchantMenu.setSelectionHint`: remembers the selection and recomputes the result.
    pub fn set_selection_hint(&mut self, access: &mut Access<'_>, hint: i32) {
        self.selection_hint = hint;
        self.update_sell_item(access);
    }

    /// `MerchantMenu.tryMoveItems`: moves the payment slots back to the player (aborting when
    /// they do not fit), then the selected offer's costs from the inventory into them.
    pub fn try_move_items(
        &mut self,
        core: &MenuCore,
        access: &mut Access<'_>,
        out: &mut MenuOutput,
        index: i32,
    ) {
        let Ok(index) = usize::try_from(index) else {
            return;
        };
        if index >= self.offer_count() {
            return;
        }
        let mut old_a = access.local[SLOT_INPUT_1]
            .stack()
            .cloned()
            .unwrap_or_default();
        if !old_a.is_empty() {
            if !move_item_stack_to(
                core,
                access,
                out,
                &mut old_a,
                PLAYER_START,
                SLOT_COUNT,
                true,
            ) {
                return;
            }
            access.local[SLOT_INPUT_1] = ItemSlot::from_stack(old_a);
        }
        let mut old_b = access.local[SLOT_INPUT_2]
            .stack()
            .cloned()
            .unwrap_or_default();
        if !old_b.is_empty() {
            if !move_item_stack_to(
                core,
                access,
                out,
                &mut old_b,
                PLAYER_START,
                SLOT_COUNT,
                true,
            ) {
                return;
            }
            access.local[SLOT_INPUT_2] = ItemSlot::from_stack(old_b);
        }
        if !access.local[SLOT_INPUT_1].is_empty() || !access.local[SLOT_INPUT_2].is_empty() {
            return;
        }
        let Some(offer) = self.offer(index).cloned() else {
            return;
        };
        Self::move_from_inventory_to_payment_slot(SLOT_INPUT_1, &offer.base_cost_a, core, access);
        if let Some(cost_b) = &offer.cost_b {
            Self::move_from_inventory_to_payment_slot(SLOT_INPUT_2, cost_b, core, access);
        }
        self.update_sell_item(access);
    }

    /// `MerchantMenu.moveFromInventoryToPaymentSlot`: merges matching inventory stacks into a
    /// payment slot up to the stack's maximum.
    fn move_from_inventory_to_payment_slot(
        payment_slot: usize,
        cost: &crate::village::offers::ItemCost,
        core: &MenuCore,
        access: &mut Access<'_>,
    ) {
        for slot in core.slots.iter().take(SLOT_COUNT).skip(PLAYER_START) {
            let Some(inventory_item) = access.stack(slot) else {
                continue;
            };
            if inventory_item.is_empty() || !cost.test(&inventory_item) {
                continue;
            }
            let current = access.local[payment_slot]
                .stack()
                .cloned()
                .unwrap_or_default();
            if !current.is_empty() && !inventory_item.is_same_item_same_components(&current) {
                continue;
            }
            let max = inventory_item.max_stack_size();
            let moved = (max - current.count()).min(inventory_item.count());
            // `inventoryItem.copyWithCount(current + moved)`: the item comes from the
            // inventory stack (an empty payment slot has no item to grow).
            let new_payment = inventory_item.copy_with_count(current.count() + moved);
            let mut rest = inventory_item;
            rest.shrink(moved);
            access.put(slot, rest);
            access.local[payment_slot] = ItemSlot::from_stack(new_payment.clone());
            if new_payment.count() >= max {
                break;
            }
        }
    }

    /// Finishes a pending take after the trade event allowed it: takes the payment out of
    /// the inputs, counts the use and (for a quick move) moves the sold stack to the player.
    /// `replacement` is the event's replacement offer. `counted_use` and `reward_exp` are the
    /// event's flags. Returns what happened, or `None` when the payment no longer matches.
    pub fn complete_trade(
        &mut self,
        core: &MenuCore,
        access: &mut Access<'_>,
        replacement: Option<&Offer>,
        counted_use: bool,
        reward_exp: bool,
    ) -> Option<CompletedTrade> {
        let pending = self.pending.take()?;
        let stored = self.offer(pending.offer).cloned();
        // The stack the slot showed is what the player gets, also when the offer is replaced.
        let shown = stored.as_ref()?.result.clone();
        let offer = replacement.cloned().or(stored)?;
        let mut buy_a = access.local[SLOT_INPUT_1]
            .stack()
            .cloned()
            .unwrap_or_default();
        let mut buy_b = access.local[SLOT_INPUT_2]
            .stack()
            .cloned()
            .unwrap_or_default();
        let mut taken = offer.take(&mut buy_a, &mut buy_b);
        if !taken {
            taken = offer.take(&mut buy_b, &mut buy_a);
        }
        if !taken {
            return None;
        }
        access.local[SLOT_INPUT_1] = ItemSlot::from_stack(buy_a);
        access.local[SLOT_INPUT_2] = ItemSlot::from_stack(buy_b);
        if counted_use
            && replacement.is_none()
            && let Some(entry) = self.offer_mut(pending.offer)
        {
            entry.increase_uses();
        }
        if pending.quick_move {
            let mut sold = shown.clone();
            move_item_stack_to(
                core,
                access,
                &mut MenuOutput::default(),
                &mut sold,
                PLAYER_START,
                SLOT_COUNT,
                true,
            );
            access.local[SLOT_RESULT] = ItemSlot::Empty;
        }
        self.update_sell_item(access);
        Some(CompletedTrade {
            offer: pending.offer,
            xp: offer.xp,
            reward_exp,
            orb: offer.reward_exp,
            counted_use,
            result: shown,
        })
    }

    /// Cancels a pending take (Paper's cancelled trade event): nothing was taken, so only the
    /// result slot is recomputed.
    pub fn cancel_trade(&mut self, access: &mut Access<'_>) {
        self.pending = None;
        self.update_sell_item(access);
    }

    /// Re-arms a pending result take: Paper's `QUICK_MOVE` loop on the result slot repeats
    /// while the slot still holds the same item, so the application finishes one take and
    /// starts the next.
    pub fn set_pending(&mut self, pending: PendingTrade) {
        self.pending = Some(pending);
    }

    /// Takes the result again for a throw of the whole stack, which repeats while the slot
    /// refills: records the take of `asked` items. `false` when no offer is active.
    pub fn take_again(&mut self, asked: i32) -> bool {
        self.pending = self.active_offer.map(|offer| PendingTrade {
            offer,
            quick_move: false,
            crafted: asked,
        });
        self.pending.is_some()
    }
}

impl MenuLogic for MerchantMenu {
    fn menu_type(&self) -> Option<i32> {
        menu_type_id()
    }

    fn quick_move_stack(
        &mut self,
        core: &mut MenuCore,
        access: &mut Access<'_>,
        _player: &PlayerState,
        index: usize,
        out: &mut MenuOutput,
    ) -> ItemStack {
        let Some(slot) = core.slots.get(index).copied() else {
            return ItemStack::EMPTY;
        };
        let Some(mut stack) = access.stack(&slot) else {
            out.refused_locked = true;
            return ItemStack::EMPTY;
        };
        if stack.is_empty() {
            return ItemStack::EMPTY;
        }
        let clicked = stack.clone();
        if index == SLOT_RESULT {
            // Paper: check that the sold stack fits the player's slots first, without moving.
            if !can_move_item_stack_to(core, access, &stack, PLAYER_START, SLOT_COUNT, true) {
                return ItemStack::EMPTY;
            }
            let Some(offer) = self.active_offer else {
                return ItemStack::EMPTY;
            };
            self.pending = Some(PendingTrade {
                offer,
                quick_move: true,
                crafted: clicked.count(),
            });
            return ItemStack::EMPTY;
        }
        let moved = if index == SLOT_INPUT_1 || index == SLOT_INPUT_2 {
            move_item_stack_to(
                core,
                access,
                out,
                &mut stack,
                PLAYER_START,
                SLOT_COUNT,
                false,
            )
        } else if (PLAYER_START..PLAYER_START + 27).contains(&index) {
            move_item_stack_to(
                core,
                access,
                out,
                &mut stack,
                PLAYER_START + 27,
                SLOT_COUNT,
                false,
            )
        } else if (PLAYER_START + 27..SLOT_COUNT).contains(&index) {
            move_item_stack_to(
                core,
                access,
                out,
                &mut stack,
                PLAYER_START,
                PLAYER_START + 27,
                false,
            )
        } else {
            false
        };
        if !moved {
            return ItemStack::EMPTY;
        }
        if stack.is_empty() {
            access.put_by_player(&slot, ItemStack::EMPTY, out);
        } else {
            access.put_in_place(&slot, stack);
        }
        clicked
    }

    fn before_click(&mut self, core: &mut MenuCore, access: &Access<'_>) {
        let kind = if self.may_take_result(access) {
            SlotKind::Result
        } else {
            SlotKind::ClosedResult
        };
        if let Some(slot) = core.slots.get_mut(SLOT_RESULT) {
            slot.kind = kind;
        }
    }

    fn can_take_item_for_pick_all(&self, _core: &MenuCore, _slot: usize) -> bool {
        // `MerchantMenu.canTakeItemForPickAll`: never.
        false
    }

    fn on_take(
        &mut self,
        core: &mut MenuCore,
        access: &mut Access<'_>,
        index: usize,
        taken: &ItemStack,
        _out: &mut MenuOutput,
    ) {
        if index == SLOT_RESULT {
            // `onSwapCraft` is not overridden: a number-key take counts nothing.
            let crafted = match std::mem::take(&mut access.take_craft) {
                TakeCraft::Removed => taken.count(),
                TakeCraft::Asked(count) | TakeCraft::Quick(count) => count,
                TakeCraft::Swap(_) => 0,
            };
            // The application fires the trade event and then completes or cancels it.
            if let Some(offer) = self.active_offer {
                self.pending = Some(PendingTrade {
                    offer,
                    quick_move: false,
                    crafted,
                });
            }
            return;
        }
        if let Some(slot) = core.slots.get(index) {
            access.set_changed(slot);
        }
    }

    fn update_derived_slots(&mut self, access: &mut Access<'_>) {
        self.update_sell_item(access);
    }

    fn removed(
        &mut self,
        _core: &mut MenuCore,
        access: &mut Access<'_>,
        player: &PlayerState,
        out: &mut MenuOutput,
    ) {
        self.pending = None;
        self.active_offer = None;
        for slot in [SLOT_INPUT_1, SLOT_INPUT_2] {
            let stack = match &access.local[slot] {
                ItemSlot::Stack(stack) => stack.clone(),
                _ => ItemStack::EMPTY,
            };
            access.local[slot] = ItemSlot::Empty;
            super::drop_or_place_in_inventory(&mut *access.inventory, stack, player, out);
        }
    }

    fn as_merchant(&mut self) -> Option<&mut MerchantMenu> {
        Some(self)
    }
}

/// `moveItemStackTo`'s dry run: whether the whole of `stack` would fit slots `start..end`,
/// leaving everything unchanged.
pub fn can_move_item_stack_to(
    core: &MenuCore,
    access: &Access<'_>,
    stack: &ItemStack,
    start: usize,
    end: usize,
    backwards: bool,
) -> bool {
    let end = end.min(core.slots.len());
    if start >= end {
        return false;
    }
    let order: Vec<usize> = if backwards {
        (start..end).rev().collect()
    } else {
        (start..end).collect()
    };
    let mut left = stack.count();
    if stack.is_stackable() {
        for &index in &order {
            if left == 0 {
                break;
            }
            let slot = core.slots[index];
            let Some(target) = access.stack(&slot) else {
                continue;
            };
            if target.is_empty() || !stack.is_same_item_same_components(&target) {
                continue;
            }
            left -= (slot.max_stack_size_for(&target) - target.count()).max(0);
        }
    }
    if left == 0 {
        return true;
    }
    for &index in &order {
        let slot = core.slots[index];
        let Some(target) = access.stack(&slot) else {
            continue;
        };
        if target.is_empty() && slot.may_place(stack) {
            left -= slot.max_stack_size_for(stack);
            if left <= 0 {
                return true;
            }
        }
    }
    left <= 0
}

/// `MerchantMenu` with window id `container_id` over `data`.
pub fn new_menu(container_id: i32, data: MerchantData) -> Menu {
    let mut slots = Vec::with_capacity(SLOT_COUNT);
    slots.push(Slot::new(Source::Local, SLOT_INPUT_1, SlotKind::Plain));
    slots.push(Slot::new(Source::Local, SLOT_INPUT_2, SlotKind::Plain));
    slots.push(Slot::new(Source::Local, SLOT_RESULT, SlotKind::Result));
    for i in 9..36 {
        slots.push(Slot::new(Source::Inventory, i, SlotKind::Plain));
    }
    for i in 0..9 {
        slots.push(Slot::new(Source::Inventory, i, SlotKind::Plain));
    }
    Menu::new(
        MenuCore::new(container_id, slots),
        vec![ItemSlot::Empty; 3],
        Box::new(MerchantMenu::new(data)),
    )
}

#[cfg(test)]
mod tests;
