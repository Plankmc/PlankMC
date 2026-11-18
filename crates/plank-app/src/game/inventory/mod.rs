//! The player's items in the game loop (M7 D19–D21, D24, D25): inventory, ender chest and
//! menus per player, the packets they produce, the drops they request and the equipment other
//! players see.
//!
//! * [`InventoryState`] lives on each [`Player`];
//! * [`handlers`] handles `set_carried_item`, `set_creative_mode_slot`, `container_click`,
//!   `container_close`, the hand swap, pick block and pick entity;
//! * [`equipment`] sends `set_equipment` / entity event 55 to the players tracking someone,
//!   with Paper's sanitising of shulker box, bundle and crossbow contents.
//!
//! Menu drops (clicks outside the window, `THROW`, a full inventory, closing a menu while
//! gone) become [`WorldEvent::SpawnItem`] in the world outbox, positioned and thrown the way
//! vanilla's `LivingEntity.createItemStackToDrop` does (`plank_game::entity::item::
//! player_drop`), with a pickup delay of 40 ticks and the player as thrower when thrown from
//! the hand; the item entities spawn them at the next broadcast. The drop key and creative
//! drops spawn at once through the item entities (`ServerState::drop_from_player`).

pub(crate) mod equipment;
pub(crate) mod handlers;
#[cfg(test)]
mod tests;

use bytes::Bytes;
use plank_game::entity::item::{JavaRandom, player_drop};
use plank_game::inventory::ender::EnderItems;
use plank_game::inventory::persist::{LoadedItems, encode_items};
use plank_game::inventory::player::{ItemDrop, PlayerInventory};
use plank_game::menu::{MenuOutput, MenuPacket, PlayerMenus, PlayerState};
use plank_game::world::events::{SoundSource, WorldEvent, WorldEvents};
use plank_items::ItemStack;
use plank_items::registry::Holder;
use plank_ports::{ConnectionId, PlayerItems};
use plank_protocol::packets::play::{
    ContainerClose, ContainerSetContent, ContainerSetData, ContainerSetSlot, SetCursorItem,
    SetPlayerInventory,
};
use plank_protocol::types::{EncodedStack, VarInt};
use plank_types::GameMode;
use rustc_hash::FxHashMap;
use tracing::warn;

use super::ServerState;
use super::player::Player;

/// Eye height of a standing player.
const EYE_HEIGHT: f64 = 1.62;

/// A player's items and menus.
#[derive(Debug)]
pub(crate) struct InventoryState {
    /// Inventory and equipment.
    pub items: PlayerInventory,
    /// Ender chest.
    pub ender: EnderItems,
    /// Window 0 and the open menu.
    pub menus: PlayerMenus,
    /// `lastEquipmentItems`: what the trackers were last told, in `EquipmentSlot` order.
    pub(crate) last_equipment: [ItemStack; 8],
    /// The player's random (`Entity.random`) for drop velocities.
    random: JavaRandom,
}

impl InventoryState {
    /// The state of a player whose items were loaded.
    pub fn new(items: LoadedItems, seed: u64) -> Self {
        Self {
            items: items.inventory,
            ender: items.ender,
            menus: PlayerMenus::new(),
            last_equipment: Default::default(),
            random: JavaRandom::new(seed.cast_signed()),
        }
    }

    /// The encoded items for the save.
    pub fn save(&self, name: &str) -> Option<PlayerItems> {
        match encode_items(&self.items, &self.ender) {
            Ok(saved) => Some(PlayerItems {
                inventory: saved.inventory,
                ender_items: saved.ender_items,
                equipment: saved.equipment,
            }),
            Err(e) => {
                // Keeping the stored keys is safer than writing a partial inventory.
                warn!("Failed to encode the items of {name}, keeping the stored ones: {e}");
                None
            }
        }
    }
}

/// The player facts menu operations need.
pub(crate) fn player_state(player: &Player) -> PlayerState {
    PlayerState {
        creative: player.game_mode() == GameMode::Creative,
        spectator: player.is_spectator(),
        present: !player.is_disconnected(),
    }
}

/// A stack in its network form.
pub(crate) fn encode_stack(stack: &ItemStack) -> EncodedStack {
    match plank_items::wire::encode_optional_stack(stack) {
        Ok(bytes) => EncodedStack::from_wire(Bytes::from(bytes)),
        Err(e) => {
            warn!("Failed to encode {stack:?}: {e}");
            EncodedStack::EMPTY
        }
    }
}

/// Sends menu packets to the player.
pub(crate) fn send_packets(player: &mut Player, packets: Vec<MenuPacket>) {
    for packet in packets {
        match packet {
            MenuPacket::SetContent {
                container_id,
                state_id,
                items,
                carried,
            } => player.send(&ContainerSetContent {
                container_id: VarInt(container_id),
                state_id: VarInt(state_id),
                items: items.iter().map(encode_stack).collect(),
                carried: encode_stack(&carried),
            }),
            MenuPacket::SetSlot {
                container_id,
                state_id,
                slot,
                stack,
            } => player.send(&ContainerSetSlot {
                container_id: VarInt(container_id),
                state_id: VarInt(state_id),
                slot,
                stack: encode_stack(&stack),
            }),
            MenuPacket::SetCursor(stack) => player.send(&SetCursorItem {
                stack: encode_stack(&stack),
            }),
            MenuPacket::SetData {
                container_id,
                id,
                value,
            } => player.send(&ContainerSetData {
                container_id: VarInt(container_id),
                id,
                value,
            }),
            MenuPacket::SetPlayerInventory { slot, stack } => player.send(&SetPlayerInventory {
                slot: VarInt(slot),
                stack: encode_stack(&stack),
            }),
            MenuPacket::Close { container_id } => player.send(&ContainerClose {
                container_id: VarInt(container_id),
            }),
        }
    }
}

/// `LivingEntity.createItemStackToDrop(stack, randomly = false, thrownFromHand)`: the stack
/// leaves from below the player's eyes with the look direction's velocity and a small random
/// spread; a stack thrown from the hand records the player as its thrower.
pub(crate) fn drop_event(player: &mut Player, drop: ItemDrop) -> WorldEvent {
    let pos = player.pos();
    let look = (player.yaw(), player.pitch());
    let thrower = drop.thrown_from_hand.then(|| player.uuid().as_u128());
    let spawn = player_drop(
        [pos.x, pos.y, pos.z],
        pos.y + EYE_HEIGHT,
        look,
        false,
        thrower,
        &mut player.inventory_mut().random,
    );
    WorldEvent::SpawnItem {
        pos: spawn.pos,
        stack: drop.stack,
        motion: Some(spawn.motion),
        pickup_delay: spawn.pickup_delay,
        thrower: spawn.thrower,
        owner: None,
    }
}

/// Delivers what a menu operation produced: packets to the player, drops and equipment
/// sounds to the world outbox.
pub(crate) fn deliver(
    players: &mut FxHashMap<ConnectionId, Player>,
    events: &mut WorldEvents,
    connection: ConnectionId,
    out: MenuOutput,
) {
    let Some(player) = players.get_mut(&connection) else {
        return;
    };
    deliver_to(player, events, out);
}

/// [`deliver`] for a player already borrowed.
pub(crate) fn deliver_to(player: &mut Player, events: &mut WorldEvents, out: MenuOutput) {
    let MenuOutput {
        packets,
        drops,
        equip_sounds,
        refused_locked: _,
    } = out;
    send_packets(player, packets);
    for drop in drops {
        let event = drop_event(player, drop);
        events.push(event);
    }
    let pos = player.pos();
    for sound in equip_sounds {
        // Direct (inline) sound events need the sound packet's inline form, which the outbox
        // does not carry; vanilla items only use registry sounds.
        if let Holder::Reference(sound) = sound.sound {
            events.push(WorldEvent::Sound {
                sound: sound.id(),
                source: SoundSource::Players,
                pos: [pos.x, pos.y, pos.z],
                volume: 1.0,
                pitch: 1.0,
                except: None,
            });
        }
    }
}

/// D7 step 6b for items: each player's container menu broadcast (with Paper's window-0
/// resync while another menu is open), then equipment changes to the trackers.
pub(crate) fn tick(state: &mut ServerState) {
    let mut connections: Vec<ConnectionId> = state.players.keys().copied().collect();
    connections.sort_unstable();
    for connection in &connections {
        let Some(player) = state.players.get_mut(connection) else {
            continue;
        };
        let mut out = MenuOutput::default();
        {
            let inv = player.inventory_mut();
            // Container menus other than window 0 lend their storage once W4-M adds them.
            inv.menus.tick(&mut inv.items, None, &mut out);
        }
        deliver_to(player, &mut state.block_changes.context.events, out);
    }
    for connection in connections {
        equipment::detect_changes(&mut state.players, connection);
    }
}

/// Paper's quit order (D21): the open container menu closes (its carried stack is dropped:
/// the player has disconnected) and the carried stack of window 0 is dropped, before the save.
pub(crate) fn before_quit_save(events: &mut WorldEvents, player: &mut Player) {
    let mut out = MenuOutput::default();
    let mut state = player_state(player);
    state.present = false;
    {
        let inv = player.inventory_mut();
        if inv.menus.open_menu().is_some() {
            inv.menus.close(&mut inv.items, None, &state, &mut out);
        }
        let carried = inv.menus.take_carried();
        if !carried.is_empty() {
            out.drops.push(ItemDrop {
                stack: carried,
                thrown_from_hand: false,
                predicted: true,
            });
        }
    }
    // The connection is gone: only the drops matter.
    out.packets.clear();
    deliver_to(player, events, out);
}

/// After the quit save, vanilla's `Player.remove` closes window 0: the 2x2 grid's items are
/// dropped (they were not saved).
pub(crate) fn after_quit_save(events: &mut WorldEvents, player: &mut Player) {
    let grid = player.inventory_mut().menus.take_grid();
    let out = MenuOutput {
        drops: grid
            .into_iter()
            .map(|stack| ItemDrop {
                stack,
                thrown_from_hand: false,
                predicted: false,
            })
            .collect(),
        ..MenuOutput::default()
    };
    deliver_to(player, events, out);
}

/// Shutdown: the world is not ticked again, so nothing dropped now would ever spawn. Menus
/// close as if the player were still present (the carried stack and the grids go back into
/// the inventory; only what does not fit is lost) before the shutdown save.
pub(crate) fn before_shutdown_save(player: &mut Player) {
    let mut state = player_state(player);
    state.present = true;
    let inv = player.inventory_mut();
    let mut out = MenuOutput::default();
    if inv.menus.open_menu().is_some() {
        inv.menus.close(&mut inv.items, None, &state, &mut out);
    }
    // Window 0's carried stack and grid.
    inv.menus.close(&mut inv.items, None, &state, &mut out);
    if !out.drops.is_empty() {
        warn!(
            "{} item stack(s) of {} did not fit back into the inventory at shutdown",
            out.drops.len(),
            player.name()
        );
    }
}
