//! The anvil menu (`AnvilMenu`, menu type `minecraft:anvil`).
//!
//! | Menu slot | Content |
//! |---|---|
//! | 0 | input (local 0) |
//! | 1 | addition (local 1) |
//! | 2 | result (local 2; [`SlotKind::LevelResult`]) |
//! | 3 .. 30 | main inventory (9-35) |
//! | 30 .. 39 | hotbar (0-8) |
//!
//! One data slot: the cost in levels. The result is recomputed whenever an input slot is
//! written ([`MenuLogic::slots_changed`]) and when the client renames the item
//! ([`AnvilMenu::set_item_name`]). Taking it charges the cost (not in creative), consumes the
//! inputs, and asks the application for the anvil's use event or damage roll
//! ([`WorkEffect::AnvilUsed`]).
//!
//! The rules: a repair with the item's own material restores a quarter of the maximum
//! durability per item (one level each); combining two damageable items of one kind adds the
//! second's remaining durability and 12 % of the maximum (2 levels); enchantments are merged
//! per the compatibility rules and priced by the enchantment's anvil cost times the level
//! (half the cost for a book); renaming costs 1 level; the prior-work penalty (`repair_cost`)
//! is added to the price and doubles plus one with every use; a total of 40 levels or more is
//! too expensive outside creative mode (a rename alone is capped at 39).

use std::sync::Arc;

use plank_items::components::text::Text;
use plank_items::{ComponentType, ComponentValue, ItemSlot, ItemStack};

use super::chest::menu_type_id;
use super::slot::{Slot, SlotKind, Source, WsRule};
use super::workstation::{
    WorkContext, WorkEffect, combiner_quick_move, enchantment_component, enchantment_levels,
    hover_name, is_item, is_valid_repair_item, local_stack, set_damage, set_enchantments,
    set_local,
};
use super::{Access, Menu, MenuCore, MenuLogic, MenuOutput, MenuPacket, PlayerState};
use crate::inventory::durability::is_damageable;
use crate::village::trade_tables::enchant::enchantments;
use plank_items::hash::HashCache;

/// The input slot.
pub const SLOT_INPUT: usize = 0;
/// The addition slot.
pub const SLOT_ADDITION: usize = 1;
/// The result slot.
pub const SLOT_RESULT: usize = 2;
/// The menu's slot count.
pub const SLOT_COUNT: usize = 39;
/// `AnvilMenu.DEFAULT_DENIED_COST` (Paper): the cost shown while there is no result.
const DENIED_COST: i32 = -1;

/// The longest item name (`AnvilMenu.MAX_NAME_LENGTH`).
pub const MAX_NAME_LENGTH: usize = 50;

/// The `minecraft:anvil` menu id.
pub fn anvil_menu_type() -> Option<i32> {
    menu_type_id("minecraft:anvil")
}

/// `AnvilMenu.calculateIncreasedRepairCost`.
pub fn increased_repair_cost(base: i32) -> i32 {
    i32::try_from((i64::from(base) * 2 + 1).min(i64::from(i32::MAX))).unwrap_or(i32::MAX)
}

/// `StringUtil.isBlank`.
fn is_blank(text: &str) -> bool {
    text.chars().all(char::is_whitespace)
}

/// `StringUtil.filterText(name)` and the length limit: `None` when the name is too long.
pub fn validate_name(name: &str) -> Option<String> {
    let filtered: String = name
        .chars()
        .filter(|&c| c != '\u{a7}' && c >= ' ' && c != '\u{7f}')
        .collect();
    (filtered.encode_utf16().count() <= MAX_NAME_LENGTH).then_some(filtered)
}

/// The anvil's rules.
#[derive(Debug)]
pub struct AnvilMenu {
    ctx: WorkContext,
    cost: i32,
    repair_item_count_cost: i32,
    item_name: Option<String>,
    only_renaming: bool,
}

/// The levels of the enchantment component `ty` of `stack` as an editable list.
type Levels = Vec<(u32, i32)>;

fn level_of(levels: &Levels, id: u32) -> i32 {
    levels
        .iter()
        .find(|(other, _)| *other == id)
        .map_or(0, |(_, level)| *level)
}

fn set_level(levels: &mut Levels, id: u32, level: i32) {
    match levels.iter_mut().find(|(other, _)| *other == id) {
        Some(entry) => entry.1 = level,
        None => levels.push((id, level)),
    }
}

fn repair_cost(stack: &ItemStack) -> i32 {
    stack
        .get(ComponentType::REPAIR_COST)
        .and_then(ComponentValue::as_int)
        .unwrap_or(0)
}

impl AnvilMenu {
    /// An anvil menu's rules.
    pub fn new(ctx: WorkContext) -> Self {
        Self {
            ctx,
            cost: 0,
            repair_item_count_cost: 0,
            item_name: None,
            only_renaming: false,
        }
    }

    /// The cost in levels the menu shows.
    pub const fn cost(&self) -> i32 {
        self.cost
    }

    fn set_result(&mut self, core: &mut MenuCore, access: &mut Access<'_>, result: ItemStack) {
        set_local(access, SLOT_RESULT, result);
        self.sync_gate(core);
    }

    fn set_cost(&mut self, core: &mut MenuCore, cost: i32) {
        self.cost = cost;
        self.sync_gate(core);
    }

    /// Keeps the result slot's pickup gate on the current cost.
    fn sync_gate(&self, core: &mut MenuCore) {
        if let Some(slot) = core.slots.get_mut(SLOT_RESULT) {
            slot.kind = SlotKind::LevelResult { cost: self.cost };
        }
    }

    /// `AnvilMenu.createResult`.
    #[allow(clippy::too_many_lines, reason = "one rule table, as in vanilla")]
    pub fn create_result(
        &mut self,
        core: &mut MenuCore,
        access: &mut Access<'_>,
        out: &mut MenuOutput,
    ) {
        let creative = self.ctx.lock().creative;
        let input = local_stack(access, SLOT_INPUT);
        self.only_renaming = false;
        self.set_cost(core, 1);
        let mut price: i64 = 0;
        let mut naming_cost: i64 = 0;
        let can_store = !input.is_empty() && input.has(enchantment_component(&input));
        if !can_store {
            self.set_result(core, access, ItemStack::EMPTY);
            self.set_cost(core, DENIED_COST);
            self.send_everything(core, access, out);
            return;
        }
        let mut result = input.clone();
        let addition = local_stack(access, SLOT_ADDITION);
        let registry = enchantments();
        let mut levels: Levels = enchantment_levels(&result, enchantment_component(&result));
        let tax: i64 = i64::from(repair_cost(&input)) + i64::from(repair_cost(&addition));
        self.repair_item_count_cost = 0;
        if !addition.is_empty() {
            let using_book = addition.has(ComponentType::STORED_ENCHANTMENTS);
            if is_damageable(&result) && is_valid_repair_item(&input, &addition) {
                let max = result.max_damage().unwrap_or(0);
                let mut repair_amount = result.damage().min(max / 4);
                if repair_amount <= 0 {
                    self.set_result(core, access, ItemStack::EMPTY);
                    // Paper returns here without its full send.
                    self.set_cost(core, DENIED_COST);
                    return;
                }
                let mut count = 0;
                while repair_amount > 0 && count < addition.count() {
                    let damage = result.damage() - repair_amount;
                    set_damage(&mut result, damage);
                    price += 1;
                    repair_amount = result.damage().min(max / 4);
                    count += 1;
                }
                self.repair_item_count_cost = count;
            } else {
                if !using_book && (result.item() != addition.item() || !is_damageable(&result)) {
                    self.set_result(core, access, ItemStack::EMPTY);
                    // Paper returns here without its full send.
                    self.set_cost(core, DENIED_COST);
                    return;
                }
                if is_damageable(&result) && !using_book {
                    let max = result.max_damage().unwrap_or(0);
                    let remaining_input = input.max_damage().unwrap_or(0) - input.damage();
                    let remaining_addition = addition.max_damage().unwrap_or(0) - addition.damage();
                    let additional = remaining_addition + max * 12 / 100;
                    let remaining = remaining_input + additional;
                    let damage = (max - remaining).max(0);
                    if damage < result.damage() {
                        set_damage(&mut result, damage);
                        price += 2;
                    }
                }
                let extra = enchantment_levels(&addition, enchantment_component(&addition));
                let mut any_compatible = false;
                let mut any_incompatible = false;
                for (id, extra_level) in extra {
                    let Some(enchantment) = registry.get(id) else {
                        continue;
                    };
                    let current = level_of(&levels, id);
                    let mut level = if current == extra_level {
                        extra_level + 1
                    } else {
                        extra_level.max(current)
                    };
                    let mut compatible = enchantment.can_enchant(input.item().name());
                    if creative || is_item(&input, "minecraft:enchanted_book") {
                        compatible = true;
                    }
                    for (other_id, _) in levels.clone() {
                        if other_id == id {
                            continue;
                        }
                        let Some(other) = registry.get(other_id) else {
                            continue;
                        };
                        if !enchantment.compatible(other) {
                            compatible = false;
                            price += 1;
                        }
                    }
                    if !compatible {
                        any_incompatible = true;
                        continue;
                    }
                    any_compatible = true;
                    level = level.min(enchantment.max_level);
                    set_level(&mut levels, id, level);
                    let mut fee = enchantment.anvil_cost;
                    if using_book {
                        fee = (fee / 2).max(1);
                    }
                    price += i64::from(fee) * i64::from(level);
                    if input.count() > 1 {
                        price = 40;
                    }
                }
                if any_incompatible && !any_compatible {
                    self.set_result(core, access, ItemStack::EMPTY);
                    // Paper returns here without its full send.
                    self.set_cost(core, DENIED_COST);
                    return;
                }
            }
        }
        match &self.item_name {
            Some(name) if !is_blank(name) => {
                if *name != hover_name(&input) {
                    naming_cost = 1;
                    price += naming_cost;
                    result.set(
                        ComponentType::CUSTOM_NAME,
                        ComponentValue::Text(Arc::new(Text::literal(name.clone()))),
                    );
                }
            }
            _ => {
                if input.has(ComponentType::CUSTOM_NAME) {
                    naming_cost = 1;
                    price += naming_cost;
                    result.remove(ComponentType::CUSTOM_NAME);
                }
            }
        }
        let final_price = if price <= 0 {
            0
        } else {
            i32::try_from((tax + price).clamp(0, i64::from(i32::MAX))).unwrap_or(i32::MAX)
        };
        self.set_cost(core, final_price);
        if price <= 0 {
            result = ItemStack::EMPTY;
        }
        if naming_cost == price && naming_cost > 0 {
            if self.cost >= 40 {
                self.set_cost(core, 39);
            }
            self.only_renaming = true;
        }
        if self.cost >= 40 && !creative {
            result = ItemStack::EMPTY;
        }
        if !result.is_empty() {
            let mut base = repair_cost(&result).max(repair_cost(&addition));
            if naming_cost != price || naming_cost == 0 {
                base = increased_repair_cost(base);
            }
            result.set(ComponentType::REPAIR_COST, ComponentValue::Int(base));
            set_enchantments(&mut result, &levels);
        }
        self.set_result(core, access, result);
        // `broadcastChanges` (nothing while a click suppresses remote updates), then Paper's
        // full send.
        let mut cache = HashCache::new();
        core.broadcast_changes(&*self, &*access, &mut cache, out);
        self.send_everything(core, access, out);
    }

    /// Paper's `sendAllDataToRemote` at the end of `createResult`, with the off-hand resend.
    fn send_everything(&self, core: &mut MenuCore, access: &Access<'_>, out: &mut MenuOutput) {
        core.send_all_data(self, access, out);
        out.packets.push(MenuPacket::OffHand);
    }

    /// `AnvilMenu.setItemName`: the client renamed the item. Returns whether the name changed
    /// (the result was recomputed).
    pub fn set_item_name(
        &mut self,
        core: &mut MenuCore,
        access: &mut Access<'_>,
        name: &str,
        out: &mut MenuOutput,
    ) -> bool {
        let Some(validated) = validate_name(name) else {
            return false;
        };
        if self.item_name.as_deref() == Some(validated.as_str()) {
            return false;
        }
        self.item_name = Some(validated.clone());
        let mut result = local_stack(access, SLOT_RESULT);
        if !result.is_empty() {
            if is_blank(&validated) {
                result.remove(ComponentType::CUSTOM_NAME);
            } else {
                result.set(
                    ComponentType::CUSTOM_NAME,
                    ComponentValue::Text(Arc::new(Text::literal(validated))),
                );
            }
            set_local(access, SLOT_RESULT, result);
        }
        self.create_result(core, access, out);
        true
    }
}

impl MenuLogic for AnvilMenu {
    fn menu_type(&self) -> Option<i32> {
        anvil_menu_type()
    }

    fn quick_move_stack(
        &mut self,
        core: &mut MenuCore,
        access: &mut Access<'_>,
        player: &PlayerState,
        index: usize,
        out: &mut MenuOutput,
    ) -> ItemStack {
        combiner_quick_move(
            self,
            core,
            access,
            player,
            index,
            SLOT_RESULT,
            &|_| true,
            out,
        )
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
        let creative = self.ctx.lock().creative;
        if !creative {
            self.ctx.push(WorkEffect::ChargeLevels(self.cost));
        }
        if self.repair_item_count_cost > 0 {
            let mut addition = local_stack(access, SLOT_ADDITION);
            if !addition.is_empty() && addition.count() > self.repair_item_count_cost {
                addition.shrink(self.repair_item_count_cost);
                set_local(access, SLOT_ADDITION, addition);
            } else {
                set_local(access, SLOT_ADDITION, ItemStack::EMPTY);
            }
            // Each `setItem` on the input container notifies the menu: the result is
            // recomputed (it comes out empty or, after a partial repair, as the next repair
            // step) and sent every time.
            self.create_result(core, access, out);
        } else if !self.only_renaming {
            set_local(access, SLOT_ADDITION, ItemStack::EMPTY);
            self.create_result(core, access, out);
        }
        self.set_cost(core, 0);
        set_local(access, SLOT_INPUT, ItemStack::EMPTY);
        self.ctx.push(WorkEffect::AnvilUsed);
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
        super::workstation::clear_container(access, player, out, 2);
    }

    fn data_slots(&self) -> Vec<i32> {
        vec![self.cost]
    }

    fn rename_item(
        &mut self,
        core: &mut MenuCore,
        access: &mut Access<'_>,
        name: &str,
        out: &mut MenuOutput,
    ) -> bool {
        self.set_item_name(core, access, name, out)
    }
}

/// `AnvilMenu` with window id `container_id`.
pub fn new_menu(container_id: i32, ctx: WorkContext) -> Menu {
    let mut slots = Vec::with_capacity(SLOT_COUNT);
    slots.push(Slot::new(Source::Local, 0, SlotKind::Ws(WsRule::Any)));
    slots.push(Slot::new(Source::Local, 1, SlotKind::Ws(WsRule::Any)));
    slots.push(Slot::new(
        Source::Local,
        SLOT_RESULT,
        SlotKind::LevelResult { cost: 0 },
    ));
    for i in 9..36 {
        slots.push(Slot::new(Source::Inventory, i, SlotKind::Plain));
    }
    for i in 0..9 {
        slots.push(Slot::new(Source::Inventory, i, SlotKind::Plain));
    }
    Menu::new(
        MenuCore::new(container_id, slots),
        vec![ItemSlot::Empty; 3],
        Box::new(AnvilMenu::new(ctx)),
    )
}

#[cfg(test)]
mod tests;
