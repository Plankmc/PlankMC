//! The stonecutter menu (`StonecutterMenu`, menu type `minecraft:stonecutter`).
//!
//! | Menu slot | Content |
//! |---|---|
//! | 0 | input (local 0) |
//! | 1 | result (local 1) |
//! | 2 .. 29 | main inventory (9-35) |
//! | 29 .. 38 | hotbar (0-8) |
//!
//! One data slot holds the selected recipe index (-1 when none). The recipes shown are the
//! stonecutting recipes whose ingredient accepts the input item, in registry order. They are
//! listed again only when the input item changes (not when its count does); the selection then
//! resets and the result empties. Button `n` (a valid index other than the selected one)
//! selects recipe `n` and puts its result in the result slot. Taking the result removes one
//! input item, refills the result while input remains, and plays
//! `minecraft:ui.stonecutter.take_result` at most once per game tick.

use plank_items::{ItemSlot, ItemStack};

use super::chest::menu_type_id;
use super::quick_move::move_item_stack_to;
use super::slot::{Slot, SlotKind, Source};
use super::workstation::{Pitch, WorkContext, WorkEffect, clear_container, local_stack, set_local};
use super::{Access, Menu, MenuCore, MenuLogic, MenuOutput, MenuPacket, PlayerState};
use crate::inventory::player::ItemDrop;
use crate::recipe::{RecipeIdx, RecipeKind, manager, matching};

/// The input slot.
pub const SLOT_INPUT: usize = 0;
/// The result slot.
pub const SLOT_RESULT: usize = 1;
/// The menu's slot count.
pub const SLOT_COUNT: usize = 38;

/// The `minecraft:stonecutter` menu id.
pub fn stonecutter_menu_type() -> Option<i32> {
    menu_type_id("minecraft:stonecutter")
}

/// The results of the stonecutting recipes that accept `item`, in registry order.
pub fn recipes_for(stack: &ItemStack) -> Vec<ItemStack> {
    entries_for(stack)
        .into_iter()
        .map(|(_, result)| result)
        .collect()
}

/// [`recipes_for`] with each result's recipe.
fn entries_for(stack: &ItemStack) -> Vec<(RecipeIdx, ItemStack)> {
    if stack.is_empty() {
        return Vec::new();
    }
    let recipes = manager();
    recipes
        .stonecutter()
        .iter()
        .filter(|entry| entry.input.test(stack.item()))
        .filter_map(|entry| match &recipes.get(entry.recipe)?.kind {
            RecipeKind::Stonecutting { result, .. } => {
                Some((entry.recipe, matching::create(result)))
            }
            _ => None,
        })
        .collect()
}

/// Whether some stonecutting recipe accepts the stack (`acceptsInput`).
pub fn accepts_input(stack: &ItemStack) -> bool {
    !stack.is_empty()
        && manager()
            .stonecutter()
            .iter()
            .any(|entry| entry.input.test(stack.item()))
}

/// The stonecutter's rules.
#[derive(Debug)]
pub struct StonecutterMenu {
    ctx: WorkContext,
    selected: i32,
    results: Vec<(RecipeIdx, ItemStack)>,
    /// The item the recipe list was built for.
    input: ItemStack,
    last_sound_time: i64,
}

impl StonecutterMenu {
    /// A stonecutter menu's rules.
    pub const fn new(ctx: WorkContext) -> Self {
        Self {
            ctx,
            // Paper's shared data slot starts at 0, not -1.
            selected: 0,
            results: Vec::new(),
            input: ItemStack::EMPTY,
            last_sound_time: -1,
        }
    }

    /// The recipe count.
    pub fn recipe_count(&self) -> usize {
        self.results.len()
    }

    fn valid_index(&self, index: i32) -> bool {
        usize::try_from(index).is_ok_and(|i| i < self.results.len())
    }

    /// `slotsChanged`: lists the recipes again when the input item changed.
    fn refresh_input(&mut self, access: &mut Access<'_>) {
        let input = local_stack(access, SLOT_INPUT);
        if input.item() != self.input.item() || (input.is_empty() != self.input.is_empty()) {
            self.input = input.clone();
            self.selected = -1;
            set_local(access, SLOT_RESULT, ItemStack::EMPTY);
            self.results = entries_for(&input);
        }
    }

    /// `setupResultSlot`.
    fn setup_result(&mut self, access: &mut Access<'_>, index: i32) {
        let result = usize::try_from(index)
            .ok()
            .and_then(|i| self.results.get(i))
            .map_or(ItemStack::EMPTY, |(_, result)| result.clone());
        set_local(access, SLOT_RESULT, result);
    }
}

/// Destination for a shift-click from `clicked_index` holding `held`.
fn destination_for_shift_click(clicked_index: usize, held: &ItemStack) -> (usize, usize, bool) {
    if clicked_index == SLOT_RESULT {
        (2, SLOT_COUNT, true)
    } else if clicked_index == SLOT_INPUT {
        (2, SLOT_COUNT, false)
    } else if accepts_input(held) {
        (SLOT_INPUT, SLOT_INPUT + 1, false)
    } else if (2..29).contains(&clicked_index) {
        (29, SLOT_COUNT, false)
    } else {
        (2, 29, false)
    }
}

impl MenuLogic for StonecutterMenu {
    fn menu_type(&self) -> Option<i32> {
        stonecutter_menu_type()
    }

    fn quick_move_stack(
        &mut self,
        menu_core: &mut MenuCore,
        slot_access: &mut Access<'_>,
        _player: &PlayerState,
        clicked_index: usize,
        output: &mut MenuOutput,
    ) -> ItemStack {
        let Some(clicked_slot) = menu_core.slots.get(clicked_index).copied() else {
            return ItemStack::EMPTY;
        };
        let Some(mut held) = slot_access.stack(&clicked_slot) else {
            output.refused_locked = true;
            return ItemStack::EMPTY;
        };
        if held.is_empty() {
            return ItemStack::EMPTY;
        }
        let original_held = held.clone();
        let (target_first, target_past_last, target_backwards) =
            destination_for_shift_click(clicked_index, &held);
        let moved = move_item_stack_to(
            menu_core,
            slot_access,
            output,
            &mut held,
            target_first,
            target_past_last,
            target_backwards,
        );
        if !moved {
            return ItemStack::EMPTY;
        }
        if held.is_empty() {
            slot_access.put_by_player(&clicked_slot, ItemStack::EMPTY, output);
        } else {
            slot_access.put_in_place(&clicked_slot, held.clone());
        }
        if held.count() == original_held.count() {
            return ItemStack::EMPTY;
        }
        self.on_take(menu_core, slot_access, clicked_index, &held, output);
        if clicked_index == SLOT_RESULT && !held.is_empty() {
            // Vanilla throws what did not fit at the player's feet after `onTake` (which may
            // refill the result slot), instead of leaving it to be overwritten.
            output.push_drop(ItemDrop {
                stack: held,
                thrown_from_hand: false,
                predicted: true,
            });
        }
        original_held
    }

    fn can_take_item_for_pick_all(&self, _core: &MenuCore, slot: usize) -> bool {
        slot != SLOT_RESULT
    }

    fn on_take(
        &mut self,
        _core: &mut MenuCore,
        access: &mut Access<'_>,
        index: usize,
        taken: &ItemStack,
        _out: &mut MenuOutput,
    ) {
        if index != SLOT_RESULT {
            return;
        }
        // `carried.onCraftedBy(player, carried.getCount())` for the stack handed to `onTake`.
        if !taken.is_empty() {
            self.ctx.note_result(taken.clone());
        }
        let mut input = local_stack(access, SLOT_INPUT);
        let used = usize::try_from(self.selected)
            .ok()
            .and_then(|i| self.results.get(i));
        if let Some(&(recipe, _)) = used {
            self.ctx.note_used_recipe(recipe, vec![input.clone()]);
        }
        input.shrink(1);
        let remaining = !input.is_empty();
        set_local(access, SLOT_INPUT, input);
        self.refresh_input(access);
        if remaining {
            self.setup_result(access, self.selected);
        }
        let time = self.ctx.lock().game_time;
        if self.last_sound_time != time {
            self.ctx.push(WorkEffect::Sound {
                name: "minecraft:ui.stonecutter.take_result",
                volume: 1.0,
                pitch: Pitch::Fixed(1.0),
            });
            self.last_sound_time = time;
        }
    }

    fn slots_changed(
        &mut self,
        _core: &mut MenuCore,
        access: &mut Access<'_>,
        _out: &mut MenuOutput,
    ) {
        self.refresh_input(access);
    }

    fn click_button(
        &mut self,
        core: &mut MenuCore,
        access: &mut Access<'_>,
        _player: &PlayerState,
        button: i32,
        out: &mut MenuOutput,
    ) -> bool {
        if self.selected == button {
            return false;
        }
        if self.valid_index(button) {
            self.selected = button;
            // Paper: `sendAllDataToRemote` between selecting and filling the result.
            core.send_all_data(&*self, access, out);
            out.packets.push(MenuPacket::OffHand);
            self.setup_result(access, button);
        }
        true
    }

    fn removed(
        &mut self,
        _core: &mut MenuCore,
        access: &mut Access<'_>,
        player: &PlayerState,
        out: &mut MenuOutput,
    ) {
        set_local(access, SLOT_RESULT, ItemStack::EMPTY);
        clear_container(access, player, out, 1);
    }

    fn data_slots(&self) -> Vec<i32> {
        vec![self.selected]
    }
}

/// `StonecutterMenu` with window id `container_id`.
pub fn new_menu(container_id: i32, ctx: WorkContext) -> Menu {
    let mut slots = Vec::with_capacity(SLOT_COUNT);
    slots.push(Slot::new(Source::Local, SLOT_INPUT, SlotKind::Plain));
    slots.push(Slot::new(Source::Local, SLOT_RESULT, SlotKind::Result));
    for i in 9..36 {
        slots.push(Slot::new(Source::Inventory, i, SlotKind::Plain));
    }
    for i in 0..9 {
        slots.push(Slot::new(Source::Inventory, i, SlotKind::Plain));
    }
    Menu::new(
        MenuCore::new(container_id, slots),
        vec![ItemSlot::Empty; 2],
        Box::new(StonecutterMenu::new(ctx)),
    )
}

#[cfg(test)]
mod tests;
