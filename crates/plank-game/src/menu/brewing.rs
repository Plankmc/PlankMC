//! The brewing stand menu (`BrewingStandMenu`, `minecraft:brewing_stand` (11); M9b design D30;
//! layout and data package BE, logic package BR).
//!
//! | Menu slot | Content |
//! |---|---|
//! | 0 .. 3 | the three bottles (the stand's slots 0–2): potion inputs, one item each |
//! | 3 | reagent (slot 3): brewing reagents |
//! | 4 | fuel (slot 4): brewing fuel |
//! | 5 .. 32 | main inventory (inventory 9–35) |
//! | 32 .. 41 | hotbar (inventory 0–8) |
//!
//! Data slots ([`SharedData`], the stand's live keys, refreshed by the application before each
//! operation and broadcast): 0 brew time, 1 fuel, 2 total brew time, 3 total fuel (spike S4).
//! A brewing stand's `setItem` changes none of them, so a click shows no data change of its
//! own; a ticker's change goes out with the next broadcast, after the slot updates.
//!
//! # Slot rules
//!
//! [`may_place`] and [`max_stack_size`]: a bottle slot takes a potion input
//! (`PotionIngredient.isPotionInput`: a brewing recipe's input item, or a potion or glass
//! bottle) and holds one item (`PotionSlot`); the reagent slot takes a `brewing_reagent` item
//! (`IngredientsSlot`); the fuel slot a `brewing_fuel` item (`FuelSlot`). Quick moves obey
//! them here, and clicks, drags and swaps through the brewing slot kinds
//! (`SlotKind::{BrewingBottle, BrewingReagent, BrewingFuel}`).
//!
//! # Quick moves (`quickMoveStack`, GR §1.12)
//!
//! A stand slot goes into the player's slots backwards (hotbar first, from the right). A player
//! stack goes, in this order: brewing fuel into the fuel slot, and when anything moved vanilla
//! stops there (the rest stays in the player's slot, shrunk in place; no further move in that
//! click); else fuel that is also a reagent (blaze powder) into the reagent slot; a reagent
//! into the reagent slot; a potion input into the first empty bottle slot, one item (the
//! click's loop fills the next ones); anything else between the main inventory and the hotbar.
//! A stack that moved is taken from its slot: a stand slot left empty is set (`setItem` and
//! `setChanged`), one that shrank counts one `setChanged`, and `onTake` one more.

use std::sync::Arc;

use plank_items::{ComponentType, ComponentValue, ItemSlot, ItemStack};

use super::chest::{menu_type_id, storage_slots};
use super::quick_move::move_item_stack_to;
use super::slot::{CONTAINER_MAX_STACK, SlotKind};
use super::{Access, Menu, MenuAward, MenuCore, MenuLogic, MenuOutput, PlayerState, SharedData};
use crate::block_entity::brewing::{BOTTLE_SLOTS, FUEL_SLOT, REAGENT_SLOT};
use crate::recipe::brewing::{is_fuel, is_potion_input, is_reagent};

/// Number of container slots.
pub const SLOTS: usize = 5;
/// Number of data slots.
pub const DATA_SLOTS: usize = 4;
/// Data slot: the brew time.
pub const DATA_BREW_TIME: usize = 0;
/// Data slot: the fuel.
pub const DATA_FUEL: usize = 1;
/// Data slot: the total brew time.
pub const DATA_TOTAL_BREW_TIME: usize = 2;
/// Data slot: the total fuel.
pub const DATA_TOTAL_FUEL: usize = 3;
/// The first menu slot of the main inventory.
const INV_SLOT_START: usize = 5;
/// The first menu slot of the hotbar (the main inventory's end).
const USE_ROW_SLOT_START: usize = 32;
/// The end of the hotbar's menu slots.
const USE_ROW_SLOT_END: usize = 41;

/// `mayPlace` of menu slot `index`: a potion input in a bottle slot, a brewing reagent in the
/// reagent slot, brewing fuel in the fuel slot; anything in the player's slots.
pub fn may_place(index: usize, stack: &ItemStack) -> bool {
    match index {
        0..BOTTLE_SLOTS => is_potion_input(stack),
        REAGENT_SLOT => is_reagent(stack),
        FUEL_SLOT => is_fuel(stack),
        _ => true,
    }
}

/// `getMaxStackSize()` of menu slot `index`: 1 for a bottle slot, 99 otherwise.
pub const fn max_stack_size(index: usize) -> i32 {
    if index < BOTTLE_SLOTS {
        1
    } else {
        CONTAINER_MAX_STACK
    }
}

/// The brewing stand menu's rules.
#[derive(Debug)]
pub struct BrewingMenu {
    menu_type: i32,
    data: Arc<SharedData>,
}

/// `moveItemStackTo(stack, 0, 3, false)` with the bottle slots' limit of one: nothing merges (a
/// bottle slot with an item is full) and one item goes into the first empty bottle slot that
/// takes it. A locked slot counts as occupied.
fn move_into_bottles(
    core: &MenuCore,
    access: &mut Access<'_>,
    out: &mut MenuOutput,
    stack: &mut ItemStack,
) -> bool {
    for (index, slot) in core.slots.iter().copied().enumerate().take(BOTTLE_SLOTS) {
        if access.stack(&slot).is_some_and(|target| target.is_empty()) && may_place(index, stack) {
            let one = stack.split(1);
            access.put_by_player(&slot, one, out);
            // `moveItemStackTo`'s empty-slot pass: one more `setChanged` after `setByPlayer`.
            access.set_changed(&slot);
            return true;
        }
    }
    false
}

impl MenuLogic for BrewingMenu {
    fn menu_type(&self) -> Option<i32> {
        Some(self.menu_type)
    }

    /// `PotionSlot.onTake`: taking a potion from a bottle slot records the
    /// brewed-potion award, then the default slot change.
    fn on_take(
        &mut self,
        core: &mut MenuCore,
        access: &mut Access<'_>,
        index: usize,
        taken: &ItemStack,
        out: &mut MenuOutput,
    ) {
        if index < BOTTLE_SLOTS
            && let Some(ComponentValue::PotionContents(contents)) =
                taken.get(ComponentType::POTION_CONTENTS)
        {
            out.awards.push(MenuAward::BrewedPotion {
                at: out.packets.len(),
                item: taken.clone(),
                potion: contents
                    .potion
                    .as_ref()
                    .map(|potion| potion.name().to_owned()),
            });
        }
        if let Some(slot) = core.slots.get(index)
            && !slot.is_result()
            && slot.kind != SlotKind::NonInteractive
        {
            access.set_changed(slot);
        }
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
        let moved = if index < SLOTS {
            move_item_stack_to(
                core,
                access,
                out,
                &mut stack,
                INV_SLOT_START,
                USE_ROW_SLOT_END,
                true,
            )
        } else if is_fuel(&clicked) {
            if move_item_stack_to(core, access, out, &mut stack, FUEL_SLOT, SLOTS, false) {
                // Vanilla returns at once: the player's stack shrank in place.
                access.remove(&slot, stack);
                return ItemStack::EMPTY;
            }
            // Fuel that is no reagent moved nothing: the tail below returns empty.
            !is_reagent(&stack)
                || move_item_stack_to(
                    core,
                    access,
                    out,
                    &mut stack,
                    REAGENT_SLOT,
                    FUEL_SLOT,
                    false,
                )
        } else if is_reagent(&stack) {
            move_item_stack_to(
                core,
                access,
                out,
                &mut stack,
                REAGENT_SLOT,
                FUEL_SLOT,
                false,
            )
        } else if is_potion_input(&clicked) {
            move_into_bottles(core, access, out, &mut stack)
        } else if (INV_SLOT_START..USE_ROW_SLOT_START).contains(&index) {
            move_item_stack_to(
                core,
                access,
                out,
                &mut stack,
                USE_ROW_SLOT_START,
                USE_ROW_SLOT_END,
                false,
            )
        } else if (USE_ROW_SLOT_START..USE_ROW_SLOT_END).contains(&index) {
            move_item_stack_to(
                core,
                access,
                out,
                &mut stack,
                INV_SLOT_START,
                USE_ROW_SLOT_START,
                false,
            )
        } else {
            move_item_stack_to(
                core,
                access,
                out,
                &mut stack,
                INV_SLOT_START,
                USE_ROW_SLOT_END,
                false,
            )
        };
        if !moved {
            return ItemStack::EMPTY;
        }
        if stack.is_empty() {
            access.put_by_player(&slot, ItemStack::EMPTY, out);
        } else {
            // The stack shrank in place: the slot's `setChanged`, no `setItem`.
            access.remove(&slot, stack.clone());
        }
        if stack.count() == clicked.count() {
            return ItemStack::EMPTY;
        }
        let mut taken_stack = clicked.clone();
        taken_stack.shrink(stack.count());
        self.on_take(core, access, index, &taken_stack, out);
        clicked
    }

    fn data_slots(&self) -> Vec<i32> {
        self.data.values()
    }
}

/// A brewing stand menu with window id `container_id`, its data slots showing `data`.
pub fn new_menu(container_id: i32, data: Arc<SharedData>) -> Menu {
    let mut slots = storage_slots(SLOTS, SlotKind::Plain);
    for (index, slot) in slots.iter_mut().enumerate().take(SLOTS) {
        slot.kind = match index {
            0..BOTTLE_SLOTS => SlotKind::BrewingBottle,
            REAGENT_SLOT => SlotKind::BrewingReagent,
            _ => SlotKind::BrewingFuel,
        };
    }
    Menu::new(
        MenuCore::new(container_id, slots),
        Vec::<ItemSlot>::new(),
        Box::new(BrewingMenu {
            menu_type: menu_type_id("minecraft:brewing_stand").unwrap_or(-1),
            data,
        }),
    )
}

/// Data slots showing zeros (a menu opened without its block entity's keys).
pub fn empty_data() -> Arc<SharedData> {
    SharedData::new(&[0; DATA_SLOTS])
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use plank_items::components::potion::PotionContents;
    use plank_items::hash::HashedStackRef;
    use plank_items::registry::Ref;
    use plank_items::{ComponentType, ComponentValue, ItemId};

    use super::*;
    use crate::block_entity::brewing::BrewingLive;
    use crate::container::block_entity::ContainerContents;
    use crate::inventory::player::PlayerInventory;
    use crate::menu::{Click, ClickInput, MenuPacket, PlayerMenus, Storage};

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

    /// One `minecraft:potion` whose base potion is `minecraft:{potion}`.
    fn potion(potion: &str) -> ItemStack {
        let mut stack = item("potion", 1);
        stack.set(
            ComponentType::POTION_CONTENTS,
            ComponentValue::PotionContents(Arc::new(PotionContents {
                potion: Some(Ref::from_name(&format!("minecraft:{potion}")).expect(potion)),
                ..PotionContents::default()
            })),
        );
        stack
    }

    /// A player with a brewing stand menu open over a stand's slots (lent as plain contents,
    /// as the application lends them) and its keys.
    struct Harness {
        menus: PlayerMenus,
        inv: PlayerInventory,
        contents: ContainerContents,
        keys: BrewingLive,
        data: Arc<SharedData>,
    }

    impl Harness {
        fn new() -> Self {
            plank_mojang::testing::install_registries().expect("official server jar");
            let data = empty_data();
            let mut h = Self {
                menus: PlayerMenus::new(),
                inv: PlayerInventory::new(),
                contents: ContainerContents::empty(SLOTS),
                keys: BrewingLive::default(),
                data: Arc::clone(&data),
            };
            let mut out = MenuOutput::default();
            h.menus.send_all_data(&mut h.inv, None, &mut out);
            let id = h.menus.next_container_id();
            h.menus
                .set_open(new_menu(id, data), &mut h.inv, None, &PLAYER, &mut out);
            h.send_all();
            h
        }

        /// The application's refresh before each operation.
        fn refresh(&self) {
            self.data.set(&self.keys.data_slots());
        }

        fn send_all(&mut self) -> Vec<MenuPacket> {
            self.refresh();
            let mut out = MenuOutput::default();
            self.menus
                .send_all_data(&mut self.inv, Some(&mut self.contents), &mut out);
            out.packets
        }

        fn broadcast(&mut self) -> Vec<MenuPacket> {
            self.refresh();
            let mut out = MenuOutput::default();
            self.menus
                .broadcast_changes(&mut self.inv, Some(&mut self.contents), &mut out);
            out.packets
        }

        fn click(&mut self, slot: i32, button: i32, input: ClickInput) -> Vec<MenuPacket> {
            self.click_full(slot, button, input).packets
        }

        fn click_full(&mut self, slot: i32, button: i32, input: ClickInput) -> MenuOutput {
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
            self.menus.handle_click(
                &click,
                &mut self.inv,
                Some(&mut self.contents),
                &PLAYER,
                true,
                &mut crate::loot::random::LegacyRandom::new(0),
                &mut out,
            );
            out
        }

        fn quick_move(&mut self, slot: i32) -> Vec<MenuPacket> {
            self.click(slot, 0, ClickInput::QuickMove)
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
    fn layout_type_and_data_slots() {
        let data = SharedData::new(&[400, 19, 400, 20]);
        let menu = new_menu(2, Arc::clone(&data));
        assert_eq!(
            menu.logic.menu_type(),
            crate::menu::chest::menu_type_id("minecraft:brewing_stand")
        );
        // 26.3's menu ids, from the 26.3 registry.
        let menu_26_3 = plank_data::registry::static_registry_for(
            plank_data::GameVersion::V26_3,
            "minecraft:menu",
        )
        .unwrap();
        assert_eq!(menu_26_3.id_of("minecraft:brewing_stand"), Some(11));
        assert_eq!(menu.core.slots.len(), 41);
        assert_eq!(menu.logic.data_slots(), vec![400, 19, 400, 20]);
        data.set(&[399, 19, 400, 20]);
        assert_eq!(menu.logic.data_slots(), vec![399, 19, 400, 20]);
    }

    /// Clicks, drags and swaps read the slot kinds: a bottle slot holds one potion input, the
    /// reagent slot refuses dirt and the fuel slot coal; the player's slots stay plain.
    #[test]
    fn slot_kinds_carry_the_stand_rules() {
        let menu = new_menu(2, empty_data());
        let slots = &menu.core.slots;
        let bottles = item("glass_bottle", 16);
        assert!((0..BOTTLE_SLOTS).all(|i| slots[i].kind == SlotKind::BrewingBottle));
        assert!(slots[0].may_place(&bottles));
        assert_eq!(slots[0].max_stack_size_for(&bottles), 1);
        assert_eq!(slots[REAGENT_SLOT].kind, SlotKind::BrewingReagent);
        assert!(!slots[REAGENT_SLOT].may_place(&item("dirt", 1)));
        assert!(slots[REAGENT_SLOT].may_place(&item("nether_wart", 1)));
        assert_eq!(slots[FUEL_SLOT].kind, SlotKind::BrewingFuel);
        assert!(!slots[FUEL_SLOT].may_place(&item("coal", 1)));
        assert!(slots[FUEL_SLOT].may_place(&item("blaze_powder", 1)));
        assert!(
            slots[SLOTS..]
                .iter()
                .all(|slot| slot.kind == SlotKind::Plain)
        );
    }

    /// D30, GR §1.12 "Menus": the bottle slots take potion inputs, one item each; the reagent
    /// slot reagents; the fuel slot brewing fuel. Quick moves: fuel first into the fuel slot
    /// (stopping there), blaze powder into the reagent slot once the fuel slot is full,
    /// reagents into the reagent slot, potion inputs one per empty bottle slot, the rest
    /// between the main inventory and the hotbar; the stand's slots go to the player
    /// backwards.
    #[test]
    #[allow(clippy::too_many_lines, reason = "one rule per step")]
    fn menu_slot_rules() {
        // The rules.
        let water = potion("water");
        for bottle in 0..BOTTLE_SLOTS {
            for stack in [
                water.clone(),
                item("splash_potion", 1),
                item("lingering_potion", 1),
                item("glass_bottle", 16),
            ] {
                assert!(may_place(bottle, &stack), "{bottle}: {stack:?}");
            }
            assert!(!may_place(bottle, &item("nether_wart", 1)));
            assert!(!may_place(bottle, &item("dirt", 1)));
            assert_eq!(max_stack_size(bottle), 1);
        }
        for reagent in ["nether_wart", "blaze_powder", "redstone", "dragon_breath"] {
            assert!(may_place(REAGENT_SLOT, &item(reagent, 1)), "{reagent}");
        }
        assert!(!may_place(REAGENT_SLOT, &item("dirt", 1)));
        assert!(!may_place(REAGENT_SLOT, &water));
        assert!(!may_place(REAGENT_SLOT, &item("glass_bottle", 1)));
        assert!(may_place(FUEL_SLOT, &item("blaze_powder", 1)));
        assert!(!may_place(FUEL_SLOT, &item("coal", 1)));
        assert!(!may_place(FUEL_SLOT, &item("nether_wart", 1)));
        assert_eq!(max_stack_size(REAGENT_SLOT), 99);
        assert_eq!(max_stack_size(FUEL_SLOT), 99);
        assert!(may_place(INV_SLOT_START, &item("dirt", 1)));

        // Quick moves. Menu slot 5 + i is inventory slot 9 + i; menu slot 32 is slot 0.
        let mut h = Harness::new();
        h.inv.set_stack(9, item("blaze_powder", 10));
        h.inv.set_stack(10, item("nether_wart", 5));
        h.inv.set_stack(11, item("glass_bottle", 4));
        h.inv.set_stack(12, item("dirt", 7));
        h.inv.set_stack(13, water.clone());
        h.inv.set_stack(0, item("dirt", 2));
        h.send_all();
        h.contents.take_changes();
        // Blaze powder: into the fuel slot (`setItem`, `Slot.set`'s and the empty-slot pass's
        // `setChanged`).
        h.quick_move(5);
        assert_eq!(h.slot(FUEL_SLOT), item("blaze_powder", 10));
        assert!(h.inv(9).is_empty());
        assert_eq!(h.contents.take_changes(), 3);
        // The fuel slot takes what fits and the click stops there: the rest stays. The merge
        // grows the stack in place (one `setChanged`).
        h.set(FUEL_SLOT, item("blaze_powder", 60));
        h.inv.set_stack(9, item("blaze_powder", 10));
        h.quick_move(5);
        assert_eq!(h.slot(FUEL_SLOT), item("blaze_powder", 64));
        assert_eq!(h.inv(9), item("blaze_powder", 6));
        assert_eq!(h.contents.take_changes(), 1);
        assert!(h.slot(REAGENT_SLOT).is_empty());
        // With the fuel slot full, blaze powder is a reagent.
        h.quick_move(5);
        assert_eq!(h.slot(REAGENT_SLOT), item("blaze_powder", 6));
        assert!(h.inv(9).is_empty());
        // Wart: a reagent, but the reagent slot holds powder: nothing moves.
        h.quick_move(6);
        assert_eq!(h.inv(10), item("nether_wart", 5));
        h.set(REAGENT_SLOT, ItemStack::EMPTY);
        h.quick_move(6);
        assert_eq!(h.slot(REAGENT_SLOT), item("nether_wart", 5));
        assert!(h.inv(10).is_empty());
        // Glass bottles: one per bottle slot (the click's loop), the fourth stays; three
        // `setChanged` per bottle.
        h.contents.take_changes();
        h.quick_move(7);
        assert_eq!(h.contents.take_changes(), 9);
        for bottle in 0..BOTTLE_SLOTS {
            assert_eq!(h.slot(bottle), item("glass_bottle", 1), "{bottle}");
        }
        assert_eq!(h.inv(11), item("glass_bottle", 1));
        // A potion with every bottle slot taken stays; with one free it goes there.
        h.quick_move(9);
        assert_eq!(h.inv(13), water);
        h.set(1, ItemStack::EMPTY);
        h.quick_move(9);
        assert_eq!(h.slot(1), water);
        assert!(h.inv(13).is_empty());
        // Dirt: main inventory → hotbar (merging first), hotbar → main inventory.
        h.quick_move(8);
        assert_eq!(h.inv(0), item("dirt", 9));
        assert!(h.inv(12).is_empty());
        h.quick_move(32);
        assert_eq!(h.inv(9), item("dirt", 9));
        assert!(h.inv(0).is_empty());
        // The stand's slots go to the player backwards (the hotbar's right end first): an
        // emptied slot is set (two `setChanged`) and taken (one more).
        h.contents.take_changes();
        h.quick_move(4);
        assert_eq!(h.inv(8), item("blaze_powder", 64));
        assert!(h.slot(FUEL_SLOT).is_empty());
        assert_eq!(h.contents.take_changes(), 3);
        h.quick_move(1);
        assert_eq!(h.inv(7), water);
        assert!(h.slot(1).is_empty());
    }

    /// D30, S4: data slots 0 brew time, 1 fuel, 2 total brew time, 3 total fuel; opening sends
    /// all four after the content; afterwards only changed slots, in index order, after the
    /// slot updates; a click changes no data slot; values are shorts on the wire.
    #[test]
    fn data_slots() {
        let mut h = Harness::new();
        h.keys = BrewingLive {
            brew_time: 396,
            fuel: 19,
            total_brew_time: 400,
            total_fuel: 20,
            ..BrewingLive::default()
        };
        h.set(0, potion("water"));
        let packets = h.send_all();
        assert!(matches!(packets[0], MenuPacket::SetContent { .. }));
        assert_eq!(
            data_packets(&packets),
            [(0, 396), (1, 19), (2, 400), (3, 20)]
        );
        // A brewing tick: the brew time only.
        h.keys.brew_time -= 1;
        assert_eq!(data_packets(&h.broadcast()), [(0, 395)]);
        assert!(h.broadcast().is_empty());
        // The brew: the slots first, then the data.
        h.set(0, potion("awkward"));
        h.set(REAGENT_SLOT, ItemStack::EMPTY);
        h.keys.brew_time = 0;
        let packets = h.broadcast();
        assert!(matches!(packets[0], MenuPacket::SetSlot { slot: 0, .. }));
        assert!(matches!(
            packets.last(),
            Some(MenuPacket::SetData {
                id: 0,
                value: 0,
                ..
            })
        ));
        // Refuel and start in one tick: brew time and fuel, in index order.
        h.keys.fuel = 0;
        h.broadcast();
        h.keys.fuel = 19;
        h.keys.brew_time = 400;
        assert_eq!(data_packets(&h.broadcast()), [(0, 400), (1, 19)]);
        // A click puts a bottle in: no data slot changes.
        h.inv.set_stack(0, potion("water"));
        h.broadcast();
        let packets = h.click(32, 0, ClickInput::QuickMove);
        assert_eq!(h.slot(1), potion("water"));
        assert!(data_packets(&packets).is_empty());
        // Shorts on the wire, truncated like vanilla's.
        h.keys.total_fuel = 40_000;
        assert_eq!(data_packets(&h.broadcast()), [(3, -25_536)]);
    }

    /// Taking a potion from a bottle slot records the brewed-potion award for the menu
    /// output (the application fires the trigger for the clicking player).
    #[test]
    fn taking_a_potion_records_the_brewed_award() {
        let mut h = Harness::new();
        h.set(0, potion("awkward"));
        let out = h.click_full(0, 0, ClickInput::Pickup);
        assert_eq!(h.slot(0), ItemStack::EMPTY);
        assert_eq!(out.awards.len(), 1, "{:?}", out.awards);
        match &out.awards[0] {
            crate::menu::MenuAward::BrewedPotion { item, potion, .. } => {
                assert_eq!(item.item().name(), "minecraft:potion");
                assert_eq!(potion.as_deref(), Some("minecraft:awkward"));
            }
            other @ crate::menu::MenuAward::EnchantedItem { .. } => {
                panic!("not a brewed award: {other:?}")
            }
        }
        // Taking the fuel or an empty slot records nothing.
        h.set(4, item("blaze_powder", 1));
        let out = h.click_full(4, 0, ClickInput::Pickup);
        assert!(out.awards.is_empty(), "{:?}", out.awards);
    }
}
