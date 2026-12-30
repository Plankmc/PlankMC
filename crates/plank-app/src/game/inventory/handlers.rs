//! The inventory packets (vanilla `ServerGamePacketListenerImpl` with Paper's changes):
//! `set_carried_item`, `set_creative_mode_slot`, `container_click`, `container_close`,
//! `pick_item_from_block`, `pick_item_from_entity`, `bundle_item_selected` and the hand swap
//! of `player_action`.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::Arc;

use plank_game::entity::pick_result::pick_result;
use plank_game::entity::store::Visibility;
use plank_game::interaction::rules::can_use_game_master_blocks;
use plank_game::inventory::player::ItemDrop;
use plank_game::menu::{Click, ClickInput, MenuOutput};
use plank_game::world::BlockWorld;
use plank_items::codec::ErrorKind;
use plank_items::components::records::BlockStateProperties;
use plank_items::creative::{
    is_item_enabled, is_valid_data, validate_creative_stack, validate_held_creative_stack,
};
use plank_items::hash::HashedStackRef;
use plank_items::wire::DelimitedStackRef;
use plank_items::{ComponentType, ComponentValue, ItemId, ItemStack};
use plank_ports::ConnectionId;
use plank_protocol::packets::play::block::PlayerActionKind;
use plank_protocol::packets::play::inventory::ClickType;
use plank_protocol::packets::play::{
    self, ContainerClick, PickItemFromBlock, SetCreativeModeSlot, SetHeldSlot,
};
use plank_protocol::types::{DelimitedStack, HashedStack, VarInt};
use plank_types::log_text;
use plank_types::{BlockPos, GameMode, TextComponent};
use tracing::{debug, warn};

use super::client_checks::OfficialChecks;
use super::{deliver_now, player_state};
use crate::game::village::merchant::TradeAnswer;
use crate::game::{ServerState, containers, recipes};

/// Standing eye height.
const EYE_HEIGHT: f64 = 1.62_f32 as f64;
/// `block_interaction_range` base value.
const BLOCK_INTERACTION_RANGE: f64 = 4.5;
/// The creative mode modifier of `block_interaction_range`.
const CREATIVE_RANGE_BONUS: f64 = 0.5;
/// Half the width of a player's bounding box.
const PLAYER_HALF_WIDTH: f64 = 0.3;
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
        S::BundleItemSelected(p) => bundle_item_selected(state, connection, p),
        S::PickItemFromBlock(p) => pick_item_from_block(state, connection, p),
        S::PlayerAction(p) if p.action == PlayerActionKind::SwapItemWithOffhand => {
            swap_hands(state, connection);
        }
        S::PickItemFromEntity(p) => {
            pick_item_from_entity(state, connection, p.entity_id.0, p.include_data);
        }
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
    // M10 D29 (FO): a hotbar change stops a use of the main hand.
    state.stop_using_main_hand(connection);
    state.detect_equipment_updates(connection);
}

fn invalid_hotbar(player: &mut crate::game::player::Player) {
    warn!(
        "{} tried to set an invalid carried item",
        log_text(player.name())
    );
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

/// `handleSetCreativeModeSlot` (D20): outside creative mode the packet is skipped before
/// the stack codec ever runs (vanilla's `HAS_INFINITE_MATERIALS` modifier), so its stack
/// is not decoded at all. In creative mode the stack is decoded and validated (a failure
/// is a protocol error, like vanilla's decoder); a valid slot then takes the stack (no
/// echo) and a negative slot drops it, throttled.
fn set_creative_mode_slot(
    state: &mut ServerState,
    connection: ConnectionId,
    packet: &SetCreativeModeSlot,
) {
    let Some(player) = state.players.get_mut(&connection) else {
        return;
    };
    if player.game_mode() != GameMode::Creative {
        return;
    }
    let (count, item, added, removed) = delimited(&packet.stack);
    let sent = DelimitedStackRef {
        count,
        item,
        added: &added,
        removed,
    };
    let mut decoded = validate_creative_stack(&sent, &OfficialChecks);
    // Moving a stack is two packets, the first clearing its slot: one the player already has
    // is taken back whatever its size.
    if decoded
        .as_ref()
        .is_err_and(|e| e.kind() == ErrorKind::Unsupported)
        && player.inventory().keeps_item(item)
        && let Ok(held) = validate_held_creative_stack(&sent, &OfficialChecks)
        && player.inventory().keeps(&held)
    {
        decoded = Ok(held);
    }
    let stack = match decoded {
        Ok(stack) => stack,
        // Valid on the official server, but beyond what Plank reads or takes from a client:
        // the slot stays as it was and the client is told so.
        Err(e) if e.kind() == ErrorKind::Unsupported => {
            debug!(
                "{} sent a creative stack Plank does not take: {e}",
                log_text(player.name())
            );
            let mut out = MenuOutput::default();
            let inv = player.inventory_mut();
            inv.menus.send_all_data(&mut inv.items, None, &mut out);
            deliver_now(state, connection, out);
            return;
        }
        Err(e) => {
            debug!(
                "{} sent an invalid creative stack: {e}",
                log_text(player.name())
            );
            player.kick(TextComponent::translatable(
                "disconnect.genericReason",
                vec![TextComponent::text("Internal Exception: Protocol error")],
            ));
            return;
        }
    };
    if !is_item_enabled(stack.item()) {
        return;
    }
    let slot = packet.slot;
    let valid_data = is_valid_data(&stack);
    if plank_items::creative::is_valid_slot(slot) && valid_data {
        let mut out = MenuOutput::default();
        let slot = usize::try_from(slot).unwrap_or_default();
        let inv = player.inventory_mut();
        // What the client was not shown is not lost to its click: it is thrown at its feet.
        let unshown = inv.unshown_stack(slot, &stack);
        inv.note_let_go(slot, &stack);
        if inv
            .menus
            .set_creative_slot(&mut inv.items, slot, stack, &mut out)
        {
            inv.client_filled(slot);
            if let Some(unshown) = unshown {
                out.drops.push(ItemDrop {
                    stack: unshown,
                    thrown_from_hand: false,
                    predicted: true,
                });
            }
        }
        deliver_now(state, connection, out);
        state.detect_equipment_updates(connection);
    } else if slot < 0 && valid_data {
        // The item entities' `dropSpamThrottler` (logged and ignored over its threshold).
        state.creative_drop(connection, stack);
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
/// update. What the click's commit pushed to the world outbox (comparator neighbour updates)
/// goes out first. A craft awards its recipe during the click (`ResultSlot.onTake`) and the broadcast
/// runs the inventory trigger before each slot's update, so the `recipe_book_add`s go out
/// before the click's slot updates.
fn container_click(state: &mut ServerState, connection: ConnectionId, packet: &ContainerClick) {
    let Some(player) = state.players.get(&connection) else {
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
    let name = player.name().to_owned();
    let mut out = MenuOutput::default();
    let mark = state.outbox_len();
    let before = crate::game::village::merchant::before_take(state, connection);
    // A container menu lends its storage and validity (M7 W4-M).
    containers::with_menus_random(
        state,
        connection,
        |menus, items, external, still_valid, random| {
            menus.handle_click(
                &click,
                items,
                external,
                &player_state,
                still_valid,
                random,
                &mut out,
            );
        },
    );
    // The block entity's `setChanged` calls reach the comparators inside the click, so their
    // neighbour updates go out before the click's slot updates.
    state.drain_phase_outbox(mark);
    if out.refused_locked {
        debug!(
            "{}: a click touched a locked stack and was refused",
            log_text(&name)
        );
    }
    // M11e ME: the trade event of a take from a merchant's result slot, inside the click
    // like Paper's.
    let mut answer = crate::game::village::merchant::ask_pending_trade(state, connection);
    if matches!(answer, Some(TradeAnswer::Refused)) {
        answer = None;
        crate::game::village::merchant::refuse_trade(state, connection, before.as_ref());
        // Nothing of the refused take is sent or thrown.
        out = MenuOutput::default();
    }
    // A thrown trade result leaves after its trade.
    let thrown =
        if matches!(answer, Some(TradeAnswer::Allowed(_))) && click.input == ClickInput::Throw {
            out.drop_marks.clear();
            std::mem::take(&mut out.drops)
        } else {
            Vec::new()
        };
    let announce = state
        .world
        .level_state
        .rules()
        .get_bool("show_advancement_messages");
    let awards = if let Some(player) = state.players.get_mut(&connection) {
        // The craft's award, then the inventory trigger of the broadcast (both before the
        // click's slot updates, like vanilla).
        let awards = recipes::flush_crafted(player, announce);
        recipes::inventory_changed(player, announce);
        awards
    } else {
        Vec::new()
    };
    for (key, amount) in awards {
        state.award_stat(connection, key, amount);
    }
    // A saddle or armour the click changed on a mount, before the equipment update.
    containers::announce_mount_equipment(state, click.input);
    deliver_now(state, connection, out);
    state.detect_equipment_updates(connection);
    // The merchant's own bookkeeping of the trade.
    let trade = crate::game::village::merchant::finish_pending_trade(
        state,
        connection,
        answer,
        before.as_ref(),
    );
    if let Some(trade) = trade {
        // The first throw of a Ctrl+Q goes on, also when the drop is refused.
        for drop in thrown {
            crate::game::village::merchant::drop_result(state, connection, drop.stack);
        }
        if click.input == ClickInput::Throw && click.button == 1 {
            crate::game::village::merchant::repeat_throw(state, connection, &trade);
        }
    }
}

/// `handleBundleItemSelectedPacket`: the entry of a bundle the player scrolled to, toggled on
/// the bundle in that slot of the open menu (nothing is sent back: the client did it itself).
fn bundle_item_selected(
    state: &mut ServerState,
    connection: ConnectionId,
    packet: play::BundleItemSelected,
) {
    containers::with_menus(state, connection, |menus, items, external, _| {
        menus.set_selected_bundle_item_index(
            items,
            external,
            packet.slot_id.0,
            packet.selected_item_index.0,
        );
    });
}

/// `handleContainerClose`: vanilla ignores the window id and closes the container menu
/// (window 0's close returns the carried stack and empties the 2x2 grid).
fn container_close(state: &mut ServerState, connection: ConnectionId) {
    let Some(player) = state.players.get(&connection) else {
        return;
    };
    let player_state = player_state(player);
    let mut out = MenuOutput::default();
    containers::with_menus(state, connection, |menus, items, external, _| {
        menus.close(items, external, &player_state, &mut out);
    });
    deliver_now(state, connection, out);
    // The container's `stopOpen` (M7 W4-M).
    containers::menu_closed(state, connection);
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
    let before = player.inventory_mut().items.off_hand_stack();
    if !player.inventory_mut().items.swap_hands() {
        let mut out = MenuOutput::default();
        containers::with_menus(state, connection, |menus, items, external, _| {
            menus.send_all_data(items, external, &mut out);
        });
        deliver_now(state, connection, out);
        return;
    }
    // M10 D29 (FO): swapping the hands stops the use.
    state.stop_using_item(connection);
    // `LivingEntity.onEquipItem` runs while the equipment changes are collected, before they
    // are broadcast: an item that fits the off hand (a shield) plays its equip sound.
    if let Some(player) = state.players.get_mut(&connection) {
        let after = player.inventory_mut().items.off_hand_stack();
        let mut out = MenuOutput::default();
        plank_game::menu::on_equip_item(
            plank_items::components::equippable::EquipmentSlot::Offhand,
            &before,
            &after,
            &mut out,
        );
        deliver_now(state, connection, out);
    }
    state.detect_equipment_updates(connection);
}

/// `ServerPlayer.drop(all)` for `DROP_ITEM` / `DROP_ALL_ITEMS` (`player_action` 5 and 4,
/// reached through the item entities' `drop_from_hand`, which applies Paper's drop-rate kick):
/// one item or the whole selected stack leaves the inventory, the container menu records that
/// the client already removed it (no slot update to the thrower, spike S5), the stack is
/// thrown (viewers see the swing, then the item), and the trackers see the new main hand at
/// once. Returns whether anything was dropped (nothing from an empty or locked slot).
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
    state.drop_from_player(connection, removed, true);
    // M10 D36: a drop from the hand resets the attack strength at packet time (S17).
    state.tracking.strength_event(
        connection,
        plank_game::combat::strength::StrengthEvent::Drop,
    );
    state.detect_equipment_updates(connection);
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

/// `handlePickItemFromBlock` with the probe's clone items (D25): the clone stack's
/// implicit components first (a banner's patterns and name, with or without data), then
/// the block-owned data when the client asked for it in creative, as vanilla orders them.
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
    let mut stack = ItemStack::of(item, 1);
    // `BlockState.getCloneItemStack` first: a banner keeps its patterns and name even
    // when no block data was asked for (`AbstractBannerBlock.getCloneItemStack`).
    {
        let blocks = state.level_blocks();
        if let Some(entity) = blocks.block_entity(packet.pos) {
            plank_game::blocks::families::block_entity::apply_implicit_components(
                entity, &mut stack,
            );
        }
    }
    // `LightBlock.getCloneItemStack`: the block's level, with or without data.
    if let Some(level) = light_level(block_state) {
        let properties = BTreeMap::from([("level".to_owned(), level.to_owned())]);
        stack.set(
            ComponentType::BLOCK_STATE,
            ComponentValue::BlockState(Arc::new(BlockStateProperties { properties })),
        );
    }
    // `includeData = hasInfiniteMaterials() && packet.includeData()`.
    if creative && packet.include_data {
        add_block_data_to_item(state, packet.pos, &mut stack);
    }
    try_pick_item(state, connection, stack);
}

/// The `level` of a light block.
fn light_level(block_state: u16) -> Option<&'static str> {
    (plank_data::blocks::block_of_state(block_state)?.name == "minecraft:light")
        .then(|| plank_data::blocks::property_of(block_state, "level"))
        .flatten()
}

/// `handlePickItemFromEntity`: within reach, the entity's pick result goes through
/// `tryPickItem` (a dragon part picks as its dragon; a player gives nothing). A game master
/// asking for data on a player or mannequin also gets its profile.
fn pick_item_from_entity(
    state: &mut ServerState,
    connection: ConnectionId,
    id: i32,
    include_data: bool,
) {
    let Some(player) = state.players.get(&connection) else {
        return;
    };
    let wants_profile = include_data
        && can_use_game_master_blocks(player.game_mode(), state.op_level(player.uuid()));
    let target = state
        .players
        .iter()
        .find(|(_, other)| other.entity_id() == id && !other.body_removed());
    if let Some((&other, target)) = target {
        let pos = target.pos();
        let bounding_box = [
            pos.x - PLAYER_HALF_WIDTH,
            pos.y,
            pos.z - PLAYER_HALF_WIDTH,
            pos.x + PLAYER_HALF_WIDTH,
            pos.y + 2.0 * target.half_height(),
            pos.z + PLAYER_HALF_WIDTH,
        ];
        if wants_profile && state.within_interaction_range(connection, player, &bounding_box) {
            state.print_player_profile(connection, other);
        }
        return;
    }
    let store = &state.block_changes.context.entities;
    let Some(record) = store.resolve(id) else {
        return;
    };
    if !store.visibility(record).is_some_and(Visibility::is_loaded) {
        return;
    }
    let Some(entity) = store.get(record) else {
        return;
    };
    let bounding_box = store
        .part(id)
        .map_or_else(|| entity.bounding_box(), |part| part.bounds);
    if !state.within_interaction_range(connection, player, &bounding_box) {
        return;
    }
    if let Some(stack) = pick_result(entity) {
        try_pick_item(state, connection, stack);
    }
    if wants_profile {
        state.print_mannequin_profile(connection, record);
    }
}

/// `addBlockDataToItem`: the block entity's custom saved data as `block_entity_data` (its
/// metadata and `components`, which `saveCustomOnly` does not write, left out) and the
/// components it collects (`BlockEntity.collectComponents`).
fn add_block_data_to_item(state: &mut ServerState, pos: BlockPos, stack: &mut ItemStack) {
    use plank_items::components::nbt::TypedData;
    use plank_items::registry::{BlockEntityTypes, Ref};
    use plank_world::LocalPos;

    let Some(entity) = state.world.chunks.get(pos.chunk()).and_then(|chunk| {
        chunk
            .block_entities()
            .get(LocalPos::from_block(pos.x, pos.y, pos.z))
    }) else {
        return;
    };
    let mut tag = plank_nbt::Compound::new();
    for (key, value) in entity.saved_nbt().iter() {
        if matches!(
            key as &str,
            "id" | "x" | "y" | "z" | "keepPacked" | "components"
        ) {
            continue;
        }
        tag.insert(key, value.clone());
    }
    if let Some(kind) = Ref::<BlockEntityTypes>::from_id(entity.kind) {
        stack.set(
            ComponentType::BLOCK_ENTITY_DATA,
            ComponentValue::BlockEntityData(Arc::new(TypedData::new(kind, tag))),
        );
    }
    for (ty, value) in plank_game::loot::components::block_entity_components(entity) {
        stack.set(ty, value);
    }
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
    deliver_now(state, connection, out);
    state.detect_equipment_updates(connection);
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use plank_game::entity::EntityRef;
    use plank_game::world::PlayerEquipmentUpdate;
    use plank_game::world::game_event::GameEvent;
    use plank_items::ItemSlot;
    use plank_items::components::equippable::EquipmentSlot;
    use plank_ports::{JoinRequest, WorldInfo};
    use plank_types::{Difficulty, GameProfile};

    use super::*;
    use crate::game::Inbound;
    use crate::game::tests::{Recorder, pump, state_with};

    /// A server with player 1 placed and loaded, and a capture of the events around it.
    fn capturing() -> ServerState {
        plank_mojang::testing::install_registries().expect("official server jar");
        let spawn = plank_ports::SpawnPoint {
            pos: BlockPos::new(0, -60, 0),
            yaw: 0.0,
            pitch: 0.0,
            ..Default::default()
        };
        let world = WorldInfo::transient("world", 5, spawn, Difficulty::Easy, false);
        let (mut state, storage, channel) = state_with(2, |_| {}, world);
        state.handle(
            Inbound::Join(JoinRequest {
                connection: 1,
                profile: GameProfile::offline("Alex"),
                client_info: None,
                latency_ms: 0,
                address: None,
                sink: Box::new(Recorder::default()),
            }),
            Instant::now(),
        );
        pump(&mut state, &storage, &channel);
        state.tick(Instant::now());
        pump(&mut state, &storage, &channel);
        state.tick(Instant::now());
        state.handle_packet(1, play::Serverbound::PlayerLoaded(play::PlayerLoaded));
        let feet = state.players[&1].pos();
        state.capture_game_events(feet);
        state
    }

    fn helmet() -> ItemStack {
        ItemStack::of(ItemId::from_name("minecraft:iron_helmet").expect("item"), 1)
    }

    fn click(state: &mut ServerState, slot: i16, input: ClickType) {
        let packet = ContainerClick {
            container_id: plank_protocol::types::VarInt(0),
            state_id: plank_protocol::types::VarInt(0),
            slot,
            button: 0,
            input,
            changed_slots: Vec::new(),
            carried: HashedStack::EMPTY,
        };
        state.handle_packet(1, play::Serverbound::ContainerClick(packet));
    }

    /// What was posted: the event, and whether the player is its source.
    fn posted(state: &mut ServerState) -> Vec<(GameEvent, bool)> {
        let player = Some(EntityRef::Player(state.players[&1].entity_id()));
        state
            .take_captured_game_events()
            .into_iter()
            .filter(|post| post.event == GameEvent::EQUIP || post.event == GameEvent::UNEQUIP)
            .map(|post| (post.event, post.context.source == player))
            .collect()
    }

    fn give(state: &mut ServerState, index: usize, stack: ItemStack) {
        let player = state.players.get_mut(&1).expect("player");
        player
            .inventory_mut()
            .items
            .set(index, ItemSlot::from_stack(stack));
    }

    #[test]
    fn armor_clicks_post_equip_and_unequip() {
        let mut state = capturing();
        give(&mut state, 0, helmet());
        posted(&mut state);

        // Shift-click from the hotbar onto the head.
        click(&mut state, 36, ClickType::QuickMove);
        assert_eq!(posted(&mut state), [(GameEvent::EQUIP, true)]);
        // Taken off with the cursor, put back on.
        click(&mut state, 5, ClickType::Pickup);
        assert_eq!(posted(&mut state), [(GameEvent::UNEQUIP, true)]);
        click(&mut state, 5, ClickType::Pickup);
        assert_eq!(posted(&mut state), [(GameEvent::EQUIP, true)]);
        // Shift-click off the head.
        click(&mut state, 5, ClickType::QuickMove);
        assert_eq!(posted(&mut state), [(GameEvent::UNEQUIP, true)]);
    }

    #[test]
    fn the_off_hand_slot_posts_nothing_for_a_player() {
        let mut state = capturing();
        give(&mut state, 0, helmet());
        posted(&mut state);
        click(&mut state, 36, ClickType::Pickup);
        click(&mut state, 45, ClickType::Pickup);
        assert_eq!(posted(&mut state), []);
    }

    #[test]
    fn a_dispensed_helmet_posts_equip_for_the_player() {
        let mut state = capturing();
        posted(&mut state);
        let player = state.players[&1].entity_id();
        state
            .block_changes
            .context
            .player_equipment_updates
            .push(PlayerEquipmentUpdate {
                player,
                slot: EquipmentSlot::Head,
                stack: helmet(),
                pos: plank_types::Vec3::new(0.5, -60.0, 0.5),
            });
        state.drain_player_equipment_updates();
        assert_eq!(posted(&mut state), [(GameEvent::EQUIP, true)]);
    }

    /// Two pieces for the same slot of one player in one tick: both are still there
    /// afterwards, on the player or on the ground.
    #[test]
    fn two_dispensed_helmets_are_both_kept() {
        let mut state = capturing();
        let player = state.players[&1].entity_id();
        for _ in 0..2 {
            state
                .block_changes
                .context
                .player_equipment_updates
                .push(PlayerEquipmentUpdate {
                    player,
                    slot: EquipmentSlot::Head,
                    stack: helmet(),
                    pos: plank_types::Vec3::new(0.5, -60.0, 0.5),
                });
        }
        state.drain_player_equipment_updates();
        let items = &state.players[&1].inventory().items;
        let on_the_player: i32 = (0..41)
            .filter_map(|index| items.get(index).stack())
            .map(ItemStack::count)
            .sum();
        let on_the_ground = state
            .block_changes
            .context
            .entities
            .values()
            .filter(|entity| matches!(entity.kind, plank_game::entity::EntityKind::Item(_)))
            .count();
        assert_eq!(
            (on_the_player, on_the_ground),
            (1, 1),
            "(helmets on the player, on the ground)"
        );
    }

    /// A slot filled after the piece was dispensed is not overwritten, and a piece for a
    /// player who died in between is not put on the body: it lies on the ground. With
    /// `keep_inventory` the dead player keeps it on.
    #[test]
    fn a_dispensed_piece_that_cannot_go_on_is_on_the_ground() {
        for (worn, dead, keep, on_ground) in [
            (true, false, false, 1),
            (false, true, false, 1),
            (false, true, true, 0),
        ] {
            let mut state = capturing();
            let player = state.players[&1].entity_id();
            let pumpkin = ItemStack::of(
                plank_items::ItemId::from_name("minecraft:carved_pumpkin").unwrap(),
                1,
            );
            if worn {
                // Window slot 5 is the head.
                give(&mut state, 0, pumpkin.clone());
                click(&mut state, 36, ClickType::QuickMove);
            }
            if keep {
                state.handle(
                    Inbound::Console {
                        line: "gamerule keep_inventory true".to_owned(),
                    },
                    Instant::now(),
                );
            }
            state
                .block_changes
                .context
                .player_equipment_updates
                .push(PlayerEquipmentUpdate {
                    player,
                    slot: EquipmentSlot::Head,
                    stack: helmet(),
                    pos: plank_types::Vec3::new(0.5, -60.0, 0.5),
                });
            if dead {
                state
                    .players
                    .get_mut(&1)
                    .expect("player")
                    .living_mut()
                    .health = 0.0;
            }
            state.drain_player_equipment_updates();
            let items = &state.players[&1].inventory().items;
            let head = items.equipment_slot(EquipmentSlot::Head).stack().cloned();
            let expected = if worn { pumpkin } else { helmet() };
            assert_eq!(
                head,
                (worn || keep).then_some(expected),
                "worn {worn}, dead {dead}, keep {keep}"
            );
            let lying = state
                .block_changes
                .context
                .entities
                .values()
                .filter(|entity| matches!(entity.kind, plank_game::entity::EntityKind::Item(_)))
                .count();
            assert_eq!(lying, on_ground, "worn {worn}, dead {dead}, keep {keep}");
        }
    }

    #[test]
    fn pick_range_is_measured_to_the_block_box() {
        let eye = [0.5, 1.62, 0.5];
        assert!(within_pick_range(eye, BlockPos::new(5, 1, 0), false));
        assert!(!within_pick_range(eye, BlockPos::new(6, 1, 0), false));
        assert!(within_pick_range(eye, BlockPos::new(6, 1, 0), true));
        assert!(!within_pick_range(eye, BlockPos::new(7, 1, 0), true));
    }
}
