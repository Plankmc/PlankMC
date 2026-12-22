//! Shift-click support: `moveItemStackTo` and the quick move rule shared by chest-like menus.
//!
//! Locked slots (D19) count as occupied: nothing merges into them and nothing is placed there.

use plank_items::ItemStack;

use super::{Access, MenuCore, MenuOutput, Slot};

/// Merge `held` into same-item stacks at the visited slots; returns whether anything moved.
fn merge_into_matching_stacks(
    slots: &[Slot],
    access: &mut Access<'_>,
    held: &mut ItemStack,
    visit_order: &[usize],
) -> bool {
    let mut merged_any = false;
    for &slot_index in visit_order {
        if held.is_empty() {
            break;
        }
        let destination = slots[slot_index];
        let Some(existing) = access.stack(&destination) else {
            continue;
        };
        if existing.is_empty() || !held.is_same_item_same_components(&existing) {
            continue;
        }
        let combined_count = existing.count() + held.count();
        let capacity = destination.max_stack_size_for(&existing);
        if combined_count <= capacity {
            held.set_count(0);
            access.put_in_place(&destination, existing.copy_with_count(combined_count));
            merged_any = true;
        } else if existing.count() < capacity {
            held.shrink(capacity - existing.count());
            access.put_in_place(&destination, existing.copy_with_count(capacity));
            merged_any = true;
        }
    }
    merged_any
}

/// Put what is left of `held` into the first empty visited slot that accepts it.
fn place_into_first_open_slot(
    slots: &[Slot],
    access: &mut Access<'_>,
    output: &mut MenuOutput,
    held: &mut ItemStack,
    visit_order: &[usize],
) -> bool {
    for &slot_index in visit_order {
        let destination = slots[slot_index];
        let Some(existing) = access.stack(&destination) else {
            continue;
        };
        if existing.is_empty() && destination.may_place(held) {
            let capacity = destination.max_stack_size_for(held);
            let placed_portion = held.split(held.count().min(capacity));
            access.put_by_player(&destination, placed_portion, output);
            // The empty-slot pass calls the slot's `setChanged` once more after
            // `setByPlayer` (a block entity counts its `setItem`, `Slot.set`'s and this one).
            access.set_changed(&destination);
            return true;
        }
    }
    false
}

/// `moveItemStackTo(stack, start, end, backwards)`: first merges into same-item stacks of
/// slots `start..end` (stackable items only), then puts the rest into the first empty slot that
/// accepts it. `stack` keeps what did not move; returns whether anything moved.
pub fn move_item_stack_to(
    menu_core: &MenuCore,
    access: &mut Access<'_>,
    output: &mut MenuOutput,
    held: &mut ItemStack,
    range_first: usize,
    range_past_last: usize,
    visit_backwards: bool,
) -> bool {
    let capped_past_last = range_past_last.min(menu_core.slots.len());
    if range_first >= capped_past_last {
        return false;
    }
    // One materialised visit order serves both passes; backwards visits run it in
    // reverse, so build it forwards and flip it in place.
    let mut slots_to_visit: Vec<usize> = (range_first..capped_past_last).collect();
    if visit_backwards {
        slots_to_visit.reverse();
    }
    // The merge pass runs before the empty slot pass, and the empty pass runs only
    // while something is still held.
    let merged_any = held.is_stackable()
        && merge_into_matching_stacks(&menu_core.slots, access, held, &slots_to_visit);
    let placed_any = !held.is_empty()
        && place_into_first_open_slot(&menu_core.slots, access, output, held, &slots_to_visit);
    merged_any || placed_any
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
