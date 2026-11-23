//! Non-player entities: the item entities of M7 (design D26, D27).
//!
//! * [`ItemStore`] holds the simulated items of the loaded chunks by entity id. It lives in the
//!   chunk manager, which moves loaded items into it when their chunk becomes `Ready`, encodes
//!   them into the chunk's entity save and drops them when the chunk unloads (`chunks`).
//! * [`Entities`] is the rest of the per-level state: the per-player drop limits (the level's
//!   entity random moved into the rules' context in M10, `WorldContext::entity_random`).
//!
//! # M10 (design D8, D47)
//!
//! The entity phase ([`ServerState::tick_entity_phase`], step 6b) replaces the item step: the
//! players' `commonTick` part, today's items (M7), the domain entity phase over the store
//! (`plank_game::world::level::entities`), then drain 2b (the phase's world side effects and
//! the entity outbox, [`ServerState::drain_entity_events`]). The non-player tracker pass of the
//! store's entities is step 6a″ ([`ServerState::tick_entity_trackers`]); items keep their M7
//! tracker step until EA (W1) moves them. `orb`, `falling`, `explosion` and `static_view` build
//! the tracker views of their kinds; `summon` is `/summon`'s spawn.
//! * `item` spawns items ([`ServerState::spawn_item`]: pairing at once, like vanilla's
//!   `addFreshEntity`), ticks them (D7 step 6b: physics, despawn, pickup) and syncs them with
//!   their viewers (step 6c: removals, then `sendChanges`).
//! * `drops` turns the world outbox's `SpawnItem` and `DropResources` events into items and
//!   handles `player_action` drops (4, 5) and the creative drop throttle.
//!
//! # Pickup
//!
//! Pickup offers the stack to the player's inventory through [`PickupInventory`], vanilla's
//! `Inventory.add` (creative players have infinite materials). The receiving slot's
//! `container_set_slot` comes from the open menu's broadcast later in the tick.

mod drops;
mod explosion;
mod falling;
mod item;
mod orb;
mod static_view;
mod summon;

use std::collections::BTreeMap;

use plank_game::entity::events::EntityEvent;
use plank_game::entity::item::{ItemEntity, PickupTarget};
use plank_game::entity::{Entity, EntityKind};
use plank_game::world::level;
use plank_items::ItemStack;
use plank_nbt::Compound;
use plank_types::ChunkPos;

pub(crate) use drops::{CreativeDropThrottle, DropRate};

use super::ServerState;
use super::player::Player;
use super::tracking::EntityView;

/// A player's inventory as a pickup target (`Inventory.add`).
pub(crate) struct PickupInventory<'a> {
    items: &'a mut plank_game::inventory::player::PlayerInventory,
    infinite_materials: bool,
}

impl PickupTarget for PickupInventory<'_> {
    fn add_item(&mut self, stack: &mut ItemStack) -> bool {
        self.items.add(stack, self.infinite_materials)
    }
}

/// The inventory of `player` as a pickup target.
pub(crate) fn pickup_target(player: &mut Player) -> PickupInventory<'_> {
    let infinite_materials = player.game_mode() == plank_types::GameMode::Creative;
    PickupInventory {
        items: &mut player.inventory_mut().items,
        infinite_materials,
    }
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

    /// Stack, owner and pickup delay of every tracked item, by entity id.
    #[cfg(test)]
    pub fn snapshot(&self) -> Vec<(ItemStack, Option<u128>, i32)> {
        self.live
            .values()
            .map(|item| (item.stack().clone(), item.owner, item.pickup_delay))
            .collect()
    }

    /// The item with entity id `id`.
    #[cfg(test)]
    pub fn get_mut(&mut self, id: i32) -> Option<&mut ItemEntity> {
        self.live.get_mut(&id)
    }
}

/// The per-level entity state that is not stored with chunks.
#[derive(Debug, Default)]
pub(crate) struct Entities {
    /// Items removed this tick (picked up or despawned), untracked at the sync step so their
    /// `remove_entities` follows the pickup's other packets (spike S5).
    discarded: Vec<i32>,
    /// Players who picked an item up this tick. Vanilla checks a player's equipment before
    /// the pickup in the same entity tick, so other players see the change one tick later,
    /// after the item's `remove_entities` (see [`Entities::take_collectors`]).
    collectors: Vec<plank_ports::ConnectionId>,
    /// Paper's `DROP_ITEM` rate per player.
    drop_rates: rustc_hash::FxHashMap<plank_ports::ConnectionId, DropRate>,
    /// Vanilla's creative drop throttle per player.
    creative_drops: rustc_hash::FxHashMap<plank_ports::ConnectionId, CreativeDropThrottle>,
}

impl Entities {
    /// A player left: their drop limits go.
    pub fn remove_player(&mut self, connection: plank_ports::ConnectionId) {
        self.drop_rates.remove(&connection);
        self.creative_drops.remove(&connection);
    }

    /// The players who picked an item up this tick (taken: the menu step skips their
    /// equipment check once, so the change goes out at the next one).
    pub fn take_collectors(&mut self) -> Vec<plank_ports::ConnectionId> {
        std::mem::take(&mut self.collectors)
    }

    /// One tick of the creative drop throttles.
    pub fn tick_throttles(&mut self) {
        for throttle in self.creative_drops.values_mut() {
            throttle.tick();
        }
    }
}

/// The tracker view of a store entity of a simulated or static kind (D8, D12); items are
/// still tracked from the [`ItemStore`] (M7) until EA (W1) moves them.
fn entity_view(entity: &Entity) -> Option<EntityView> {
    match &entity.kind {
        EntityKind::Item(_) => None,
        EntityKind::ExperienceOrb(_) => orb::view(entity),
        EntityKind::FallingBlock(_) => falling::view(entity),
        EntityKind::PrimedTnt(_) => explosion::tnt_view(entity),
        EntityKind::Static(_) => static_view::view(entity),
    }
}

impl ServerState {
    /// Step 6a″ (D8): the tracker pass of the store's non-player entities, right after the
    /// chunk broadcast and before the block events (vanilla's `ChunkMap.tick`). The store holds
    /// no tracked kind in W0, so nothing is sent; items keep their M7 tracker step
    /// ([`ServerState::sync_items`]).
    pub(super) fn tick_entity_trackers(&mut self) {
        let ids: Vec<i32> = self.block_changes.context.entities.tick_list().to_vec();
        for id in ids {
            let view = self
                .block_changes
                .context
                .entities
                .get(id)
                .and_then(entity_view);
            if let Some(view) = view {
                self.tracking.tick_entity(&view, &mut self.players);
            }
        }
    }

    /// Step 6b (D8, D47): the entity phase, then drain 2b; see the module documentation.
    pub(super) fn tick_entity_phase(&mut self) {
        let mark = self.outbox_len();
        // (a) The players' `commonTick` part, frozen or not (players are never frozen).
        self.players_common_tick();
        // Today's item entities (M7): physics, despawn and pickup.
        self.tick_items();
        // (b)–(d) The domain entity phase over the store, while the game runs normally.
        if self.tick_rate.runs_normally() {
            let mut world = self.level_blocks();
            level::entities(&mut world);
        }
        // Drain 2b: the phase's world side effects, then the entity outbox.
        self.drain_phase_outbox(mark);
        self.drain_entity_events();
    }

    /// Drains the entity outbox in order (D5, D23): spawns, removals, syncs and sounds go to
    /// the trackers; player requests run the player's pipeline; explosions send their packet
    /// work. W0: nothing produces entity events yet.
    pub(super) fn drain_entity_events(&mut self) {
        for event in self.block_changes.context.events.entities.take() {
            match event {
                EntityEvent::PlayerHurt {
                    target,
                    source,
                    amount,
                } => self.hurt_player(target, &source, amount),
                EntityEvent::PlayerPush { target, motion } => self.push_player(target, motion),
                EntityEvent::PlayerIgnite { target, ticks } => self.ignite_player(target, ticks),
                EntityEvent::Explode(outcome) => self.send_explosion(&outcome),
                other => self.apply_entity_event(&other),
            }
        }
    }

    /// The tracker side of one entity event (pairing at once, removals, data, syncs,
    /// `take_item_entity`, `entity_event`, sounds, level events, transient blocks, teleports).
    /// W0 stub: EA (W1) fills it.
    #[allow(clippy::unused_self, reason = "M10 W0 stub: EA's body uses the state")]
    fn apply_entity_event(&mut self, event: &EntityEvent) {
        tracing::trace!("entity event not applied yet: {event:?}");
    }
}

#[cfg(test)]
mod tests;
