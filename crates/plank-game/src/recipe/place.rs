//! Recipe-book placement (`ServerPlaceRecipe`, `PlaceRecipeHelper`, RC §4.4): clearing the
//! grid into the inventory, choosing how many crafts to place, and moving items from the
//! inventory into the grid cells, centred like vanilla. Furnaces place cooking recipes into
//! their 1×1 input ([`place_cooking_recipe`], M9b D26).
//!
//! Which item satisfies a tag ingredient is chosen deterministically (inventory slot order,
//! then the grid), where vanilla and Paper depend on hash order (D29).

use plank_items::{ComponentType, ItemId, ItemSlot, ItemStack};

use super::RecipeManager;
use super::ingredient::Ingredient;
use super::input::CraftingInput;
use super::matching;
use super::model::{RecipeIdx, RecipeKind};
use super::stacked::StackedContents;
use crate::inventory::player::{INVENTORY_SIZE, PlayerInventory, is_damaged};
use crate::menu::slot::is_enchanted;

/// What the handler does after a placement (`RecipeBookMenu.PostPlaceAction`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PostPlace {
    /// Nothing more.
    Nothing,
    /// Send `place_ghost_recipe`: the recipe could not be crafted even once.
    PlaceGhostRecipe,
}

/// `Inventory.isUsableForCrafting`: not damaged, not enchanted, no custom name.
pub fn usable_for_crafting(stack: &ItemStack) -> bool {
    !is_damaged(stack) && !is_enchanted(stack) && !stack.has(ComponentType::CUSTOM_NAME)
}

/// A crafting grid lent to the placement: `width × height` stacks, row by row.
pub struct Grid<'a> {
    /// Width.
    pub width: usize,
    /// Height.
    pub height: usize,
    /// The cells.
    pub cells: &'a mut [ItemStack],
    /// When `Some`, the grid as it is after each `Slot.set` vanilla performs on a cell (each
    /// cell of `clearGrid`, empty or not, and the first move into an empty cell): window 0's
    /// grid recomputes and sends its result on every one of them (`InventoryMenu` has no
    /// `placingRecipe` guard, unlike the crafting table).
    pub sets: Option<Vec<Vec<ItemStack>>>,
}

impl Grid<'_> {
    /// Records the grid after a `Slot.set` on one of its cells (see [`Grid::sets`]).
    fn record_set(&mut self) {
        if let Some(sets) = &mut self.sets {
            sets.push(self.cells.to_vec());
        }
    }
}

/// `ServerPlaceRecipe.placeRecipe` for a crafting grid. Items cleared from the grid that do
/// not fit back into the inventory are pushed to `drops` (only possible in creative mode,
/// where the clear test is skipped).
pub fn place_recipe(
    manager: &RecipeManager,
    recipe: RecipeIdx,
    grid: &mut Grid<'_>,
    inventory: &mut PlayerInventory,
    use_max_items: bool,
    creative: bool,
    drops: &mut Vec<ItemStack>,
) -> PostPlace {
    let (Some(r), Some(placement)) = (manager.get(recipe), manager.placement(recipe)) else {
        return PostPlace::Nothing;
    };
    if !creative && !test_clear_grid(grid, inventory) {
        return PostPlace::Nothing;
    }
    let mut available = StackedContents::new();
    for slot in inventory.items() {
        if let ItemSlot::Stack(stack) = slot {
            account_simple(&mut available, stack);
        }
    }
    for stack in grid.cells.iter() {
        account_simple(&mut available, stack);
    }
    let ingredients: Vec<&Ingredient> = placement.ingredients.iter().collect();
    if placement.is_impossible() || available.try_pick(&ingredients, 1).is_none() {
        clear_grid(grid, inventory, creative, drops);
        return PostPlace::PlaceGhostRecipe;
    }

    let input = CraftingInput::of_grid(grid.width, grid.height, grid.cells);
    let matches_placed = matching::matches(r, &input);
    let (biggest, _) = available.try_pick_all(&ingredients, i32::MAX);
    if matches_placed
        && grid
            .cells
            .iter()
            .any(|s| !s.is_empty() && biggest.min(s.max_stack_size()) < s.count() + 1)
    {
        return PostPlace::Nothing;
    }
    let amount = if use_max_items {
        biggest
    } else if matches_placed {
        grid.cells
            .iter()
            .filter(|s| !s.is_empty())
            .map(ItemStack::count)
            .min()
            .map_or(i32::MAX, |n| n + 1)
    } else {
        1
    };
    let Some(mut picked) = available.try_pick(&ingredients, amount) else {
        return PostPlace::Nothing;
    };
    let adjusted = picked
        .iter()
        .map(|item| default_max_stack_size(*item))
        .fold(amount, i32::min);
    if adjusted != amount {
        match available.try_pick(&ingredients, adjusted) {
            Some(again) => picked = again,
            None => return PostPlace::Nothing,
        }
    }
    clear_grid(grid, inventory, creative, drops);
    let (recipe_width, recipe_height) = match &r.kind {
        RecipeKind::Shaped(shaped) => (shaped.width, shaped.height),
        _ => (grid.width, grid.height),
    };
    let (width, height) = (grid.width, grid.height);
    let entries = &placement.slots;
    place_cells(
        width,
        height,
        recipe_width,
        recipe_height,
        entries.len(),
        |entry, cell| {
            let Some(ingredient) = entries[entry] else {
                return;
            };
            let item = picked[ingredient];
            let mut remaining = adjusted;
            while remaining > 0 {
                // Moving into an empty cell is a `Slot.set`; into a filled one a `grow`.
                let was_empty = grid.cells[cell].is_empty();
                match move_item_to_grid(&mut grid.cells[cell], item, remaining, inventory) {
                    Some(left) => remaining = left,
                    None => return,
                }
                if was_empty {
                    grid.record_set();
                }
            }
        },
    );
    PostPlace::Nothing
}

/// `ServerPlaceRecipe.placeRecipe` for a furnace (`AbstractFurnaceMenu.handlePlacement`, M9b
/// D26): a 1×1 grid over the input (`slots[0]`), whose stack alone is tested by
/// `testClearGrid`; `clearGrid` empties the input and the result (`slots[1]`) into the
/// inventory (what does not fit is pushed to `drops`); the furnace's `fillStackedContents`
/// counts its input and result beside the inventory's usable items (Paper leaves the fuel out,
/// MC-243057). Returns the action and whether the slots were cleared, so the caller can replay
/// vanilla's slot writes.
pub fn place_cooking_recipe(
    manager: &RecipeManager,
    recipe: RecipeIdx,
    slots: &mut [ItemStack; 2],
    inventory: &mut PlayerInventory,
    use_max_items: bool,
    creative: bool,
    drops: &mut Vec<ItemStack>,
) -> (PostPlace, bool) {
    let (Some(r), Some(placement)) = (manager.get(recipe), manager.placement(recipe)) else {
        return (PostPlace::Nothing, false);
    };
    let RecipeKind::Cooking { ingredient, .. } = &r.kind else {
        return (PostPlace::Nothing, false);
    };
    {
        let grid = Grid {
            width: 1,
            height: 1,
            cells: &mut slots[..1],
            sets: None,
        };
        if !creative && !test_clear_grid(&grid, inventory) {
            return (PostPlace::Nothing, false);
        }
    }
    let mut available = StackedContents::new();
    for slot in inventory.items() {
        if let ItemSlot::Stack(stack) = slot {
            account_simple(&mut available, stack);
        }
    }
    for stack in slots.iter() {
        account_stack(&mut available, stack);
    }
    let ingredients: Vec<&Ingredient> = placement.ingredients.iter().collect();
    if placement.is_impossible() || available.try_pick(&ingredients, 1).is_none() {
        clear_slots(slots, inventory, creative, drops);
        return (PostPlace::PlaceGhostRecipe, true);
    }
    let input = &slots[0];
    let matches_placed = !input.is_empty() && ingredient.test(input.item());
    let (biggest, _) = available.try_pick_all(&ingredients, i32::MAX);
    if matches_placed && biggest.min(input.max_stack_size()) < input.count() + 1 {
        return (PostPlace::Nothing, false);
    }
    let amount = if use_max_items {
        biggest
    } else if matches_placed {
        input.count() + 1
    } else {
        1
    };
    let Some(mut picked) = available.try_pick(&ingredients, amount) else {
        return (PostPlace::Nothing, false);
    };
    let adjusted = picked
        .iter()
        .map(|item| default_max_stack_size(*item))
        .fold(amount, i32::min);
    if adjusted != amount {
        match available.try_pick(&ingredients, adjusted) {
            Some(again) => picked = again,
            None => return (PostPlace::Nothing, false),
        }
    }
    clear_slots(slots, inventory, creative, drops);
    let entries = &placement.slots;
    let [input, _] = slots;
    place_cells(1, 1, 1, 1, entries.len(), |entry, _| {
        let Some(index) = entries[entry] else {
            return;
        };
        let item = picked[index];
        let mut remaining = adjusted;
        while remaining > 0 {
            match move_item_to_grid(input, item, remaining, inventory) {
                Some(left) => remaining = left,
                None => return,
            }
        }
    });
    (PostPlace::Nothing, true)
}

/// `accountSimpleStack`.
fn account_simple(available: &mut StackedContents, stack: &ItemStack) {
    if !stack.is_empty() && usable_for_crafting(stack) {
        account_stack(available, stack);
    }
}

/// `accountStack`: every non-empty stack, up to its maximum stack size.
fn account_stack(available: &mut StackedContents, stack: &ItemStack) {
    if !stack.is_empty() {
        available.account(stack.item(), stack.count().min(stack.max_stack_size()));
    }
}

/// A furnace's `clearGrid`: the input, then the result, back into the inventory; what does not
/// fit is dropped.
fn clear_slots(
    slots: &mut [ItemStack],
    inventory: &mut PlayerInventory,
    creative: bool,
    drops: &mut Vec<ItemStack>,
) {
    for slot in slots {
        let stack = std::mem::take(slot);
        if !stack.is_empty() {
            let mut filled = Vec::new();
            let rest = inventory.place_back(stack, creative, &mut filled);
            if !rest.is_empty() {
                drops.push(rest);
            }
        }
    }
}

/// The item's default `max_stack_size`.
fn default_max_stack_size(item: ItemId) -> i32 {
    plank_data::items::item(item.raw()).map_or(1, |info| i32::from(info.max_stack_size))
}

/// `clearGrid`: every grid stack back into the inventory (no packets); what does not fit is
/// dropped. Each cell, empty or not, is set again (see [`Grid::sets`]).
fn clear_grid(
    grid: &mut Grid<'_>,
    inventory: &mut PlayerInventory,
    creative: bool,
    drops: &mut Vec<ItemStack>,
) {
    for index in 0..grid.cells.len() {
        let stack = std::mem::take(&mut grid.cells[index]);
        if !stack.is_empty() {
            let mut filled = Vec::new();
            let rest = inventory.place_back(stack, creative, &mut filled);
            if !rest.is_empty() {
                drops.push(rest);
            }
        }
        grid.record_set();
    }
}

/// `testClearGrid`: whether the grid's stacks fit back into the inventory.
fn test_clear_grid(grid: &Grid<'_>, inventory: &PlayerInventory) -> bool {
    let free = inventory
        .items()
        .iter()
        .take(INVENTORY_SIZE)
        .filter(|s| s.is_empty())
        .count();
    let mut planned: Vec<ItemStack> = Vec::new();
    for stack in grid.cells.iter().filter(|s| !s.is_empty()) {
        let mut stack = stack.clone();
        if inventory.slot_with_remaining_space(&stack).is_some() {
            continue;
        }
        if planned.len() > free {
            return false;
        }
        for other in &mut planned {
            if other.is_same_item(&stack)
                && other.count() != other.max_stack_size()
                && other.count() + stack.count() <= other.max_stack_size()
            {
                other.grow(stack.count());
                stack.set_count(0);
                break;
            }
        }
        if !stack.is_empty() {
            if planned.len() >= free {
                return false;
            }
            planned.push(stack);
        }
    }
    true
}

/// `moveItemToGrid`: takes up to `count` of `item` from the first usable inventory slot
/// (matching the cell's stack when it is not empty); `None` when no slot has it, else the
/// count still to move.
fn move_item_to_grid(
    cell: &mut ItemStack,
    item: ItemId,
    count: i32,
    inventory: &mut PlayerInventory,
) -> Option<i32> {
    let slot = (0..INVENTORY_SIZE).find(|&i| match inventory.get(i) {
        ItemSlot::Stack(s) => {
            s.item() == item
                && usable_for_crafting(s)
                && (cell.is_empty() || cell.is_same_item_same_components(s))
        }
        _ => false,
    })?;
    let mut source = inventory.stack(slot).unwrap_or_default();
    let taken = source.split(count);
    inventory.set_stack(slot, source);
    let n = taken.count();
    if cell.is_empty() {
        *cell = taken;
    } else {
        cell.grow(n);
    }
    Some(count - n)
}

/// `PlaceRecipeHelper.placeRecipe`: walks the grid row by row, calling
/// `emit_placement(entry, cell)` for each of `placement_count` recipe cells, centring a
/// recipe narrower or shorter than half the grid.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)] // tiny grid sizes; the centring offsets are never negative
pub fn place_cells(
    available_width: usize,
    available_height: usize,
    pattern_width: usize,
    pattern_height: usize,
    placement_count: usize,
    mut emit_placement: impl FnMut(usize, usize),
) {
    // The centring of a smaller recipe does not depend on the walk position, so the
    // first centred row and column are worked out once. The float arithmetic and its
    // truncation stay as they were: grid and recipe sizes are tiny.
    let centred_rows = (pattern_height as f32) < available_height as f32 / 2.0;
    let first_centred_row =
        (available_height as f32 / 2.0 - pattern_height as f32 / 2.0).floor() as usize;
    let centred_columns = (pattern_width as f32) < available_width as f32 / 2.0;
    let first_centred_column =
        (available_width as f32 / 2.0 - pattern_width as f32 / 2.0).floor() as usize;
    let past_pattern_column = if centred_columns {
        first_centred_column + pattern_width
    } else {
        pattern_width
    };
    let pattern_columns = if centred_columns {
        first_centred_column..past_pattern_column
    } else {
        0..pattern_width
    };
    let mut next_entry = 0;
    let mut grid_index = 0;
    let mut row = 0;
    while row < available_height {
        if centred_rows && first_centred_row > row {
            grid_index += available_width;
            row += 1;
        }
        for column in 0..available_width {
            if next_entry >= placement_count {
                return;
            }
            if pattern_columns.contains(&column) {
                emit_placement(next_entry, grid_index);
                next_entry += 1;
            } else if past_pattern_column == column {
                grid_index += available_width - column;
                break;
            }
            grid_index += 1;
        }
        row += 1;
    }
}
