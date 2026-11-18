//! The inventory packets (vanilla `ServerGamePacketListenerImpl` with Paper's changes):
//! `set_carried_item`, `set_creative_mode_slot`, `container_click`, `container_close`,
//! `pick_item_from_block`, `pick_item_from_entity`, `bundle_item_selected` and the hand swap
//! of `player_action`.

use std::borrow::Cow;

use plank_game::inventory::player::ItemDrop;
use plank_game::menu::{Click, ClickInput, MenuOutput};
use plank_game::world::BlockWorld;
use plank_items::creative::{is_item_enabled, is_valid_data, validate_creative_stack};
use plank_items::hash::HashedStackRef;
use plank_items::wire::DelimitedStackRef;
use plank_items::{ItemId, ItemStack};
use plank_ports::ConnectionId;
use plank_protocol::packets::play::block::PlayerActionKind;
use plank_protocol::packets::play::inventory::ClickType;
use plank_protocol::packets::play::{
    self, ContainerClick, PickItemFromBlock, SetCreativeModeSlot, SetHeldSlot,
};
use plank_protocol::types::{DelimitedStack, HashedStack, VarInt};
use plank_types::{BlockPos, GameMode, TextComponent};
use tracing::{debug, warn};

use super::{deliver, drop_event, equipment, player_state};
use crate::game::ServerState;

/// Standing eye height.
const EYE_HEIGHT: f64 = 1.62;
/// `block_interaction_range` base value.
const BLOCK_INTERACTION_RANGE: f64 = 4.5;
/// The creative mode modifier of `block_interaction_range`.
const CREATIVE_RANGE_BONUS: f64 = 0.5;
/// `handlePickItemFromBlock`'s extra reach.
const PICK_BLOCK_BUFFER: f64 = 1.0;

/// Handles the inventory packets; any other packet is ignored.
pub(crate) fn handle_packet(
    state: &mut ServerState,
    connection: ConnectionId,
    packet: play::Serverbound,
) {
    use play::Serverbound as S;
    match packet {
        S::SetCarriedItem(p) => set_carried_item(state, connection, p.slot),
        S::SetCreativeModeSlot(p) => set_creative_mode_slot(state, connection, &p),
        S::ContainerClick(p) => container_click(state, connection, &p),
        S::ContainerClose(_) => container_close(state, connection),
        S::PickItemFromBlock(p) => pick_item_from_block(state, connection, p),
        S::PlayerAction(p) if p.action == PlayerActionKind::SwapItemWithOffhand => {
            swap_hands(state, connection);
        }
        // `pick_item_from_entity`: players are the only entities so far, and picking one gives
        // nothing. `bundle_item_selected`: bundles are not modelled; the selected entry only
        // matters to their own clicks.
        _ => {}
    }
}

/// `handleSetCarriedItem` (Paper): a slot outside the hotbar kicks, the current slot is
/// ignored, a change updates the equipment others see at once.
fn set_carried_item(state: &mut ServerState, connection: ConnectionId, slot: i16) {
    let Some(player) = state.players.get_mut(&connection) else {
        return;
    };
    let Ok(slot) = u8::try_from(slot) else {
        return invalid_hotbar(player);
    };
    if slot >= 9 {
        return invalid_hotbar(player);
    }
    if slot == player.inventory().items.selected() {
        return;
    }
    player.inventory_mut().items.set_selected(slot);
    equipment::detect_changes(&mut state.players, connection);
}

fn invalid_hotbar(player: &mut crate::game::player::Player) {
    warn!("{} tried to set an invalid carried item", player.name());
    player.kick(TextComponent::text("Invalid hotbar selection (Hacking?)"));
}

/// Count, item, added `(type, bytes)` and removed types of a creative stack.
type DelimitedParts<'a> = (i32, i32, Vec<(i32, &'a [u8])>, &'a [i32]);

/// The structural form of a creative stack for `plank-items`.
fn delimited(stack: &DelimitedStack) -> DelimitedParts<'_> {
    match stack {
        DelimitedStack::Empty => (0, 0, Vec::new(), &[]),
        DelimitedStack::Item(item) => (
            item.count,
            item.item,
            item.added
                .iter()
                .map(|c| (c.component_type, c.value.as_ref()))
                .collect(),
            &item.removed,
        ),
    }
}

/// `handleSetCreativeModeSlot` (D20): the stack is decoded and validated first (a failure
/// is a protocol error, like vanilla's decoder); then, in creative mode only, a valid slot
/// takes the stack (no echo) and a negative slot drops it, throttled.
fn set_creative_mode_slot(
    state: &mut ServerState,
    connection: ConnectionId,
    packet: &SetCreativeModeSlot,
) {
    let Some(player) = state.players.get_mut(&connection) else {
        return;
    };
    let (count, item, added, removed) = delimited(&packet.stack);
    let decoded = validate_creative_stack(&DelimitedStackRef {
        count,
        item,
        added: &added,
        removed,
    });
    let stack = match decoded {
        Ok(stack) => stack,
        Err(e) => {
            debug!("{} sent an invalid creative stack: {e}", player.name());
            player.kick(TextComponent::translatable(
                "disconnect.genericReason",
                vec![TextComponent::text("Internal Exception: Protocol error")],
            ));
            return;
        }
    };
    if player.game_mode() != GameMode::Creative || !is_item_enabled(stack.item()) {
        return;
    }
    let slot = packet.slot;
    let valid_data = is_valid_data(&stack);
    if plank_items::creative::is_valid_slot(slot) && valid_data {
        let mut out = MenuOutput::default();
        let inv = player.inventory_mut();
        inv.menus.set_creative_slot(
            &mut inv.items,
            usize::try_from(slot).unwrap_or_default(),
            stack,
            &mut out,
        );
        deliver(
            &mut state.players,
            &mut state.block_changes.context.events,
            connection,
            out,
        );
        equipment::detect_changes(&mut state.players, connection);
    } else if slot < 0 && valid_data {
        if player.inventory_mut().allow_creative_drop() {
            if !stack.is_empty() {
                let event = drop_event(
                    player,
                    ItemDrop {
                        stack,
                        thrown_from_hand: true,
                        predicted: true,
                    },
                );
                state.block_changes.context.events.push(event);
            }
        } else {
            warn!(
                "Player {} was dropping items too fast in creative mode, ignoring.",
                player.name()
            );
        }
    }
}

fn hashed(stack: &HashedStack) -> HashedStackRef<'static> {
    match &stack.0 {
        None => HashedStackRef::default(),
        Some(item) => HashedStackRef {
            item: item.item,
            count: item.count,
            added: Cow::Owned(
                item.added
                    .iter()
                    .map(|c| (c.component_type, c.hash))
                    .collect(),
            ),
            removed: Cow::Owned(item.removed.clone()),
        },
    }
}

const fn click_input(kind: ClickType) -> ClickInput {
    match kind {
        ClickType::Pickup => ClickInput::Pickup,
        ClickType::QuickMove => ClickInput::QuickMove,
        ClickType::Swap => ClickInput::Swap,
        ClickType::Clone => ClickInput::Clone,
        ClickType::Throw => ClickInput::Throw,
        ClickType::QuickCraft => ClickInput::QuickCraft,
        ClickType::PickupAll => ClickInput::PickupAll,
    }
}

/// `handleContainerClick` (see `plank_game::menu::click`), then Paper's immediate equipment
/// update.
fn container_click(state: &mut ServerState, connection: ConnectionId, packet: &ContainerClick) {
    let Some(player) = state.players.get_mut(&connection) else {
        return;
    };
    let click = Click {
        container_id: packet.container_id.0,
        state_id: packet.state_id.0,
        slot: i32::from(packet.slot),
        button: i32::from(packet.button),
        input: click_input(packet.input),
        changed: packet
            .changed_slots
            .iter()
            .map(|c| (i32::from(c.slot), hashed(&c.stack)))
            .collect(),
        carried: hashed(&packet.carried),
    };
    let player_state = player_state(player);
    let mut out = MenuOutput::default();
    let inv = player.inventory_mut();
    // Container menus other than window 0 (W4-M) lend their storage and validity here.
    inv.menus
        .handle_click(&click, &mut inv.items, None, &player_state, true, &mut out);
    if out.refused_locked {
        debug!(
            "{}: a click touched a locked stack and was refused",
            player.name()
        );
    }
    deliver(
        &mut state.players,
        &mut state.block_changes.context.events,
        connection,
        out,
    );
    equipment::detect_changes(&mut state.players, connection);
}

/// `handleContainerClose`: vanilla ignores the window id and closes the container menu
/// (window 0's close returns the carried stack and empties the 2x2 grid).
fn container_close(state: &mut ServerState, connection: ConnectionId) {
    let Some(player) = state.players.get_mut(&connection) else {
        return;
    };
    let player_state = player_state(player);
    let mut out = MenuOutput::default();
    let inv = player.inventory_mut();
    inv.menus
        .close(&mut inv.items, None, &player_state, &mut out);
    deliver(
        &mut state.players,
        &mut state.block_changes.context.events,
        connection,
        out,
    );
}

/// `SWAP_ITEM_WITH_OFFHAND` (after `player_loaded`, not for spectators): the hands are
/// exchanged and the trackers get entity event 55; the player's own slots follow in the next
/// broadcast. A locked hand refuses and resends the whole menu.
fn swap_hands(state: &mut ServerState, connection: ConnectionId) {
    let Some(player) = state.players.get_mut(&connection) else {
        return;
    };
    if !player.client_loaded() || player.is_spectator() {
        return;
    }
    let inv = player.inventory_mut();
    if !inv.items.swap_hands() {
        let mut out = MenuOutput::default();
        inv.menus.send_all_data(&mut inv.items, None, &mut out);
        deliver(
            &mut state.players,
            &mut state.block_changes.context.events,
            connection,
            out,
        );
        return;
    }
    equipment::detect_changes(&mut state.players, connection);
}

/// `ServerPlayer.drop(all)` for `DROP_ITEM` / `DROP_ALL_ITEMS` (`player_action` 5 and 4,
/// handled with Paper's drop-rate kick by the item entity package): one item or the whole
/// selected stack leaves the inventory, the container menu records that the client already
/// removed it (no slot update to the thrower, spike S5), the stack is thrown, and the
/// trackers see the new main hand at once. Returns whether anything was dropped (nothing from
/// an empty or locked slot).
#[allow(
    dead_code,
    reason = "called by the player_action 4/5 handler of W3-K once the lead merges W3"
)]
pub(crate) fn drop_selected(state: &mut ServerState, connection: ConnectionId, all: bool) -> bool {
    let Some(player) = state.players.get_mut(&connection) else {
        return false;
    };
    if player.is_spectator() {
        return false;
    }
    let inv = player.inventory_mut();
    let removed = inv.items.remove_from_selected(all);
    if removed.is_empty() {
        return false;
    }
    let selected = usize::from(inv.items.selected());
    let remaining = inv.items.client_view(selected);
    inv.menus
        .set_container_remote_inventory_slot(selected, &remaining);
    let event = drop_event(
        player,
        ItemDrop {
            stack: removed,
            thrown_from_hand: true,
            predicted: true,
        },
    );
    state.block_changes.context.events.push(event);
    equipment::detect_changes(&mut state.players, connection);
    true
}

/// Whether the block's box is within reach of the player's eyes
/// (`isWithinBlockInteractionRange(pos, 1.0)`).
fn within_pick_range(eye: [f64; 3], pos: BlockPos, creative: bool) -> bool {
    let range = BLOCK_INTERACTION_RANGE
        + if creative { CREATIVE_RANGE_BONUS } else { 0.0 }
        + PICK_BLOCK_BUFFER;
    let min = [f64::from(pos.x), f64::from(pos.y), f64::from(pos.z)];
    let distance_sqr: f64 = (0..3)
        .map(|i| {
            let d = (min[i] - eye[i]).max(eye[i] - (min[i] + 1.0)).max(0.0);
            d * d
        })
        .sum();
    distance_sqr < range * range
}

/// `handlePickItemFromBlock` with the probe's clone items (D25). Copying block entity data
/// (`includeData`) is not done yet.
fn pick_item_from_block(
    state: &mut ServerState,
    connection: ConnectionId,
    packet: PickItemFromBlock,
) {
    let Some(player) = state.players.get(&connection) else {
        return;
    };
    let pos = player.pos();
    let creative = player.game_mode() == GameMode::Creative;
    if !within_pick_range([pos.x, pos.y + EYE_HEIGHT, pos.z], packet.pos, creative) {
        return;
    }
    let block_state = {
        let blocks = state.level_blocks();
        if !blocks.is_loaded(packet.pos) {
            return;
        }
        blocks.state(packet.pos)
    };
    let Some(item) = plank_data::blocks::block_index(block_state)
        .and_then(plank_data::items::clone_item)
        .and_then(|id| ItemId::from_raw(u32::from(id)))
        .filter(|item| !item.is_air())
    else {
        return;
    };
    try_pick_item(state, connection, ItemStack::of(item, 1));
}

/// `tryPickItem`: select the matching hotbar slot, swap a matching inventory slot into the
/// hotbar, or (creative) put the stack into a suitable hotbar slot; then `set_held_slot` and
/// window 0's changes.
fn try_pick_item(state: &mut ServerState, connection: ConnectionId, stack: ItemStack) {
    let Some(player) = state.players.get_mut(&connection) else {
        return;
    };
    if !is_item_enabled(stack.item()) {
        return;
    }
    let creative = player.game_mode() == GameMode::Creative;
    let inv = player.inventory_mut();
    match inv.items.find_slot_matching(&stack) {
        Some(slot) if slot < 9 => inv.items.set_selected(u8::try_from(slot).unwrap_or(0)),
        Some(slot) => {
            inv.items.pick_slot(slot);
        }
        None if creative => {
            inv.items.add_and_pick(stack);
        }
        None => {}
    }
    let selected = inv.items.selected();
    let mut out = MenuOutput::default();
    inv.menus
        .broadcast_inventory_changes(&mut inv.items, &mut out);
    player.send(&SetHeldSlot {
        slot: VarInt(i32::from(selected)),
    });
    deliver(
        &mut state.players,
        &mut state.block_changes.context.events,
        connection,
        out,
    );
    equipment::detect_changes(&mut state.players, connection);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pick_range_is_measured_to_the_block_box() {
        let eye = [0.5, 1.62, 0.5];
        assert!(within_pick_range(eye, BlockPos::new(5, 1, 0), false));
        assert!(!within_pick_range(eye, BlockPos::new(6, 1, 0), false));
        assert!(within_pick_range(eye, BlockPos::new(6, 1, 0), true));
        assert!(!within_pick_range(eye, BlockPos::new(7, 1, 0), true));
    }
}
