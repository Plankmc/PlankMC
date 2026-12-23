//! Item entities in the game loop (M10 design D8, D13; M7 D26): spawning, the player's touch
//! and the removals of picked-up items. Items are records of the level's entity store: they
//! tick in its tick list ([`plank_game::entity::item::tick`], the entity phase, step 6b) and
//! the store's tracker pass follows them (step 6a″, [`ServerState::tick_entity_trackers`]).
//!
//! * [`ServerState::spawn_item`] is `addFreshEntity`: a new item record (a random UUID, a yaw
//!   from the entity random) added to the store and paired with every player who can see it at
//!   once (`add_entity` and `set_entity_data` in one bundle); its stack goes out again with its
//!   first tracker update (D8, S1).
//! * [`ServerState::touch_items`] is `Player.aiStep`'s touch of items, in the player living tick
//!   (step 6b″, D8): the items touching the player's box inflated by (1, 0.5, 1), in the store's
//!   query order. A pickup sends `take_item_entity` to the item's viewers at once and takes an
//!   emptied item out of the store; its `remove_entities` follows the receiving slot's
//!   `container_set_slot` (the next menu step), and the collector's new equipment is shown to
//!   others one equipment check later, after the removal (M7 spike S5's order, pinned by the
//!   inventory suites).
//! * [`ServerState::sync_items`] sends those `remove_entities` (after the menu step).

use plank_game::entity::item::{
    DATA_ITEM, ItemEntity, SpawnSpec, new_entity, pickup_ready, try_pickup,
};
use plank_game::entity::{Entity, EntityKind, RemovalReason};
use plank_game::hooks::{ItemRef, Observed, PickupItem, PlayerRef};
use plank_items::ItemStack;
use plank_ports::ConnectionId;
use plank_protocol::packets::play::{EntityDataItem, EntityDataValue, TakeItemEntity};
use plank_protocol::types::{EncodedStack, VarInt};
use plank_types::BlockPos;
use tracing::{debug, warn};
use uuid::Uuid;

use super::super::ServerState;
use super::super::tracking::{EntityView, Pairing};
use super::{encode, pickup_target, wire_values};

/// Half the width of a player's box.
const PLAYER_HALF_WIDTH: f64 = 0.3;
/// Height of a standing player's box.
const PLAYER_HEIGHT: f64 = 1.8;
/// Height of a crouching player's box.
const CROUCHING_HEIGHT: f64 = 1.5;

/// `minecraft:entity_type` id of `minecraft:item` (tests).
#[cfg(test)]
pub(super) fn item_entity_type() -> i32 {
    plank_game::entity::item::item_type_id()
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

/// `values` with `value` in index order (replacing one at the same index).
fn with_value(mut values: Vec<EntityDataItem>, value: EntityDataItem) -> Vec<EntityDataItem> {
    values.retain(|v| v.index != value.index);
    let at = values.partition_point(|v| v.index < value.index);
    values.insert(at, value);
    values
}

/// What the tracker reads from an item record: the generic fields, the synched values of the
/// base (the shared flags) with the stack at index 8, and the item's full-precision rule.
pub(super) fn view(entity: &Entity, item: &ItemEntity, range: i32) -> EntityView {
    let base = &entity.base;
    EntityView {
        id: base.id,
        uuid: Uuid::from_u128(base.uuid),
        kind: base.type_id,
        pos: base.pos,
        motion: base.motion,
        yaw: base.yaw,
        pitch: base.pitch,
        on_ground: base.on_ground,
        vertical_collision: base.vertical_collision,
        horizontal_collision: base.horizontal_collision,
        needs_sync: base.needs_sync,
        data: with_value(
            wire_values(base.type_id, base.data.values()),
            stack_value(item.stack()),
        ),
        data_dirty: false,
        range,
        is_item: true,
        pairing: Pairing::default(),
    }
}

/// The dirty synched values of an item record for its tracker update (`packDirty`): the base's
/// and the stack when it changed; the dirty marks are cleared.
pub(super) fn take_dirty(entity: &mut Entity) -> Option<Vec<EntityDataItem>> {
    let base = &mut entity.base;
    let mut dirty = if base.data.is_dirty() {
        wire_values(base.type_id, &base.data.pack_dirty_typed(base.type_id))
    } else {
        Vec::new()
    };
    if let EntityKind::Item(item) = &mut entity.kind
        && item.data_dirty
    {
        item.data_dirty = false;
        dirty = with_value(dirty, stack_value(item.stack()));
    }
    (!dirty.is_empty()).then_some(dirty)
}

impl ServerState {
    /// `addFreshEntity` for an item: see the module documentation. Returns the entity id, or
    /// `None` when the stack is empty or the position's chunk is not loaded.
    pub(crate) fn spawn_item(&mut self, stack: ItemStack, spawn: &SpawnSpec) -> Option<i32> {
        self.spawn_item_drawing(stack, spawn, false)
    }

    /// [`Self::spawn_item`] for an item whose constructor motion `spawn.motion` replaces:
    /// the constructor's two draws still come from the entity random.
    pub(crate) fn spawn_item_replacing_motion(
        &mut self,
        stack: ItemStack,
        spawn: &SpawnSpec,
    ) -> Option<i32> {
        self.spawn_item_drawing(stack, spawn, true)
    }

    fn spawn_item_drawing(
        &mut self,
        stack: ItemStack,
        spawn: &SpawnSpec,
        replaced: bool,
    ) -> Option<i32> {
        if stack.is_empty() {
            return None;
        }
        #[allow(clippy::cast_possible_truncation)] // saturating, like Java's `Mth.floor`
        let block = BlockPos::new(
            spawn.pos[0].floor() as i32,
            spawn.pos[1].floor() as i32,
            spawn.pos[2].floor() as i32,
        );
        let chunk = block.chunk();
        if self.world.chunks.get(chunk).is_none() {
            debug!(
                "item spawn at {:?} dropped: chunk [{}, {}] is not loaded",
                spawn.pos, chunk.x, chunk.z
            );
            return None;
        }
        // M11a D1: the UUID first (two longs of the entity random), then the yaw.
        let random = &mut self.block_changes.context.entity_random;
        let uuid = plank_game::util::uuid::insecure_uuid(random);
        let yaw = plank_game::entity::item::constructor_yaw(random);
        // `new ItemEntity` draws its random motion after the yaw (`RANDOM_MOTION`).
        let mut spawn = spawn.clone();
        if spawn.motion[0].is_nan() {
            spawn.motion = plank_game::entity::item::default_motion(random);
        } else if replaced {
            let _ = plank_game::entity::item::default_motion(random);
        }
        let entity = new_entity(0, uuid, stack, &spawn, yaw);
        Some(self.add_store_entity(entity))
    }

    /// The per-tick part of item handling that is not the store's: the creative drop
    /// throttles.
    pub(crate) fn tick_items(&mut self) {
        self.entities.tick_throttles();
    }

    /// `Player.aiStep`'s touch of items for the player on `connection` (step 6b″, D8): see the
    /// module documentation.
    #[allow(clippy::too_many_lines)] // the hook gate, the pickup, the packets and the stats
    pub(crate) fn touch_items(&mut self, connection: ConnectionId) {
        let crouching = self.tracking.is_crouching(connection);
        let scope = self.hook_scope();
        let online_players: Vec<(u128, plank_types::Vec3)> = self
            .players
            .values()
            .map(|player| (player.uuid().as_u128(), player.pos()))
            .collect();
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        if player.is_spectator() || player.is_disconnected() || !player.client_loaded() {
            return;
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
        let context = &mut self.block_changes.context;
        let hooks = &*context.hooks;
        let store = &mut context.entities;
        let touching = store.entities_in(&area, |entity| {
            entity.base.is_alive() && matches!(entity.kind, EntityKind::Item(_))
        });
        if touching.is_empty() {
            return;
        }
        let collector = player.uuid().as_u128();
        let collector_id = player.entity_id();
        let who = PlayerRef {
            entity_id: collector_id,
            uuid: collector,
        };
        let mut takes = Vec::new();
        let mut thrown_pickups: Vec<(plank_game::award::EntityFact, ItemStack)> = Vec::new();
        let mut pickups: Vec<(plank_game::stat::StatKey, i32)> = Vec::new();
        for id in touching {
            // The thrower fact for `THROWN_ITEM_PICKED_UP_BY_PLAYER`, resolved now
            // while the record is only read.
            let thrower_fact = store
                .get(id)
                .and_then(|record| match &record.kind {
                    EntityKind::Item(item) => item.thrower,
                    _ => None,
                })
                .and_then(|uuid| {
                    store
                        .id_of_uuid(uuid)
                        .and_then(|thrower_id| store.get(thrower_id))
                        .map(plank_game::entity::mob::tame::fact_of)
                        .or_else(|| {
                            online_players
                                .iter()
                                .find(|(online_uuid, _)| *online_uuid == uuid)
                                .map(|(_, pos)| plank_game::award::EntityFact {
                                    entity_type: "minecraft:player".to_owned(),
                                    position: Some(*pos),
                                    ..plank_game::award::EntityFact::default()
                                })
                        })
                });
            let Some(record) = store.get_mut(id) else {
                continue;
            };
            // ADR 0022: `player.pickup_item`, at the gate where Paper asks its pickup events.
            let ready = pickup_ready(record, collector).map(ItemRef::of);
            if let Some(item) = ready {
                let decision = hooks.ask(|hooks| {
                    let event = PickupItem {
                        player: who,
                        item_entity: id,
                        item,
                    };
                    hooks.pickup_item(scope, &event)
                });
                if decision.is_cancelled() {
                    continue;
                }
            }
            let picked = match &record.kind {
                EntityKind::Item(item) => Some(item.stack().clone()),
                _ => None,
            };
            let amount = {
                let mut inventory = pickup_target(player);
                try_pickup(record, collector, &mut inventory)
            };
            let Some(amount) = amount else {
                continue;
            };
            if let Some(mut stack) = picked {
                stack.set_count(amount);
                if !stack.is_empty() {
                    pickups.push((
                        plank_game::stat::StatKey::new(
                            plank_game::stat::StatKind::PickedUp,
                            stack.item().name(),
                        ),
                        amount,
                    ));
                }
                if let Some(fact) = &thrower_fact {
                    thrown_pickups.push((fact.clone(), stack));
                }
            }
            if let Some(item) = ready {
                hooks.tell(scope, || Observed::ItemPickedUp {
                    player: who,
                    item_entity: id,
                    item,
                });
            }
            if let Some(packet) = encode(&TakeItemEntity {
                item_id: VarInt(id),
                player_id: VarInt(collector_id),
                amount: VarInt(amount),
            }) {
                takes.push((id, packet));
            }
            let emptied = matches!(&record.kind, EntityKind::Item(item) if item.is_empty());
            if emptied {
                // Out of the level at once; the tracker stays until `sync_items` unpairs it.
                store.remove(id, RemovalReason::Discarded);
                self.entities.store_tracked.swap_remove(&id);
                self.entities.discarded.push(id);
            }
        }
        // `Player.touch`: the picked-up stacks' statistics, through the award path.
        for (key, amount) in pickups {
            self.award_stat(connection, key, amount);
        }
        let had_takes = !takes.is_empty();
        if had_takes {
            self.entities.collectors.push(connection);
            // A save before the next entity phase must not write the picked-up items again.
            self.refresh_store_records();
        }
        for (id, packet) in takes {
            self.tracking
                .send_to_entity_viewers(id, &packet, &mut self.players);
        }
        if had_takes {
            // `ServerPlayer.take`: right after the take packet, the menu
            // broadcast goes out at once (every slot changed since the last
            // broadcast, the pickup and any wear from this tick included),
            // not at the next menu pass.
            super::super::inventory::broadcast_menu_now(self, connection);
        }
        // `ServerPlayer.onItemPickup` after the take packet: the thrown-item trigger
        // for the thrower entity of each picked-up stack.
        for (entity, item) in thrown_pickups {
            self.trigger_now(
                connection,
                super::super::advancements::TriggerEvent::Facts {
                    trigger: plank_game::award::trigger::THROWN_ITEM_PICKED_UP_BY_PLAYER,
                    facts: Box::new(plank_game::award::TriggerFacts {
                        item: Some(item),
                        entity: Some(entity),
                        ..plank_game::award::TriggerFacts::default()
                    }),
                },
            );
        }
    }

    /// The `remove_entities` of the items picked up since the last menu step (see the module
    /// documentation).
    pub(crate) fn sync_items(&mut self) {
        for id in std::mem::take(&mut self.entities.discarded) {
            self.tracking.remove_entity(id, &mut self.players);
        }
    }

    /// Stack, owner and pickup delay of every item record, by entity id (tests).
    #[cfg(test)]
    pub(crate) fn item_snapshot(&self) -> Vec<(ItemStack, Option<u128>, i32)> {
        self.block_changes
            .context
            .entities
            .iter()
            .filter_map(|entity| match &entity.kind {
                EntityKind::Item(item) => {
                    Some((item.stack().clone(), item.owner, item.pickup_delay))
                }
                _ => None,
            })
            .collect()
    }

    /// The number of item records (tests).
    #[cfg(test)]
    pub(crate) fn item_count(&self) -> usize {
        self.item_snapshot().len()
    }

    /// The item record `id`, mutable (tests).
    #[cfg(test)]
    pub(crate) fn item_mut(
        &mut self,
        id: i32,
    ) -> Option<(&mut plank_game::entity::EntityBase, &mut ItemEntity)> {
        match self.block_changes.context.entities.get_mut(id)? {
            Entity {
                base,
                kind: EntityKind::Item(item),
            } => Some((base, item)),
            _ => None,
        }
    }
}
