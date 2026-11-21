//! The crafter menu (`CrafterMenu`, `minecraft:crafter_3x3`; M9 design D29, a should): the 3×3
//! grid with disabled slots (`container_slot_state_changed`), the result preview and the
//! `triggered` data slot.
//!
//! | Menu slot | Content |
//! |---|---|
//! | 0 .. 9 | the crafter's grid (external storage slots 0 .. 9) |
//! | 9 .. 36 | main inventory (inventory 9–35) |
//! | 36 .. 45 | hotbar (inventory 0–8) |
//! | 45 | the result preview (client only, see below) |
//!
//! Data slots 0–8 are the grid slots' states (1 disabled), data slot 9 the trigger; they are
//! the crafter's block-entity state, which the menu shares with whoever lends it the grid
//! ([`CrafterData`], refreshed before each operation). A disabled grid slot takes nothing
//! (`CrafterSlot.mayPlace`): its menu slot gets [`SlotKind::Result`]'s rules while disabled
//! ([`sync_slot_kinds`]; a disabled slot is always empty, so nothing can be taken from it).
//! Quick moves are chest-like over the nine grid slots.
//!
//! # The result preview
//!
//! Vanilla's slot 45 (`NonInteractiveResultSlot`) shows what the grid would craft: nothing can
//! be placed in it or taken from it. The engine has no slot with those rules, so the menu
//! stops at slot 44 and the preview is sent as `container_set_slot` 45 by the application when
//! it changes ([`preview`]), with the current state id. Clicks on slot 45 are outside the menu
//! and ignored, like vanilla ignores them (a creative player's middle-click copy of the
//! preview is the one difference).

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use plank_items::{ItemSlot, ItemStack};

use super::chest::{menu_type_id, storage_slots};
use super::quick_move::chest_like_quick_move;
use super::slot::{Slot, SlotKind};
use super::{Access, Menu, MenuCore, MenuLogic, MenuOutput, PlayerState};
use crate::recipe::CraftingInput;
use crate::recipe::matching::assemble;
use crate::redstone::crafter::CrafterLive;

/// Slots of the crafter grid.
pub const GRID_SLOTS: usize = 9;
/// The client's slot of the result preview (`NonInteractiveResultSlot`).
pub const RESULT_SLOT: i16 = 45;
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
        chest_like_quick_move(core, access, index, GRID_SLOTS, out)
    }

    fn data_slots(&self) -> Vec<i32> {
        self.data.values()
    }
}

/// A crafter menu with window id `container_id` showing `data`.
pub fn new_menu(container_id: i32, data: Arc<CrafterData>) -> Menu {
    let mut core = MenuCore::new(container_id, storage_slots(GRID_SLOTS, SlotKind::Plain));
    sync_kinds(&mut core.slots, &data);
    Menu::new(
        core,
        Vec::<ItemSlot>::new(),
        Box::new(CrafterMenu {
            menu_type: menu_type_id("minecraft:crafter_3x3").unwrap_or(-1),
            data,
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
    use crate::menu::{MenuPacket, PlayerMenus, Storage};

    fn player() -> PlayerState {
        PlayerState {
            creative: false,
            spectator: false,
            present: true,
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
        let menu = new_menu(3, Arc::clone(&shown));
        assert_eq!(menu.core.slots.len(), 45);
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
        let menu = new_menu(5, Arc::clone(&shown));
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
