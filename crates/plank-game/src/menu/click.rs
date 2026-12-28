//! `container_click`: the packet handler (vanilla `handleContainerClick` with Paper's
//! changes) and the click table (`AbstractContainerMenu.doClick`, II §3.4–3.5).
//!
//! Paper behaviours copied (II §6.1): `stillValid` checked first (an invalid menu ignores the
//! click entirely); negative slots other than −1 and −999 are ignored *after* remote updates
//! were suppressed (they stay suppressed until the next accepted click, as in Paper);
//! spectators' clicks are skipped (except drags, which Paper runs without an event) and the
//! client's predictions are then corrected by the normal resync; the carried stack is cleared
//! before it is dropped; a `PICKUP` on a slot whose limit is not 99 resends that slot (and the
//! result slot of crafting menus) at once; drag ends set slots without equipment callbacks;
//! a click with button 40 inside another menu resends window 0's off-hand; a full send after a
//! click on a crafting result with a recipe (the menu type decides).
//!
//! Plank's own rule (D19): a click on a locked slot (or a swap with one) changes nothing and
//! answers with a full resend of the menu.
//!
//! Bundles' click overrides (`overrideStackedOnOther` / `overrideOtherStackedOnMe`) run
//! before the normal pickup rules: a bundle in the cursor takes from (primary) or gives to
//! (secondary on an empty slot) the clicked slot, and a bundle in the slot takes the carried
//! stack or gives one back, with the weight limit. The selected entry (kept from the
//! `bundle_item_selected` packet) is the one taken out, and the insert/remove/fail sounds are
//! queued in [`MenuOutput::sounds`] for the application to play.

use plank_items::components::container::{BundleContents, MutableBundle};
use plank_items::components::records::SoundHolder;
use plank_items::hash::{HashCache, HashedStackRef};
use plank_items::registry::{Ref, SoundEvents};
use plank_items::{ComponentType, ComponentValue, ItemStack};

use super::slot::Slot;
use super::{
    Access, MenuCore, MenuLogic, MenuOutput, MenuPacket, MenuPitch, MenuSound, MenuSoundPos,
    PlayerMenus, PlayerState, Storage, TakeCraft, split,
};
use crate::inventory::player::{ItemDrop, PlayerInventory, SLOT_OFFHAND};

/// `AbstractContainerMenu.SLOT_CLICKED_OUTSIDE`.
pub const SLOT_CLICKED_OUTSIDE: i32 = -999;
/// The off-hand button of a `SWAP` (`Inventory.SLOT_OFFHAND`).
pub const OFFHAND_BUTTON: i32 = 40;

/// The kind of a click (`ContainerInput`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClickInput {
    /// Left/right click.
    Pickup,
    /// Shift click.
    QuickMove,
    /// Number key or off-hand key.
    Swap,
    /// Middle click (creative).
    Clone,
    /// Drop key.
    Throw,
    /// Drag.
    QuickCraft,
    /// Double click.
    PickupAll,
}

/// A `container_click` packet.
#[derive(Debug, Clone, PartialEq)]
pub struct Click {
    /// Window id.
    pub container_id: i32,
    /// The client's state id.
    pub state_id: i32,
    /// Clicked slot (−999 outside the window).
    pub slot: i32,
    /// Button.
    pub button: i32,
    /// Kind.
    pub input: ClickInput,
    /// The slots the client changed, with their predicted content.
    pub changed: Vec<(i32, HashedStackRef<'static>)>,
    /// The predicted carried stack.
    pub carried: HashedStackRef<'static>,
}

impl PlayerMenus {
    /// Handles a `container_click` for the container menu. `still_valid` is the open menu's
    /// `stillValid` (always true for window 0); `external` is the open menu's external storage;
    /// `random` is the level random (`Entity.level().getRandom()`), drawn by the bundle sounds.
    #[allow(clippy::too_many_arguments)]
    pub fn handle_click(
        &mut self,
        click: &Click,
        inventory: &mut PlayerInventory,
        external: Option<&mut dyn Storage>,
        player: &PlayerState,
        still_valid: bool,
        random: &mut dyn crate::loot::random::RandomSource,
        out: &mut MenuOutput,
    ) {
        let PlayerMenus {
            inventory: window0,
            open,
            cache,
            ..
        } = self;
        match open.as_mut() {
            Some(menu) => handle(
                menu,
                Some(&mut window0.core),
                cache,
                click,
                inventory,
                external,
                player,
                still_valid,
                random,
                out,
            ),
            None => handle(
                window0,
                None,
                cache,
                click,
                inventory,
                None,
                player,
                still_valid,
                random,
                out,
            ),
        }
    }

    /// `AbstractContainerMenu.setSelectedBundleItemIndex` (`bundle_item_selected`): toggles
    /// the selected entry of the bundle in `slot_index` of the open menu (window 0 when none
    /// is open). Vanilla changes the stack object in place (`ItemStack.set`), so nothing is
    /// broadcast.
    pub fn set_selected_bundle_item_index(
        &mut self,
        inventory: &mut PlayerInventory,
        external: Option<&mut dyn Storage>,
        slot_index: i32,
        selected_item_index: i32,
    ) {
        let PlayerMenus {
            inventory: window0,
            open,
            ..
        } = self;
        let menu = match open.as_mut() {
            Some(menu) => menu,
            None => window0,
        };
        let (core, _, mut access) = split!(menu, inventory, external);
        let Some(slot) = usize::try_from(slot_index)
            .ok()
            .and_then(|index| core.slots.get(index).copied())
        else {
            return;
        };
        let Some(mut stack) = access.stack(&slot) else {
            return;
        };
        let Some(ComponentValue::BundleContents(contents)) =
            stack.get(ComponentType::BUNDLE_CONTENTS)
        else {
            return;
        };
        let mut contents = MutableBundle::from_contents(contents);
        contents.toggle_selected(selected_item_index);
        set_bundle_contents(&mut stack, contents.to_contents());
        access.put_silent(&slot, stack);
    }
}

/// Paper's `sendOffHandSlotChange` on window 0's core: the off-hand slot update with window
/// 0's next state id.
fn off_hand_packet(window0: &mut MenuCore, inventory: &PlayerInventory) -> MenuPacket {
    let state_id = window0.increment_state_id();
    MenuPacket::SetSlot {
        container_id: super::INVENTORY_CONTAINER_ID,
        state_id,
        slot: i16::try_from(super::SHIELD_SLOT).unwrap_or(i16::MAX),
        stack: inventory.client_view(SLOT_OFFHAND),
    }
}

/// `handleContainerClick` for `menu`; `window0` is window 0's core when `menu` is another
/// menu (for Paper's off-hand resends).
#[allow(clippy::too_many_arguments)]
fn handle(
    menu: &mut super::Menu,
    mut window0: Option<&mut MenuCore>,
    cache: &mut HashCache,
    click: &Click,
    inventory: &mut PlayerInventory,
    external: Option<&mut dyn Storage>,
    player: &PlayerState,
    still_valid: bool,
    random: &mut dyn crate::loot::random::RandomSource,
    out: &mut MenuOutput,
) {
    // Paper: `if (player.isImmobile()) return;` first — dead, dying, sleeping, removed or
    // disconnected players' clicks are ignored outright, before anything is suppressed.
    if player.immobile {
        return;
    }
    if menu.core.container_id != click.container_id || !still_valid {
        return;
    }
    if !menu.core.is_valid_slot_index(click.slot) {
        return;
    }
    let full_resync = click.state_id != menu.core.state_id();
    menu.core.suppress_remote_updates();
    if click.slot < -1 && click.slot != SLOT_CLICKED_OUTSIDE {
        // Paper returns here with remote updates still suppressed.
        return;
    }
    let other_menu = window0.is_some();
    let from = out.packets.len();
    let (core, logic, mut access) = split!(menu, inventory, external, Some(random));
    let mut off_hand_slot = |core: &mut MenuCore, access: &Access<'_>| match window0.as_deref_mut()
    {
        Some(window0) => off_hand_packet(window0, access.inventory),
        None => off_hand_packet(core, access.inventory),
    };
    if click.input == ClickInput::QuickCraft || !player.spectator {
        do_click(
            core,
            logic.as_mut(),
            &mut access,
            player,
            out,
            click.slot,
            click.button,
            click.input,
        );
    }
    core.equipment_sets |= access.equipment_sets;
    if access.local_changed {
        access.local_changed = false;
        let times = std::mem::take(&mut access.local_notifications);
        logic.slots_changed_times(core, &mut access, out, times);
    }
    for index in from..out.packets.len() {
        if matches!(out.packets[index], MenuPacket::OffHand) {
            out.packets[index] = off_hand_slot(core, &access);
        }
    }
    if click.input != ClickInput::QuickCraft && logic.full_send_after_click(&access, click.slot) {
        core.send_all_data(logic.as_ref(), &access, out);
        out.packets.push(off_hand_slot(core, &access));
    }
    for (slot, hashed) in &click.changed {
        core.set_remote_slot_unsafe(*slot, hashed.clone());
    }
    core.set_remote_carried(click.carried.clone());
    core.resume_remote_updates();
    let refused = out.refused_locked;
    // `broadcastFullState` and `broadcastChanges` both run the menu's slot listener first.
    logic.update_derived_slots(&mut access);
    if full_resync || refused {
        core.send_all_data(logic.as_ref(), &access, out);
        out.packets.push(off_hand_slot(core, &access));
    } else {
        core.broadcast_changes(logic.as_ref(), &access, cache, out);
    }
    if click.button == OFFHAND_BUTTON && other_menu {
        out.packets.push(off_hand_slot(core, &access));
    }
}

/// `doClick`.
#[allow(clippy::too_many_arguments)] // mirrors vanilla's parameters plus the split menu
pub fn do_click(
    core: &mut MenuCore,
    logic: &mut dyn MenuLogic,
    access: &mut Access<'_>,
    player: &PlayerState,
    out: &mut MenuOutput,
    slot_index: i32,
    button: i32,
    input: ClickInput,
) {
    logic.before_click(core, access);
    if input == ClickInput::QuickCraft {
        quick_craft(core, logic, access, player, out, slot_index, button);
        return;
    }
    if core.quickcraft_status != 0 {
        core.reset_quick_craft();
        return;
    }
    match input {
        ClickInput::Pickup | ClickInput::QuickMove if button == 0 || button == 1 => {
            if slot_index == SLOT_CLICKED_OUTSIDE {
                if !core.carried.is_empty() {
                    let stack = if button == 0 {
                        // Paper clears the carried stack before dropping it.
                        std::mem::take(&mut core.carried)
                    } else {
                        core.carried.split(1)
                    };
                    drop_stack(out, stack, true);
                }
            } else if input == ClickInput::QuickMove {
                quick_move(core, logic, access, player, out, slot_index);
            } else if !try_item_click_override(core, logic, access, player, out, slot_index, button)
            {
                pickup(core, logic, access, player, out, slot_index, button);
            }
        }
        ClickInput::Swap if (0..9).contains(&button) || button == OFFHAND_BUTTON => {
            swap(core, logic, access, player, out, slot_index, button);
        }
        ClickInput::Clone if player.creative && core.carried.is_empty() && slot_index >= 0 => {
            let Some(slot) = slot_at(core, slot_index) else {
                return;
            };
            let Some(item) = access.stack(&slot) else {
                out.refused_locked = true;
                return;
            };
            if !item.is_empty() {
                core.carried = item.copy_with_count(item.max_stack_size());
            }
        }
        ClickInput::Throw if core.carried.is_empty() && slot_index >= 0 => {
            throw(core, logic, access, player, out, slot_index, button);
        }
        ClickInput::PickupAll if slot_index >= 0 => {
            pickup_all(core, logic, access, player, out, slot_index, button);
        }
        _ => {}
    }
}

fn slot_at(core: &MenuCore, index: i32) -> Option<Slot> {
    usize::try_from(index)
        .ok()
        .and_then(|i| core.slots.get(i).copied())
}

fn drop_stack(out: &mut MenuOutput, stack: ItemStack, thrown_from_hand: bool) {
    if !stack.is_empty() {
        out.push_drop(ItemDrop {
            stack,
            thrown_from_hand,
            predicted: true,
        });
    }
}

/// `canItemQuickReplace(slot, stack, ignoreSize = true)`; a locked slot never qualifies.
fn can_item_quick_replace(access: &Access<'_>, slot: &Slot, stack: &ItemStack) -> bool {
    match access.stack(slot) {
        None => false,
        Some(item) if item.is_empty() => true,
        Some(item) => {
            item.is_same_item_same_components(stack) && item.count() <= stack.max_stack_size()
        }
    }
}

/// `getQuickCraftPlaceCount`.
fn quick_craft_place_count(slots: usize, kind: i32, stack: &ItemStack) -> i32 {
    match kind {
        0 => stack.count() / i32::try_from(slots).unwrap_or(i32::MAX).max(1),
        1 => 1,
        2 => stack.max_stack_size(),
        _ => stack.count(),
    }
}

/// The drag protocol (header 0 start, 1 add slot, 2 end; type 0 split evenly, 1 one each,
/// 2 full stacks in creative).
#[allow(clippy::too_many_arguments)]
fn quick_craft(
    core: &mut MenuCore,
    logic: &mut dyn MenuLogic,
    access: &mut Access<'_>,
    player: &PlayerState,
    out: &mut MenuOutput,
    slot_index: i32,
    button: i32,
) {
    let expected = core.quickcraft_status;
    core.quickcraft_status = button & 3;
    let status = core.quickcraft_status;
    if ((expected != 1 || status != 2) && expected != status) || core.carried.is_empty() {
        core.reset_quick_craft();
    } else if status == 0 {
        core.quickcraft_type = (button >> 2) & 3;
        let kind = core.quickcraft_type;
        if kind == 0 || kind == 1 || (kind == 2 && player.creative) {
            core.quickcraft_status = 1;
            core.quickcraft_slots.clear();
        } else {
            core.reset_quick_craft();
        }
    } else if status == 1 {
        // Paper: no negative slots.
        let Some(slot) = slot_at(core, slot_index) else {
            return;
        };
        let index = usize::try_from(slot_index).unwrap_or_default();
        if can_item_quick_replace(access, &slot, &core.carried)
            && slot.may_place(&core.carried)
            && (core.quickcraft_type == 2
                || usize::try_from(core.carried.count()).unwrap_or(0) > core.quickcraft_slots.len())
            && logic.can_drag_to(core, index)
            && !core.quickcraft_slots.contains(&index)
        {
            core.quickcraft_slots.push(index);
        }
    } else if status == 2 {
        if !core.quickcraft_slots.is_empty() {
            if core.quickcraft_slots.len() == 1 {
                let single = core.quickcraft_slots[0];
                let kind = core.quickcraft_type;
                core.reset_quick_craft();
                do_click(
                    core,
                    logic,
                    access,
                    player,
                    out,
                    i32::try_from(single).unwrap_or(i32::MAX),
                    kind,
                    ClickInput::Pickup,
                );
                return;
            }
            let mut source = core.carried.clone();
            if source.is_empty() {
                core.reset_quick_craft();
                return;
            }
            let mut remaining = core.carried.count();
            let chosen = core.quickcraft_slots.clone();
            let n = chosen.len();
            for index in chosen {
                let slot = core.slots[index];
                let carried = &core.carried;
                if can_item_quick_replace(access, &slot, carried)
                    && slot.may_place(carried)
                    && (core.quickcraft_type == 2
                        || usize::try_from(carried.count()).unwrap_or(0) >= n)
                    && logic.can_drag_to(core, index)
                {
                    let carry = access.stack(&slot).map_or(0, |s| s.count());
                    let max = source
                        .max_stack_size()
                        .min(slot.max_stack_size_for(&source));
                    let new_count = (quick_craft_place_count(n, core.quickcraft_type, &source)
                        + carry)
                        .min(max);
                    remaining -= new_count - carry;
                    // Paper sets the dragged slots through its inventory view: no equipment
                    // callbacks.
                    access.put(&slot, source.copy_with_count(new_count));
                }
            }
            source.set_count(remaining);
            core.carried = source;
        }
        core.reset_quick_craft();
    } else {
        core.reset_quick_craft();
    }
}

/// `QUICK_MOVE` on a slot: repeat the menu's quick move while it moves the same item.
fn quick_move(
    core: &mut MenuCore,
    logic: &mut dyn MenuLogic,
    access: &mut Access<'_>,
    player: &PlayerState,
    out: &mut MenuOutput,
    slot_index: i32,
) {
    let Some(slot) = slot_at(core, slot_index) else {
        return;
    };
    let Some(item) = access.stack(&slot) else {
        out.refused_locked = true;
        return;
    };
    if !slot.may_pickup(&item, player) {
        return;
    }
    let index = usize::try_from(slot_index).unwrap_or_default();
    let mut clicked = logic.quick_move_stack(core, access, player, index, out);
    while !clicked.is_empty()
        && access
            .stack(&slot)
            .is_some_and(|current| current.is_same_item(&clicked))
    {
        clicked = logic.quick_move_stack(core, access, player, index, out);
    }
}

/// `tryRemove(amount, maxAmount)`: `Slot.remove` (the storage's `removeItem`: the stack
/// shrinks in place and a block-entity container counts one `setChanged`), then, when the slot
/// is left empty, `setByPlayer(EMPTY)` (`Slot.set`: `setItem` and `Slot.setChanged`; an
/// emptied armor slot plays no equip sound and records the change).
pub fn try_remove(
    access: &mut Access<'_>,
    slot: &Slot,
    player: &PlayerState,
    amount: i32,
    max_amount: i32,
    out: &mut MenuOutput,
) -> Option<ItemStack> {
    let mut item = access.stack(slot)?;
    if !slot.may_pickup(&item, player) {
        return None;
    }
    if !slot.allow_modification(&item, player) && max_amount < item.count() {
        return None;
    }
    let amount = amount.min(max_amount);
    let result = if slot.is_result() {
        access.take_craft = TakeCraft::Asked(amount.min(item.count()));
        // `ResultContainer.removeItem` takes the whole stack.
        std::mem::take(&mut item)
    } else if amount > 0 {
        item.split(amount)
    } else {
        ItemStack::EMPTY
    };
    if result.is_empty() {
        return None;
    }
    let emptied = item.is_empty();
    access.remove(slot, item);
    if emptied {
        access.put(slot, ItemStack::EMPTY);
        if let Some(equipment) = slot.equipment_slot() {
            out.record_equip(equipment, result.clone(), ItemStack::EMPTY);
        }
    }
    Some(result)
}

/// `safeTake`: `tryRemove`, then `onTake`.
#[allow(clippy::too_many_arguments)] // vanilla's parameters plus the split menu
pub fn safe_take(
    core: &mut MenuCore,
    logic: &mut dyn MenuLogic,
    access: &mut Access<'_>,
    player: &PlayerState,
    out: &mut MenuOutput,
    index: usize,
    amount: i32,
    max_amount: i32,
) -> ItemStack {
    let slot = core.slots[index];
    match try_remove(access, &slot, player, amount, max_amount, out) {
        Some(taken) => {
            logic.on_take(core, access, index, &taken, out);
            taken
        }
        None => ItemStack::EMPTY,
    }
}

/// `safeInsert(stack, amount)`: returns what is left of `stack`.
pub fn safe_insert(
    access: &mut Access<'_>,
    slot: &Slot,
    mut stack: ItemStack,
    amount: i32,
    out: &mut MenuOutput,
) -> ItemStack {
    if stack.is_empty() || !slot.may_place(&stack) {
        return stack;
    }
    let Some(existing) = access.stack(slot) else {
        return stack;
    };
    let n = amount
        .min(stack.count())
        .min(slot.max_stack_size_for(&stack) - existing.count());
    if n <= 0 {
        return stack;
    }
    if existing.is_empty() {
        let part = stack.split(n);
        access.put_by_player(slot, part, out);
    } else if existing.is_same_item_same_components(&stack) {
        stack.shrink(n);
        access.put_by_player(slot, existing.copy_with_count(existing.count() + n), out);
    }
    stack
}

/// `PICKUP` on a slot.
#[allow(clippy::too_many_arguments)]
fn pickup(
    core: &mut MenuCore,
    logic: &mut dyn MenuLogic,
    access: &mut Access<'_>,
    player: &PlayerState,
    out: &mut MenuOutput,
    slot_index: i32,
    button: i32,
) {
    let Some(slot) = slot_at(core, slot_index) else {
        return;
    };
    let index = usize::try_from(slot_index).unwrap_or_default();
    let Some(clicked) = access.stack(&slot) else {
        out.refused_locked = true;
        return;
    };
    let primary = button == 0;
    if clicked.is_empty() {
        if !core.carried.is_empty() {
            let amount = if primary { core.carried.count() } else { 1 };
            let carried = std::mem::take(&mut core.carried);
            core.carried = safe_insert(access, &slot, carried, amount, out);
        }
    } else if slot.may_pickup(&clicked, player) {
        if core.carried.is_empty() {
            let amount = if primary {
                clicked.count()
            } else {
                (clicked.count() + 1) / 2
            };
            if let Some(taken) = try_remove(access, &slot, player, amount, i32::MAX, out) {
                core.carried = taken.clone();
                logic.on_take(core, access, index, &taken, out);
            }
        } else if slot.may_place(&core.carried) {
            if clicked.is_same_item_same_components(&core.carried) {
                let amount = if primary { core.carried.count() } else { 1 };
                let carried = std::mem::take(&mut core.carried);
                core.carried = safe_insert(access, &slot, carried, amount, out);
            } else if core.carried.count() <= slot.max_stack_size_for(&core.carried) {
                let carried = std::mem::replace(&mut core.carried, clicked);
                access.put_by_player(&slot, carried, out);
            }
        } else if clicked.is_same_item_same_components(&core.carried) {
            let room = core.carried.max_stack_size() - core.carried.count();
            if let Some(taken) = try_remove(access, &slot, player, clicked.count(), room, out) {
                core.carried.grow(taken.count());
                logic.on_take(core, access, index, &taken, out);
            }
        }
    }
    access.set_changed(&slot);
    // Paper (CraftBukkit): make sure the client has the right content of a slot whose limit is
    // not 99, and the result slot of crafting menus.
    if slot.max_stack_size() != super::slot::CONTAINER_MAX_STACK {
        let state_id = core.increment_state_id();
        out.packets.push(MenuPacket::SetSlot {
            container_id: core.container_id,
            state_id,
            slot: i16::try_from(index).unwrap_or(i16::MAX),
            stack: core.view(access, index),
        });
        if logic.is_crafting() {
            let state_id = core.increment_state_id();
            out.packets.push(MenuPacket::SetSlot {
                container_id: core.container_id,
                state_id,
                slot: 0,
                stack: core.view(access, 0),
            });
        }
    }
}

/// `AbstractContainerMenu.tryItemClickBehaviourOverride`: a bundle in the carried stack
/// overrides a click on the slot, else a bundle in the slot overrides a click on itself. Returns
/// whether the override handled the click.
fn try_item_click_override(
    core: &mut MenuCore,
    logic: &mut dyn MenuLogic,
    access: &mut Access<'_>,
    player: &PlayerState,
    out: &mut MenuOutput,
    slot_index: i32,
    button: i32,
) -> bool {
    let Some(slot) = slot_at(core, slot_index) else {
        return false;
    };
    let index = usize::try_from(slot_index).unwrap_or_default();
    if is_bundle(&core.carried) {
        return bundle_stacked_on_other(core, logic, access, player, out, index, &slot, button);
    }
    let clicked = access.stack(&slot).unwrap_or_default();
    is_bundle(&clicked)
        && bundle_other_stacked_on_me(core, access, player, &slot, &clicked, button, out)
}

/// Whether `stack` is a bundle (its item's own defaults carry the contents).
fn is_bundle(stack: &ItemStack) -> bool {
    !stack.is_empty()
        && stack
            .defaults()
            .get(ComponentType::BUNDLE_CONTENTS)
            .is_some()
}

/// The contents of `stack`'s bundle component (`None` when it has none).
fn bundle_contents(stack: &ItemStack) -> Option<BundleContents> {
    match stack.get(ComponentType::BUNDLE_CONTENTS) {
        Some(ComponentValue::BundleContents(contents)) => Some((**contents).clone()),
        _ => None,
    }
}

/// Writes `contents` into `stack`'s bundle component.
fn set_bundle_contents(stack: &mut ItemStack, contents: BundleContents) {
    stack.set(
        ComponentType::BUNDLE_CONTENTS,
        ComponentValue::BundleContents(std::sync::Arc::new(contents)),
    );
}

/// The bundle sounds (`SoundEvents.BUNDLE_*`).
const BUNDLE_INSERT: &str = "minecraft:item.bundle.insert";
const BUNDLE_INSERT_FAIL: &str = "minecraft:item.bundle.insert_fail";
const BUNDLE_REMOVE_ONE: &str = "minecraft:item.bundle.remove_one";

/// The pitch of a bundle sound: `0.8 + nextFloat × 0.4` from the level random, drawn when
/// vanilla plays the sound (inside the click), or the fixed `1.0` of the fail sound.
const BUNDLE_PITCH_BASE: f32 = 0.8;
const BUNDLE_PITCH_SPREAD: f32 = 0.4;

/// Queues a bundle sound at the acting player (`Entity.playSound`), heard by everyone but the
/// player itself (`Player.playSound` passes itself as the excepted entity). A random pitch is
/// drawn here, at the point vanilla draws it, from the click's level random.
fn bundle_sound(
    out: &mut MenuOutput,
    access: &mut Access<'_>,
    name: &str,
    volume: f32,
    random_pitch: bool,
) {
    let pitch = if !random_pitch {
        MenuPitch::Fixed(1.0)
    } else if let Some(random) = access.random.as_deref_mut() {
        MenuPitch::Fixed(BUNDLE_PITCH_BASE + random.next_float() * BUNDLE_PITCH_SPREAD)
    } else {
        debug_assert!(
            false,
            "a bundle sound is played from a click, which has the level random"
        );
        MenuPitch::Random {
            base: BUNDLE_PITCH_BASE,
            spread: BUNDLE_PITCH_SPREAD,
        }
    };
    let Some(sound) = Ref::<SoundEvents>::from_name(name) else {
        return;
    };
    out.sounds.push(MenuSound {
        sound: SoundHolder::Reference(sound),
        pos: MenuSoundPos::Player,
        volume,
        pitch,
        except_player: true,
        at: out.packets.len(),
    });
}

/// `BundleItem.toggleSelectedItem(stack, selectedItem)` on the stack in `slot`: in place, with
/// no `setChanged` (vanilla mutates the stack object the slot holds).
fn toggle_bundle_selection(access: &mut Access<'_>, slot: &Slot, stack: &ItemStack, selected: i32) {
    let Some(ComponentValue::BundleContents(contents)) = stack.get(ComponentType::BUNDLE_CONTENTS)
    else {
        return;
    };
    let mut contents = MutableBundle::from_contents(contents);
    contents.toggle_selected(selected);
    let mut stack = stack.clone();
    set_bundle_contents(&mut stack, contents.to_contents());
    access.put_silent(slot, stack);
}

/// `BundleItem.overrideStackedOnOther`: the carried bundle takes from (primary) or gives to
/// (secondary on an empty slot) the clicked slot. Always handled once the bundle has contents.
#[allow(clippy::too_many_arguments)] // vanilla's parameters plus the split menu
fn bundle_stacked_on_other(
    core: &mut MenuCore,
    logic: &mut dyn MenuLogic,
    access: &mut Access<'_>,
    player: &PlayerState,
    out: &mut MenuOutput,
    index: usize,
    slot: &Slot,
    button: i32,
) -> bool {
    let Some(contents) = bundle_contents(&core.carried) else {
        return false;
    };
    let Some(other) = access.stack(slot) else {
        out.refused_locked = true;
        return false;
    };
    let mut contents = MutableBundle::from_contents(&contents);
    let primary = button == 0;
    if primary && !other.is_empty() {
        let max = contents.max_insertable(&other);
        let mut taken = safe_take(core, logic, access, player, out, index, other.count(), max);
        if contents.try_insert(&mut taken) > 0 {
            bundle_sound(out, access, BUNDLE_INSERT, 0.8, true);
        } else {
            bundle_sound(out, access, BUNDLE_INSERT_FAIL, 1.0, false);
        }
        set_bundle_contents(&mut core.carried, contents.to_contents());
        access.set_changed(slot);
        access.local_changed = true;
        true
    } else if !primary && other.is_empty() {
        if let Some(removed) = contents.remove_one() {
            let mut remainder = safe_insert(access, slot, removed, i32::MAX, out);
            if remainder.is_empty() {
                bundle_sound(out, access, BUNDLE_REMOVE_ONE, 0.8, true);
            } else {
                contents.try_insert(&mut remainder);
            }
        }
        set_bundle_contents(&mut core.carried, contents.to_contents());
        access.set_changed(slot);
        access.local_changed = true;
        true
    } else {
        false
    }
}

/// `BundleItem.overrideOtherStackedOnMe`: the bundle in the slot takes the carried stack
/// (primary) or gives one stack back to the carried stack (secondary on an empty carried
/// stack).
#[allow(clippy::too_many_arguments)] // vanilla's parameters plus the split menu
fn bundle_other_stacked_on_me(
    core: &mut MenuCore,
    access: &mut Access<'_>,
    player: &PlayerState,
    slot: &Slot,
    clicked: &ItemStack,
    button: i32,
    out: &mut MenuOutput,
) -> bool {
    let primary = button == 0;
    if primary && core.carried.is_empty() {
        toggle_bundle_selection(access, slot, clicked, -1);
        return false;
    }
    let Some(contents) = bundle_contents(clicked) else {
        return false;
    };
    let mut clicked = clicked.clone();
    let mut contents = MutableBundle::from_contents(&contents);
    if primary && !core.carried.is_empty() {
        if slot.allow_modification(&clicked, player) && contents.try_insert(&mut core.carried) > 0 {
            bundle_sound(out, access, BUNDLE_INSERT, 0.8, true);
        } else {
            bundle_sound(out, access, BUNDLE_INSERT_FAIL, 1.0, false);
        }
        set_bundle_contents(&mut clicked, contents.to_contents());
        access.put(slot, clicked);
        access.set_changed(slot);
        access.local_changed = true;
        true
    } else if !primary && core.carried.is_empty() {
        if slot.allow_modification(&clicked, player)
            && let Some(removed) = contents.remove_one()
        {
            bundle_sound(out, access, BUNDLE_REMOVE_ONE, 0.8, true);
            core.carried = removed;
        }
        set_bundle_contents(&mut clicked, contents.to_contents());
        access.put(slot, clicked);
        access.set_changed(slot);
        access.local_changed = true;
        true
    } else {
        toggle_bundle_selection(access, slot, &clicked, -1);
        false
    }
}

/// `SWAP` with hotbar slot `button` (0–8) or the off-hand (40).
#[allow(clippy::too_many_arguments)]
fn swap(
    core: &mut MenuCore,
    logic: &mut dyn MenuLogic,
    access: &mut Access<'_>,
    player: &PlayerState,
    out: &mut MenuOutput,
    slot_index: i32,
    button: i32,
) {
    // Paper: no negative slots.
    let Some(target) = slot_at(core, slot_index) else {
        return;
    };
    let index = usize::try_from(slot_index).unwrap_or_default();
    let source_index = usize::try_from(button).unwrap_or(SLOT_OFFHAND);
    let (Some(mut source), Some(target_item)) =
        (access.inventory.stack(source_index), access.stack(&target))
    else {
        out.refused_locked = true;
        return;
    };
    if source.is_empty() && target_item.is_empty() {
        return;
    }
    if source.is_empty() {
        if target.may_pickup(&target_item, player) {
            access
                .inventory
                .set_stack(source_index, target_item.clone());
            access.put_by_player(&target, ItemStack::EMPTY, out);
            // `onSwapCraft(target.getCount())` before `onTake`.
            access.take_craft = TakeCraft::Swap(target_item.count());
            logic.on_take(core, access, index, &target_item, out);
            access.take_craft = TakeCraft::Removed;
        }
    } else if target_item.is_empty() {
        if target.may_place(&source) {
            let max = target.max_stack_size_for(&source);
            if source.count() > max {
                let part = source.split(max);
                access.inventory.set_stack(source_index, source);
                access.put_by_player(&target, part, out);
            } else {
                access.inventory.set_stack(source_index, ItemStack::EMPTY);
                access.put_by_player(&target, source, out);
            }
        }
    } else if target.may_pickup(&target_item, player) && target.may_place(&source) {
        let max = target.max_stack_size_for(&source);
        if source.count() > max {
            let part = source.split(max);
            access.inventory.set_stack(source_index, source);
            access.put_by_player(&target, part, out);
            // No `onSwapCraft` in this branch: the count stays 0.
            access.take_craft = TakeCraft::Swap(0);
            logic.on_take(core, access, index, &target_item, out);
            access.take_craft = TakeCraft::Removed;
            let mut rest = target_item;
            if !access.inventory.add(&mut rest, player.creative) {
                drop_stack(out, rest, true);
            }
        } else {
            access
                .inventory
                .set_stack(source_index, target_item.clone());
            access.put_by_player(&target, source, out);
            access.take_craft = TakeCraft::Swap(0);
            logic.on_take(core, access, index, &target_item, out);
            access.take_craft = TakeCraft::Removed;
        }
    }
}

/// `THROW`: one item (button 0) or the whole stack (button 1, repeated while the slot refills
/// with the same item, as result slots do).
#[allow(clippy::too_many_arguments)]
fn throw(
    core: &mut MenuCore,
    logic: &mut dyn MenuLogic,
    access: &mut Access<'_>,
    player: &PlayerState,
    out: &mut MenuOutput,
    slot_index: i32,
    button: i32,
) {
    let Some(slot) = slot_at(core, slot_index) else {
        return;
    };
    let index = usize::try_from(slot_index).unwrap_or_default();
    let Some(item) = access.stack(&slot) else {
        out.refused_locked = true;
        return;
    };
    let amount = if button == 0 { 1 } else { item.count() };
    if !player.can_drop_items() {
        return;
    }
    let mut taken = safe_take(core, logic, access, player, out, index, amount, i32::MAX);
    drop_stack(out, taken.clone(), true);
    if button == 1 {
        while !taken.is_empty()
            && access
                .stack(&slot)
                .is_some_and(|current| current.is_same_item(&taken))
        {
            if !player.can_drop_items() {
                return;
            }
            taken = safe_take(core, logic, access, player, out, index, amount, i32::MAX);
            drop_stack(out, taken.clone(), true);
        }
    }
}

/// `PICKUP_ALL` (double click): two passes collecting matching stacks into the carried one,
/// the first skipping full stacks.
fn pickup_all(
    core: &mut MenuCore,
    logic: &mut dyn MenuLogic,
    access: &mut Access<'_>,
    player: &PlayerState,
    out: &mut MenuOutput,
    slot_index: i32,
    button: i32,
) {
    let Some(slot) = slot_at(core, slot_index) else {
        return;
    };
    let view = access.slot(&slot).client_view();
    // Vanilla collects only when the clicked slot is empty or cannot be picked up.
    if core.carried.is_empty() || (!view.is_empty() && slot.may_pickup(&view, player)) {
        return;
    }
    let n = core.slots.len();
    let order: Vec<usize> = if button == 0 {
        (0..n).collect()
    } else {
        (0..n).rev().collect()
    };
    let mut sink = MenuOutput::default();
    for pass in 0..2 {
        for &i in &order {
            if core.carried.count() >= core.carried.max_stack_size() {
                break;
            }
            let target = core.slots[i];
            let Some(item) = access.stack(&target) else {
                continue;
            };
            if !item.is_empty()
                && can_item_quick_replace(access, &target, &core.carried)
                && target.may_pickup(&item, player)
                && logic.can_take_item_for_pick_all(core, i)
                && (pass != 0 || item.count() != item.max_stack_size())
            {
                let room = core.carried.max_stack_size() - core.carried.count();
                let removed = safe_take(
                    core,
                    logic,
                    access,
                    player,
                    &mut sink,
                    i,
                    item.count(),
                    room,
                );
                core.carried.grow(removed.count());
            }
        }
    }
    // A worn item gathered up still changes what the player wears.
    out.equips.append(&mut sink.equips);
}

#[cfg(test)]
mod tests;
