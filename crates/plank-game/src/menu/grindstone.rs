//! The grindstone menu (`GrindstoneMenu`, menu type `minecraft:grindstone`).
//!
//! | Menu slot | Content |
//! |---|---|
//! | 0 | first input (local 0) |
//! | 1 | second input (local 1) |
//! | 2 | result (local 2) |
//! | 3 .. 30 | main inventory (9-35) |
//! | 30 .. 39 | hotbar (0-8) |
//!
//! The inputs take damageable or enchanted stacks. One item alone comes out without its
//! enchantments (curses stay); two items of one kind are merged: their durabilities add with a
//! 5 % bonus of the larger maximum, the enchantments are united (a curse already on the first
//! item is not raised) and then stripped like a single item; two equal stackable items (books)
//! come out as a stack of two. Every enchantment left on the result (the curses) doubles the
//! prior-work penalty plus one, from 0. Taking the result drops experience (half the sum of the
//! minimum costs of the non-curse enchantments on the inputs, rounded up, plus a random number
//! below that half), plays the grindstone event and empties the inputs.

use plank_items::{ComponentType, ComponentValue, ItemId, ItemSlot, ItemStack};

use super::anvil::increased_repair_cost;
use super::chest::menu_type_id;
use super::quick_move::move_item_stack_to;
use super::slot::{Slot, SlotKind, Source, WsRule, stacks_match};
use super::workstation::{
    WorkContext, WorkEffect, clear_container, enchantment_component, enchantment_levels,
    has_any_enchantments, is_item, local_stack, set_enchantments, set_local,
};
use super::{Access, Menu, MenuCore, MenuLogic, MenuOutput, MenuPacket, PlayerState};
use crate::loot::random::RandomSource;
use crate::village::trade_tables::enchant::enchantments;

/// The first input.
pub const SLOT_INPUT: usize = 0;
/// The second input.
pub const SLOT_ADDITIONAL: usize = 1;
/// The result.
pub const SLOT_RESULT: usize = 2;
/// The menu's slot count.
pub const SLOT_COUNT: usize = 39;

/// The `minecraft:grindstone` menu id.
pub fn grindstone_menu_type() -> Option<i32> {
    menu_type_id("minecraft:grindstone")
}

/// `enchant.is(EnchantmentTags.CURSE)`.
fn is_curse(id: u32) -> bool {
    plank_data::tags::registry_tag("minecraft:enchantment", "minecraft:curse")
        .is_some_and(|tag| tag.contains(id))
}

/// `removeNonCursesFrom`: strips the non-curse enchantments, turns an emptied enchanted book
/// into a book and sets the prior-work penalty from the curses left.
fn remove_non_curses(mut item: ItemStack) -> ItemStack {
    let ty = enchantment_component(&item);
    let mut levels = enchantment_levels(&item, ty);
    levels.retain(|&(id, _)| is_curse(id));
    set_enchantments(&mut item, &levels);
    if is_item(&item, "minecraft:enchanted_book")
        && levels.is_empty()
        && let Some(book) = ItemId::from_name("minecraft:book")
    {
        item = ItemStack::new(book, item.count(), item.patch().clone());
    }
    let mut repair_cost = 0;
    for _ in &levels {
        repair_cost = increased_repair_cost(repair_cost);
    }
    item.set(ComponentType::REPAIR_COST, ComponentValue::Int(repair_cost));
    item
}

/// `mergeEnchantsFrom`: the source's enchantments into the target (a curse the target already
/// has is left alone).
fn merge_enchants_from(target: &mut ItemStack, source: &ItemStack) {
    let mut levels = enchantment_levels(target, enchantment_component(target));
    for (id, level) in enchantment_levels(source, enchantment_component(source)) {
        let present = levels.iter().position(|(other, _)| *other == id);
        if is_curse(id) && present.is_some() {
            continue;
        }
        match present {
            Some(index) => levels[index].1 = levels[index].1.max(level),
            None => levels.push((id, level)),
        }
    }
    set_enchantments(target, &levels);
}

/// The damage limit of a stack, 0 when it has none.
fn damage_limit(stack: &ItemStack) -> i32 {
    stack.max_damage().unwrap_or(0)
}

/// How much use a stack has left before it breaks.
fn remaining_use(stack: &ItemStack) -> i32 {
    damage_limit(stack) - stack.damage()
}

/// The count of a merged pair, or none when a non-damageable pair cannot stack together.
fn merged_count(first: &ItemStack, second: &ItemStack) -> Option<i32> {
    if crate::inventory::durability::is_damageable(first) {
        Some(1)
    } else if first.max_stack_size() >= 2 && stacks_match(first, second) {
        Some(2)
    } else {
        None
    }
}

/// The shared damage limit and combined remaining use of a pair, bonus included.
fn durability_figures(first: &ItemStack, second: &ItemStack) -> (i32, i32) {
    let shared_limit = damage_limit(first).max(damage_limit(second));
    let combined_remaining = remaining_use(first) + remaining_use(second) + shared_limit * 5 / 100;
    (shared_limit, combined_remaining)
}

/// `mergeItems`.
fn merge_items(first: &ItemStack, second: &ItemStack) -> ItemStack {
    if first.item() != second.item() {
        return ItemStack::EMPTY;
    }
    let (shared_limit, combined_remaining) = durability_figures(first, second);
    let Some(count) = merged_count(first, second) else {
        return ItemStack::EMPTY;
    };
    let mut combined = first.copy_with_count(count);
    if crate::inventory::durability::is_damageable(&combined) {
        combined.set(ComponentType::MAX_DAMAGE, ComponentValue::Int(shared_limit));
        super::workstation::set_damage(&mut combined, (shared_limit - combined_remaining).max(0));
    }
    merge_enchants_from(&mut combined, second);
    remove_non_curses(combined)
}

/// `computeResult`.
pub fn compute_result(first: &ItemStack, second: &ItemStack) -> ItemStack {
    if first.is_empty() && second.is_empty() {
        return ItemStack::EMPTY;
    }
    if first.count() > 1 || second.count() > 1 {
        return ItemStack::EMPTY;
    }
    if first.is_empty() || second.is_empty() {
        return lone_item_result(first, second);
    }
    merge_items(first, second)
}

/// The result for a lone input on either side: stripped of non-curses, or nothing.
fn lone_item_result(first: &ItemStack, second: &ItemStack) -> ItemStack {
    let lone_item = if first.is_empty() { second } else { first };
    if has_any_enchantments(lone_item) {
        remove_non_curses(lone_item.clone())
    } else {
        ItemStack::EMPTY
    }
}

/// `getExperienceFromItem`: the minimum cost of every non-curse enchantment.
fn experience_from_item(item: &ItemStack) -> i32 {
    let registry = enchantments();
    enchantment_levels(item, enchantment_component(item))
        .into_iter()
        .filter(|&(id, _)| !is_curse(id))
        .filter_map(|(id, level)| registry.get(id).map(|e| e.min_cost.calculate(level)))
        .sum()
}

/// The grindstone's rules.
#[derive(Debug)]
pub struct GrindstoneMenu {
    ctx: WorkContext,
}

impl GrindstoneMenu {
    /// A grindstone menu's rules.
    pub const fn new(ctx: WorkContext) -> Self {
        Self { ctx }
    }

    /// `createResult`: Paper sends the whole menu (and the off hand) before `broadcastChanges`.
    fn create_result(&self, core: &mut MenuCore, access: &mut Access<'_>, out: &mut MenuOutput) {
        let result = compute_result(
            &local_stack(access, SLOT_INPUT),
            &local_stack(access, SLOT_ADDITIONAL),
        );
        set_local(access, SLOT_RESULT, result);
        core.send_all_data(self, access, out);
        out.packets.push(MenuPacket::OffHand);
    }

    /// `getExperienceAmount`: half the sum (rounded up) plus a random number below that half.
    fn experience_amount(&self, access: &Access<'_>) -> i32 {
        let amount = experience_from_item(&local_stack(access, SLOT_INPUT))
            + experience_from_item(&local_stack(access, SLOT_ADDITIONAL));
        if amount <= 0 {
            return 0;
        }
        let half = (amount + 1) / 2;
        half + self.ctx.lock().random.next_int_bounded(half)
    }
}

/// Destination for a shift-click from `clicked_index`; none reports a move without trying.
fn destination_for_shift_click(
    clicked_index: usize,
    both_inputs_filled: bool,
) -> Option<(usize, usize, bool)> {
    if clicked_index == SLOT_RESULT {
        Some((3, SLOT_COUNT, true))
    } else if clicked_index != SLOT_INPUT && clicked_index != SLOT_ADDITIONAL {
        if both_inputs_filled {
            if (3..30).contains(&clicked_index) {
                Some((30, SLOT_COUNT, false))
            } else if (30..SLOT_COUNT).contains(&clicked_index) {
                Some((3, 30, false))
            } else {
                None
            }
        } else {
            Some((0, 2, false))
        }
    } else {
        Some((3, SLOT_COUNT, false))
    }
}

impl MenuLogic for GrindstoneMenu {
    fn menu_type(&self) -> Option<i32> {
        grindstone_menu_type()
    }

    fn quick_move_stack(
        &mut self,
        menu_core: &mut MenuCore,
        slot_access: &mut Access<'_>,
        _player: &PlayerState,
        clicked_index: usize,
        output: &mut MenuOutput,
    ) -> ItemStack {
        let Some(clicked_slot) = menu_core.slots.get(clicked_index).copied() else {
            return ItemStack::EMPTY;
        };
        let Some(mut held) = slot_access.stack(&clicked_slot) else {
            output.refused_locked = true;
            return ItemStack::EMPTY;
        };
        if held.is_empty() {
            return ItemStack::EMPTY;
        }
        let original_held = held.clone();
        let both_inputs_filled = !local_stack(slot_access, SLOT_INPUT).is_empty()
            && !local_stack(slot_access, SLOT_ADDITIONAL).is_empty();
        let moved = match destination_for_shift_click(clicked_index, both_inputs_filled) {
            Some((target_first, target_past_last, target_backwards)) => move_item_stack_to(
                menu_core,
                slot_access,
                output,
                &mut held,
                target_first,
                target_past_last,
                target_backwards,
            ),
            None => true,
        };
        if !moved {
            return ItemStack::EMPTY;
        }
        if held.is_empty() {
            slot_access.put_by_player(&clicked_slot, ItemStack::EMPTY, output);
        } else {
            slot_access.put_in_place(&clicked_slot, held.clone());
        }
        if held.count() == original_held.count() {
            return ItemStack::EMPTY;
        }
        self.on_take(menu_core, slot_access, clicked_index, &held, output);
        original_held
    }

    fn on_take(
        &mut self,
        core: &mut MenuCore,
        access: &mut Access<'_>,
        index: usize,
        _taken: &ItemStack,
        out: &mut MenuOutput,
    ) {
        if index != SLOT_RESULT {
            return;
        }
        let amount = self.experience_amount(access);
        if amount > 0 {
            self.ctx.push(WorkEffect::ExperienceOrbs(amount));
        }
        self.ctx.push(WorkEffect::LevelEvent(1042));
        // Each `setItem` on the input container notifies the menu.
        set_local(access, SLOT_INPUT, ItemStack::EMPTY);
        self.create_result(core, access, out);
        set_local(access, SLOT_ADDITIONAL, ItemStack::EMPTY);
        self.create_result(core, access, out);
    }

    fn slots_changed(
        &mut self,
        core: &mut MenuCore,
        access: &mut Access<'_>,
        out: &mut MenuOutput,
    ) {
        self.create_result(core, access, out);
    }

    fn slots_changed_times(
        &mut self,
        core: &mut MenuCore,
        access: &mut Access<'_>,
        out: &mut MenuOutput,
        times: u32,
    ) {
        for _ in 0..times {
            self.create_result(core, access, out);
        }
    }

    fn removed(
        &mut self,
        _core: &mut MenuCore,
        access: &mut Access<'_>,
        player: &PlayerState,
        out: &mut MenuOutput,
    ) {
        clear_container(access, player, out, 2);
    }
}

/// `GrindstoneMenu` with window id `container_id`.
pub fn new_menu(container_id: i32, ctx: WorkContext) -> Menu {
    let mut slots = Vec::with_capacity(SLOT_COUNT);
    slots.push(Slot::new(
        Source::Local,
        SLOT_INPUT,
        SlotKind::Ws(WsRule::Grindable),
    ));
    slots.push(Slot::new(
        Source::Local,
        SLOT_ADDITIONAL,
        SlotKind::Ws(WsRule::Grindable),
    ));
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
        Box::new(GrindstoneMenu::new(ctx)),
    )
}

#[cfg(test)]
mod tests;
