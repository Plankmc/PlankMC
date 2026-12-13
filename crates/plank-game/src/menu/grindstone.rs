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

/// `mergeItems`.
fn merge_items(input: &ItemStack, additional: &ItemStack) -> ItemStack {
    if input.item() != additional.item() {
        return ItemStack::EMPTY;
    }
    let max_input = input.max_damage().unwrap_or(0);
    let max_additional = additional.max_damage().unwrap_or(0);
    let durability = max_input.max(max_additional);
    let remaining = (max_input - input.damage())
        + (max_additional - additional.damage())
        + durability * 5 / 100;
    let mut count = 1;
    if !crate::inventory::durability::is_damageable(input) {
        if input.max_stack_size() < 2 || !stacks_match(input, additional) {
            return ItemStack::EMPTY;
        }
        count = 2;
    }
    let mut new_item = input.copy_with_count(count);
    if crate::inventory::durability::is_damageable(&new_item) {
        new_item.set(ComponentType::MAX_DAMAGE, ComponentValue::Int(durability));
        super::workstation::set_damage(&mut new_item, (durability - remaining).max(0));
    }
    merge_enchants_from(&mut new_item, additional);
    remove_non_curses(new_item)
}

/// `computeResult`.
pub fn compute_result(input: &ItemStack, additional: &ItemStack) -> ItemStack {
    if input.is_empty() && additional.is_empty() {
        return ItemStack::EMPTY;
    }
    if input.count() > 1 || additional.count() > 1 {
        return ItemStack::EMPTY;
    }
    if input.is_empty() || additional.is_empty() {
        let item = if input.is_empty() { additional } else { input };
        return if has_any_enchantments(item) {
            remove_non_curses(item.clone())
        } else {
            ItemStack::EMPTY
        };
    }
    merge_items(input, additional)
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

impl MenuLogic for GrindstoneMenu {
    fn menu_type(&self) -> Option<i32> {
        grindstone_menu_type()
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
        let Some(mut item) = access.stack(&slot) else {
            out.refused_locked = true;
            return ItemStack::EMPTY;
        };
        if item.is_empty() {
            return ItemStack::EMPTY;
        }
        let clicked = item.clone();
        let both = !local_stack(access, SLOT_INPUT).is_empty()
            && !local_stack(access, SLOT_ADDITIONAL).is_empty();
        let moved = if index == SLOT_RESULT {
            move_item_stack_to(core, access, out, &mut item, 3, 39, true)
        } else if index != SLOT_INPUT && index != SLOT_ADDITIONAL {
            if both {
                if (3..30).contains(&index) {
                    move_item_stack_to(core, access, out, &mut item, 30, 39, false)
                } else if (30..39).contains(&index) {
                    move_item_stack_to(core, access, out, &mut item, 3, 30, false)
                } else {
                    true
                }
            } else {
                move_item_stack_to(core, access, out, &mut item, 0, 2, false)
            }
        } else {
            move_item_stack_to(core, access, out, &mut item, 3, 39, false)
        };
        if !moved {
            return ItemStack::EMPTY;
        }
        if item.is_empty() {
            access.put_by_player(&slot, ItemStack::EMPTY, out);
        } else {
            access.put_in_place(&slot, item.clone());
        }
        if item.count() == clicked.count() {
            return ItemStack::EMPTY;
        }
        self.on_take(core, access, index, &item, out);
        clicked
    }

    fn can_take_item_for_pick_all(&self, _core: &MenuCore, slot: usize) -> bool {
        slot != SLOT_RESULT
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
