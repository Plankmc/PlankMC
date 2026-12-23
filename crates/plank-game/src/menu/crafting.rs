//! Crafting grid menus (D29, RC §4): window 0's 2x2 grid and the crafting table
//! (`CraftingMenu`, menu type `minecraft:crafting`).
//!
//! | Crafting table slot | Content |
//! |---|---|
//! | 0 | result (local slot 9) |
//! | 1–9 | 3x3 grid (local slots 0–8) |
//! | 10–36 | main inventory (inventory 9–35) |
//! | 37–45 | hotbar (inventory 0–8) |
//!
//! Window 0 keeps W3-I's layout (result local 4, grid local 0–3); its logic is replaced by a
//! [`CraftingLogic`] that delegates everything but the grid and the result to
//! [`InventoryMenu`].
//!
//! **Result updates.** Every change of a grid cell recomputes the result and sends
//! `container_set_slot` for slot 0 at once, with the next state id, bypassing remote-update
//! suppression (`slotChangedCraftingGrid`). The engine reports grid writes once per
//! operation ([`MenuLogic::slots_changed`]); the logic compares the grid with the copy taken
//! at its last update and replays the changed cells one by one in cell order, so the client
//! receives one slot-0 update per changed cell like vanilla. Taking the result removes one
//! item per cell inside the recipe's box, each removal its own update
//! ([`super::result_slot`]).
//!
//! **Paper.** The grid remembers its last recipe and tests it first (also for remaining
//! items); a click on slot 0 while the grid had a recipe is followed by a full
//! `container_set_content` (`CraftItemEvent`); when no recipe matches during a take, the
//! default remainders are used.
//!
//! **Player state.** Menu hooks receive no player, so the recipe book and the
//! `limited_crafting` rule reach the logic through a [`CraftingContext`] shared with the
//! application: limited crafting refuses recipes the book does not know, crafts award their
//! recipe into the book ([`RecipeBook::take_pending`] lists the ones the application must
//! announce), and a recipe-book placement in a crafting table passes its recipe as the next
//! update's hint (`finishPlacingRecipe`), while one in window 0 (no `placingRecipe` guard)
//! sends a result update for every cell the placement sets.

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use plank_items::{ComponentType, ComponentValue, ItemSlot, ItemStack};

use super::inventory_menu::InventoryMenu;
use super::quick_move::move_item_stack_to;
use super::slot::{Slot, SlotKind, Source};
use super::{
    Access, Menu, MenuCore, MenuLogic, MenuOutput, MenuPacket, PlayerState,
    drop_or_place_in_inventory,
};
use crate::inventory::player::{ItemDrop, PlayerInventory};
use crate::recipe::book::RecipeBook;
use crate::recipe::place::{self, Grid, PostPlace};
use crate::recipe::{CraftingInput, RecipeIdx, RecipeType, manager, matching};

/// The crafting table's slot count.
pub const TABLE_SLOT_COUNT: usize = 46;
/// The result slot of both crafting menus.
pub const RESULT_SLOT: usize = 0;

/// What a player's crafting grids share with the application.
#[derive(Debug)]
pub struct CraftingShared {
    /// The player's recipe book.
    pub book: RecipeBook,
    /// The `limited_crafting` game rule.
    pub limited_crafting: bool,
    /// The scale of every map the level knows, by map id: map extending needs the map data.
    pub map_scales: HashMap<i32, i8>,
    /// Set by a recipe-book placement in a crafting table: the next result update uses this
    /// recipe as its hint and is sent once (`finishPlacingRecipe`).
    pending_place: Option<RecipeIdx>,
    /// Set by a recipe-book placement in window 0: the grid after each of the placement's
    /// cell writes, one result update each (no `placingRecipe` guard there).
    pending_sets: Option<Vec<Vec<ItemStack>>>,
}

/// A player's crafting state shared by window 0, an open crafting table and the application
/// (one game thread: the lock is never contended).
#[derive(Debug, Clone)]
pub struct CraftingContext(Arc<Mutex<CraftingShared>>);

impl CraftingContext {
    /// A context around a recipe book.
    pub fn new(book: RecipeBook) -> Self {
        Self(Arc::new(Mutex::new(CraftingShared {
            book,
            limited_crafting: false,
            map_scales: HashMap::new(),
            pending_place: None,
            pending_sets: None,
        })))
    }

    /// Locks the shared state.
    pub fn lock(&self) -> MutexGuard<'_, CraftingShared> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Which grid a [`CraftingLogic`] runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GridKind {
    /// Window 0's 2x2 grid.
    Player,
    /// A crafting table's 3x3 grid.
    Table,
}

impl GridKind {
    /// Grid width and height.
    pub const fn size(self) -> usize {
        match self {
            Self::Player => 2,
            Self::Table => 3,
        }
    }

    /// Number of grid cells.
    pub const fn cells(self) -> usize {
        self.size() * self.size()
    }

    /// The local index of the result.
    pub const fn local_result(self) -> usize {
        self.cells()
    }

    /// The first and last-plus-one menu slots of the player's inventory.
    pub const fn inventory_slots(self) -> (usize, usize) {
        match self {
            Self::Player => (9, 45),
            Self::Table => (10, 46),
        }
    }
}

/// The `minecraft:menu` id of `minecraft:crafting`.
pub fn crafting_menu_type() -> Option<i32> {
    plank_data::registry::static_registry("minecraft:menu")
        .and_then(|r| r.id_of("minecraft:crafting"))
        .and_then(|id| i32::try_from(id).ok())
}

/// A crafting grid's rules.
#[derive(Debug)]
pub struct CraftingLogic {
    pub(crate) kind: GridKind,
    pub(crate) ctx: CraftingContext,
    /// Paper's current recipe of the grid (`setCurrentRecipe`): the last lookup's result.
    pub(crate) current: Option<RecipeIdx>,
    /// `ResultContainer.recipeUsed`: the recipe the result came from, if allowed.
    pub(crate) recipe_used: Option<RecipeIdx>,
    /// The grid as of the last result update.
    pub(crate) snapshot: Vec<ItemStack>,
    /// Whether the grid had a recipe before the first take of the current click (`None`:
    /// nothing taken; read once by [`MenuLogic::full_send_after_click`]).
    pub(crate) recipe_before_take: Cell<Option<bool>>,
}

impl CraftingLogic {
    /// The rules of a grid of `kind`.
    pub fn new(kind: GridKind, ctx: CraftingContext) -> Self {
        Self {
            kind,
            ctx,
            current: None,
            recipe_used: None,
            snapshot: vec![ItemStack::EMPTY; kind.cells()],
            recipe_before_take: Cell::new(None),
        }
    }

    /// The grid's stacks.
    pub(crate) fn grid(&self, access: &Access<'_>) -> Vec<ItemStack> {
        (0..self.kind.cells())
            .map(|i| {
                access
                    .local
                    .get(i)
                    .and_then(ItemSlot::stack)
                    .cloned()
                    .unwrap_or_default()
            })
            .collect()
    }

    /// `slotChangedCraftingGrid` for `grid`: looks the recipe up (the hint, else Paper's
    /// current recipe first), applies `limited_crafting`, stores the result and sends it as
    /// slot 0 at once.
    pub(crate) fn update_result(
        &mut self,
        core: &mut MenuCore,
        access: &mut Access<'_>,
        out: &mut MenuOutput,
        grid: &[ItemStack],
        hint: Option<RecipeIdx>,
    ) {
        let size = self.kind.size();
        let mut input = CraftingInput::of_grid(size, size, grid);
        // Map extending reads the level's map data: the application keeps the scales here.
        if let Some(id) =
            input
                .items
                .iter()
                .find_map(|stack| match stack.get(ComponentType::MAP_ID) {
                    Some(ComponentValue::Int(id)) => Some(*id),
                    _ => None,
                })
        {
            input.map_scale = self.ctx.lock().map_scales.get(&id).copied();
        }
        let manager = manager();
        let found = manager.find_crafting(&input, hint.or(self.current));
        self.current = found;
        let mut result = ItemStack::EMPTY;
        if let Some(recipe) = found
            && let Some(r) = manager.get(recipe)
        {
            let allowed = {
                let shared = self.ctx.lock();
                r.is_special() || !shared.limited_crafting || shared.book.contains(recipe)
            };
            if allowed {
                self.recipe_used = Some(recipe);
                result = matching::assemble(r, &input);
            }
        }
        if let Some(slot) = access.local.get_mut(self.kind.local_result()) {
            *slot = ItemSlot::from_stack(result.clone());
        }
        core.set_remote_slot(RESULT_SLOT, &result);
        let state_id = core.increment_state_id();
        out.packets.push(MenuPacket::SetSlot {
            container_id: core.container_id,
            state_id,
            slot: 0,
            stack: result,
        });
    }

    /// Replays the grid cells that changed since the last update, one result update each.
    fn replay_changes(
        &mut self,
        core: &mut MenuCore,
        access: &mut Access<'_>,
        out: &mut MenuOutput,
    ) {
        let grid = self.grid(access);
        let mut state = self.snapshot.clone();
        for (i, stack) in grid.iter().enumerate() {
            if state[i] == *stack {
                continue;
            }
            state[i] = stack.clone();
            let step = state.clone();
            self.update_result(core, access, out, &step, None);
        }
        self.snapshot = grid;
    }

    /// The quick move of a crafting table's non-result slots (`CraftingMenu.quickMoveStack`).
    fn table_quick_move(
        core: &MenuCore,
        access: &mut Access<'_>,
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
        let mut send_to = |first, past_last| {
            move_item_stack_to(core, access, out, &mut stack, first, past_last, false)
        };
        let moved = match index {
            // Main rows and hotbar: the grid first, else the other of the two.
            10..37 => send_to(1, 10) || send_to(37, 46),
            37..46 => send_to(1, 10) || send_to(10, 37),
            // The grid: anywhere in the inventory.
            _ => send_to(10, 46),
        };
        if !moved {
            return ItemStack::EMPTY;
        }
        if stack.is_empty() {
            access.put_by_player(&slot, ItemStack::EMPTY, out);
        } else {
            access.put(&slot, stack.clone());
        }
        if stack.count() == clicked.count() {
            return ItemStack::EMPTY;
        }
        clicked
    }
}

impl MenuLogic for CraftingLogic {
    fn menu_type(&self) -> Option<i32> {
        match self.kind {
            GridKind::Player => None,
            GridKind::Table => crafting_menu_type(),
        }
    }

    fn quick_move_stack(
        &mut self,
        core: &mut MenuCore,
        access: &mut Access<'_>,
        player: &PlayerState,
        index: usize,
        out: &mut MenuOutput,
    ) -> ItemStack {
        if index == RESULT_SLOT {
            return self.quick_move_result(core, access, out);
        }
        match self.kind {
            GridKind::Player => InventoryMenu.quick_move_stack(core, access, player, index, out),
            GridKind::Table => Self::table_quick_move(core, access, index, out),
        }
    }

    fn can_take_item_for_pick_all(&self, _core: &MenuCore, slot: usize) -> bool {
        slot != RESULT_SLOT
    }

    fn on_take(
        &mut self,
        core: &mut MenuCore,
        access: &mut Access<'_>,
        index: usize,
        taken: &ItemStack,
        out: &mut MenuOutput,
    ) {
        if index == RESULT_SLOT {
            self.take_result(core, access, out, taken);
        }
    }

    fn slots_changed(
        &mut self,
        core: &mut MenuCore,
        access: &mut Access<'_>,
        out: &mut MenuOutput,
    ) {
        let (placed, sets) = {
            let mut shared = self.ctx.lock();
            (shared.pending_place.take(), shared.pending_sets.take())
        };
        if let Some(sets) = sets {
            // Window 0's placement: `slotChangedCraftingGrid` after every cell write.
            for grid in &sets {
                self.update_result(core, access, out, grid, None);
            }
            self.snapshot = self.grid(access);
            return;
        }
        if let Some(recipe) = placed {
            // `finishPlacingRecipe`: one update with the placed recipe as hint.
            let grid = self.grid(access);
            self.update_result(core, access, out, &grid, Some(recipe));
            self.snapshot = grid;
            return;
        }
        self.replay_changes(core, access, out);
    }

    fn grid_changed(&mut self, core: &mut MenuCore, access: &mut Access<'_>, out: &mut MenuOutput) {
        let grid = self.grid(access);
        self.update_result(core, access, out, &grid, None);
        self.snapshot = grid;
    }

    fn removed(
        &mut self,
        core: &mut MenuCore,
        access: &mut Access<'_>,
        player: &PlayerState,
        out: &mut MenuOutput,
    ) {
        match self.kind {
            GridKind::Player => InventoryMenu.removed(core, access, player, out),
            GridKind::Table => {
                // `clearContainer(craftSlots)`: back into the inventory, or dropped when the
                // player is gone.
                for i in 0..self.kind.cells() {
                    let taken = std::mem::take(&mut access.local[i]);
                    if let ItemSlot::Stack(stack) = taken {
                        drop_or_place_in_inventory(access.inventory, stack, player, out);
                    }
                }
            }
        }
        // The grid was emptied without result updates (`removeItemNoUpdate`).
        self.snapshot = vec![ItemStack::EMPTY; self.kind.cells()];
    }

    fn is_crafting(&self) -> bool {
        true
    }

    fn full_send_after_click(&self, _access: &Access<'_>, slot: i32) -> bool {
        let before = self.recipe_before_take.take();
        slot == 0 && before.unwrap_or(self.current.is_some())
    }
}

/// Window 0's logic with its 2x2 crafting grid (replaces W3-I's [`InventoryMenu`] when the
/// player joins).
pub fn player_logic(ctx: CraftingContext) -> Box<dyn MenuLogic> {
    Box::new(CraftingLogic::new(GridKind::Player, ctx))
}

/// The slots of a crafting table menu.
pub fn table_slots() -> Vec<Slot> {
    let mut slots = Vec::with_capacity(TABLE_SLOT_COUNT);
    slots.push(Slot::new(Source::Local, 9, SlotKind::Result));
    for i in 0..9 {
        slots.push(Slot::new(Source::Local, i, SlotKind::Plain));
    }
    for i in 9..36 {
        slots.push(Slot::new(Source::Inventory, i, SlotKind::Plain));
    }
    for i in 0..9 {
        slots.push(Slot::new(Source::Inventory, i, SlotKind::Plain));
    }
    slots
}

/// A new crafting table menu with window id `container_id`.
pub fn crafting_table_menu(container_id: i32, ctx: CraftingContext) -> Menu {
    Menu::new(
        MenuCore::new(container_id, table_slots()),
        vec![ItemSlot::Empty; 10],
        Box::new(CraftingLogic::new(GridKind::Table, ctx)),
    )
}

/// The grid kind of a crafting menu, from its local slots (5 for window 0, 10 for a table).
pub fn grid_kind(menu: &Menu) -> Option<GridKind> {
    if !menu.logic.is_crafting() {
        return None;
    }
    match menu.local.len() {
        5 => Some(GridKind::Player),
        10 => Some(GridKind::Table),
        _ => None,
    }
}

/// `RecipeBookMenu.handlePlacement` for a crafting menu (window 0 or a crafting table):
/// places `recipe` with the recipe-book algorithm, then the result is updated once with the
/// recipe as hint. Returns `None` when `menu` is not a crafting menu or the recipe is not a
/// crafting recipe (vanilla would fail the cast). Drops go to `out`.
pub fn handle_placement(
    menu: &mut Menu,
    ctx: &CraftingContext,
    inventory: &mut PlayerInventory,
    recipe: RecipeIdx,
    use_max_items: bool,
    creative: bool,
    out: &mut MenuOutput,
) -> Option<PostPlace> {
    let kind = grid_kind(menu)?;
    let manager = manager();
    if manager.get(recipe)?.recipe_type() != RecipeType::Crafting {
        return None;
    }
    let size = kind.size();
    let mut cells: Vec<ItemStack> = (0..kind.cells())
        .map(|i| menu.local[i].stack().cloned().unwrap_or_default())
        .collect();
    let mut drops = Vec::new();
    let mut grid = Grid {
        width: size,
        height: size,
        cells: &mut cells,
        sets: (kind == GridKind::Player).then(Vec::new),
    };
    let action = place::place_recipe(
        manager,
        recipe,
        &mut grid,
        inventory,
        use_max_items,
        creative,
        &mut drops,
    );
    let sets = grid.sets.take();
    for (i, stack) in cells.into_iter().enumerate() {
        menu.local[i] = ItemSlot::from_stack(stack);
    }
    for stack in drops {
        out.push_drop(ItemDrop {
            stack,
            thrown_from_hand: false,
            predicted: false,
        });
    }
    if let Some(sets) = sets {
        // Window 0: one result update per cell write, none when the placement stopped before
        // clearing the grid (the result then stays as it was).
        if sets.is_empty() {
            return Some(action);
        }
        ctx.lock().pending_sets = Some(sets);
    } else {
        // A crafting table: `clearCraftingContent` also empties the result, and
        // `finishPlacingRecipe` always refills it with one update.
        menu.local[kind.local_result()] = ItemSlot::Empty;
        ctx.lock().pending_place = Some(recipe);
    }
    let Menu { core, local, logic } = menu;
    let mut access = Access {
        inventory,
        local,
        external: None,
        local_changed: false,
        local_notifications: 0,
        equipment_sets: 0,
        take_craft: crate::menu::TakeCraft::Removed,
        random: None,
    };
    logic.slots_changed(core, &mut access, out);
    Some(action)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::menu::click::ClickInput;
    use crate::menu::workstation::WorkContext;
    use crate::menu::workstation::harness::{Harness, stack};

    fn table() -> Harness {
        plank_mojang::testing::install_registries().expect("official server jar");
        let book = CraftingContext::new(RecipeBook::new(crate::recipe::manager()));
        let menu = crafting_table_menu(1, book);
        Harness::new(menu, WorkContext::new(0, false, 0, 1), 0)
    }

    fn fill_grid(h: &mut Harness) {
        for i in 0..9 {
            h.put(i, stack("minecraft:dirt", 64));
        }
    }

    /// Menu slot 10 is inventory slot 9 (main), 37 is inventory slot 0 (hotbar) and grid
    /// slot 1 is local slot 0.
    #[test]
    fn table_quick_move_tries_the_grid_then_the_other_half() {
        let mut h = table();
        h.give(9, stack("minecraft:stone", 3));
        h.click(10, 0, ClickInput::QuickMove);
        assert_eq!(h.local(0).count(), 3);
        h.give(0, stack("minecraft:cobblestone", 2));
        h.click(37, 0, ClickInput::QuickMove);
        assert_eq!(h.local(1).count(), 2);
        // Out of the grid: the inventory, main first.
        h.click(1, 0, ClickInput::QuickMove);
        assert_eq!(h.slot(10).count(), 3);

        let mut h = table();
        fill_grid(&mut h);
        h.give(9, stack("minecraft:stone", 3));
        h.click(10, 0, ClickInput::QuickMove);
        assert_eq!(h.slot(37).count(), 3, "main falls back to the hotbar");
        h.click(37, 0, ClickInput::QuickMove);
        assert_eq!(h.slot(10).count(), 3, "the hotbar falls back to main");
    }

    #[test]
    fn a_partial_table_quick_move_keeps_the_rest_without_a_fallback() {
        let mut h = table();
        fill_grid(&mut h);
        h.put(0, stack("minecraft:stone", 60));
        h.give(9, stack("minecraft:stone", 10));
        let player = h.player.clone();
        let moved = h.with_logic(|core, logic, access| {
            logic.quick_move_stack(core, access, &player, 10, &mut MenuOutput::default())
        });
        assert_eq!(moved.count(), 10);
        assert_eq!(h.local(0).count(), 64);
        assert_eq!(h.slot(10).count(), 6);
        assert!(h.slot(37).is_empty());
    }
}
