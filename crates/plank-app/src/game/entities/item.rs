//! Item entities in the game loop: spawning, the entity step (D7 step 6b) and the tracker
//! step (6c).
//!
//! * [`ServerState::spawn_item`] is `addFreshEntity`: a new entity id from the shared
//!   allocator, a random UUID and yaw, and pairing with every player who can see it at once
//!   (`add_entity` and `set_entity_data` in one bundle, spike S5).
//! * [`ServerState::tick_items`] untracks items whose chunk unloaded, tracks items loaded with
//!   a chunk, ticks every item whose chunk and its neighbours are loaded (not while the game is
//!   frozen by `/tick freeze`), then lets each player pick up the items touching their box
//!   inflated by (1, 0.5, 1), in connection order (`Player.aiStep`). A pickup sends
//!   `take_item_entity` to the item's viewers at once; the collector's new equipment is
//!   shown to others only at the next tick's equipment check (vanilla checks before
//!   `aiStep`), after the item's `remove_entities`.
//! * [`ServerState::sync_items`] sends `remove_entities` for the items picked up or despawned
//!   this tick (after the receiving slot's `container_set_slot`, which the menu step sends in
//!   between: spike S5's order), then runs each item's tracker (`set_entity_motion`, moves,
//!   dirty data).

use std::sync::OnceLock;

use bytes::Bytes;
use plank_data::registry::static_registry;
use plank_game::entity::item::{DATA_ITEM, ItemEntity, SpawnSpec, TickResult};
use plank_items::ItemStack;
use plank_ports::ConnectionId;
use plank_protocol::packets::play::{EntityDataItem, EntityDataValue, TakeItemEntity};
use plank_protocol::types::{EncodedStack, VarInt};
use plank_protocol::{Encode, Packet, encode_packet};
use plank_types::Vec3;
use tracing::{debug, warn};
use uuid::Uuid;

use super::super::ServerState;
use super::super::tracking::{EntityView, MISC_TRACKING_RANGE};
use super::pickup_target;

/// `EntityTypes.ITEM.updateInterval`.
const ITEM_UPDATE_INTERVAL: u32 = 20;
/// Half the width of a player's box.
const PLAYER_HALF_WIDTH: f64 = 0.3;
/// Height of a standing player's box.
const PLAYER_HEIGHT: f64 = 1.8;
/// Height of a crouching player's box.
const CROUCHING_HEIGHT: f64 = 1.5;

/// `minecraft:entity_type` id of `minecraft:item`.
pub(super) fn item_entity_type() -> i32 {
    static ID: OnceLock<i32> = OnceLock::new();
    *ID.get_or_init(|| {
        static_registry("minecraft:entity_type")
            .and_then(|registry| registry.id_of("minecraft:item"))
            .and_then(|id| i32::try_from(id).ok())
            .unwrap_or_else(|| panic!("minecraft:item is in the generated registry"))
    })
}

fn encode<P: Packet + Encode>(packet: &P) -> Option<Bytes> {
    match encode_packet(packet) {
        Ok(bytes) => Some(Bytes::from(bytes)),
        Err(e) => {
            warn!("failed to encode {}: {e}", P::NAME);
            None
        }
    }
}

/// The synched data value of a stack (index 8, `plank-items` wire encoding).
pub(super) fn stack_value(stack: &ItemStack) -> EntityDataItem {
    let encoded = match plank_items::wire::encode_optional_stack(stack) {
        Ok(bytes) => EncodedStack::from_wire(bytes),
        Err(e) => {
            warn!("item entity stack {stack:?} could not be encoded: {e}");
            EncodedStack::EMPTY
        }
    };
    EntityDataItem {
        index: DATA_ITEM,
        value: EntityDataValue::ItemStack(encoded),
    }
}

/// What the tracker reads from an item.
pub(super) fn view(id: i32, item: &ItemEntity) -> EntityView {
    let v = |a: [f64; 3]| Vec3::new(a[0], a[1], a[2]);
    EntityView {
        id,
        uuid: Uuid::from_u128(item.uuid),
        kind: item_entity_type(),
        pos: v(item.pos),
        motion: v(item.motion),
        yaw: item.yaw,
        pitch: item.pitch,
        on_ground: item.on_ground,
        vertical_collision: item.vertical_collision,
        horizontal_collision: item.horizontal_collision,
        needs_sync: item.needs_sync,
        data: vec![stack_value(item.stack())],
        data_dirty: item.data_dirty,
        update_interval: ITEM_UPDATE_INTERVAL,
        range: MISC_TRACKING_RANGE,
        is_item: true,
    }
}

fn intersects(a: &[f64; 6], b: &[f64; 6]) -> bool {
    a[0] < b[3] && a[3] > b[0] && a[1] < b[4] && a[4] > b[1] && a[2] < b[5] && a[5] > b[2]
}

impl ServerState {
    /// `addFreshEntity` for an item: see the module documentation. Returns the entity id, or
    /// `None` when the stack is empty or the position's chunk is not loaded.
    pub(crate) fn spawn_item(&mut self, stack: ItemStack, spawn: &SpawnSpec) -> Option<i32> {
        if stack.is_empty() {
            return None;
        }
        let probe = ItemEntity::new(0, ItemStack::EMPTY, spawn, 0.0);
        let chunk = probe.block_pos().chunk();
        if self.world.chunks.get(chunk).is_none() {
            debug!(
                "item spawn at {:?} dropped: chunk [{}, {}] is not loaded",
                spawn.pos, chunk.x, chunk.z
            );
            return None;
        }
        let id = self.block_changes.context.entity_ids.next();
        let yaw = self.block_changes.context.entity_random.next_float() * 360.0;
        let item = ItemEntity::new(Uuid::new_v4().as_u128(), stack, spawn, yaw);
        self.tracking
            .add_entity(&view(id, &item), &mut self.players);
        self.world.chunks.items.live.insert(id, item);
        Some(id)
    }

    /// D7 step 6b for item entities (see the module documentation).
    pub(crate) fn tick_items(&mut self) {
        self.entities.tick_throttles();
        // Items that left with their chunk.
        for id in std::mem::take(&mut self.world.chunks.items.unloaded) {
            self.tracking.remove_entity(id, &mut self.players);
        }
        // Items loaded with a chunk.
        for mut item in std::mem::take(&mut self.world.chunks.items.arrivals) {
            let id = self.block_changes.context.entity_ids.next();
            if item.uuid == 0 {
                item.uuid = Uuid::new_v4().as_u128();
            }
            self.tracking
                .add_entity(&view(id, &item), &mut self.players);
            self.world.chunks.items.live.insert(id, item);
        }

        if self.tick_rate.runs_normally() {
            let random = &mut self.block_changes.context.entity_random;
            let discarded = &mut self.entities.discarded;
            let (store, blocks) = self.world.chunks.items_and_blocks();
            let ids: Vec<i32> = store.live.keys().copied().collect();
            for id in ids {
                let Some(item) = store.live.get_mut(&id) else {
                    continue;
                };
                if !blocks.is_ticking(item.block_pos().chunk()) {
                    continue;
                }
                if item.tick(id, &blocks, random) == TickResult::Discarded {
                    store.live.remove(&id);
                    discarded.push(id);
                }
            }
        }

        self.pick_up_items();
    }

    /// `Player.aiStep`'s touch of nearby items, for every player who can pick up. M10 moves it
    /// into the player living tick (step 6b″, design D8) once S1 and S6 confirm the timing;
    /// until then it runs at the end of the item tick, where spike S5's order (take, the
    /// receiving slots, then `remove_entities`, all in one tick) is pinned.
    fn pick_up_items(&mut self) {
        let mut connections: Vec<ConnectionId> = self.players.keys().copied().collect();
        connections.sort_unstable();
        for connection in connections {
            let crouching = self.tracking.is_crouching(connection);
            let Some(player) = self.players.get_mut(&connection) else {
                continue;
            };
            if player.is_spectator() || player.is_disconnected() || !player.client_loaded() {
                continue;
            }
            let pos = player.pos();
            let height = if crouching {
                CROUCHING_HEIGHT
            } else {
                PLAYER_HEIGHT
            };
            let area = [
                pos.x - PLAYER_HALF_WIDTH - 1.0,
                pos.y - 0.5,
                pos.z - PLAYER_HALF_WIDTH - 1.0,
                pos.x + PLAYER_HALF_WIDTH + 1.0,
                pos.y + height + 0.5,
                pos.z + PLAYER_HALF_WIDTH + 1.0,
            ];
            let store = &mut self.world.chunks.items;
            let touching: Vec<i32> = store
                .live
                .iter()
                .filter(|(_, item)| intersects(&item.bounding_box(), &area))
                .map(|(id, _)| *id)
                .collect();
            if touching.is_empty() {
                continue;
            }
            let collector = player.uuid().as_u128();
            let collector_id = player.entity_id();
            let mut takes: Vec<(i32, Bytes)> = Vec::new();
            for id in touching {
                let Some(item) = store.live.get_mut(&id) else {
                    continue;
                };
                let mut inventory = pickup_target(player);
                let Some(amount) = item.try_pickup(collector, &mut inventory) else {
                    continue;
                };
                if let Some(packet) = encode(&TakeItemEntity {
                    item_id: VarInt(id),
                    player_id: VarInt(collector_id),
                    amount: VarInt(amount),
                }) {
                    takes.push((id, packet));
                }
                if item.is_empty() {
                    store.live.remove(&id);
                    self.entities.discarded.push(id);
                }
            }
            if !takes.is_empty() {
                self.entities.collectors.push(connection);
            }
            for (id, packet) in takes {
                self.tracking
                    .send_to_entity_viewers(id, &packet, &mut self.players);
            }
        }
    }

    /// D7 step 6c for item entities (see the module documentation).
    pub(crate) fn sync_items(&mut self) {
        for id in std::mem::take(&mut self.entities.discarded) {
            self.tracking.remove_entity(id, &mut self.players);
        }
        for (id, item) in &mut self.world.chunks.items.live {
            self.tracking
                .tick_entity(&view(*id, item), &mut self.players);
            item.needs_sync = false;
            item.data_dirty = false;
        }
    }
}
