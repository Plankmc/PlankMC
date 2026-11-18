//! Non-player entities: the item entities of M7 (design D26, D27).
//!
//! * [`ItemStore`] holds the simulated items of the loaded chunks by entity id. It lives in the
//!   chunk manager, which moves loaded items into it when their chunk becomes `Ready`, encodes
//!   them into the chunk's entity save and drops them when the chunk unloads (`chunks`).
//! * [`Entities`] is the rest of the per-level state: the level random and the per-player drop
//!   limits.
//! * `item` spawns items ([`ServerState::spawn_item`]: pairing at once, like vanilla's
//!   `addFreshEntity`), ticks them (D7 step 6b: physics, despawn, pickup) and syncs them with
//!   their viewers (step 6c: removals, then `sendChanges`).
//! * `drops` turns the world outbox's `SpawnItem` and `DropResources` events into items and
//!   handles `player_action` drops (4, 5) and the creative drop throttle.
//!
//! # The inventory seam
//!
//! Package I (M7 W3) owns the player inventory. Item entities need two things from it, named
//! by [`PlayerInventory`]: vanilla's `Inventory.add` for pickup ([`PickupTarget`]) and
//! `removeFromSelected` for drops. [`inventory_of`] is the one place that reaches a player's
//! inventory; until the lead wires package I's type there it returns `None`, so pickups and
//! hand drops do nothing.

mod drops;
mod item;

use std::collections::BTreeMap;

use plank_game::entity::item::{ItemEntity, PickupTarget};
use plank_items::ItemStack;
use plank_nbt::Compound;
use plank_types::ChunkPos;

pub(crate) use drops::{CreativeDropThrottle, DropRate};

use super::player::Player;

/// What item entities need from a player's inventory (implemented by package I's player
/// inventory; see the module documentation).
pub(crate) trait PlayerInventory: PickupTarget {
    /// `Inventory.removeFromSelected(all)`: removes one item (or the whole stack) from the
    /// selected hotbar slot and returns it (empty when the slot is empty or locked, D19). Like
    /// `ServerPlayer.drop(boolean)`, the remote copy of the open menu's slot is updated to the
    /// new content (the client predicted it, so no `container_set_slot` follows).
    fn remove_from_selected(&mut self, all: bool) -> ItemStack;
}

/// The inventory of `player` as [`PlayerInventory`]: `None` until package I's inventory is
/// wired here (lead, at the W3 merge).
pub(crate) fn inventory_of(player: &mut Player) -> Option<&mut dyn PlayerInventory> {
    let _ = player;
    None
}

/// The simulated items of the loaded chunks, by entity id.
#[derive(Debug, Default)]
pub(crate) struct ItemStore {
    live: BTreeMap<i32, ItemEntity>,
    /// Loaded items waiting for an entity id (given at the next entity step).
    arrivals: Vec<ItemEntity>,
    /// Ids of items that left with an unloaded chunk, untracked at the next entity step.
    unloaded: Vec<i32>,
}

impl ItemStore {
    /// Items loaded with a chunk that became `Ready`, in disk order.
    pub fn adopt(&mut self, items: Vec<ItemEntity>) {
        self.arrivals.extend(items);
    }

    /// The disk form of the items in chunk `pos`: tracked ones by entity id, then arrivals.
    /// An item whose stack cannot be encoded is left out (and logged).
    pub fn encode_chunk(&self, pos: ChunkPos) -> Vec<Compound> {
        self.live
            .values()
            .chain(&self.arrivals)
            .filter(|item| item.block_pos().chunk() == pos && !item.is_empty())
            .filter_map(|item| {
                let nbt = item.to_nbt();
                if nbt.is_none() {
                    tracing::warn!("item entity at {:?} could not be saved", item.pos);
                }
                nbt
            })
            .collect()
    }

    /// Drops the items of an unloaded chunk (their ids are untracked at the next step).
    pub fn unload_chunk(&mut self, pos: ChunkPos) {
        let gone: Vec<i32> = self
            .live
            .iter()
            .filter(|(_, item)| item.block_pos().chunk() == pos)
            .map(|(id, _)| *id)
            .collect();
        for id in gone {
            self.live.remove(&id);
            self.unloaded.push(id);
        }
        self.arrivals.retain(|item| item.block_pos().chunk() != pos);
    }

    /// The number of tracked items.
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.live.len()
    }

    /// The item with entity id `id`.
    #[cfg(test)]
    pub fn get_mut(&mut self, id: i32) -> Option<&mut ItemEntity> {
        self.live.get_mut(&id)
    }
}

/// The per-level entity state that is not stored with chunks.
#[derive(Debug)]
pub(crate) struct Entities {
    /// The level random (spawn offsets and motions, yaw, push out of blocks).
    random: plank_game::entity::item::JavaRandom,
    /// Items removed this tick (picked up or despawned), untracked at the sync step so their
    /// `remove_entities` follows the pickup's other packets (spike S5).
    discarded: Vec<i32>,
    /// Paper's `DROP_ITEM` rate per player.
    drop_rates: rustc_hash::FxHashMap<plank_ports::ConnectionId, DropRate>,
    /// Vanilla's creative drop throttle per player.
    creative_drops: rustc_hash::FxHashMap<plank_ports::ConnectionId, CreativeDropThrottle>,
}

impl Default for Entities {
    fn default() -> Self {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        // Any 64 bits of the clock make a seed.
        #[allow(clippy::cast_possible_truncation)]
        Self::with_seed(seed as i64)
    }
}

impl Entities {
    /// A state whose random starts from `seed` (tests).
    pub fn with_seed(seed: i64) -> Self {
        Self {
            random: plank_game::entity::item::JavaRandom::new(seed),
            discarded: Vec::new(),
            drop_rates: rustc_hash::FxHashMap::default(),
            creative_drops: rustc_hash::FxHashMap::default(),
        }
    }

    /// A player left: their drop limits go.
    pub fn remove_player(&mut self, connection: plank_ports::ConnectionId) {
        self.drop_rates.remove(&connection);
        self.creative_drops.remove(&connection);
    }

    /// One tick of the creative drop throttles.
    pub fn tick_throttles(&mut self) {
        for throttle in self.creative_drops.values_mut() {
            throttle.tick();
        }
    }
}

#[cfg(test)]
mod tests;
