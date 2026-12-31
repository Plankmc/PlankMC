//! The enchanting table menu (`EnchantmentMenu`, menu type `minecraft:enchantment`).
//!
//! | Menu slot | Content |
//! |---|---|
//! | 0 | the item (local 0, one item at most) |
//! | 1 | lapis lazuli (local 1) |
//! | 2 .. 29 | main inventory (9-35) |
//! | 29 .. 38 | hotbar (0-8) |
//!
//! Ten data slots: the three costs, the enchantment seed, the three enchantment clues (registry
//! ids) and the three level clues. Whenever the item slot or the lapis slot is written, the
//! offers are computed again ([`MenuLogic::slots_changed`]): the bookshelf count the
//! application refreshed ([`WorkContext`]), the menu's random seeded with the seed, the three
//! costs, and for every affordable button the enchantment list of
//! `EnchantmentHelper.selectEnchantment` seeded with `seed + button` and its clue.
//!
//! A button click ([`MenuLogic::click_button`]) spends `button + 1` levels and lapis (not in
//! creative mode), enchants the item with the list its button shows (a book becomes an
//! enchanted book), gives the player a new seed and recomputes the offers.

use std::sync::OnceLock;

use plank_items::{ComponentType, ComponentValue, ItemId, ItemSlot, ItemStack};

use super::chest::menu_type_id;
use super::quick_move::move_item_stack_to;
use super::slot::{Slot, SlotKind, Source, WsRule};
use super::workstation::{
    Pitch, WorkContext, WorkEffect, clear_container, is_item, local_stack, set_local,
    upgrade_enchantment,
};
use super::{Access, Menu, MenuCore, MenuLogic, MenuOutput, PlayerState};
use crate::loot::random::LegacyRandom;
use crate::util::java_random::JavaRandom;
use crate::village::trade_tables::data::{TagRegistry, TagSet, TagSetValue};
use crate::village::trade_tables::enchant::{EnchantmentInstance, select_enchantment};

/// The item slot.
pub const SLOT_ITEM: usize = 0;
/// The lapis slot.
pub const SLOT_LAPIS: usize = 1;
/// The menu's slot count.
pub const SLOT_COUNT: usize = 38;

/// The `minecraft:enchantment` menu id.
pub fn enchanting_menu_type() -> Option<i32> {
    menu_type_id("minecraft:enchantment")
}

/// `EnchantingTableBlock.BOOKSHELF_OFFSETS`: the ring of positions at distance 2 on the
/// table's level and the one above.
pub fn bookshelf_offsets() -> impl Iterator<Item = (i32, i32, i32)> {
    (-2_i32..=2).flat_map(|dx| {
        (0..=1).flat_map(move |dy| {
            (-2_i32..=2)
                .filter_map(move |dz| (dx.abs() == 2 || dz.abs() == 2).then_some((dx, dy, dz)))
        })
    })
}

/// The number of valid bookshelves around a table: `isValidBookShelf` for every offset, with
/// `state_at(dx, dy, dz)` the block state at that offset from the table. A bookshelf counts
/// when the block halfway to it (same height) lets the power through.
pub fn count_bookshelves(state_at: &dyn Fn(i32, i32, i32) -> u16) -> i32 {
    let mut count = 0;
    for (dx, dy, dz) in bookshelf_offsets() {
        if crate::blocks::families::state::in_static_tag(
            state_at(dx, dy, dz),
            "minecraft:enchantment_power_provider",
        ) && crate::blocks::families::state::in_static_tag(
            // Java's integer division truncates towards zero.
            state_at(dx / 2, dy, dz / 2),
            "minecraft:enchantment_power_transmitter",
        ) {
            count += 1;
        }
    }
    count
}

/// `EnchantmentHelper.getEnchantmentCost` for button `slot` (0-2): draws two numbers from
/// `random`.
pub fn enchantment_cost(
    random: &mut JavaRandom,
    slot: usize,
    bookcases: i32,
    enchantable: bool,
) -> i32 {
    if !enchantable {
        return 0;
    }
    let bookcases = bookcases.min(15);
    let selected = random.next_int(8) + 1 + (bookcases >> 1) + random.next_int(bookcases + 1);
    match slot {
        0 => (selected / 3).max(1),
        1 => selected * 2 / 3 + 1,
        _ => selected.max(bookcases * 2),
    }
}

/// The enchanting table's candidate enchantments: `#minecraft:in_enchanting_table`.
fn in_enchanting_table() -> &'static TagSet {
    static SET: OnceLock<TagSet> = OnceLock::new();
    SET.get_or_init(|| TagSet {
        registry: TagRegistry::Enchantment,
        value: TagSetValue::Tag("minecraft:in_enchanting_table".to_owned()),
    })
}

/// `ItemStack.isEnchantable`: an `enchantable` component and no enchantments.
pub fn is_enchantable(stack: &ItemStack) -> bool {
    stack.has(ComponentType::ENCHANTABLE)
        && matches!(
            stack.get(ComponentType::ENCHANTMENTS),
            Some(ComponentValue::Enchantments(levels)) if levels.levels.is_empty()
        )
}

fn enchantability(stack: &ItemStack) -> i32 {
    match stack.get(ComponentType::ENCHANTABLE) {
        Some(ComponentValue::Enchantable(enchantable)) => enchantable.value,
        _ => 0,
    }
}

/// `getEnchantmentList` with the menu's `random` already seeded: the selection, then a random
/// one removed from an enchanted book's list of two or more.
fn list_with(random: &mut LegacyRandom, stack: &ItemStack, cost: i32) -> Vec<EnchantmentInstance> {
    use crate::loot::random::RandomSource;
    let mut list = select_enchantment(
        random,
        stack.item().name(),
        enchantability(stack),
        cost,
        Some(in_enchanting_table()),
    );
    if is_item(stack, "minecraft:book") && list.len() > 1 {
        let index = random.next_int_bounded(i32::try_from(list.len()).unwrap_or(1));
        list.remove(usize::try_from(index).unwrap_or(0));
    }
    list
}

/// The menu's `random` seeded for button `slot`: `setSeed(seed + slot)`.
fn seeded(seed: i32, slot: usize) -> LegacyRandom {
    LegacyRandom::new(i64::from(
        seed.wrapping_add(i32::try_from(slot).unwrap_or(0)),
    ))
}

/// `getEnchantmentList`: the enchantments button `slot` would apply to `stack` with the
/// player's `seed`.
pub fn enchantment_list(
    stack: &ItemStack,
    seed: i32,
    slot: usize,
    cost: i32,
) -> Vec<EnchantmentInstance> {
    list_with(&mut seeded(seed, slot), stack, cost)
}

/// What the table offers for an item: the three costs (0: no offer), the clue enchantment
/// (registry id, -1 for none) and the clue level of each button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Offers {
    /// The levels each button costs.
    pub costs: [i32; 3],
    /// The `enchant_clue` ids.
    pub enchant_clue: [i32; 3],
    /// The `level_clue` values.
    pub level_clue: [i32; 3],
}

impl Offers {
    /// No offers.
    pub const NONE: Self = Self {
        costs: [0; 3],
        enchant_clue: [-1; 3],
        level_clue: [-1; 3],
    };
}

/// `slotsChanged` of the enchanting slots: the offers for `stack` with the player's `seed` and
/// `bookcases` valid bookshelves.
pub fn offers(stack: &ItemStack, seed: i32, bookcases: i32) -> Offers {
    use crate::loot::random::RandomSource;
    if stack.is_empty() || !is_enchantable(stack) {
        return Offers::NONE;
    }
    let mut result = Offers::NONE;
    let mut random = JavaRandom::new(i64::from(seed));
    for (slot, cost) in result.costs.iter_mut().enumerate() {
        *cost = enchantment_cost(&mut random, slot, bookcases, true);
        if *cost < i32::try_from(slot).unwrap_or(0) + 1 {
            *cost = 0;
        }
    }
    for slot in 0..3 {
        if result.costs[slot] <= 0 {
            continue;
        }
        // The clue pick continues the stream `getEnchantmentList` used.
        let mut random = seeded(seed, slot);
        let list = list_with(&mut random, stack, result.costs[slot]);
        if list.is_empty() {
            continue;
        }
        let bound = i32::try_from(list.len()).unwrap_or(1);
        let index = usize::try_from(random.next_int_bounded(bound))
            .unwrap_or(0)
            .min(list.len() - 1);
        let (id, level) = list[index];
        result.enchant_clue[slot] = i32::try_from(id).unwrap_or(-1);
        result.level_clue[slot] = level;
    }
    result
}

/// The enchanting table's rules.
#[derive(Debug)]
pub struct EnchantmentMenu {
    ctx: WorkContext,
    seed: i32,
    costs: [i32; 3],
    enchant_clue: [i32; 3],
    level_clue: [i32; 3],
}

impl EnchantmentMenu {
    /// An enchanting menu's rules for a player with enchantment seed `seed`.
    pub fn new(ctx: WorkContext, seed: i32) -> Self {
        Self {
            ctx,
            seed,
            costs: [0; 3],
            enchant_clue: [-1; 3],
            level_clue: [-1; 3],
        }
    }

    /// The three costs the buttons show.
    pub const fn costs(&self) -> [i32; 3] {
        self.costs
    }

    /// `slotsChanged` of the enchanting slots: the offers.
    pub fn compute_offers(&mut self, access: &Access<'_>) {
        let bookcases = self.ctx.lock().bookshelves;
        let offers = offers(&local_stack(access, SLOT_ITEM), self.seed, bookcases);
        self.costs = offers.costs;
        self.enchant_clue = offers.enchant_clue;
        self.level_clue = offers.level_clue;
    }
}

impl MenuLogic for EnchantmentMenu {
    fn menu_type(&self) -> Option<i32> {
        enchanting_menu_type()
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
        if index == SLOT_ITEM || index == SLOT_LAPIS {
            if !move_item_stack_to(core, access, out, &mut stack, 2, 38, true) {
                return ItemStack::EMPTY;
            }
        } else if is_item(&stack, "minecraft:lapis_lazuli") {
            if !move_item_stack_to(core, access, out, &mut stack, 1, 2, true) {
                return ItemStack::EMPTY;
            }
        } else {
            let item_slot = core.slots[SLOT_ITEM];
            let occupied = access.stack(&item_slot).is_none_or(|s| !s.is_empty());
            if occupied || !item_slot.may_place(&stack) {
                return ItemStack::EMPTY;
            }
            let single = stack.copy_with_count(1);
            stack.shrink(1);
            access.put_by_player(&item_slot, single, out);
        }
        if stack.is_empty() {
            access.put_by_player(&slot, ItemStack::EMPTY, out);
        } else {
            access.put_in_place(&slot, stack.clone());
        }
        if stack.count() == clicked.count() {
            return ItemStack::EMPTY;
        }
        self.on_take(core, access, index, &stack, out);
        clicked
    }

    fn slots_changed(
        &mut self,
        _core: &mut MenuCore,
        access: &mut Access<'_>,
        _out: &mut MenuOutput,
    ) {
        self.compute_offers(access);
    }

    fn click_button(
        &mut self,
        _core: &mut MenuCore,
        access: &mut Access<'_>,
        _player: &PlayerState,
        button: i32,
        out: &mut MenuOutput,
    ) -> bool {
        let Ok(slot) = usize::try_from(button) else {
            return false;
        };
        if slot >= 3 {
            return false;
        }
        let (levels, creative) = {
            let shared = self.ctx.lock();
            (shared.levels, shared.creative)
        };
        let stack = local_stack(access, SLOT_ITEM);
        let mut currency = local_stack(access, SLOT_LAPIS);
        let cost = i32::try_from(slot).unwrap_or(0) + 1;
        if (currency.is_empty() || currency.count() < cost) && !creative {
            return false;
        }
        if self.costs[slot] <= 0
            || stack.is_empty()
            || ((levels < cost || levels < self.costs[slot]) && !creative)
        {
            return false;
        }
        let list = enchantment_list(&stack, self.seed, slot, self.costs[slot]);
        if list.is_empty() {
            // Vanilla accepts the click and does nothing.
            return true;
        }
        let new_seed = self.ctx.next_int();
        self.ctx.push(WorkEffect::EnchantPerformed {
            levels: cost,
            seed: new_seed,
        });
        let mut enchanted = stack;
        if is_item(&enchanted, "minecraft:book")
            && let Some(book) = ItemId::from_name("minecraft:enchanted_book")
        {
            enchanted = ItemStack::new(book, enchanted.count(), enchanted.patch().clone());
        }
        for (id, level) in list {
            upgrade_enchantment(&mut enchanted, id, level);
        }
        out.awards.push(crate::menu::MenuAward::EnchantedItem {
            at: out.packets.len(),
            item: enchanted.clone(),
            levels: cost,
        });
        set_local(access, SLOT_ITEM, enchanted);
        if !creative {
            currency.shrink(cost);
            set_local(access, SLOT_LAPIS, currency);
        }
        self.seed = new_seed;
        self.compute_offers(access);
        self.ctx.push(WorkEffect::Sound {
            name: "minecraft:block.enchantment_table.use",
            volume: 1.0,
            pitch: Pitch::EnchantRandom,
        });
        true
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

    fn data_slots(&self) -> Vec<i32> {
        let mut data = Vec::with_capacity(10);
        data.extend(self.costs);
        data.push(self.seed);
        data.extend(self.enchant_clue);
        data.extend(self.level_clue);
        data
    }
}

/// `EnchantmentMenu` with window id `container_id` for a player with enchantment seed `seed`.
pub fn new_menu(container_id: i32, ctx: WorkContext, seed: i32) -> Menu {
    let mut slots = Vec::with_capacity(SLOT_COUNT);
    slots.push(Slot::new(
        Source::Local,
        SLOT_ITEM,
        SlotKind::Ws(WsRule::EnchantTarget),
    ));
    slots.push(Slot::new(
        Source::Local,
        SLOT_LAPIS,
        SlotKind::Ws(WsRule::Lapis),
    ));
    for i in 9..36 {
        slots.push(Slot::new(Source::Inventory, i, SlotKind::Plain));
    }
    for i in 0..9 {
        slots.push(Slot::new(Source::Inventory, i, SlotKind::Plain));
    }
    Menu::new(
        MenuCore::new(container_id, slots),
        vec![ItemSlot::Empty; 2],
        Box::new(EnchantmentMenu::new(ctx, seed)),
    )
}

#[cfg(test)]
mod tests;
