//! Crafting result slots (`ResultSlot`, RC §4.3): taking a result crafts it.
//!
//! The engine already makes a take all-or-nothing (a result slot refuses partial takes and
//! always gives its whole stack). Taking then awards the recipe, computes the remaining
//! items (Paper: with the grid's last recipe as hint, default remainders when nothing
//! matches any more), removes one item from every cell inside the recipe's box (each removal
//! sends its own result update) and puts each remainder back into its cell, merges it with
//! the cell's stack, or gives it to the inventory (dropped when it does not fit).
//!
//! Shift-clicking the result moves it into the inventory (hotbar first, from the right),
//! crafts, and the click handler repeats while the same item comes out; the part of a craft
//! that does not fit is dropped.

use plank_items::{ItemSlot, ItemStack};

use super::crafting::{CraftingLogic, RESULT_SLOT};
use super::quick_move::move_item_stack_to;
use super::{Access, MenuCore, MenuOutput, TakeCraft};
use crate::inventory::player::ItemDrop;
use crate::recipe::{CraftingInput, manager, matching};

impl CraftingLogic {
    /// `ResultSlot.checkTakeAchievements`: the recipe the result came from becomes known
    /// (`awardUsedRecipes`; special recipes are never learnt and stay "used"). Every
    /// take also remembers the craft with the grid stacks it consumed, for the
    /// `recipe_crafted` trigger (vanilla fires it whether the recipe is special or not).
    fn award_used_recipe(&mut self, ingredients: Vec<ItemStack>) {
        let Some(recipe) = self.recipe_used else {
            return;
        };
        let manager = manager();
        self.ctx.lock().book.note_crafted(recipe, ingredients);
        if manager.get(recipe).is_some_and(|r| !r.is_special()) {
            self.ctx.lock().book.award_crafted(manager, recipe);
            self.recipe_used = None;
        }
    }

    /// The grid stacks a take consumes (`craftSlots.getItems()` in vanilla), empties
    /// dropped (they match no ingredient predicate).
    fn used_ingredients(&self, access: &Access<'_>) -> Vec<ItemStack> {
        self.grid(access)
            .into_iter()
            .filter(|stack| !stack.is_empty())
            .collect()
    }

    /// Remembers the grid's recipe before the first take of a click, for Paper's full send.
    fn note_take(&self) {
        if self.recipe_before_take.get().is_none() {
            self.recipe_before_take.set(Some(self.current.is_some()));
        }
    }

    /// `ResultSlot.onTake` for the `taken` stack (the whole result for a removal or a swap,
    /// the clicked result for a quick move, whose count comes from `onQuickCraft`).
    pub(crate) fn take_result(
        &mut self,
        core: &mut MenuCore,
        access: &mut Access<'_>,
        out: &mut MenuOutput,
        taken: &ItemStack,
    ) {
        self.note_take();
        // `checkTakeAchievements`: the `crafted` statistic by `removeCount` — what a removal
        // asked for, the swap count, or what a quick move moved. The slot itself was emptied by
        // the take, so it cannot be read here.
        let count = match std::mem::take(&mut access.take_craft) {
            TakeCraft::Removed => taken.count(),
            TakeCraft::Asked(count) | TakeCraft::Swap(count) | TakeCraft::Quick(count) => count,
        };
        if count > 0 && !taken.is_empty() {
            self.ctx
                .lock()
                .book
                .note_result(taken.copy_with_count(count));
        }
        let ingredients = self.used_ingredients(access);
        self.award_used_recipe(ingredients);
        let size = self.kind.size();
        let mut grid = self.grid(access);
        let input = CraftingInput::of_grid(size, size, &grid);
        let manager = manager();
        let remaining = manager
            .find_crafting(&input, self.current)
            .and_then(|r| manager.get(r))
            .map_or_else(
                || matching::default_remaining(&input),
                |r| matching::remaining(r, &input),
            );
        for y in 0..input.height {
            for x in 0..input.width {
                let cell = x + input.left + (y + input.top) * size;
                let mut replacement = remaining
                    .get(x + y * input.width)
                    .cloned()
                    .unwrap_or_default();
                if !grid[cell].is_empty() {
                    grid[cell].shrink(1);
                    self.set_cell(core, access, out, &mut grid, cell);
                }
                if replacement.is_empty() {
                    continue;
                }
                let current = grid[cell].clone();
                if current.is_empty() {
                    grid[cell] = replacement;
                    self.set_cell(core, access, out, &mut grid, cell);
                } else if current.is_same_item_same_components(&replacement) {
                    replacement.grow(current.count());
                    grid[cell] = replacement;
                    self.set_cell(core, access, out, &mut grid, cell);
                } else if !access.inventory.add(&mut replacement, false) {
                    out.push_drop(ItemDrop {
                        stack: replacement,
                        thrown_from_hand: false,
                        predicted: true,
                    });
                }
            }
        }
        self.snapshot = grid;
    }

    /// Writes one grid cell and updates the result (a grid `setItem`/`removeItem`).
    fn set_cell(
        &mut self,
        core: &mut MenuCore,
        access: &mut Access<'_>,
        out: &mut MenuOutput,
        grid: &mut [ItemStack],
        cell: usize,
    ) {
        if let Some(slot) = access.local.get_mut(cell) {
            *slot = ItemSlot::from_stack(grid[cell].clone());
        }
        self.update_result(core, access, out, grid, None);
    }

    /// `quickMoveStack(0)`: the result into the inventory, then the craft.
    pub(crate) fn quick_move_result(
        &mut self,
        core: &mut MenuCore,
        access: &mut Access<'_>,
        out: &mut MenuOutput,
    ) -> ItemStack {
        let Some(slot) = core.slots.get(RESULT_SLOT).copied() else {
            return ItemStack::EMPTY;
        };
        let Some(mut stack) = access.stack(&slot) else {
            return ItemStack::EMPTY;
        };
        if stack.is_empty() {
            return ItemStack::EMPTY;
        }
        let clicked = stack.clone();
        let (start, end) = self.kind.inventory_slots();
        if !move_item_stack_to(core, access, out, &mut stack, start, end, true) {
            return ItemStack::EMPTY;
        }
        // `onQuickCraft` (the award), then the slot keeps what did not move.
        self.note_take();
        let ingredients = self.used_ingredients(access);
        self.award_used_recipe(ingredients);
        if stack.is_empty() {
            access.put_by_player(&slot, ItemStack::EMPTY, out);
        } else {
            access.put(&slot, stack.clone());
        }
        if stack.count() == clicked.count() {
            return ItemStack::EMPTY;
        }
        // `onQuickCraft`: what moved counts, and its `checkTakeAchievements` runs here.
        access.take_craft = TakeCraft::Quick(clicked.count() - stack.count());
        self.take_result(core, access, out, &clicked);
        if !stack.is_empty() {
            // The part of this craft that did not fit is thrown.
            out.push_drop(ItemDrop {
                stack,
                thrown_from_hand: false,
                predicted: true,
            });
        }
        clicked
    }
}

#[cfg(test)]
mod tests {
    use plank_items::hash::HashedStackRef;
    use plank_items::{ItemId, ItemStack};

    use super::super::crafting::{
        CraftingContext, crafting_table_menu, handle_placement, player_logic,
    };
    use super::super::{Click, ClickInput, MenuOutput, MenuPacket, PlayerMenus, PlayerState};
    use crate::inventory::player::PlayerInventory;
    use crate::recipe::book::RecipeBook;
    use crate::recipe::manager;
    use crate::recipe::place::PostPlace;

    fn item(name: &str, count: i32) -> ItemStack {
        plank_mojang::testing::install_registries().expect("official server jar");
        ItemStack::of(
            ItemId::from_name(&format!("minecraft:{name}")).expect(name),
            count,
        )
    }

    fn recipe(name: &str) -> u16 {
        manager().by_id(&format!("minecraft:{name}")).expect(name)
    }

    const PLAYER: PlayerState = PlayerState {
        creative: false,
        spectator: false,
        present: true,
        immobile: false,
        levels: 0,
    };

    struct Harness {
        menus: PlayerMenus,
        inv: PlayerInventory,
        ctx: CraftingContext,
    }

    impl Harness {
        fn new() -> Self {
            plank_mojang::testing::install_registries().expect("official server jar");
            let ctx = CraftingContext::new(RecipeBook::new(manager()));
            let mut menus = PlayerMenus::new();
            menus.inventory.logic = player_logic(ctx.clone());
            let mut inv = PlayerInventory::new();
            let mut out = MenuOutput::default();
            menus.send_all_data(&mut inv, None, &mut out);
            Self { menus, inv, ctx }
        }

        fn open_table(&mut self) {
            let id = self.menus.next_container_id();
            let menu = crafting_table_menu(id, self.ctx.clone());
            let mut out = MenuOutput::default();
            self.menus
                .set_open(menu, &mut self.inv, None, &PLAYER, &mut out);
            self.menus.send_all_data(&mut self.inv, None, &mut out);
        }

        fn click(&mut self, slot: i32, button: i32, input: ClickInput) -> Vec<MenuPacket> {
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
                None,
                &PLAYER,
                true,
                &mut crate::loot::random::LegacyRandom::new(0),
                &mut out,
            );
            out.packets
        }

        /// Puts `stack` on the cursor and clicks slot `slot` with it.
        fn put(&mut self, slot: i32, stack: ItemStack) -> Vec<MenuPacket> {
            match self.menus.open_menu_mut() {
                Some(menu) => menu.core.carried = stack,
                None => self.menus.inventory.core.carried = stack,
            }
            self.click(slot, 0, ClickInput::Pickup)
        }

        fn carried(&self) -> &ItemStack {
            &self.menus.container_menu().core.carried
        }

        fn local(&self, i: usize) -> ItemStack {
            self.menus.container_menu().local[i]
                .stack()
                .cloned()
                .unwrap_or_default()
        }
    }

    fn result_updates(packets: &[MenuPacket]) -> Vec<ItemStack> {
        packets
            .iter()
            .filter_map(|p| match p {
                MenuPacket::SetSlot { slot: 0, stack, .. } => Some(stack.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn grid_change_sends_the_result_at_once() {
        let mut h = Harness::new();
        let before = h.menus.inventory.core.state_id();
        let packets = h.put(1, item("oak_log", 1));
        // The result goes out first, with the next state id, while the click's own updates
        // are still suppressed.
        assert_eq!(
            packets[0],
            MenuPacket::SetSlot {
                container_id: 0,
                state_id: before + 1,
                slot: 0,
                stack: item("oak_planks", 4),
            }
        );
        assert_eq!(h.local(4), item("oak_planks", 4));
    }

    #[test]
    fn taking_the_result_crafts_and_resends_everything() {
        let mut h = Harness::new();
        h.put(1, item("oak_log", 2));
        let packets = h.click(0, 0, ClickInput::Pickup);
        assert_eq!(h.carried(), &item("oak_planks", 4));
        assert_eq!(h.local(0), item("oak_log", 1));
        // One removal, one result update; then Paper's full content after a craft click.
        assert_eq!(result_updates(&packets)[0], item("oak_planks", 4));
        assert!(
            packets
                .iter()
                .any(|p| matches!(p, MenuPacket::SetContent { .. }))
        );
        // Taking again with 4 planks carried adds 4 (all of it fits).
        h.click(0, 0, ClickInput::Pickup);
        assert_eq!(h.carried(), &item("oak_planks", 8));
        assert!(h.local(0).is_empty());
        assert!(h.local(4).is_empty());
        // The craft taught the recipe.
        let pending = h.ctx.lock().book.take_pending();
        assert_eq!(pending, [recipe("oak_planks")]);
    }

    /// `awardUsedRecipes(player, craftSlots.getItems())`: taking the result remembers
    /// the recipe with the grid stacks it consumed, for the crafted trigger.
    #[test]
    fn taking_a_result_remembers_the_used_ingredients() {
        let mut h = Harness::new();
        h.put(1, item("oak_log", 2));
        h.click(0, 0, ClickInput::Pickup);
        let crafted = h.ctx.lock().book.take_pending_crafted();
        assert_eq!(
            crafted,
            vec![(recipe("oak_planks"), vec![item("oak_log", 2)])]
        );
    }

    /// `checkTakeAchievements` awards `crafted` by the number of items taken: a pickup of
    /// the whole result, each craft of a shift-click (the part that moved), and a number-key
    /// swap into an empty hotbar slot (`onSwapCraft`).
    #[test]
    fn taking_the_result_notes_the_crafted_count() {
        let mut h = Harness::new();
        h.put(1, item("oak_log", 2));
        h.click(0, 0, ClickInput::Pickup);
        assert_eq!(
            h.ctx.lock().book.take_pending_results(),
            [item("oak_planks", 4)]
        );
        // Taking again adds the same again.
        h.click(0, 0, ClickInput::Pickup);
        assert_eq!(
            h.ctx.lock().book.take_pending_results(),
            [item("oak_planks", 4)]
        );

        let mut h = Harness::new();
        h.put(2, item("oak_log", 3));
        h.click(0, 0, ClickInput::QuickMove);
        assert_eq!(
            h.ctx.lock().book.take_pending_results(),
            [
                item("oak_planks", 4),
                item("oak_planks", 4),
                item("oak_planks", 4)
            ]
        );

        let mut h = Harness::new();
        h.put(1, item("oak_log", 1));
        h.click(0, 0, ClickInput::Swap);
        assert_eq!(h.inv.stack(0), Some(item("oak_planks", 4)));
        assert_eq!(
            h.ctx.lock().book.take_pending_results(),
            [item("oak_planks", 4)]
        );
    }

    #[test]
    fn result_take_is_all_or_nothing() {
        let mut h = Harness::new();
        h.put(1, item("oak_log", 1));
        h.menus.inventory.core.carried = item("oak_planks", 62);
        h.click(0, 0, ClickInput::Pickup);
        assert_eq!(h.carried(), &item("oak_planks", 62));
        assert_eq!(h.local(0), item("oak_log", 1));
    }

    #[test]
    fn shift_click_crafts_repeatedly() {
        let mut h = Harness::new();
        h.put(2, item("oak_log", 3));
        let packets = h.click(0, 0, ClickInput::QuickMove);
        // Hotbar first, from the right: inventory slot 8.
        assert_eq!(h.inv.stack(8), Some(item("oak_planks", 12)));
        assert!(h.local(1).is_empty() && h.local(4).is_empty());
        // Each craft removed one log: one update per removal.
        let updates = result_updates(&packets);
        assert_eq!(
            &updates[..3],
            &[
                item("oak_planks", 4),
                item("oak_planks", 4),
                ItemStack::EMPTY
            ]
        );
    }

    #[test]
    fn limited_crafting_refuses_unknown() {
        let mut h = Harness::new();
        h.ctx.lock().limited_crafting = true;
        h.put(1, item("oak_log", 1));
        assert!(h.local(4).is_empty());
        let m = manager();
        h.ctx.lock().book.add(m, &[recipe("oak_planks")]);
        // Any grid change recomputes; the recipe is known now.
        h.put(1, item("oak_log", 1));
        assert_eq!(h.local(4), item("oak_planks", 4));
    }

    #[test]
    fn crafting_table_places_and_returns_the_grid() {
        let mut h = Harness::new();
        h.inv.set_stack(3, item("oak_planks", 5));
        h.open_table();
        let ctx = h.ctx.clone();
        let mut out = MenuOutput::default();
        let menu = h.menus.open_menu_mut().unwrap();
        let action = handle_placement(
            menu,
            &ctx,
            &mut h.inv,
            recipe("stick"),
            false,
            false,
            &mut out,
        );
        assert_eq!(action, Some(PostPlace::Nothing));
        // One result update with the placed recipe; the grid holds one plank in cells 1 and
        // 4 (menu slots 2 and 5).
        assert_eq!(result_updates(&out.packets), [item("stick", 4)]);
        assert_eq!(h.local(1), item("oak_planks", 1));
        assert_eq!(h.local(4), item("oak_planks", 1));
        assert_eq!(h.inv.stack(3), Some(item("oak_planks", 3)));
        // Closing gives the grid back with `set_player_inventory`.
        let mut out = MenuOutput::default();
        h.menus.close(&mut h.inv, None, &PLAYER, &mut out);
        assert_eq!(h.inv.stack(3), Some(item("oak_planks", 5)));
        assert!(
            out.packets
                .iter()
                .all(|p| matches!(p, MenuPacket::SetPlayerInventory { .. }))
        );
        // Without the ingredients: a ghost recipe.
        h.inv.set_stack(3, ItemStack::EMPTY);
        h.open_table();
        let menu = h.menus.open_menu_mut().unwrap();
        let mut out = MenuOutput::default();
        let action = handle_placement(
            menu,
            &ctx,
            &mut h.inv,
            recipe("stick"),
            false,
            false,
            &mut out,
        );
        assert_eq!(action, Some(PostPlace::PlaceGhostRecipe));
    }

    #[test]
    fn inventory_grid_placement_updates_the_result_per_cell_write() {
        let mut h = Harness::new();
        h.inv.set_stack(0, item("oak_log", 3));
        let ctx = h.ctx.clone();
        h.ctx
            .lock()
            .book
            .add(manager(), &[recipe("oak_planks"), recipe("stick")]);
        let place = |h: &mut Harness, name: &str| {
            let mut out = MenuOutput::default();
            let action = handle_placement(
                &mut h.menus.inventory,
                &ctx,
                &mut h.inv,
                recipe(name),
                false,
                false,
                &mut out,
            );
            (action, result_updates(&out.packets))
        };
        // Window 0 has no `placingRecipe` guard: `clearGrid` sets each of the four cells (an
        // empty result each), then the log moved into the empty cell 0 is one more set.
        let (action, updates) = place(&mut h, "oak_planks");
        assert_eq!(action, Some(PostPlace::Nothing));
        assert_eq!(
            updates,
            [
                ItemStack::EMPTY,
                ItemStack::EMPTY,
                ItemStack::EMPTY,
                ItemStack::EMPTY,
                item("oak_planks", 4)
            ]
        );
        assert_eq!(h.local(0), item("oak_log", 1));
        assert_eq!(h.local(4), item("oak_planks", 4));
        // Placing again (+1) on the matching grid: `clearGrid` puts the log back first (four
        // empty results), then two logs move into the empty cell 0 (one set).
        let (_, updates) = place(&mut h, "oak_planks");
        assert_eq!(
            updates,
            [
                ItemStack::EMPTY,
                ItemStack::EMPTY,
                ItemStack::EMPTY,
                ItemStack::EMPTY,
                item("oak_planks", 4)
            ]
        );
        assert_eq!(h.local(0), item("oak_log", 2));
        // A ghost recipe (no sticks' planks) still clears the grid: four updates.
        let (action, updates) = place(&mut h, "stick");
        assert_eq!(action, Some(PostPlace::PlaceGhostRecipe));
        assert_eq!(updates, vec![ItemStack::EMPTY; 4]);
        assert!(h.local(0).is_empty() && h.local(4).is_empty());
        assert_eq!(h.inv.stack(0), Some(item("oak_log", 3)));
    }
}
