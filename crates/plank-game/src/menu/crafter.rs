//! The crafter menu (`CrafterMenu`, `minecraft:crafter_3x3`; M9 design D29, a should): the 3×3
//! grid with disabled slots (`container_slot_state_changed`), the result preview and the
//! `triggered` data slot.
//!
//! | Menu slot | Content |
//! |---|---|
//! | 0 .. 9 | the crafter's grid (external storage slots 0 .. 9) |
//! | 9 .. 36 | main inventory (inventory 9–35) |
//! | 36 .. 45 | hotbar (inventory 0–8) |
//! | 45 | the result preview (the menu's own slot, see below) |
//!
//! Data slots 0–8 are the grid slots' states (1 disabled), data slot 9 the trigger; they are
//! the crafter's block-entity state, which the menu shares with whoever lends it the grid
//! ([`CrafterData`], refreshed before each operation). A disabled grid slot takes nothing
//! (`CrafterSlot.mayPlace`): its menu slot gets [`SlotKind::Result`]'s rules while disabled
//! ([`sync_slot_kinds`]; a disabled slot is always empty, so nothing can be taken from it).
//! Quick moves are chest-like between the nine grid slots and the player's slots 9 .. 45.
//!
//! # The result preview
//!
//! Slot 45 (`NonInteractiveResultSlot`) shows what the grid would craft ([`preview`]): a
//! [`SlotKind::NonInteractive`] slot over the menu's one local slot, so it is part of the
//! menu's content and state id like any other slot. Nothing can be placed in it or taken from
//! it: clicks, drags, swaps, throws and quick moves on it do nothing, and a creative player's
//! clone copies it, as in vanilla. The menu computes it when it is built and, as vanilla's
//! slot listener (`slotChanged`, run by `broadcastChanges` and `broadcastFullState`), again
//! whenever the grid differs from the one it last saw, so a changed preview goes out in the
//! same broadcast as the grid change, after it.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use plank_items::{ItemSlot, ItemStack};

use super::chest::{menu_type_id, storage_slots};
use super::quick_move::quick_move_within;
use super::slot::{Slot, SlotKind, Source};
use super::{Access, Menu, MenuCore, MenuLogic, MenuOutput, PlayerState};
use crate::recipe::CraftingInput;
use crate::recipe::matching::assemble;
use crate::redstone::crafter::CrafterLive;

/// Slots of the crafter grid.
pub const GRID_SLOTS: usize = 9;
/// The menu slot of the result preview (`NonInteractiveResultSlot`).
pub const RESULT_SLOT: i16 = 45;
/// The end of the player's slots (the result preview follows them).
const PLAYER_END: usize = 45;
/// The menu's local slot holding the preview.
const LOCAL_PREVIEW: usize = 0;
/// The data slot of the trigger (`DATA_TRIGGERED`).
pub const DATA_TRIGGERED: usize = 9;
/// The bit of the trigger in [`CrafterData`].
const TRIGGERED_BIT: u32 = 1 << DATA_TRIGGERED;

/// The crafter's block-entity state a menu shows (`ContainerData`): one bit per disabled grid
/// slot and the trigger bit, shared between the menu and the application.
#[derive(Debug, Default)]
pub struct CrafterData(AtomicU32);

impl CrafterData {
    /// A fresh state showing `live`.
    pub fn of(live: &CrafterLive) -> Arc<Self> {
        let data = Arc::new(Self::default());
        data.set(live);
        data
    }

    /// Shows `live`.
    pub fn set(&self, live: &CrafterLive) {
        let mut bits = 0;
        for slot in 0..GRID_SLOTS {
            if live.is_disabled(slot) {
                bits |= 1 << slot;
            }
        }
        if live.triggered {
            bits |= TRIGGERED_BIT;
        }
        self.0.store(bits, Ordering::Relaxed);
    }

    /// Whether grid slot `slot` is disabled.
    pub fn is_disabled(&self, slot: usize) -> bool {
        slot < GRID_SLOTS && self.0.load(Ordering::Relaxed) & (1 << slot) != 0
    }

    /// The ten data slot values.
    pub fn values(&self) -> Vec<i32> {
        let bits = self.0.load(Ordering::Relaxed);
        (0..=DATA_TRIGGERED)
            .map(|i| i32::from(bits & (1 << i) != 0))
            .collect()
    }
}

/// The crafter menu's rules.
#[derive(Debug)]
pub struct CrafterMenu {
    menu_type: i32,
    data: Arc<CrafterData>,
    /// The grid the preview was computed for (vanilla's `lastSlots` comparison).
    grid: Vec<ItemSlot>,
}

/// The nine grid slots of `storage` (empty past its end).
fn grid_of(storage: &[ItemSlot]) -> Vec<ItemSlot> {
    (0..GRID_SLOTS)
        .map(|i| storage.get(i).cloned().unwrap_or_default())
        .collect()
}

impl MenuLogic for CrafterMenu {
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
        quick_move_within(core, access, index, GRID_SLOTS, PLAYER_END, out)
    }

    fn data_slots(&self) -> Vec<i32> {
        self.data.values()
    }

    /// `slotChanged` → `refreshRecipeResult` when the grid changed since the last look.
    fn update_derived_slots(&mut self, access: &mut Access<'_>) {
        let Some(storage) = access.external.as_deref() else {
            return;
        };
        let grid: Vec<ItemSlot> = (0..GRID_SLOTS).map(|i| storage.get(i).clone()).collect();
        if grid == self.grid {
            return;
        }
        if let Some(slot) = access.local.get_mut(LOCAL_PREVIEW) {
            *slot = ItemSlot::from_stack(preview(&grid));
        }
        self.grid = grid;
    }
}

/// A crafter menu with window id `container_id` showing `data`, its preview computed from
/// `grid` (the crafter's slots as the menu opens; `refreshRecipeResult` in the constructor).
pub fn new_menu(container_id: i32, data: Arc<CrafterData>, grid: &[ItemSlot]) -> Menu {
    let mut slots = storage_slots(GRID_SLOTS, SlotKind::Plain);
    slots.push(Slot::new(
        Source::Local,
        LOCAL_PREVIEW,
        SlotKind::NonInteractive,
    ));
    let mut core = MenuCore::new(container_id, slots);
    sync_kinds(&mut core.slots, &data);
    let grid = grid_of(grid);
    Menu::new(
        core,
        vec![ItemSlot::from_stack(preview(&grid))],
        Box::new(CrafterMenu {
            menu_type: menu_type_id("minecraft:crafter_3x3").unwrap_or(-1),
            data,
            grid,
        }),
    )
}

/// Gives the disabled grid slots of `menu` rules that take nothing, the others plain rules.
pub fn sync_slot_kinds(menu: &mut Menu, data: &CrafterData) {
    sync_kinds(&mut menu.core.slots, data);
}

fn sync_kinds(slots: &mut [Slot], data: &CrafterData) {
    for (index, slot) in slots.iter_mut().take(GRID_SLOTS).enumerate() {
        slot.kind = if data.is_disabled(index) {
            SlotKind::Result
        } else {
            SlotKind::Plain
        };
    }
}

/// `refreshRecipeResult`: what the grid crafts (the first matching crafting recipe's result),
/// the empty stack when nothing matches. Locked stacks count as empty.
pub fn preview(grid: &[ItemSlot]) -> ItemStack {
    #[cfg(test)]
    plank_mojang::testing::install_registries().expect("official server jar");
    let stacks: Vec<ItemStack> = (0..GRID_SLOTS)
        .map(|i| {
            grid.get(i)
                .and_then(ItemSlot::stack)
                .cloned()
                .unwrap_or_default()
        })
        .collect();
    let input = CraftingInput::of_grid(3, 3, &stacks);
    let manager = crate::recipe::manager();
    manager
        .find_crafting(&input, None)
        .and_then(|index| manager.get(index))
        .map_or(ItemStack::EMPTY, |recipe| assemble(recipe, &input))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::container::block_entity::ContainerContents;
    use crate::container::insert::testing::stack;
    use crate::inventory::player::PlayerInventory;
    use crate::menu::chest::tests::shift_click;
    use crate::menu::click::{Click, ClickInput};
    use crate::menu::{MenuPacket, PlayerMenus, Storage};
    use plank_items::hash::HashedStackRef;

    fn player() -> PlayerState {
        PlayerState {
            creative: false,
            spectator: false,
            present: true,
            immobile: false,
            levels: 0,
        }
    }

    fn data(disabled: &[i32], triggered: bool) -> Arc<CrafterData> {
        CrafterData::of(&CrafterLive {
            disabled_slots: disabled.to_vec(),
            triggered,
            ..CrafterLive::default()
        })
    }

    #[test]
    fn layout_type_and_data_slots() {
        let shown = data(&[2, 7], true);
        let menu = new_menu(3, Arc::clone(&shown), &[]);
        assert_eq!(menu.core.slots.len(), 46);
        assert_eq!(
            menu.core.slots[45],
            Slot::new(Source::Local, 0, SlotKind::NonInteractive)
        );
        assert_eq!(
            menu.logic.menu_type(),
            menu_type_id("minecraft:crafter_3x3")
        );
        assert_eq!(menu.logic.data_slots(), vec![0, 0, 1, 0, 0, 0, 0, 1, 0, 1]);
        assert_eq!(menu.core.slots[2].kind, SlotKind::Result);
        assert_eq!(menu.core.slots[3].kind, SlotKind::Plain);
        // The shared state follows the block entity.
        shown.set(&CrafterLive::default());
        assert_eq!(menu.logic.data_slots(), vec![0; 10]);
    }

    #[test]
    fn disabled_slots_from_packet() {
        // The full send: the content, then the ten data slots.
        let shown = data(&[0], false);
        let menu = new_menu(5, Arc::clone(&shown), &[]);
        let mut menus = PlayerMenus::new();
        let mut inventory = PlayerInventory::default();
        inventory.set_stack(0, stack("oak_planks", 1));
        let mut grid = ContainerContents::empty(GRID_SLOTS);
        let mut out = MenuOutput::default();
        menus.set_open(menu, &mut inventory, None, &player(), &mut out);
        menus.send_all_data(&mut inventory, Some(&mut grid), &mut out);
        let data_packets: Vec<(i16, i16)> = out
            .packets
            .iter()
            .filter_map(|p| match *p {
                MenuPacket::SetData { id, value, .. } => Some((id, value)),
                _ => None,
            })
            .collect();
        assert_eq!(
            data_packets,
            (0..10).map(|i| (i, i16::from(i == 0))).collect::<Vec<_>>()
        );
        // A shift-click from the hotbar skips the disabled slot 0.
        let state_id = menus.open_menu().unwrap().core.state_id();
        menus.handle_click(
            &shift_click(5, state_id, 36),
            &mut inventory,
            Some(&mut grid),
            &player(),
            true,
            &mut crate::loot::random::LegacyRandom::new(0),
            &mut out,
        );
        assert!(grid.get(0).is_empty());
        assert_eq!(grid.get(1).stack().unwrap(), &stack("oak_planks", 1));
        // Toggling the slot (the block entity changed, the application refreshes the data and
        // the slot kinds): the next broadcast sends data slot 0.
        shown.set(&CrafterLive::default());
        sync_slot_kinds(menus.open_menu_mut().unwrap(), &shown);
        let mut out = MenuOutput::default();
        menus.broadcast_changes(&mut inventory, Some(&mut grid), &mut out);
        assert_eq!(
            out.packets,
            vec![MenuPacket::SetData {
                container_id: 5,
                id: 0,
                value: 0
            }]
        );
        assert_eq!(
            menus.open_menu().unwrap().core.slots[0].kind,
            SlotKind::Plain
        );
    }

    /// A click on the open crafter menu `container_id`.
    fn click(container_id: i32, state_id: i32, slot: i32, button: i32, input: ClickInput) -> Click {
        Click {
            container_id,
            state_id,
            slot,
            button,
            input,
            changed: Vec::new(),
            carried: HashedStackRef::default(),
        }
    }

    /// The `(slot, stack)` of the slot updates in `out`.
    fn slot_updates(out: &MenuOutput) -> Vec<(i16, ItemStack)> {
        out.packets
            .iter()
            .filter_map(|p| match p {
                MenuPacket::SetSlot { slot, stack, .. } => Some((*slot, stack.clone())),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn preview_is_part_of_the_content_and_follows_the_grid() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let mut grid = ContainerContents::empty(GRID_SLOTS);
        grid.set(8, ItemSlot::from_stack(stack("oak_log", 3)));
        let menu = new_menu(4, data(&[], false), grid.slots());
        let mut menus = PlayerMenus::new();
        let mut inventory = PlayerInventory::default();
        let mut out = MenuOutput::default();
        menus.set_open(menu, &mut inventory, None, &player(), &mut out);
        menus.send_all_data(&mut inventory, Some(&mut grid), &mut out);
        let content = out
            .packets
            .iter()
            .find_map(|p| match p {
                MenuPacket::SetContent { items, .. } => Some(items.clone()),
                _ => None,
            })
            .unwrap();
        assert_eq!(content.len(), 46);
        assert_eq!(content[45], stack("oak_planks", 4));
        // Nothing changed: nothing to send.
        let mut out = MenuOutput::default();
        menus.broadcast_changes(&mut inventory, Some(&mut grid), &mut out);
        assert!(out.packets.is_empty());
        // The grid changes outside the menu (a hopper, another viewer): the next broadcast
        // sends the grid slot, then the preview, each with its own state id.
        let before = menus.open_menu().unwrap().core.state_id();
        grid.set(8, ItemSlot::Empty);
        let mut out = MenuOutput::default();
        menus.broadcast_changes(&mut inventory, Some(&mut grid), &mut out);
        assert_eq!(
            slot_updates(&out),
            vec![(8, ItemStack::EMPTY), (RESULT_SLOT, ItemStack::EMPTY)]
        );
        assert_eq!(menus.open_menu().unwrap().core.state_id(), before + 2);
    }

    #[test]
    fn preview_takes_no_clicks() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let mut grid = ContainerContents::empty(GRID_SLOTS);
        grid.set(4, ItemSlot::from_stack(stack("oak_log", 1)));
        let planks = stack("oak_planks", 4);
        let mut menus = PlayerMenus::new();
        let mut inventory = PlayerInventory::default();
        inventory.set_stack(0, stack("dirt", 2));
        let mut out = MenuOutput::default();
        let menu = new_menu(6, data(&[], false), grid.slots());
        menus.set_open(menu, &mut inventory, None, &player(), &mut out);
        menus.send_all_data(&mut inventory, Some(&mut grid), &mut out);
        let preview = |menus: &PlayerMenus| menus.open_menu().unwrap().local[0].clone();
        // Pickup, quick move, swap with the hotbar, throw, a survival clone: nothing moves.
        for (button, input) in [
            (0, ClickInput::Pickup),
            (1, ClickInput::Pickup),
            (0, ClickInput::QuickMove),
            (0, ClickInput::Swap),
            (1, ClickInput::Throw),
            (2, ClickInput::Clone),
        ] {
            let state_id = menus.open_menu().unwrap().core.state_id();
            let mut out = MenuOutput::default();
            menus.handle_click(
                &click(6, state_id, 45, button, input),
                &mut inventory,
                Some(&mut grid),
                &player(),
                true,
                &mut crate::loot::random::LegacyRandom::new(0),
                &mut out,
            );
            assert!(out.drops.is_empty(), "{input:?}");
            assert!(slot_updates(&out).is_empty(), "{input:?}");
            assert_eq!(preview(&menus), ItemSlot::from_stack(planks.clone()));
            assert!(menus.open_menu().unwrap().core.carried.is_empty());
            assert_eq!(inventory.stack(0), Some(stack("dirt", 2)));
        }
        // A carried stack is not placed into it.
        menus.open_menu_mut().unwrap().core.carried = stack("dirt", 1);
        let state_id = menus.open_menu().unwrap().core.state_id();
        menus.handle_click(
            &click(6, state_id, 45, 0, ClickInput::Pickup),
            &mut inventory,
            Some(&mut grid),
            &player(),
            true,
            &mut crate::loot::random::LegacyRandom::new(0),
            &mut MenuOutput::default(),
        );
        assert_eq!(menus.open_menu().unwrap().core.carried, stack("dirt", 1));
        assert_eq!(preview(&menus), ItemSlot::from_stack(planks.clone()));
        // A creative player's clone copies it, a full stack.
        menus.open_menu_mut().unwrap().core.carried = ItemStack::EMPTY;
        let creative = PlayerState {
            creative: true,
            ..player()
        };
        let state_id = menus.open_menu().unwrap().core.state_id();
        menus.handle_click(
            &click(6, state_id, 45, 2, ClickInput::Clone),
            &mut inventory,
            Some(&mut grid),
            &creative,
            true,
            &mut crate::loot::random::LegacyRandom::new(0),
            &mut MenuOutput::default(),
        );
        assert_eq!(
            menus.open_menu().unwrap().core.carried,
            stack("oak_planks", 64)
        );
    }

    #[test]
    fn quick_moves_never_merge_into_the_preview() {
        // Vanilla moves grid stacks into slots 9 .. 45 only: a grid stack of the preview's
        // item goes to the hotbar, not onto the preview.
        let mut grid = ContainerContents::empty(GRID_SLOTS);
        let mut menus = PlayerMenus::new();
        let mut inventory = PlayerInventory::default();
        let mut out = MenuOutput::default();
        let mut menu = new_menu(7, data(&[], false), grid.slots());
        menu.local[0] = ItemSlot::from_stack(stack("oak_planks", 4));
        menus.set_open(menu, &mut inventory, None, &player(), &mut out);
        grid.set(0, ItemSlot::from_stack(stack("oak_planks", 1)));
        let state_id = menus.open_menu().unwrap().core.state_id();
        menus.handle_click(
            &shift_click(7, state_id, 0),
            &mut inventory,
            Some(&mut grid),
            &player(),
            true,
            &mut crate::loot::random::LegacyRandom::new(0),
            &mut out,
        );
        assert!(grid.get(0).is_empty());
        assert_eq!(inventory.stack(8), Some(stack("oak_planks", 1)));
    }

    #[test]
    fn preview_shows_the_craft() {
        let mut grid = vec![ItemSlot::Empty; GRID_SLOTS];
        assert!(preview(&grid).is_empty());
        grid[8] = ItemSlot::from_stack(stack("oak_log", 3));
        assert_eq!(preview(&grid), stack("oak_planks", 4));
        grid[0] = ItemSlot::from_stack(stack("stone", 1));
        assert!(preview(&grid).is_empty());
    }
}
