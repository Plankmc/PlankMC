//! Shift-click support: `moveItemStackTo` and the quick move rule shared by chest-like menus.
//!
//! Locked slots (D19) count as occupied: nothing merges into them and nothing is placed there.

use plank_items::ItemStack;

use super::{Access, MenuCore, MenuOutput};

/// `moveItemStackTo(stack, start, end, backwards)`: first merges into same-item stacks of
/// slots `start..end` (stackable items only), then puts the rest into the first empty slot that
/// accepts it. `stack` keeps what did not move; returns whether anything moved.
pub fn move_item_stack_to(
    core: &MenuCore,
    access: &mut Access<'_>,
    out: &mut MenuOutput,
    stack: &mut ItemStack,
    start: usize,
    end: usize,
    backwards: bool,
) -> bool {
    let end = end.min(core.slots.len());
    if start >= end {
        return false;
    }
    let order: Vec<usize> = if backwards {
        (start..end).rev().collect()
    } else {
        (start..end).collect()
    };
    let mut changed = false;
    if stack.is_stackable() {
        for &i in &order {
            if stack.is_empty() {
                break;
            }
            let slot = core.slots[i];
            let Some(target) = access.stack(&slot) else {
                continue;
            };
            if target.is_empty() || !stack.is_same_item_same_components(&target) {
                continue;
            }
            let total = target.count() + stack.count();
            let max = slot.max_stack_size_for(&target);
            if total <= max {
                stack.set_count(0);
                access.put_in_place(&slot, target.copy_with_count(total));
                changed = true;
            } else if target.count() < max {
                stack.shrink(max - target.count());
                access.put_in_place(&slot, target.copy_with_count(max));
                changed = true;
            }
        }
    }
    if !stack.is_empty() {
        for &i in &order {
            let slot = core.slots[i];
            let Some(target) = access.stack(&slot) else {
                continue;
            };
            if target.is_empty() && slot.may_place(stack) {
                let max = slot.max_stack_size_for(stack);
                let part = stack.split(stack.count().min(max));
                access.put_by_player(&slot, part, out);
                // The empty-slot pass calls the slot's `setChanged` once more after
                // `setByPlayer` (a block entity counts its `setItem`, `Slot.set`'s and this one).
                access.set_changed(&slot);
                changed = true;
                break;
            }
        }
    }
    changed
}

/// The quick move of chest-like menus (`ChestMenu`, barrel, ender chest, shulker box,
/// dispenser, hopper): the first `container_slots` slots belong to the container, the rest to
/// the player (main inventory then hotbar). Container slots move to the player's slots
/// backwards (hotbar first, from the right); player slots move into the container forwards.
pub fn chest_like_quick_move(
    core: &MenuCore,
    access: &mut Access<'_>,
    index: usize,
    container_slots: usize,
    out: &mut MenuOutput,
) -> ItemStack {
    quick_move_within(core, access, index, container_slots, core.slots.len(), out)
}

/// [`chest_like_quick_move`] with the player's slots ending at `player_end` (the crafter's
/// result preview, slot 45, comes after them and is never a target).
pub fn quick_move_within(
    core: &MenuCore,
    access: &mut Access<'_>,
    index: usize,
    container_slots: usize,
    player_end: usize,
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
    let moved = if index < container_slots {
        move_item_stack_to(
            core,
            access,
            out,
            &mut stack,
            container_slots,
            player_end,
            true,
        )
    } else {
        move_item_stack_to(core, access, out, &mut stack, 0, container_slots, false)
    };
    if !moved {
        return ItemStack::EMPTY;
    }
    if stack.is_empty() {
        access.put_by_player(&slot, ItemStack::EMPTY, out);
    } else {
        // The stack shrank in place: the slot's `setChanged`, no `setItem`.
        access.put_in_place(&slot, stack);
    }
    clicked
}
