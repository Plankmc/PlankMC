//! The furnace menu (`AbstractFurnaceMenu`; M9b design D30; layout and data package BE, logic
//! package FU): `minecraft:furnace` (14), `minecraft:smoker` (22) and
//! `minecraft:blast_furnace` (10).
//!
//! | Menu slot | Content |
//! |---|---|
//! | 0 | input (the furnace's slot 0) |
//! | 1 | fuel (slot 1): cooking fuel or an empty bucket, one bucket at most ([`SlotKind::FurnaceFuel`]) |
//! | 2 | result (slot 2): take only, in part too ([`SlotKind::FurnaceResult`]) |
//! | 3 .. 30 | main inventory (inventory 9–35) |
//! | 30 .. 39 | hotbar (inventory 0–8) |
//!
//! Data slots ([`SharedData`], the furnace's live keys, refreshed by the application before
//! each operation and broadcast): 0 lit time remaining, 1 lit total, 2 cooking timer, 3
//! cooking total (spike S2). The container slots are the furnace's kind-aware storage
//! (`block_entity::furnace::FurnaceSlots`), so menu writes to slot 0 apply the slot-0 rule; the
//! menu's slot listener reads the lent storage's keys ([`Storage::data_slots`]), so the rule's
//! new timer and total go out with the click's own broadcast.
//!
//! # Quick moves (`quickMoveStack`, GR §1.12)
//!
//! The result goes into the player's slots backwards (hotbar first, from the right) and awards
//! the recipes (`onQuickCraft`); the input and the fuel go into the player's slots forwards; a
//! player stack goes into the input when the furnace's recipe type has a recipe for it (the
//! `furnace_input`, `smoker_input` or `blast_furnace_input` property set), else into the fuel
//! slot when it is cooking fuel, else between the main inventory and the hotbar. A stack that
//! moved is `taken` from its slot (`onTake`: the result's awards, a `setChanged`).
//!
//! # Awards (D26, lead)
//!
//! Taking from the result slot (a click, a swap, a throw, a double click or a quick move)
//! awards the furnace's used recipes to the player's recipe book
//! (`block_entity::furnace::award_used_recipes`): the menu needs [`FurnaceAwards`], the player's
//! book and the furnace's `RecipesUsed` ids, which the application refreshes with the data
//! slots ([`new_menu_with_awards`]). A menu without them ([`new_menu`]) awards nothing.
//!
//! Each such take also counts a pending experience payout in the awards
//! ([`FurnaceAwards::take_payouts`], M10 design D16): the application, which holds the live
//! furnace, pays `RecipesUsed` at the player's feet and clears it
//! (`block_entity::furnace::pop_recipe_experience`; S6: 3 × 0.7 → two orbs of 1).
//!
//! # Recipe-book placement (`handlePlacement`, should)
//!
//! [`handle_placement`]: the recipe-book algorithm over a 1×1 grid (the input), clearing the
//! input and the result into the inventory, with the furnace's input and result counted as
//! available (Paper leaves the fuel out, MC-243057).

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use plank_items::{ItemSlot, ItemStack};

use super::chest::{menu_type_id, storage_slots};
use super::crafting::CraftingContext;
use super::quick_move::move_item_stack_to;
use super::slot::{SlotKind, is_cooking_fuel};
use super::{
    Access, Menu, MenuCore, MenuLogic, MenuOutput, PlayerState, SharedData, Storage, TakeCraft,
};
use crate::block_entity::furnace::award_used_recipes;
use crate::inventory::player::{ItemDrop, PlayerInventory};
use crate::recipe::cooking;
use crate::recipe::model::{RecipeIdx, RecipeType};
use crate::recipe::place::{self, PostPlace};

/// Number of container slots.
pub const SLOTS: usize = 3;
/// Number of data slots.
pub const DATA_SLOTS: usize = 4;
/// Data slot: the lit time remaining.
pub const DATA_LIT_TIME_REMAINING: usize = 0;
/// Data slot: the lit total.
pub const DATA_LIT_TOTAL_TIME: usize = 1;
/// Data slot: the cooking timer.
pub const DATA_COOKING_TIMER: usize = 2;
/// Data slot: the cooking total.
pub const DATA_COOKING_TOTAL_TIME: usize = 3;
/// Menu slot of the input.
pub const INGREDIENT_SLOT: usize = 0;
/// Menu slot of the fuel.
pub const FUEL_SLOT: usize = 1;
/// Menu slot of the result.
pub const RESULT_SLOT: usize = 2;
/// The first menu slot of the main inventory.
const INV_SLOT_START: usize = 3;
/// The first menu slot of the hotbar (the main inventory's end).
const USE_ROW_SLOT_START: usize = 30;
/// The end of the hotbar's menu slots.
const USE_ROW_SLOT_END: usize = 39;

/// What the result slot's awards need (D26, lead): the player's recipe book (window 0's
/// crafting context) and the furnace's `RecipesUsed` ids as the application last refreshed
/// them ([`FurnaceAwards::set_used`], with the data slots before each operation).
#[derive(Debug, Clone)]
pub struct FurnaceAwards {
    book: CraftingContext,
    used: Arc<Mutex<Vec<String>>>,
    /// Result takes whose experience is not paid yet (`awardUsedRecipesAndPopExperience`).
    payouts: Arc<AtomicU32>,
}

impl FurnaceAwards {
    /// Awards into `book`, with no recipe used yet.
    pub fn new(book: CraftingContext) -> Self {
        Self {
            book,
            used: Arc::new(Mutex::new(Vec::new())),
            payouts: Arc::new(AtomicU32::new(0)),
        }
    }

    /// Shows the furnace's `RecipesUsed` ids (`FurnaceLive::used_ids`).
    pub fn set_used(&self, ids: Vec<String>) {
        *self.used.lock().unwrap_or_else(PoisonError::into_inner) = ids;
    }

    /// The `RecipesUsed` ids shown.
    pub fn used(&self) -> Vec<String> {
        self.used
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// `awardUsedRecipesAndPopExperience`: the used recipes become known (their
    /// `recipe_book_add` waits in the book's pending list) and the experience payout is
    /// counted for the application ([`FurnaceAwards::take_payouts`]).
    fn award(&self) -> Vec<RecipeIdx> {
        self.payouts.fetch_add(1, Ordering::Relaxed);
        let used = self.used();
        award_used_recipes(&used, &mut self.book.lock().book)
    }

    /// Remembers a taken result for the `crafted` statistic.
    fn note_result(&self, stack: ItemStack) {
        self.book.lock().book.note_result(stack);
    }

    /// Whether a result was taken since the last call (the experience of the furnace's
    /// `RecipesUsed` is then due, once: the first payout clears the counts).
    pub fn take_payouts(&self) -> bool {
        self.payouts.swap(0, Ordering::Relaxed) > 0
    }
}

/// The furnace menu's rules.
#[derive(Debug)]
pub struct FurnaceMenu {
    menu_type: i32,
    recipe_type: RecipeType,
    data: Arc<SharedData>,
    awards: Option<FurnaceAwards>,
}

impl FurnaceMenu {
    /// `canSmelt`: the furnace's recipe type has a recipe for the stack.
    fn can_smelt(&self, stack: &ItemStack) -> bool {
        cooking::accepts(self.recipe_type, stack)
    }

    /// `FurnaceResultSlot.checkTakeAchievements`.
    fn award(&self) {
        if let Some(awards) = &self.awards {
            awards.award();
        }
    }
}

impl MenuLogic for FurnaceMenu {
    fn menu_type(&self) -> Option<i32> {
        Some(self.menu_type)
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
        // Where the stack goes: (first slot, end, backwards).
        let target = if index == RESULT_SLOT {
            Some((INV_SLOT_START, USE_ROW_SLOT_END, true))
        } else if index == FUEL_SLOT || index == INGREDIENT_SLOT {
            Some((INV_SLOT_START, USE_ROW_SLOT_END, false))
        } else if self.can_smelt(&stack) {
            Some((INGREDIENT_SLOT, FUEL_SLOT, false))
        } else if is_cooking_fuel(&stack) {
            Some((FUEL_SLOT, RESULT_SLOT, false))
        } else if (INV_SLOT_START..USE_ROW_SLOT_START).contains(&index) {
            Some((USE_ROW_SLOT_START, USE_ROW_SLOT_END, false))
        } else if (USE_ROW_SLOT_START..USE_ROW_SLOT_END).contains(&index) {
            Some((INV_SLOT_START, USE_ROW_SLOT_START, false))
        } else {
            None
        };
        if let Some((start, end, backwards)) = target
            && !move_item_stack_to(core, access, out, &mut stack, start, end, backwards)
        {
            return ItemStack::EMPTY;
        }
        if index == RESULT_SLOT {
            // `onQuickCraft(original, count)` for what moved.
            self.award();
        }
        if stack.is_empty() {
            access.put_by_player(&slot, ItemStack::EMPTY, out);
        } else {
            // The stack shrank in place: the slot's `setChanged`, no `setItem`.
            access.put_in_place(&slot, stack.clone());
        }
        if stack.count() == clicked.count() {
            return ItemStack::EMPTY;
        }
        if index == RESULT_SLOT {
            // `onQuickCraft` counts what moved; `onTake` then gets the clicked stack so the
            // count has an item to name even when everything moved.
            access.take_craft = TakeCraft::Quick(clicked.count() - stack.count());
            self.on_take(core, access, index, &clicked, out);
        } else {
            self.on_take(core, access, index, &stack, out);
        }
        clicked
    }

    /// `Slot.onTake`: the result slot awards the furnace's recipes and the `crafted`
    /// statistic by `removeCount` (a removal's taken count, a quick move's moved count, and
    /// nothing for a swap, which sets the slot without removing); every slot then calls its
    /// `setChanged`.
    fn on_take(
        &mut self,
        core: &mut MenuCore,
        access: &mut Access<'_>,
        index: usize,
        taken: &ItemStack,
        _out: &mut MenuOutput,
    ) {
        if index == RESULT_SLOT {
            self.award();
            let count = match std::mem::take(&mut access.take_craft) {
                TakeCraft::Removed | TakeCraft::Asked(_) => taken.count(),
                TakeCraft::Quick(count) => count,
                TakeCraft::Swap(_) => 0,
            };
            if count > 0
                && !taken.is_empty()
                && let Some(awards) = &self.awards
            {
                awards.note_result(taken.copy_with_count(count));
            }
        }
        if let Some(slot) = core.slots.get(index) {
            access.set_changed(slot);
        }
    }

    fn data_slots(&self) -> Vec<i32> {
        self.data.values()
    }

    /// The slot listener: the data slots follow the lent furnace's keys (a click's slot-0
    /// rule goes out with the click's broadcast).
    fn update_derived_slots(&mut self, access: &mut Access<'_>) {
        if let Some(values) = access.external.as_deref().and_then(Storage::data_slots) {
            self.data.set(&values);
        }
    }
}

/// The recipe type a furnace menu type cooks: smoking for `minecraft:smoker`, blasting for
/// `minecraft:blast_furnace`, smelting otherwise.
fn recipe_type_of(menu_type: &str) -> RecipeType {
    match menu_type {
        "minecraft:smoker" => RecipeType::Smoking,
        "minecraft:blast_furnace" => RecipeType::Blasting,
        _ => RecipeType::Smelting,
    }
}

/// The menu (see [`new_menu`]) with `awards` or none.
fn build(
    container_id: i32,
    menu_type: &str,
    data: Arc<SharedData>,
    awards: Option<FurnaceAwards>,
) -> Menu {
    let mut slots = storage_slots(SLOTS, SlotKind::Plain);
    slots[FUEL_SLOT].kind = SlotKind::FurnaceFuel;
    slots[RESULT_SLOT].kind = SlotKind::FurnaceResult;
    Menu::new(
        MenuCore::new(container_id, slots),
        Vec::<ItemSlot>::new(),
        Box::new(FurnaceMenu {
            menu_type: menu_type_id(menu_type).unwrap_or(-1),
            recipe_type: recipe_type_of(menu_type),
            data,
            awards,
        }),
    )
}

/// A furnace menu of `menu_type` (`minecraft:furnace`, `minecraft:smoker` or
/// `minecraft:blast_furnace`) with window id `container_id`, its data slots showing `data`.
/// Taking its result awards nothing (see [`new_menu_with_awards`]).
pub fn new_menu(container_id: i32, menu_type: &str, data: Arc<SharedData>) -> Menu {
    build(container_id, menu_type, data, None)
}

/// [`new_menu`] whose result slot awards the furnace's used recipes through `awards` (the
/// application keeps a clone and refreshes its ids with the data slots).
pub fn new_menu_with_awards(
    container_id: i32,
    menu_type: &str,
    data: Arc<SharedData>,
    awards: FurnaceAwards,
) -> Menu {
    build(container_id, menu_type, data, Some(awards))
}

/// Data slots showing zeros (a menu opened without its block entity's keys).
pub fn empty_data() -> Arc<SharedData> {
    SharedData::new(&[0; DATA_SLOTS])
}

/// Whether `menu` is a furnace menu, and its recipe type.
fn furnace_recipe_type(menu: &Menu) -> Option<RecipeType> {
    let id = menu.logic.menu_type()?;
    [
        "minecraft:furnace",
        "minecraft:smoker",
        "minecraft:blast_furnace",
    ]
    .into_iter()
    .find(|name| menu_type_id(name) == Some(id))
    .map(recipe_type_of)
}

/// `AbstractFurnaceMenu.handlePlacement` (should): places the cooking `recipe` with the
/// recipe-book algorithm into the furnace lent as `storage` (see the module documentation).
/// The furnace's slots are written as vanilla's slots are (`clearGrid`'s two writes of the
/// input and the result, `clearCraftingContent`'s two, then the input placed), each through the
/// storage's `setItem` (the slot-0 rule) and a `setChanged`. Returns `None` when `menu` is not a
/// furnace menu or `recipe` is not of its type; drops go to `out`.
pub fn handle_placement(
    menu: &Menu,
    storage: &mut dyn Storage,
    inventory: &mut PlayerInventory,
    recipe: RecipeIdx,
    use_max_items: bool,
    creative: bool,
    out: &mut MenuOutput,
) -> Option<PostPlace> {
    let ty = furnace_recipe_type(menu)?;
    if cooking::cooking(recipe)?.ty != ty {
        return None;
    }
    // A locked input or result cannot be cleared: nothing happens.
    let read = |index| match storage.get(index) {
        ItemSlot::Empty => Some(ItemStack::EMPTY),
        ItemSlot::Stack(stack) => Some(stack.clone()),
        ItemSlot::Locked(_) => None,
    };
    let (Some(input), Some(result)) = (read(INGREDIENT_SLOT), read(RESULT_SLOT)) else {
        return Some(PostPlace::Nothing);
    };
    let mut slots = [input, result];
    let mut drops = Vec::new();
    let (action, cleared) = place::place_cooking_recipe(
        crate::recipe::manager(),
        recipe,
        &mut slots,
        inventory,
        use_max_items,
        creative,
        &mut drops,
    );
    if cleared {
        for index in [INGREDIENT_SLOT, RESULT_SLOT, INGREDIENT_SLOT, RESULT_SLOT] {
            storage.set(index, ItemSlot::Empty);
            storage.set_changed();
        }
        let [input, _] = slots;
        if !input.is_empty() {
            storage.set(INGREDIENT_SLOT, ItemSlot::from_stack(input));
            storage.set_changed();
        }
    }
    for stack in drops {
        out.push_drop(ItemDrop {
            stack,
            thrown_from_hand: false,
            predicted: false,
        });
    }
    Some(action)
}

#[cfg(test)]
mod tests {
    use plank_items::ItemId;
    use plank_items::hash::HashedStackRef;

    use super::*;
    use crate::block_entity::furnace::{FurnaceLive, FurnaceSlots};
    use crate::container::block_entity::ContainerContents;
    use crate::menu::slot::Source;
    use crate::menu::{Click, ClickInput, MenuPacket, PlayerMenus};
    use crate::recipe::book::RecipeBook;
    use crate::recipe::manager;

    const PLAYER: PlayerState = PlayerState {
        creative: false,
        spectator: false,
        present: true,
        immobile: false,
        levels: 0,
    };

    fn item(name: &str, count: i32) -> ItemStack {
        plank_mojang::testing::install_registries().expect("official server jar");
        ItemStack::of(
            ItemId::from_name(&format!("minecraft:{name}")).expect(name),
            count,
        )
    }

    fn recipe(name: &str) -> RecipeIdx {
        manager().by_id(&format!("minecraft:{name}")).expect(name)
    }

    /// A player with a furnace menu open over a furnace's slots and keys (lent kind-aware, as
    /// the application lends them), with awards into the player's book.
    struct Harness {
        menus: PlayerMenus,
        inv: PlayerInventory,
        contents: ContainerContents,
        keys: FurnaceLive,
        recipe_type: RecipeType,
        data: Arc<SharedData>,
        awards: FurnaceAwards,
        ctx: CraftingContext,
    }

    impl Harness {
        fn new(menu_type: &str) -> Self {
            plank_mojang::testing::install_registries().expect("official server jar");
            let ctx = CraftingContext::new(RecipeBook::new(manager()));
            let awards = FurnaceAwards::new(ctx.clone());
            let data = empty_data();
            let mut h = Self {
                menus: PlayerMenus::new(),
                inv: PlayerInventory::new(),
                contents: ContainerContents::empty(SLOTS),
                keys: FurnaceLive::default(),
                recipe_type: recipe_type_of(menu_type),
                data: Arc::clone(&data),
                awards: awards.clone(),
                ctx,
            };
            let mut out = MenuOutput::default();
            h.menus.send_all_data(&mut h.inv, None, &mut out);
            let id = h.menus.next_container_id();
            let menu = new_menu_with_awards(id, menu_type, data, awards);
            h.menus.set_open(menu, &mut h.inv, None, &PLAYER, &mut out);
            h.send_all();
            h
        }

        /// The application's refresh before each operation: data slots and used recipes.
        fn refresh(&self) {
            self.data.set(&self.keys.data_slots());
            self.awards.set_used(self.keys.used_ids());
        }

        fn send_all(&mut self) -> Vec<MenuPacket> {
            self.refresh();
            let mut out = MenuOutput::default();
            let mut storage = FurnaceSlots {
                contents: &mut self.contents,
                keys: &mut self.keys,
                recipe_type: self.recipe_type,
            };
            self.menus
                .send_all_data(&mut self.inv, Some(&mut storage), &mut out);
            out.packets
        }

        fn broadcast(&mut self) -> Vec<MenuPacket> {
            self.refresh();
            let mut out = MenuOutput::default();
            let mut storage = FurnaceSlots {
                contents: &mut self.contents,
                keys: &mut self.keys,
                recipe_type: self.recipe_type,
            };
            self.menus
                .broadcast_changes(&mut self.inv, Some(&mut storage), &mut out);
            out.packets
        }

        fn click(&mut self, slot: i32, button: i32, input: ClickInput) -> Vec<MenuPacket> {
            self.refresh();
            let menu = self.menus.container_menu();
            let click = Click {
                container_id: menu.container_id(),
                state_id: menu.core.state_id(),
                slot,
                button,
                input,
                changed: Vec::new(),
                carried: HashedStackRef::default(),
            };
            let mut out = MenuOutput::default();
            let mut storage = FurnaceSlots {
                contents: &mut self.contents,
                keys: &mut self.keys,
                recipe_type: self.recipe_type,
            };
            self.menus.handle_click(
                &click,
                &mut self.inv,
                Some(&mut storage),
                &PLAYER,
                true,
                &mut crate::loot::random::LegacyRandom::new(0),
                &mut out,
            );
            out.packets
        }

        fn place(&mut self, recipe: RecipeIdx, use_max_items: bool) -> Option<PostPlace> {
            let mut out = MenuOutput::default();
            let mut storage = FurnaceSlots {
                contents: &mut self.contents,
                keys: &mut self.keys,
                recipe_type: self.recipe_type,
            };
            let menu = self.menus.open_menu().unwrap();
            handle_placement(
                menu,
                &mut storage,
                &mut self.inv,
                recipe,
                use_max_items,
                false,
                &mut out,
            )
        }

        fn set(&mut self, index: usize, stack: ItemStack) {
            self.contents.set(index, ItemSlot::from_stack(stack));
            self.contents.take_changes();
        }

        fn slot(&self, index: usize) -> ItemStack {
            self.contents
                .get(index)
                .stack()
                .cloned()
                .unwrap_or_default()
        }

        fn inv(&self, index: usize) -> ItemStack {
            self.inv.stack(index).unwrap()
        }

        fn carry(&mut self, stack: ItemStack) {
            self.menus.open_menu_mut().unwrap().core.carried = stack;
        }

        fn carried(&self) -> ItemStack {
            self.menus.container_menu().core.carried.clone()
        }

        fn pending(&self) -> Vec<RecipeIdx> {
            self.ctx.lock().book.take_pending()
        }
    }

    fn data_packets(packets: &[MenuPacket]) -> Vec<(i16, i16)> {
        packets
            .iter()
            .filter_map(|p| match p {
                MenuPacket::SetData { id, value, .. } => Some((*id, *value)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn layout_types_and_data_slots() {
        for name in [
            "minecraft:furnace",
            "minecraft:smoker",
            "minecraft:blast_furnace",
        ] {
            let data = SharedData::new(&[1600, 1600, 1, 200]);
            let menu = new_menu(3, name, Arc::clone(&data));
            assert_eq!(
                menu.logic.menu_type(),
                crate::menu::chest::menu_type_id(name),
                "{name}"
            );
            // 26.3's menu ids, from the 26.3 registry.
            let menu_26_3 = plank_data::registry::static_registry_for(
                plank_data::GameVersion::V26_3,
                "minecraft:menu",
            )
            .unwrap();
            let expected_26_3 = match name {
                "minecraft:furnace" => 14,
                "minecraft:smoker" => 22,
                "minecraft:blast_furnace" => 10,
                other => panic!("{other}"),
            };
            assert_eq!(menu_26_3.id_of(name), Some(expected_26_3), "{name}");
            assert_eq!(menu.core.slots.len(), 39);
            for (i, slot) in menu.core.slots.iter().take(SLOTS).enumerate() {
                assert_eq!((slot.source, slot.index), (Source::External, i));
            }
            let kinds: Vec<SlotKind> = menu.core.slots[..SLOTS].iter().map(|s| s.kind).collect();
            assert_eq!(
                kinds,
                [
                    SlotKind::Plain,
                    SlotKind::FurnaceFuel,
                    SlotKind::FurnaceResult
                ]
            );
            assert_eq!(
                (menu.core.slots[3].source, menu.core.slots[3].index),
                (Source::Inventory, 9)
            );
            assert_eq!(menu.logic.data_slots(), vec![1600, 1600, 1, 200]);
            data.set(&[0, 1600, 2, 200]);
            assert_eq!(menu.logic.data_slots(), vec![0, 1600, 2, 200]);
            assert_eq!(furnace_recipe_type(&menu), Some(recipe_type_of(name)));
        }
        assert_eq!(empty_data().values(), vec![0; DATA_SLOTS]);
    }

    /// GR §1.12 "Menus": a player stack goes to the input when the furnace's type cooks it,
    /// else to the fuel slot when it is fuel, else between the main inventory and the hotbar;
    /// the input and the fuel go to the player forwards, the result backwards with its award.
    #[test]
    fn menu_slots_quick_move() {
        let mut h = Harness::new("minecraft:furnace");
        h.inv.set_stack(9, item("iron_ore", 10));
        h.inv.set_stack(10, item("coal", 5));
        h.inv.set_stack(11, item("oak_log", 3));
        h.inv.set_stack(12, item("dirt", 7));
        h.inv.set_stack(0, item("dirt", 2));
        h.send_all();
        h.contents.take_changes();
        // Ore (menu slot 3) into the input: the slot-0 rule sets the total. Three
        // `setChanged`: the input's `setItem`, `Slot.set`'s and the empty-slot pass's own.
        h.click(3, 0, ClickInput::QuickMove);
        assert_eq!(h.slot(0), item("iron_ore", 10));
        assert!(h.inv(9).is_empty());
        assert_eq!(h.keys.cooking_total_time, 200);
        assert_eq!(h.contents.take_changes(), 3);
        // Coal into the fuel slot: two (the fuel's `setItem` counts nothing).
        h.click(4, 0, ClickInput::QuickMove);
        assert_eq!(h.slot(1), item("coal", 5));
        assert_eq!(h.contents.take_changes(), 2);
        // Logs cook (charcoal) before they burn: the full input refuses them, the fuel slot is
        // not tried.
        h.click(5, 0, ClickInput::QuickMove);
        assert_eq!(h.inv(11), item("oak_log", 3));
        assert_eq!(h.slot(1), item("coal", 5));
        // Dirt: main inventory → hotbar (merging first), hotbar → main inventory.
        h.click(6, 0, ClickInput::QuickMove);
        assert_eq!(h.inv(0), item("dirt", 9));
        assert!(h.inv(12).is_empty());
        h.click(30, 0, ClickInput::QuickMove);
        assert_eq!(h.inv(9), item("dirt", 9));
        assert!(h.inv(0).is_empty());
        // The input goes to the player forwards: the first empty main slot.
        h.click(0, 0, ClickInput::QuickMove);
        assert_eq!(h.inv(10), item("iron_ore", 10));
        assert!(h.slot(0).is_empty());
        assert_eq!(h.keys.cooking_total_time, 200);
        // The result goes backwards (hotbar from the right) and awards the used recipes.
        h.set(2, item("iron_ingot", 3));
        h.keys
            .count_recipe("minecraft:iron_ingot_from_smelting_iron_ore");
        h.click(2, 0, ClickInput::QuickMove);
        assert_eq!(h.inv(8), item("iron_ingot", 3));
        assert!(h.slot(2).is_empty());
        assert_eq!(h.pending(), [recipe("iron_ingot_from_smelting_iron_ore")]);
        // A smoker's input takes food only: ore goes between inventory and hotbar there.
        let mut s = Harness::new("minecraft:smoker");
        s.inv.set_stack(9, item("iron_ore", 1));
        s.inv.set_stack(10, item("beef", 2));
        s.click(3, 0, ClickInput::QuickMove);
        assert!(s.slot(0).is_empty());
        assert_eq!(s.inv(0), item("iron_ore", 1));
        s.click(4, 0, ClickInput::QuickMove);
        assert_eq!(s.slot(0), item("beef", 2));
    }

    /// D30: the fuel slot takes cooking fuel or an empty bucket, one bucket at most; a quick
    /// move never puts a bucket there (it is no cooking fuel).
    #[test]
    fn fuel_slot_one_bucket() {
        let mut h = Harness::new("minecraft:furnace");
        h.carry(item("bucket", 16));
        h.click(1, 0, ClickInput::Pickup);
        assert_eq!(h.slot(1), item("bucket", 1));
        assert_eq!(h.carried(), item("bucket", 15));
        // The slot holds its one bucket: nothing more goes in.
        h.click(1, 0, ClickInput::Pickup);
        assert_eq!(h.slot(1), item("bucket", 1));
        assert_eq!(h.carried(), item("bucket", 15));
        // Not fuel: refused. Fuel: a full stack.
        h.set(1, ItemStack::EMPTY);
        h.carry(item("iron_ore", 5));
        h.click(1, 0, ClickInput::Pickup);
        assert!(h.slot(1).is_empty());
        assert_eq!(h.carried(), item("iron_ore", 5));
        h.carry(item("coal", 64));
        h.click(1, 0, ClickInput::Pickup);
        assert_eq!(h.slot(1), item("coal", 64));
        assert!(h.carried().is_empty());
        // A bucket shift-clicked from the main inventory goes to the hotbar.
        h.set(1, ItemStack::EMPTY);
        h.inv.set_stack(9, item("bucket", 1));
        h.click(3, 0, ClickInput::QuickMove);
        assert!(h.slot(1).is_empty());
        assert_eq!(h.inv(0), item("bucket", 1));
        // Nothing can be put into the result.
        h.carry(item("iron_ingot", 1));
        h.click(2, 0, ClickInput::Pickup);
        assert!(h.slot(2).is_empty());
    }

    /// D30, S2: data slots 0 lit time remaining, 1 lit total, 2 timer, 3 total; opening sends
    /// all four after the content; afterwards only changed slots, in index order, after the
    /// slot updates; a click's slot-0 rule shows in its own broadcast; values are shorts on
    /// the wire.
    #[test]
    fn data_slot_values() {
        let mut h = Harness::new("minecraft:furnace");
        h.keys = FurnaceLive {
            lit_time_remaining: 1595,
            lit_total_time: 1600,
            cooking_timer: 5,
            cooking_total_time: 200,
            ..FurnaceLive::default()
        };
        h.set(0, item("iron_ore", 1));
        let packets = h.send_all();
        assert!(matches!(packets[0], MenuPacket::SetContent { .. }));
        assert_eq!(
            data_packets(&packets),
            [(0, 1595), (1, 1600), (2, 5), (3, 200)]
        );
        // A tick: lit −1, timer +1.
        h.keys.lit_time_remaining -= 1;
        h.keys.cooking_timer += 1;
        assert_eq!(data_packets(&h.broadcast()), [(0, 1594), (2, 6)]);
        assert!(h.broadcast().is_empty());
        // A slot written between ticks goes out first, then the data slots.
        h.set(2, item("iron_ingot", 1));
        h.keys.cooking_timer = 0;
        let packets = h.broadcast();
        assert!(matches!(packets[0], MenuPacket::SetSlot { slot: 2, .. }));
        assert_eq!(data_packets(&packets), [(2, 0)]);
        // Sand put into the input by a click: the rule's timer and total in the click's own
        // broadcast (the slot listener reads the lent keys).
        h.keys.cooking_timer = 40;
        h.broadcast();
        h.set(0, ItemStack::EMPTY);
        h.broadcast();
        h.carry(item("sand", 1));
        let packets = h.click(0, 0, ClickInput::Pickup);
        assert_eq!(h.slot(0), item("sand", 1));
        assert_eq!(data_packets(&packets), [(2, 0)]);
        assert_eq!(h.keys.data_slots(), [1594, 1600, 0, 200]);
        // Shorts on the wire, truncated like vanilla's.
        h.keys.lit_total_time = 40_000;
        assert_eq!(data_packets(&h.broadcast()), [(1, -25_536)]);
    }

    /// D26 (lead): taking from the result slot, in part too, awards every cooking recipe of
    /// `RecipesUsed` to the player's book and keeps the counts; taking the input awards
    /// nothing.
    #[test]
    fn recipes_used_kept_awarded_on_take() {
        let mut h = Harness::new("minecraft:furnace");
        h.set(2, item("iron_ingot", 3));
        h.keys.recipes_used = vec![
            ("minecraft:iron_ingot_from_smelting_iron_ore".to_owned(), 3),
            ("minecraft:stick".to_owned(), 1),
        ];
        let used = h.keys.recipes_used.clone();
        // A right click takes half: the furnace's result is no all-or-nothing slot.
        h.click(2, 1, ClickInput::Pickup);
        assert_eq!(h.carried(), item("iron_ingot", 2));
        assert_eq!(h.slot(2), item("iron_ingot", 1));
        let iron = recipe("iron_ingot_from_smelting_iron_ore");
        assert_eq!(h.pending(), [iron]);
        assert!(h.ctx.lock().book.contains(iron));
        assert_eq!(h.keys.recipes_used, used);
        // Taking the rest onto the carried ingots awards again; nothing new to announce.
        h.click(2, 0, ClickInput::Pickup);
        assert_eq!(h.carried(), item("iron_ingot", 3));
        assert!(h.slot(2).is_empty());
        assert!(h.pending().is_empty());
        assert_eq!(h.keys.recipes_used, used);
        // Swapping the result into the hotbar awards too (a fresh book).
        let mut t = Harness::new("minecraft:smoker");
        t.set(2, item("cooked_beef", 2));
        t.keys.count_recipe("minecraft:cooked_beef_from_smoking");
        t.click(2, 0, ClickInput::Swap);
        assert_eq!(t.inv(0), item("cooked_beef", 2));
        assert_eq!(t.pending(), [recipe("cooked_beef_from_smoking")]);
        // Taking from the input awards nothing.
        let mut u = Harness::new("minecraft:furnace");
        u.set(0, item("iron_ore", 1));
        u.keys
            .count_recipe("minecraft:iron_ingot_from_smelting_iron_ore");
        u.click(0, 0, ClickInput::Pickup);
        assert_eq!(u.carried(), item("iron_ore", 1));
        assert!(u.pending().is_empty());
    }

    /// `FurnaceResultSlot.checkTakeAchievements` awards `crafted` by `removeCount`: the
    /// amount a pickup/throw removed, the amount a quick move moved (`onQuickCraft`), and
    /// nothing for a swap (no `onSwapCraft` override, the slot is set, not removed).
    #[test]
    fn taking_the_result_notes_the_crafted_count() {
        let mut h = Harness::new("minecraft:furnace");
        let results = |h: &Harness| h.ctx.lock().book.take_pending_results();
        h.set(2, item("iron_ingot", 3));
        // A right click takes half.
        h.click(2, 1, ClickInput::Pickup);
        assert_eq!(results(&h), [item("iron_ingot", 2)]);
        h.click(2, 0, ClickInput::Pickup);
        assert_eq!(results(&h), [item("iron_ingot", 1)]);
        // A quick move counts what moved.
        h.set(2, item("iron_ingot", 3));
        h.click(2, 0, ClickInput::QuickMove);
        assert_eq!(h.inv(8), item("iron_ingot", 3));
        assert_eq!(results(&h), [item("iron_ingot", 3)]);
        // A swap into an empty hotbar slot awards no crafted count.
        h.set(2, item("iron_ingot", 2));
        h.click(2, 0, ClickInput::Swap);
        assert_eq!(h.inv(0), item("iron_ingot", 2));
        assert!(results(&h).is_empty());
        // A throw counts what was thrown (with an empty cursor, as `THROW` requires).
        h.carry(ItemStack::EMPTY);
        h.set(2, item("iron_ingot", 4));
        h.click(2, 0, ClickInput::Throw);
        assert_eq!(results(&h), [item("iron_ingot", 1)]);
    }

    /// D16 (S6): every result take counts one payout, read once; the payout itself
    /// (`recipe_experience`, with the level random) gives 3 × 0.7 as 2 plus the 0.1 chance,
    /// and the live counts are cleared by whoever pays them.
    #[test]
    fn furnace_take_pays_and_clears() {
        use crate::block_entity::furnace::recipe_experience;
        use crate::loot::random::LegacyRandom;

        let mut h = Harness::new("minecraft:furnace");
        h.set(2, item("iron_ingot", 3));
        h.keys
            .recipes_used
            .push(("minecraft:iron_ingot_from_smelting_raw_iron".to_owned(), 3));
        assert!(!h.awards.take_payouts());
        h.click(2, 1, ClickInput::Pickup);
        h.click(2, 0, ClickInput::Pickup);
        assert!(h.awards.take_payouts(), "two takes, one payout due");
        assert!(!h.awards.take_payouts());
        // A quick move of the result counts too; the input does not.
        h.set(2, item("iron_ingot", 1));
        h.click(2, 0, ClickInput::QuickMove);
        assert!(h.awards.take_payouts());
        h.set(0, item("raw_iron", 1));
        h.click(0, 0, ClickInput::QuickMove);
        assert!(!h.awards.take_payouts());
        // The amounts: floor(3 × 0.7) = 2, one more when the float falls below 0.1.
        let used = h.keys.take_recipes_used();
        assert!(h.keys.recipes_used.is_empty());
        let mut seen = std::collections::BTreeSet::new();
        let mut random = LegacyRandom::new(7);
        for _ in 0..200 {
            let amounts = recipe_experience(&used, &mut random);
            assert_eq!(amounts.len(), 1);
            seen.insert(amounts[0]);
        }
        assert_eq!(seen.into_iter().collect::<Vec<_>>(), [2, 3]);
        // 10 × 0.7 = 7 exactly: no draw. Unknown and non-cooking ids pay nothing.
        let ten = vec![
            ("minecraft:iron_ingot_from_smelting_raw_iron".to_owned(), 10),
            ("minecraft:stick".to_owned(), 4),
            ("minecraft:no_such_recipe".to_owned(), 4),
        ];
        assert_eq!(recipe_experience(&ten, &mut LegacyRandom::new(1)), [7]);
    }

    /// D26 (should): the recipe book places the recipe's ingredient into the input (one more
    /// craft each click, or as many as possible), clearing the input and the result into the
    /// inventory; without the ingredient a ghost recipe after clearing; recipes of another
    /// type are refused. Every placement resets the timer (the input is set again).
    #[test]
    fn furnace_book_place() {
        let mut h = Harness::new("minecraft:furnace");
        let iron = recipe("iron_ingot_from_smelting_iron_ore");
        h.inv.set_stack(0, item("iron_ore", 5));
        assert_eq!(h.place(iron, false), Some(PostPlace::Nothing));
        assert_eq!(h.slot(0), item("iron_ore", 1));
        assert_eq!(h.inv(0), item("iron_ore", 4));
        assert_eq!(h.keys.cooking_total_time, 200);
        // Again: one more (the input goes back first, then two move in); the timer resets.
        h.keys.cooking_timer = 50;
        assert_eq!(h.place(iron, false), Some(PostPlace::Nothing));
        assert_eq!(h.slot(0), item("iron_ore", 2));
        assert_eq!(h.inv(0), item("iron_ore", 3));
        assert_eq!(h.keys.cooking_timer, 0);
        // As many as possible: all five.
        assert_eq!(h.place(iron, true), Some(PostPlace::Nothing));
        assert_eq!(h.slot(0), item("iron_ore", 5));
        assert!(h.inv(0).is_empty());
        // One more than the inventory and the input hold: nothing changes.
        h.set(2, item("iron_ingot", 2));
        assert_eq!(h.place(iron, false), Some(PostPlace::Nothing));
        assert_eq!(h.slot(0), item("iron_ore", 5));
        assert_eq!(h.slot(2), item("iron_ingot", 2));
        // Another recipe clears the input and the result into the inventory first.
        h.inv.set_stack(1, item("sand", 1));
        assert_eq!(h.place(recipe("glass"), false), Some(PostPlace::Nothing));
        assert_eq!(h.slot(0), item("sand", 1));
        assert!(h.slot(2).is_empty());
        assert_eq!(h.inv(0), item("iron_ore", 5));
        assert_eq!(h.inv(2), item("iron_ingot", 2));
        // Without the ingredient: cleared, then a ghost recipe.
        assert_eq!(
            h.place(recipe("cooked_beef"), false),
            Some(PostPlace::PlaceGhostRecipe)
        );
        assert!(h.slot(0).is_empty());
        assert_eq!(h.inv(1), item("sand", 1));
        // A blasting or a crafting recipe on a furnace: refused.
        assert_eq!(
            h.place(recipe("iron_ingot_from_blasting_iron_ore"), false),
            None
        );
        assert_eq!(h.place(recipe("stick"), false), None);
        // The fuel is no ingredient source (Paper, MC-243057): logs in the fuel slot are not
        // counted for charcoal, and stay.
        h.set(1, item("oak_log", 4));
        assert_eq!(
            h.place(recipe("charcoal"), false),
            Some(PostPlace::PlaceGhostRecipe)
        );
        assert_eq!(h.slot(1), item("oak_log", 4));
    }
}
