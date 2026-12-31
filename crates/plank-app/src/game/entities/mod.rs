//! Non-player entities: the application side of M10's entity store (M10 design D7, D8, D9,
//! D13, D43), items included (M7 D26, D27 for their spawning and pickup).
//!
//! * [`ItemStore`] is the chunk manager's view of the entity store's records (it kept the M7
//!   items before M10 moved them into the store): the records loaded with a chunk that became
//!   `Ready` wait there for the store, the disk form of the store's records per chunk is
//!   refreshed by the game loop, and the chunks that unloaded are reported back (D9).
//! * [`Entities`] is the rest of the per-level state: the per-player drop limits, the picked-up
//!   items whose removal is pending and the ids of the store's entities the trackers follow
//!   (the level's entity random is the rules' `WorldContext::entity_random`).
//!
//! # M10 (design D8, D47)
//!
//! * Step 6a″ ([`ServerState::tick_entity_trackers`]), every tick, frozen or not: the tracker
//!   pass of the store's entities in entity id order, right after the chunk broadcast and before
//!   the block events. Each entity's view is its kind's (`orb`, `falling`, `explosion`,
//!   `static_view`) or, while the kind has none, a generic one from the record; its
//!   [`EntityExtras`] come from the record and the type's data (Spigot's tracking range, the
//!   update interval, `track_deltas`, the `add_entity` data, the sync flags, the dirty data).
//!   Items are followed here too (`item`: the stack resent with the first update, D8).
//! * Step 6b ([`ServerState::tick_entity_phase`]): the players' `commonTick` part, the store's
//!   lifecycle on the application side (records of unloaded chunks leave the store, records of
//!   loaded chunks join it and pair at once), the domain entity phase over the store
//!   (`plank_game::world::level::entities`, items included; while `/tick freeze` holds the
//!   game only what carries a player, `level::ridden_entities`), then drain 2b (the phase's
//!   world side effects and the entity outbox, [`ServerState::drain_entity_events`]).
//! * Step 6b″: the players' living ticks at the end (vanilla's `doTick`
//!   place), with the player's touch of items ([`ServerState::touch_items`]) inside
//!   them; the picked-up items' `remove_entities` go out after the menu step
//!   ([`ServerState::sync_items`]). On 26.4 the tracker sends are deferred to
//!   after the block-entity tickers (vanilla's `sendEntityChanges`).
//! * The entity outbox: spawns pair at once (`add_entity` bundle inside the spawning tick),
//!   removals unpair, `take_item_entity`, `entity_event`, sounds, level events,
//!   `add_transient_block` and `teleport_entity` go out at once, motion and position syncs mark
//!   the record for its next tracker update; player requests run the player's pipeline.
//!   Every drain ends by refreshing the disk form of the store's records (D9).
//! * `summon` is `/summon`'s spawn (D43); [`ServerState::selector_entities`] is the store as
//!   entity selectors see it.
//!
//! # Pickup
//!
//! Pickup offers the stack to the player's inventory through [`PickupInventory`], vanilla's
//! `Inventory.add` (creative players have infinite materials). The receiving slot's
//! `container_set_slot` comes from the open menu's broadcast later in the tick.
//!
//! # M10b (design B5, B9, B16, B17)
//!
//! * Projectiles and clouds are tracked through `projectile_view` (their view and `add_entity`
//!   data; the generic view while it has none).
//! * The entity phase lends the domain the player port (`player_port`: `GamePlayers` beside
//!   the level's blocks), so projectiles hurt and change players at once.
//! * The outbox's `sound_entity`, `game_event` to one player and pearl tickets are PX's and
//!   PP's (ignored until then); the touch of arrows is `arrows` (PA).

mod arrows;
mod drops;
mod explosion;
mod falling;
mod geyser;
mod item;
mod mob_view;
mod orb;
mod player_port;
mod projectile_view;
mod pufferfish;
pub(super) mod static_view;
mod strays;
mod summon;
mod vehicle_view;

use std::collections::BTreeSet;

use bytes::Bytes;
use plank_data::entities::{EntityType, TrackingClass, entity_type};
use plank_game::blocks::command_block;
use plank_game::blocks::families::state::to_y_rot;
use plank_game::entity::data::DataValue;
use plank_game::entity::events::EntityEvent;
use plank_game::entity::item::PickupTarget;
use plank_game::entity::physics::movement::MoverType;
use plank_game::entity::store::{EntityStore, RecordsStamp, Visibility};
use plank_game::entity::{Entity, EntityKind, nbt};
use plank_game::redstone::signal::update_neighbour_for_output_signal;
use plank_game::util::uuid::insecure_uuid;
use plank_game::world::events::SoundSource;
use plank_game::world::level;
use plank_game::world::{BlockWorld, Direction, block_id, relative};
use plank_items::ItemStack;
use plank_items::components::text::decode_component;
use plank_items::ops::NbtOps;
use plank_nbt::{Compound, Tag};
use plank_ports::LevelId;
use plank_protocol::packets::play::block::sound_coord;
use plank_protocol::packets::play::{
    EntityDataItem, EntityDataValue, LevelEvent, SetEntityLink, SetPassengers, Sound,
    SoundEventRef, SwingAnimation, TakeItemEntity,
};
use plank_protocol::types::VarInt;
use plank_protocol::{Decode, Encode, Packet, encode_packet};
use plank_types::text::{HoverEvent, TextComponent};
use plank_types::{BlockPos, ChunkPos, Identifier, Vec3};
use rustc_hash::{FxHashMap, FxHashSet};
use tracing::{error, warn};
use uuid::Uuid;

pub(crate) use drops::{CreativeDropThrottle, DropRate};
pub(crate) use summon::{SummonError, spawn_egg_type};

use super::ServerState;
use super::advancements::TriggerEvent;
use super::commands::arguments::{EntitySelector, ParsedComponent, PlayerView};
use super::commands::world_impl::StateWorld;
use super::commands::{Anchor, CommandSource, PermissionSet, Sender, render_english};
use super::player::{MoveLevel, Player};
use super::tracking::{EntityExtras, EntityView, LatePairing, Pairing};

/// `PlayerList.broadcast` range of a level event (`level_event` within 64 blocks).
const LEVEL_EVENT_RANGE: f64 = 64.0;

/// A non-player entity as entity selectors see it (M10 D43): a snapshot of a record of the
/// store ([`ServerState::selector_entities`]).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct EntityTargetView {
    /// The entity id.
    pub id: i32,
    /// The UUID.
    pub uuid: Uuid,
    /// The entity type, e.g. `minecraft:item`.
    pub type_id: Identifier,
    /// `getName()` as plain text (the custom name, an item's stack name or the type's name).
    pub name: String,
    /// `getDisplayName()`: the name with the entity hover and the UUID insertion.
    pub display_name: TextComponent,
    /// Position.
    pub pos: Vec3,
    /// Rotation as `(pitch, yaw)` in degrees.
    pub rot: (f32, f32),
    /// Box width.
    pub width: f64,
    /// Box height.
    pub height: f64,
    /// The level the entity is in.
    pub level: LevelId,
    /// Command tags (`Tags`).
    pub tags: Vec<String>,
    /// `isAlive`.
    pub alive: bool,
    /// The scoreboard team name (`""` when teamless), for the `team=` selector option.
    pub team_name: String,
    /// The entity's scores by objective (only the objectives holding one), for `scores=`.
    /// The holder name is the entity's UUID string.
    pub scores: std::collections::BTreeMap<String, i32>,
    /// Saved NBT given with the view (test worlds); a live world encodes it only when a
    /// reader asks `CommandWorld::entity_nbt`.
    pub nbt: Option<plank_nbt::Compound>,
    /// Eye height above the feet (`getEyeHeight`: pose, baby and scale aware).
    pub eye_height: f64,
}

/// One result of an entity selector evaluated over players and the entity store (M10 D43).
#[allow(
    dead_code,
    reason = "M10 seam: the entity commands (/kill, /tp, /damage) evaluate it"
)]
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum SelectorTarget {
    /// An online player.
    Player(PlayerView),
    /// A non-player entity.
    Entity(EntityTargetView),
}

#[allow(
    dead_code,
    reason = "M10 seam: the entity commands (/kill, /tp, /damage) evaluate it"
)]
impl SelectorTarget {
    /// The position (feet).
    pub fn pos(&self) -> Vec3 {
        match self {
            Self::Player(player) => player.pos,
            Self::Entity(entity) => entity.pos,
        }
    }

    /// `getDisplayName()`.
    pub fn display_name(&self) -> &TextComponent {
        match self {
            Self::Player(player) => &player.display_name,
            Self::Entity(entity) => &entity.display_name,
        }
    }

    /// The entity id of a non-player target.
    pub fn entity_id(&self) -> Option<i32> {
        match self {
            Self::Player(_) => None,
            Self::Entity(entity) => Some(entity.id),
        }
    }
}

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

/// The chunk manager's view of the entity store's records (M10 D9).
///
/// The game loop asks for a refresh after every phase that may change records (the entity
/// phase, each player's living tick, pickups, commands). Encoding every record each time cost
/// most of a busy tick, so a refresh only marks the map stale and the chunk manager builds it
/// from the store when it next saves entities ([`ItemStore::encode_chunk`]), applying the
/// unloads reported since. The records also change between refreshes (a command on a paused
/// server, or between two ticks), so every save first compares the store's records stamp with
/// the one of the last refresh and refreshes when they differ ([`ItemStore::catch_up`]): a save
/// writes the records as they are. Debug builds keep the eager map too and check that they
/// agree at every save.
#[derive(Debug, Default)]
pub(crate) struct ItemStore {
    /// Records loaded with a chunk that became `Ready`, waiting for the entity store (their
    /// ids are given at the next entity phase), in load order.
    record_arrivals: Vec<Entity>,
    /// The disk form of the entity store's records by the chunk of their position, as of the
    /// game loop's last refresh ([`ItemStore::refresh_records`]) once built.
    record_disk: FxHashMap<ChunkPos, Vec<Compound>>,
    /// A refresh was asked for and `record_disk` is not built yet.
    stale: bool,
    /// Chunks unloaded since the stale refresh: left out when the map is built.
    unloaded_since_refresh: Vec<ChunkPos>,
    /// Chunks that unloaded since the last entity phase: their records leave the store.
    unloaded_chunks: Vec<ChunkPos>,
    /// The store's records stamp `record_disk` was built at, while it is exactly that build: a
    /// refresh with the same stamp would build the same map, so it keeps it.
    built_at: Option<RecordsStamp>,
    /// The store's records stamp of the last refresh.
    refreshed_at: Option<RecordsStamp>,
    /// The item entities reported as not savable, by UUID: each is logged once.
    unsavable: FxHashSet<u128>,
    /// Debug builds: the map built eagerly at every refresh (the reference for the lazy one).
    #[cfg(debug_assertions)]
    eager: FxHashMap<ChunkPos, Vec<Compound>>,
}

/// Lazily groups records by their current positions for one normal autosave batch.
#[derive(Default)]
pub(crate) struct AutosaveEntityIds(Option<FxHashMap<ChunkPos, Vec<i32>>>);

impl ItemStore {
    /// Records loaded with a chunk that became `Ready`, in disk order (M10 D9).
    pub fn adopt_records(&mut self, records: Vec<Entity>) {
        self.record_arrivals.extend(records);
    }

    /// Whether records of chunk `pos` still wait for the entity store.
    pub fn has_arrivals(&self, pos: ChunkPos) -> bool {
        self.record_arrivals
            .iter()
            .any(|record| chunk_of(record) == pos)
    }

    /// The records waiting for the entity store, taken out as the next entity phase does.
    #[cfg(test)]
    pub fn take_arrivals(&mut self) -> Vec<Entity> {
        std::mem::take(&mut self.record_arrivals)
    }

    /// The disk form of the entities in chunk `pos`: the entity store's records (by entity id,
    /// as of the last refresh), then record arrivals (M10 D9). A record that cannot be encoded
    /// (an item whose stack does not encode) is left out. `store` is the level's entity store,
    /// from which a stale map is built first.
    pub fn encode_chunk(&mut self, pos: ChunkPos, store: Option<&EntityStore>) -> Vec<Compound> {
        if let Some(store) = store {
            self.catch_up(store);
            if self.stale {
                self.build(store);
            }
        }
        #[cfg(debug_assertions)]
        assert_eq!(
            self.record_disk.get(&pos),
            self.eager.get(&pos),
            "the lazily built entity records of chunk {pos:?} differ from the eager ones"
        );
        let mut out: Vec<Compound> = self.record_disk.get(&pos).cloned().unwrap_or_default();
        self.append_arrivals(pos, &mut out);
        out
    }

    /// Encodes only the chunk due for autosave, leaving the stale bulk map alone.
    pub fn encode_autosave_chunk(
        &mut self,
        pos: ChunkPos,
        store: Option<&EntityStore>,
        ids: &mut AutosaveEntityIds,
    ) -> Vec<Compound> {
        if let Some(store) = store {
            self.catch_up(store);
        }
        let Some(store) = store.filter(|_| self.stale) else {
            return self.encode_chunk(pos, store);
        };
        let mut out = Vec::new();
        if !self.unloaded_since_refresh.contains(&pos) {
            let by_chunk = ids.0.get_or_insert_with(|| {
                let mut by_chunk = FxHashMap::<ChunkPos, Vec<i32>>::default();
                // Match disk_map's order and use current positions: the spatial index can
                // lag direct position changes, such as a flying arrow crossing a chunk.
                for entity in store.iter() {
                    by_chunk
                        .entry(chunk_of(entity))
                        .or_default()
                        .push(entity.id());
                }
                by_chunk
            });
            for entity in by_chunk
                .get(&pos)
                .into_iter()
                .flatten()
                .filter_map(|&id| store.get(id))
                .filter(|entity| !store.travels_with_player(entity))
            {
                match nbt::encode_root(entity, &|id| store.get(id)) {
                    Some(compound) => out.push(compound),
                    None => report_unsavable(entity, &mut self.unsavable),
                }
            }
        }
        #[cfg(debug_assertions)]
        assert_eq!(
            out.as_slice(),
            self.eager.get(&pos).map_or(&[][..], Vec::as_slice),
            "the scoped entity records of chunk {pos:?} differ from the eager ones"
        );
        self.append_arrivals(pos, &mut out);
        out
    }

    fn append_arrivals(&self, pos: ChunkPos, out: &mut Vec<Compound>) {
        out.extend(
            self.record_arrivals
                .iter()
                .filter(|record| chunk_of(record) == pos)
                .filter_map(disk_form),
        );
    }

    /// Reports an unloaded chunk to the game loop, whose next entity phase removes its records
    /// from the entity store (M10 D9).
    pub fn unload_chunk(&mut self, pos: ChunkPos) {
        self.record_arrivals
            .retain(|record| chunk_of(record) != pos);
        self.record_disk.remove(&pos);
        #[cfg(debug_assertions)]
        self.eager.remove(&pos);
        if self.stale {
            self.unloaded_since_refresh.push(pos);
        }
        self.built_at = None;
        self.unloaded_chunks.push(pos);
    }

    /// A record joined the store: its disk form is added to its chunk's until the next refresh,
    /// so a save before it already writes the record (a stale map gets it from the store).
    pub fn record_added(&mut self, entity: &Entity) {
        self.built_at = None;
        // M11b: a passenger is saved inside its vehicle (the next refresh writes it there).
        if entity.base.vehicle.is_some() {
            return;
        }
        #[cfg(debug_assertions)]
        if let Some(compound) = disk_form(entity) {
            self.eager
                .entry(chunk_of(entity))
                .or_default()
                .push(compound);
        }
        if self.stale {
            return;
        }
        if let Some(compound) = disk_form(entity) {
            self.record_disk
                .entry(chunk_of(entity))
                .or_default()
                .push(compound);
        }
    }

    /// Refreshes the disk form of the entity store's records by chunk (M10 D9): every record
    /// a codec can save, in entity id order. The map is built at the next save (see the type's
    /// documentation), and kept while the store's records are unchanged since it was built.
    ///
    /// The records of a chunk that unloaded since the last entity phase are still in the store
    /// and were saved as it left, so they are not part of the map.
    pub fn refresh_records(&mut self, store: &EntityStore) {
        #[cfg(debug_assertions)]
        {
            self.eager = disk_map(store, &self.unloaded_chunks, |_| {});
        }
        self.unloaded_since_refresh
            .clone_from(&self.unloaded_chunks);
        self.refreshed_at = Some(store.records_stamp());
        self.stale = self.built_at != self.refreshed_at;
    }

    /// Before a save: takes in the changes of the records made since the last refresh.
    fn catch_up(&mut self, store: &EntityStore) {
        if self.refreshed_at != Some(store.records_stamp()) {
            self.refresh_records(store);
        }
    }

    /// Builds the stale map from `store`.
    fn build(&mut self, store: &EntityStore) {
        self.record_disk = disk_map(store, &self.unloaded_since_refresh, |entity| {
            report_unsavable(entity, &mut self.unsavable);
        });
        self.built_at = self
            .unloaded_since_refresh
            .is_empty()
            .then(|| store.records_stamp());
        self.unloaded_since_refresh.clear();
        self.stale = false;
    }
}

/// The disk form of `store`'s records by chunk, in entity id order, leaving out the chunks in
/// `skip`. `left_out` gets each record that has no disk form of its own.
fn disk_map(
    store: &EntityStore,
    skip: &[ChunkPos],
    mut left_out: impl FnMut(&Entity),
) -> FxHashMap<ChunkPos, Vec<Compound>> {
    let mut map: FxHashMap<ChunkPos, Vec<Compound>> = FxHashMap::default();
    for entity in store.iter() {
        let chunk = chunk_of(entity);
        if skip.contains(&chunk) || store.travels_with_player(entity) {
            continue;
        }
        // M11b (design D11): a vehicle carries its stored passengers; a passenger is not saved
        // on its own.
        if let Some(compound) = nbt::encode_root(entity, &|id| store.get(id)) {
            map.entry(chunk).or_default().push(compound);
        } else {
            left_out(entity);
        }
    }
    map
}

/// Logs an item entity that a save leaves out because its stack cannot be encoded, once per
/// entity (`reported` holds the UUIDs). Records without a disk form by design are not logged:
/// riders saved in their vehicle and types that are never saved.
fn report_unsavable(entity: &Entity, reported: &mut FxHashSet<u128>) {
    let EntityKind::Item(item) = &entity.kind else {
        return;
    };
    let stack = item.stack();
    if stack.is_empty() || reported.contains(&entity.base.uuid) {
        return;
    }
    if let Err(e) = stack.to_nbt() {
        reported.insert(entity.base.uuid);
        let pos = entity.base.pos;
        error!(
            "The minecraft:item entity {} at ({:.2}, {:.2}, {:.2}) cannot be saved: its stack of \
             {} {} does not encode ({e}); it is left out and the rest of its chunk is saved",
            Uuid::from_u128(entity.base.uuid),
            pos.x,
            pos.y,
            pos.z,
            stack.count(),
            stack.item().name(),
        );
    }
}

/// The per-level entity state that is not stored with chunks.
#[derive(Debug, Default)]
pub(crate) struct Entities {
    /// Items picked up and taken out of the store, untracked at the sync step so their
    /// `remove_entities` follows the pickup's other packets (M7 spike S5).
    discarded: Vec<i32>,
    /// Players who picked an item up this tick. Vanilla checks a player's equipment before
    /// the pickup in the same entity tick, so other players see the change one tick later,
    /// after the item's `remove_entities` (see [`Entities::take_collectors`]).
    collectors: Vec<plank_ports::ConnectionId>,
    /// Paper's `DROP_ITEM` rate per player.
    drop_rates: rustc_hash::FxHashMap<plank_ports::ConnectionId, DropRate>,
    /// Vanilla's creative drop throttle per player.
    creative_drops: rustc_hash::FxHashMap<plank_ports::ConnectionId, CreativeDropThrottle>,
    /// The entity store's entities that have a tracker (M10 D8), in Paper's tracker order:
    /// each joins at the end when it is paired and leaves by a swap with the last one (Moonrise's
    /// `trackerEntities` list), so the tracker pass updates them in that order.
    store_tracked: indexmap::IndexSet<i32>,
    /// Store entities added with their owner at its join (a pearl): they pair after the
    /// players' tracker pass of the tick, so the observers see the owner first (Paper tracks
    /// in entity id order).
    pairing_after_players: BTreeSet<i32>,
    /// Each player's motion before the latest `PlayerPush` of the drain, by entity id: Paper's
    /// knockback event turns an explosion's recorded knockback `k` into `(v + k) − v` with the
    /// player's velocity `v` (so a `−0` becomes `0`), which the `explode` packet carries.
    pub(super) motion_before_push: rustc_hash::FxHashMap<i32, Vec3>,
}

impl Entities {
    /// A player left: their drop limits go.
    pub fn remove_player(&mut self, connection: plank_ports::ConnectionId) {
        self.drop_rates.remove(&connection);
        self.creative_drops.remove(&connection);
    }

    /// What a pickup leaves behind, for a test of the step it makes the player skip.
    #[cfg(test)]
    pub(in crate::game) fn mark_collector(&mut self, connection: plank_ports::ConnectionId) {
        self.collectors.push(connection);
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

fn encode<P: Packet + Encode>(packet: &P) -> Option<Bytes> {
    match encode_packet(packet) {
        Ok(bytes) => Some(Bytes::from(bytes)),
        Err(e) => {
            warn!("failed to encode {}: {e}", P::NAME);
            None
        }
    }
}

/// The chunk of an entity's current position (where it is saved, D9).
#[allow(clippy::cast_possible_truncation)] // saturating, like Java's `Mth.floor`
fn chunk_of(entity: &Entity) -> ChunkPos {
    let pos = entity.base.pos;
    BlockPos::new(
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    )
    .chunk()
}

/// The disk form of a record (D9): its kind's codec, or the stored compound of a static
/// entity written back unchanged; `None` for what is never saved (a leash knot included).
fn disk_form(entity: &Entity) -> Option<Compound> {
    nbt::encode(entity)
}

/// The probe's facts of the type with registry id `type_id`.
fn type_info(type_id: i32) -> Option<&'static EntityType> {
    u16::try_from(type_id).ok().and_then(entity_type)
}

/// Spigot's `entity-tracking-range` of a class in blocks (D2; Paper's defaults): `None` for a
/// type vanilla never tracks (range 0, markers). The ender dragon follows the view distance.
pub(crate) const fn tracking_range(class: TrackingClass) -> Option<i32> {
    match class {
        TrackingClass::None => None,
        TrackingClass::Player | TrackingClass::Display => Some(128),
        TrackingClass::Monster | TrackingClass::Animal | TrackingClass::Misc => Some(96),
        TrackingClass::Other => Some(64),
        TrackingClass::EnderDragon => Some(i32::MAX / 100),
    }
}

/// `ChunkMap.TrackedEntity.getEffectiveRange` (Paper applies Spigot's range to each
/// passenger too): the largest tracking range of the entity `id` and all its indirect
/// passengers, so a vehicle stays visible as long as its farthest-ranging rider does (a
/// ridden boat or minecart at a player's 128 blocks, a mounted animal at 96).
fn effective_range(
    id: i32,
    store: &EntityStore,
    players: &FxHashMap<plank_ports::ConnectionId, Player>,
) -> i32 {
    let Some(entity) = store.get(id) else {
        return 0;
    };
    let mut effective = type_info(entity.base.type_id)
        .and_then(|info| tracking_range(info.tracking))
        .unwrap_or(0);
    let mut visited = FxHashSet::default();
    let mut stack = entity.base.passenger_ids.clone();
    while let Some(pid) = stack.pop() {
        if !visited.insert(pid) {
            continue;
        }
        if players.values().any(|p| p.entity_id() == pid) {
            effective = effective.max(tracking_range(TrackingClass::Player).unwrap_or(128));
            continue;
        }
        let Some(passenger) = store.get(pid) else {
            continue;
        };
        if let Some(range) =
            type_info(passenger.base.type_id).and_then(|info| tracking_range(info.tracking))
        {
            effective = effective.max(range);
        }
        stack.extend(passenger.base.passenger_ids.iter().copied());
    }
    effective
}

/// `Direction.from2DDataValue(v).get3DDataValue()` (south, west, north, east).
fn direction_2d_to_3d(value: i32) -> i32 {
    match value.rem_euclid(4) {
        0 => 3,
        1 => 4,
        2 => 2,
        _ => 5,
    }
}

/// The `add_entity` data of a record (`Entity.getAddEntityPacket`): a falling block's state
/// id, a frame's facing (3D) or a painting's facing (stored 2D), 0 otherwise.
fn spawn_data(entity: &Entity) -> i32 {
    match &entity.kind {
        EntityKind::FallingBlock(block) => i32::from(block.state),
        EntityKind::Static(stored) => {
            let byte = |key: &str| match stored.raw.get(key) {
                Some(Tag::Byte(v)) => Some(i32::from(*v)),
                Some(Tag::Int(v)) => Some(*v),
                _ => None,
            };
            match type_info(entity.base.type_id).map(|t| t.name) {
                Some("minecraft:item_frame" | "minecraft:glow_item_frame") => {
                    byte("Facing").unwrap_or(0)
                }
                Some("minecraft:painting") => byte("facing").map_or(0, direction_2d_to_3d),
                _ => 0,
            }
        }
        // M10b (B5): the owner's entity id.
        EntityKind::Projectile(_) | EntityKind::AreaEffectCloud(_) => {
            projectile_view::spawn_data(entity)
        }
        _ => 0,
    }
}

/// The wire form of synched data `index` of type `type_id` (the serializer from the probe's
/// layout, D12); `None` when the layout has no such index or the value does not decode.
fn wire_value(type_id: i32, index: u8, value: &DataValue) -> Option<EntityDataItem> {
    let serializer = plank_game::entity::data::slot(type_id, index)?.serializer;
    let mut bytes = Vec::new();
    VarInt(serializer).encode(&mut bytes).ok()?;
    match value {
        DataValue::Byte(v) => bytes.push(*v),
        DataValue::Int(v) => VarInt(*v).encode(&mut bytes).ok()?,
        DataValue::Float(v) => v.encode(&mut bytes).ok()?,
        DataValue::Boolean(v) => bytes.push(u8::from(*v)),
        DataValue::Encoded(encoded) => bytes.extend_from_slice(encoded),
    }
    let mut input: &[u8] = &bytes;
    let value = EntityDataValue::decode(&mut input).ok()?;
    input.is_empty().then_some(EntityDataItem { index, value })
}

/// The wire form of the default of index `index` of the type `type_id`.
pub(in crate::game) fn default_item(type_id: i32, index: u8) -> Option<EntityDataItem> {
    let value = plank_game::entity::data::slot(type_id, index)?.default_value()?;
    wire_value(type_id, index, &value)
}

/// The wire form of synched data values, in index order (unknown ones are left out).
fn wire_values(type_id: i32, values: &[(u8, DataValue)]) -> Vec<EntityDataItem> {
    values
        .iter()
        .filter_map(|(index, value)| wire_value(type_id, *index, value))
        .collect()
}

/// The generic tracker view of a record whose kind has no view of its own.
fn generic_view(entity: &Entity, range: i32) -> EntityView {
    let base = &entity.base;
    plain_view(entity, range, wire_values(base.type_id, base.data.values()))
}

/// The view of a display or an interaction: no head yaw, its passengers and vehicle, and its
/// synced values only when `values` asks for them (a new pairing, or a change to send).
fn inert_view(entity: &Entity, range: i32, values: bool) -> EntityView {
    let base = &entity.base;
    let data = if values {
        wire_values(base.type_id, base.data.values())
    } else {
        Vec::new()
    };
    let mut view = plain_view(entity, range, data);
    view.pairing.head_yaw = Some(0.0);
    view.pairing.vehicle = base.vehicle;
    if !base.passenger_ids.is_empty() {
        view.pairing.passengers.clone_from(&base.passenger_ids);
        view.pairing.packets.extend(encode(&SetPassengers {
            vehicle: VarInt(base.id),
            passengers: base.passenger_ids.iter().copied().map(VarInt).collect(),
        }));
    }
    view
}

/// A record's view from its common fields, with `data` as its synced values.
fn plain_view(entity: &Entity, range: i32, data: Vec<EntityDataItem>) -> EntityView {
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
        data,
        data_dirty: base.data.is_dirty(),
        range,
        is_item: false,
        pairing: Pairing::default(),
    }
}

/// The id of the live stored entity with the UUID `uuid`.
fn live_entity_with(store: &plank_game::entity::store::EntityStore, uuid: u128) -> Option<i32> {
    store
        .iter()
        .find(|entity| entity.base.uuid == uuid && entity.base.is_alive())
        .map(Entity::id)
}

/// The dirty values of a send pass: the effects' and the base's, in one list in index order
/// (`updateDataBeforeSync`, then `sendDirtyEntityData`). A mob whose effect values changed
/// gets the new values in `view` too: the tracker keeps them for later pairings.
fn pack_dirty_data(entity: &mut Entity, view: &mut EntityView, extras: &mut EntityExtras) {
    let mut dirty = mob_view::take_effect_data(entity);
    if !dirty.is_empty() {
        view.data = mob_view::data_values(entity);
    }
    if let Some(items) = item::take_dirty(entity) {
        for item in items {
            if !dirty.iter().any(|own| own.index == item.index) {
                dirty.push(item);
            }
        }
    }
    dirty.sort_by_key(|item| item.index);
    extras.dirty_data = (!dirty.is_empty()).then_some(dirty);
}

/// The leash knot entity hanging at `pos` in `store`, for a pairing's leash link.
fn leash_knot_id(store: &plank_game::entity::store::EntityStore, pos: BlockPos) -> Option<i32> {
    store
        .iter()
        .find(|entity| {
            matches!(&entity.kind, EntityKind::Static(stored)
                if stored.kind() == Some(plank_game::entity::static_entity::StaticKind::LeashKnot)
                    && stored.block_pos() == Some(pos))
        })
        .map(Entity::id)
}

/// The tracker view and extras of a record (D8, D12), `None` for a type that is never
/// tracked. The extras carry no dirty data: the tracker pass packs it.
fn tracked(entity: &Entity) -> Option<(EntityView, EntityExtras)> {
    tracked_with(entity, false)
}

/// [`tracked`] for the tracker pass, where `known` says the tracker has the record: a display
/// or an interaction with nothing to send then builds no values, and a mob gives its
/// [`mob_view::outline`], which [`complete_send`] and [`late_pairing`] fill on demand.
fn tracked_with(entity: &Entity, known: bool) -> Option<(EntityView, EntityExtras)> {
    let info = type_info(entity.base.type_id)?;
    let range = tracking_range(info.tracking)?;
    let kind_view = match &entity.kind {
        EntityKind::Item(item) => Some(item::view(entity, item, range)),
        EntityKind::ExperienceOrb(_) => orb::view(entity),
        EntityKind::FallingBlock(_) => falling::view(entity),
        EntityKind::PrimedTnt(tnt) => explosion::tnt_view(entity).map(|mut view| {
            // A fuse or block state set before the entity was tracked (a summon's NBT, a
            // chained TNT's random fuse) is still dirty when the tracker starts: the first
            // update sends it again after the spawn bundle.
            view.pairing.dirty_on_add = tnt.fuse != plank_game::entity::tnt::DEFAULT_FUSE
                || tnt.block_state != plank_game::entity::tnt::tnt_block();
            view
        }),
        EntityKind::Static(_) => static_view::view(entity),
        EntityKind::Vehicle(_) => vehicle_view::view(entity),
        EntityKind::Projectile(_) | EntityKind::AreaEffectCloud(_) => projectile_view::view(entity),
        // M11a: TK's mob view; the generic view until it lands.
        EntityKind::Mob(mob) if known => Some(mob_view::outline(entity, mob, range)),
        EntityKind::Mob(mob) => mob_view::view(entity, mob, range),
        EntityKind::Display(_) | EntityKind::Interaction(_) => Some(inert_view(
            entity,
            range,
            !known || entity.base.data.is_dirty(),
        )),
        // M11c1: the bolt and the fangs take the generic view until LT and IS. A marker's
        // tracking range is 0: it never gets here.
        EntityKind::Lightning(_)
        | EntityKind::Fangs(_)
        | EntityKind::OminousItemSpawner(_)
        | EntityKind::Marker => None,
    };
    let view = kind_view.unwrap_or_else(|| generic_view(entity, range));
    let base = &entity.base;
    let extras = EntityExtras {
        spawn_data: spawn_data(entity),
        update_interval: info.update_interval.map(u32::from),
        track_deltas: info.track_deltas,
        requires_precise_position: base.requires_precise_position,
        sync_position: base.sync_position,
        sync_velocity: base.sync_velocity,
        dirty_data: None,
        dirty_attributes: None,
    };
    Some((view, extras))
}

/// Fills a mob's outline with what this send reads: the synced values when data is to be sent
/// (`data_dirty`, the packed dirty values, or the load's values still dirty), and for the
/// load's values the dirty packets too.
fn complete_send(
    entity: &Entity,
    view: &mut EntityView,
    extras: &EntityExtras,
    loaded_dirty: bool,
) {
    let EntityKind::Mob(mob) = &entity.kind else {
        return;
    };
    if view.data_dirty || extras.dirty_data.is_some() || loaded_dirty {
        view.data = mob_view::data_values(entity);
    }
    if loaded_dirty {
        mob_view::add_pairing_packets(view, entity, mob);
    }
}

/// The pairing packets of a mob's outline, for a viewer added by this pass.
fn late_pairing(entity: &Entity, view: &EntityView) -> Vec<bytes::Bytes> {
    let EntityKind::Mob(mob) = &entity.kind else {
        return view.pairing.packets.clone();
    };
    let mut full = view.clone();
    mob_view::add_pairing_packets(&mut full, entity, mob);
    full.pairing.packets
}

/// Whether the record is a text display with a loaded text not resolved yet.
fn has_pending_text(entity: &Entity) -> bool {
    matches!(&entity.kind, EntityKind::Display(display) if display.pending_text().is_some())
}

/// `Entity.getName` as plain text: the custom name, an item's stack name, or the type's
/// name (English, as the server's language).
fn plain_name(entity: &Entity, type_name: &str) -> String {
    if let Some(name) = entity.base.custom_name.as_ref().and_then(tag_text) {
        return name;
    }
    plank_data::lang::get_or_key(&description(entity, type_name)).to_owned()
}

/// `Entity.getDisplayName` of a record without its team's format (a death message adds it
/// at the death), `None` for an unknown type.
pub(in crate::game) fn record_display_name(entity: &Entity) -> Option<TextComponent> {
    let info = type_info(entity.base.type_id)?;
    let type_id = Identifier::parse(info.name).ok()?;
    let name = name_component(entity, info.name);
    Some(display_name(name, &type_id, entity.base.uuid))
}

/// `Entity.getName`: the custom name, else the translatable description (an item entity's
/// is its stack's item, `ItemEntity.getName`), as the client renders it.
fn name_component(entity: &Entity, type_name: &str) -> TextComponent {
    match entity.base.custom_name.as_ref().and_then(tag_text) {
        Some(name) => TextComponent::text(name),
        None => TextComponent::translatable(description(entity, type_name), vec![]),
    }
}

/// The description id `Entity.getName` translates when there is no custom name.
fn description(entity: &Entity, type_name: &str) -> String {
    match &entity.kind {
        EntityKind::Item(item) => item_description(item.stack().item().name()),
        // `Villager.getTypeName`: the profession's own name, not the entity type's.
        EntityKind::Mob(mob)
            if type_name == "minecraft:villager"
                && let plank_game::entity::mob::species::Species::Villager(state) =
                    &mob.species =>
        {
            let profession = plank_data::registry::static_registry("minecraft:villager_profession")
                .and_then(|registry| registry.entry(state.data.profession))
                .and_then(|name| name.strip_prefix("minecraft:"))
                .unwrap_or("none");
            format!("entity.minecraft.villager.{profession}")
        }
        _ => entity_description(type_name),
    }
}

/// The plain text of a stored custom name (a string or a text compound's `text`).
fn tag_text(tag: &Tag) -> Option<String> {
    match tag {
        Tag::String(text) => Some(text.clone()),
        Tag::Compound(compound) => match compound.get("text") {
            Some(Tag::String(text)) => Some(text.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// `EntityType.getDescriptionId`: `entity.minecraft.<path>`.
fn entity_description(type_name: &str) -> String {
    let path = type_name.strip_prefix("minecraft:").unwrap_or(type_name);
    format!("entity.minecraft.{path}")
}

/// `Item.getDescriptionId`: `block.minecraft.<path>` for a block item, else
/// `item.minecraft.<path>`.
fn item_description(item_name: &str) -> String {
    let path = item_name.strip_prefix("minecraft:").unwrap_or(item_name);
    let block = format!("block.minecraft.{path}");
    if plank_data::lang::get(&block).is_some() {
        block
    } else {
        format!("item.minecraft.{path}")
    }
}

impl ServerState {
    /// Files the players in the entity index as proxies (M10 D6), so the rules' queries see
    /// them in the index's (Moonrise's) order: a player not filed yet is added (players are
    /// filed in the order they are first seen, connection order within a tick), a filed one
    /// follows its current box, and the proxy of a player who left or whose body was removed
    /// goes. Runs at the start of each tick (the moves arrive between ticks) and after a
    /// server-side move of a player.
    pub(in crate::game) fn file_player_proxies(&mut self) {
        let facts = self.player_facts();
        let mut filed = Vec::with_capacity(facts.len());
        for fact in &facts {
            let present = self
                .connection_of(fact.entity_id)
                .and_then(|connection| self.players.get(&connection))
                .is_some_and(|player| !player.is_disconnected() && !player.body_removed());
            if present {
                self.block_changes
                    .context
                    .entities
                    .move_player(fact.entity_id, fact.bounding_box);
                filed.push(fact.entity_id);
            }
        }
        let store = &mut self.block_changes.context.entities;
        for id in store.player_ids() {
            if !filed.contains(&id) {
                store.remove_player(id);
            }
        }
    }

    /// Step 6a″ (D8): the tracker pass of the store's entities, every tick (frozen or not),
    /// right after the chunk broadcast and before the block events (vanilla's `ChunkMap.tick`),
    /// in Paper's tracker order (the order the entities were paired, then the newly loaded ones
    /// by id; see `store_tracked`). The chunk levels are pushed to the store first. A loaded (TRACKED or
    /// TICKING) record seen for the first time is paired here; a tracked id no longer in the
    /// store, or HIDDEN, is unpaired (a picked-up item waits for [`ServerState::sync_items`]).
    /// On 26.4 this pass only updates the viewers: the sends are deferred to
    /// after the block-entity tickers (`sendEntityChanges`, see below).
    ///
    /// First, Paper's `MinecraftServer.currentTick` for the activation range (D7, EA): the
    /// store's server tick is this tick's count, frozen ticks included, with the server's
    /// simulation distance.
    #[allow(
        clippy::too_many_lines,
        reason = "one vanilla tracker pass, in its order, plus the framed maps"
    )]
    pub(super) fn tick_entity_trackers(&mut self) {
        // 26.3 sends each entity's changes in this pass (`ChunkMap.tick`
        // there updates the players and sends per entity in one loop);
        // in 26.4 `ChunkMap.tick` (ChunkMap.java:1171) only updates them
        // and the sends go out at `sendEntityChanges` (ChunkMap.java:1201)
        // after the entity tick (ServerLevel.java:458), which
        // `send_store_entity_changes` is.
        let send_now = plank_data::game_data::current() != plank_data::GameVersion::V26_4;
        self.tick_store_entities(true, send_now);
    }

    /// The deferred `sendEntityChanges` pass of 26.4 (see
    /// `tick_entity_trackers`): the store entities' sends, after the
    /// block-entity tickers.
    pub(super) fn send_store_entity_changes(&mut self) {
        self.tick_store_entities(false, true);
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one vanilla tracker pass, in its order, plus the framed maps"
    )]
    fn tick_store_entities(&mut self, update: bool, send: bool) {
        let mut frame_map_ticks: Vec<(ItemStack, BlockPos, i32, i32)> = Vec::new();
        let ids: Vec<i32> = if update {
            let activation = &mut self.block_changes.context.entities.activation;
            activation.set_server_tick(i64::try_from(self.tick_count).unwrap_or(i64::MAX));
            activation.set_simulation_distance(i32::from(self.settings.simulation_distance));
            self.push_chunk_levels();
            // The pass below reads each record's visibility itself.
            let _ = self
                .block_changes
                .context
                .entities
                .take_visibility_changes();
            let store = &self.block_changes.context.entities;
            let gone: Vec<i32> = self
                .entities
                .store_tracked
                .iter()
                .copied()
                .filter(|id| !store.visibility(*id).is_some_and(Visibility::is_loaded))
                .collect();
            for id in gone {
                self.entities.store_tracked.swap_remove(&id);
                self.tracking.remove_entity(id, &mut self.players);
            }
            // Paper's order: the tracked entities in tracker order, then the ones loaded
            // since (they join the tracker list at the end, in id order).
            let tracked_ids = &self.entities.store_tracked;
            tracked_ids
                .iter()
                .copied()
                .chain(
                    store
                        .iter()
                        .map(Entity::id)
                        .filter(|id| !tracked_ids.contains(id)),
                )
                .filter(|id| store.visibility(*id).is_some_and(Visibility::is_loaded))
                .collect()
        } else {
            self.entities.store_tracked.iter().copied().collect()
        };
        // Framed maps on their 10-tick period, ticked after the loop (they need the whole
        // server state): the map stack, the frame's block, marker rotation and entity id.
        // Each vehicle's passenger list, for a rider's pairing bundle (the packet is
        // built from the vehicle, so it names every passenger, not only the rider).
        let passenger_lists = self.vehicle_passenger_lists();
        for id in ids {
            if self.entities.pairing_after_players.contains(&id) {
                continue;
            }
            // Tracking review 3: the visibility range reaches over the passengers.
            let range = effective_range(id, &self.block_changes.context.entities, &self.players);
            let known = self.entities.store_tracked.contains(&id);
            // A text loaded by a path that paired nothing is resolved before it is shown.
            if self
                .block_changes
                .context
                .entities
                .get(id)
                .is_some_and(has_pending_text)
            {
                self.resolve_display_text(id);
            }
            let Some(entity) = self.block_changes.context.entities.get_mut(id) else {
                continue;
            };
            let lazy = known && matches!(entity.kind, EntityKind::Mob(_));
            // The tests check what the lazy pairing builds against the eager view.
            #[cfg(test)]
            let eager = lazy.then(|| tracked_with(entity, false)).flatten();
            let Some((mut view, mut extras)) = tracked_with(entity, known) else {
                continue;
            };
            if let Some(vehicle) = view.pairing.vehicle
                && let Some(list) = passenger_lists.get(&vehicle)
            {
                view.pairing.vehicle_passengers.clone_from(list);
            }
            if range > view.range {
                view.range = range;
            }
            // The dirty collections belong to the send: on the 26.4 update-only
            // pass they stay on the record for the deferred send pass.
            let mut dirty_attributes = None;
            if send {
                // `ServerEntity.sendChanges`: a frame's map updates every 10 ticks for the
                // players tracking the frame (`MapItemSavedData.tickCarriedBy` with the frame).
                if self.tracking.frame_map_due(id)
                    && let EntityKind::Static(stored) = &entity.kind
                    && stored
                        .kind()
                        .is_some_and(plank_game::entity::static_entity::StaticKind::is_item_frame)
                {
                    let stack = stored.frame_item();
                    if stack.has(plank_items::ComponentType::MAP_ID)
                        && let (Some(pos), Some(facing)) = (stored.block_pos(), stored.facing())
                    {
                        frame_map_ticks.push((
                            stack,
                            pos,
                            super::map::frame_marker_rotation(facing),
                            id,
                        ));
                    }
                }
                // M11a: a mob's attributes to sync go out with an update that runs.
                dirty_attributes = mob_view::take_dirty_attributes(entity);
                extras.dirty_attributes =
                    dirty_attributes.as_ref().map(|(packet, _)| packet.clone());
                let base = &mut entity.base;
                base.needs_sync = false;
                base.sync_velocity = false;
                base.sync_position = false;
            }
            // A new tracker pairs from the values as they are now (`ServerEntity`'s
            // constructor): the effect values still due follow as dirty data.
            if self.entities.store_tracked.insert(id) {
                let store = &self.block_changes.context.entities;
                self.tracking.add_entity_with(
                    &view,
                    &extras,
                    &mut self.players,
                    &|uuid| live_entity_with(store, uuid),
                    &|pos| leash_knot_id(store, pos),
                );
            }
            if send && let Some(entity) = self.block_changes.context.entities.get_mut(id) {
                pack_dirty_data(entity, &mut view, &mut extras);
                if lazy {
                    let loaded_dirty = self.tracking.loaded_dirty(id);
                    complete_send(entity, &mut view, &extras, loaded_dirty);
                }
            }
            let store = &self.block_changes.context.entities;
            // The `add_entity` data of a projectile: its owner's id, any stored entity.
            let owner_of = |uuid: u128| live_entity_with(store, uuid);
            let knot_of = |pos: BlockPos| leash_knot_id(store, pos);
            let build = || {
                let packets = store
                    .get(id)
                    .map_or_else(Vec::new, |entity| late_pairing(entity, &view));
                #[cfg(test)]
                if let Some((eager, _)) = &eager {
                    assert_eq!(packets, eager.pairing.packets, "late pairing of {id}");
                }
                packets
            };
            let late: LatePairing<'_> = lazy.then_some(&build);
            let updated = match (update, send) {
                (true, true) => self.tracking.tick_entity_with(
                    &view,
                    &extras,
                    &mut self.players,
                    &owner_of,
                    &knot_of,
                    late,
                ),
                (true, false) => {
                    self.tracking.update_entity_with(
                        &view,
                        &mut self.players,
                        &owner_of,
                        &knot_of,
                        late,
                    );
                    true
                }
                (false, true) => {
                    self.tracking
                        .send_entity_changes_with(&view, &extras, &mut self.players)
                }
                (false, false) => true,
            };
            if !updated
                && let Some((_, names)) = dirty_attributes
                && let Some(entity) = self.block_changes.context.entities.get_mut(id)
            {
                mob_view::keep_dirty_attributes(entity, &names);
            }
        }
        // Paper: a framed map ticks for the frame's tracked players only (a frame nobody
        // tracks ticks for nobody); tracking review 8.
        for (stack, pos, rotation, entity_id) in frame_map_ticks {
            for connection in self.tracking.frame_viewers(entity_id) {
                self.map_ticked_in_frame(connection, &stack, pos, rotation, entity_id);
            }
        }
    }

    /// Step 6b (D8, D47): the entity phase, then drain 2b; see the module documentation.
    pub(super) fn tick_entity_phase(&mut self) {
        let mark = self.outbox_len();
        // (a) The players' `commonTick` part, frozen or not (players are never frozen).
        self.players_common_tick();
        // (b) The store's lifecycle on the application side: unloads, then arrivals.
        self.entity_lifecycle();
        // The creative drop throttles (M7).
        self.tick_items();
        // (b)–(d) The domain entity phase over the store: all of it while the game runs
        // normally, else only what carries a player (and the activation boxes).
        let runs = self.tick_rate.runs_normally();
        let riders: Vec<(i32, i32)> = if runs {
            Vec::new()
        } else {
            self.players
                .values()
                .filter(|p| !p.is_disconnected())
                .filter_map(|p| Some((p.entity_id(), p.vehicle()?)))
                .collect()
        };
        // The entities that tick in a frozen game; `None` while all of them do.
        let mut ridden = (!runs).then(BTreeSet::new);
        // Portal journeys waiting in this level hold their traveller unticked in the
        // source (see `portal::Journeys::held_travellers`).
        let held_travellers = self.levels.journeys.held_travellers(self.world.level);
        self.block_changes
            .context
            .entities
            .set_frozen(held_travellers);
        // M10b (B9): the players' port beside the level's blocks.
        let (mut world, mut players) = self.entity_phase_parts();
        if runs {
            level::entities(&mut world, &mut players);
        } else {
            ridden = Some(level::ridden_entities(&mut world, &mut players, &riders));
        }
        // M11c2 WD: the darkness pulses block rules queued (the shrieker), applied while
        // the player port is held.
        plank_game::entity::mob::kinds::warden::drain_darkness_pulses(&mut world, &mut players);
        // The frozen set is replaced at the next phase's start.
        let held = std::mem::take(&mut players.held);
        // The port held the events behind a shield-blocked hurt's flush marker: the
        // server flushes the awards queued so far first, then sends them, still before
        // drain 2b's packets of the phase.
        if !held.is_empty() {
            self.flush_awards();
            for (connection, events) in held {
                self.apply_living_events(connection, events);
            }
        }
        // Drain 2b: the phase's world side effects, then the entity outbox.
        self.drain_phase_outbox(mark);
        self.drain_entity_events();
        // M11a: the mobs' `detectEquipmentUpdates` of their living tick.
        if ridden.as_ref().is_none_or(|ids| !ids.is_empty()) {
            self.detect_mob_equipment(ridden.as_ref());
            self.detect_stand_equipment(ridden.as_ref());
        }
    }

    /// v1.0: `detectEquipmentUpdates` of every ticking armor stand.
    fn detect_stand_equipment(&mut self, only: Option<&BTreeSet<i32>>) {
        let store = &self.block_changes.context.entities;
        let ids: Vec<i32> = store
            .iter()
            .filter(|e| matches!(e.kind, EntityKind::Static(_)))
            .map(Entity::id)
            .filter(|id| only.is_none_or(|ids| ids.contains(id)))
            .filter(|id| store.visibility(*id) == Some(Visibility::Ticking))
            .collect();
        for id in ids {
            let Some(changes) = self
                .block_changes
                .context
                .entities
                .get_mut(id)
                .map(static_view::equipment_changes)
            else {
                continue;
            };
            // Vanilla's order: the dirty attributes, then the equipment.
            if let Some(packet) = changes.attributes {
                self.tracking
                    .send_to_entity_viewers(id, &packet, &mut self.players);
            }
            if let Some(packet) = changes.equipment {
                self.tracking
                    .send_to_entity_viewers(id, &packet, &mut self.players);
            }
        }
    }

    /// M11a: `detectEquipmentUpdates` of every ticking mob, in entity id order: the slots that
    /// changed since the last stacks sent go to its viewers ([`mob_view::equipment_changes`]).
    fn detect_mob_equipment(&mut self, only: Option<&BTreeSet<i32>>) {
        let store = &self.block_changes.context.entities;
        let ids: Vec<i32> = store
            .iter()
            .filter(|e| matches!(e.kind, EntityKind::Mob(_)))
            .map(Entity::id)
            .filter(|id| only.is_none_or(|ids| ids.contains(id)))
            .filter(|id| store.visibility(*id) == Some(Visibility::Ticking))
            .collect();
        for id in ids {
            let Some(packet) = self
                .block_changes
                .context
                .entities
                .get_mut(id)
                .and_then(mob_view::equipment_changes)
            else {
                continue;
            };
            self.tracking
                .send_to_entity_viewers(id, &packet, &mut self.players);
        }
    }

    /// M11a: the domain remembers a mob's `lastHurtByPlayer` by the player's entity id (its
    /// UUID is 0 there): the UUID of that player is filled in here, where the players are.
    pub(in crate::game) fn fill_last_hurt_by_player(&mut self) {
        let context = &mut self.block_changes.context;
        let store = &mut context.entities;
        context.pending_hurt_by_player.retain(|&id| {
            let Some(Entity {
                kind: EntityKind::Mob(mob),
                ..
            }) = store.get(id)
            else {
                return false;
            };
            let Some((0, attacker, remaining)) = mob.mob.last_hurt_by_player else {
                return false;
            };
            if attacker < 0 {
                // An identity-less credit (a conversion carries the timer only):
                // nothing to resolve, and the identity must not come back.
                return false;
            }
            let Some(uuid) = self
                .players
                .values()
                .find(|player| player.entity_id() == attacker)
                .map(|player| player.uuid().as_u128())
                .filter(|uuid| *uuid != 0)
            else {
                return true;
            };
            if let Some(Entity {
                kind: EntityKind::Mob(mob),
                ..
            }) = store.get_mut(id)
            {
                mob.mob.last_hurt_by_player = Some((uuid, attacker, remaining));
            }
            false
        });
    }

    /// A player passenger whose vehicle left the level, ejected it or split dismounts
    /// ([`plank_game::entity::mount::release_player`]): the packets of
    /// `ServerPlayer.removeVehicle`, then the dismount's teleport.
    fn release_rider(&mut self, release: &plank_game::entity::mount::RiderRelease) {
        let (mut world, mut players) = self.entity_phase_parts();
        plank_game::entity::mount::release_player(&mut world, &mut players, release);
        self.refresh_store_records();
    }

    /// Applies the conversions' queued team moves to the board (`convertCommon`): the
    /// new mob's UUID joins the captured team and the old mob's leaves it. The level's
    /// rules snapshot already moved during the tick and rebuilds from the board at the
    /// next tick.
    pub(in crate::game) fn drain_team_transfers(&mut self) {
        let transfers = std::mem::take(&mut self.block_changes.context.pending_team_transfers);
        for transfer in &transfers {
            // `ServerScoreboard.addPlayerToTeam`: a player new to the team joins through
            // the dirtying change and broadcasts ADD; already a member changes nothing.
            let already = self
                .scoreboard
                .board
                .player_team(&transfer.to)
                .is_some_and(|team| team.name == transfer.team);
            if !already && self.scoreboard.board.team(&transfer.team).is_some() {
                self.scoreboard_change()
                    .join_team(&transfer.to, &transfer.team);
                self.broadcast_scoreboard(&crate::game::scoreboard::team_join(
                    &transfer.team,
                    std::slice::from_ref(&transfer.to),
                ));
            }
            // `removePlayerFromTeam` behind `convertCommon`'s guard (the old UUID is on
            // the captured team): REMOVE and dirty, once per split.
            let member = self
                .scoreboard
                .board
                .player_team(&transfer.from)
                .is_some_and(|team| team.name == transfer.team);
            if member {
                self.scoreboard_change()
                    .leave_team(&transfer.from, &transfer.team);
                self.broadcast_scoreboard(&crate::game::scoreboard::team_leave(
                    &transfer.team,
                    std::slice::from_ref(&transfer.from),
                ));
            }
        }
    }

    /// The records of the chunks that unloaded leave the store and are unpaired; called
    /// right after the unloads, before a move can put another record into those chunks.
    pub(in crate::game) fn drop_unloaded_records(&mut self) {
        let mut unloaded = FxHashSet::default();
        for pos in std::mem::take(&mut self.world.chunks.items.unloaded_chunks) {
            let store = &mut self.block_changes.context.entities;
            let gone = store.unload_chunk(pos);
            store.set_chunk_level(pos, Visibility::Hidden);
            for entity in gone {
                unloaded.insert(entity.base.uuid);
                let id = entity.id();
                self.entities.store_tracked.swap_remove(&id);
                self.tracking.remove_entity(id, &mut self.players);
                // The frame's map markers go with it, as on every removal.
                self.forget_frame_markers(id);
            }
        }
        // What a mob that left with its chunk held and stayed loaded drops its lead.
        if !unloaded.is_empty() {
            plank_game::entity::mob::leash::holders_gone(
                &mut self.block_changes.context.entities,
                &unloaded,
            );
        }
    }

    /// The records of the chunks that unloaded leave the store (`UNLOADED_TO_CHUNK`, already
    /// saved with their chunk) and are unpaired; the records loaded with a chunk that became
    /// `Ready` join it with fresh entity ids and pair at once (D9).
    pub(in crate::game) fn entity_lifecycle(&mut self) {
        self.drop_unloaded_records();
        for record in std::mem::take(&mut self.world.chunks.items.record_arrivals) {
            let record = self.redecode_mob(record);
            let mob = matches!(record.kind, EntityKind::Mob(_));
            // M11b (design D11): the vehicle and its simulated passengers join together and
            // pair once linked.
            let mut added = Vec::new();
            let imported = self.add_with_passengers(record, None, &mut added);
            for joined in added {
                self.pair_store_entity(joined);
            }
            if mob && let Some(id) = imported {
                // M11a: `readAdditionalSaveData`'s part that needs the level (the skeleton's
                // weapon goal).
                plank_game::entity::mob::spawn::on_added(&mut self.level_blocks(), id);
            }
        }
        // The chunks that became Ready since the last entity phase have their villagers
        // in the store now: their saved POI tickets are reconciled against the living
        // villagers' memories, freeing the tickets no villager remembers. A chunk whose
        // POI search range is not fully loaded yet waits, so a holder in an unloaded
        // neighbouring chunk is counted first.
        let pending = self.world.chunks.take_ready_poi_reconcile();
        if !pending.is_empty() {
            let claims = {
                let world = self.level_blocks();
                plank_game::entity::mob::kinds::villager::poi_holders(&world)
            };
            for pos in pending {
                self.world.chunks.reconcile_poi_holders(pos, &claims);
            }
        }
        self.push_chunk_levels();
    }

    /// `Raider.readAdditionalSaveData`: a raider loaded with a `RaidId` rejoins that raid's
    /// saved wave (and leads it again when it is a patrol leader). The store is the level's
    /// saved data; the runtimes are its transient raid state, created on demand and seeded by
    /// raid id like the raid tick does.
    pub(in crate::game) fn rejoin_saved_raid(&mut self, id: i32) {
        let Some((uuid, raid_id, wave, patrol_leader)) = self
            .block_changes
            .context
            .entities
            .get(id)
            .and_then(|entity| match &entity.kind {
                EntityKind::Mob(mob) => mob.species.raider().map(|raider| {
                    (
                        entity.base.uuid,
                        raider.raid,
                        raider.wave,
                        raider.patrol_leader,
                    )
                }),
                _ => None,
            })
        else {
            return;
        };
        let Some(raid_id) = raid_id else {
            return;
        };
        let loaded = plank_game::village::raid::LoadedRaider {
            uuid,
            entity: id,
            raid_id: Some(raid_id),
            wave,
            patrol_leader,
        };
        // `level.getRaids().get(raidId)`: a raid that is gone leaves the raider without one.
        if self
            .world
            .raids
            .store()
            .is_some_and(|store| store.get(raid_id).is_none())
        {
            if let Some(entity) = self.block_changes.context.entities.get_mut(id)
                && let EntityKind::Mob(mob) = &mut entity.kind
                && let Some(data) = mob.species.raider_mut()
            {
                data.raid = None;
            }
            return;
        }
        let runtimes = &mut self.block_changes.context.raids;
        if runtimes.get(raid_id).is_none() {
            runtimes.entry(raid_id, || i64::from(raid_id));
        }
        let joined = self
            .world
            .raids
            .store()
            .and_then(|store| runtimes.reconcile_raider(store, &loaded));
        if joined.is_none() {
            return;
        }
        // `Raid.addWaveMob` ends with the bar and the dirty flag; `setLeader` puts the banner
        // back on a patrol leader.
        if patrol_leader
            && let Some(entity) = self.block_changes.context.entities.get_mut(id)
            && let EntityKind::Mob(mob) = &mut entity.kind
        {
            use plank_items::components::equippable::EquipmentSlot;
            mob.mob.equipment.set(
                EquipmentSlot::Head,
                plank_game::entity::mob::kinds::illager::ominous_banner(),
            );
            mob.mob.drop_chances.set(EquipmentSlot::Head, 2.0);
        }
        let mut world = self.level_blocks();
        plank_game::village::raid_live::update_bossbar(&mut world, raid_id);
        if let Some(level) = world.raid_level() {
            level.mark_raids_dirty();
        }
    }

    /// M11a (design D5): a mob loaded with its chunk makes its constructor draws from the
    /// level's entity random when it joins the level (the chunk's decoding used a scratch
    /// random): its disk form is decoded again with the level's random. Other records and a
    /// mob that does not encode stay as they are.
    fn redecode_mob(&mut self, record: Entity) -> Entity {
        if !matches!(record.kind, EntityKind::Mob(_)) {
            return record;
        }
        let Some(compound) = nbt::encode(&record) else {
            return record;
        };
        let random = &mut self.block_changes.context.entity_random;
        match nbt::decode_with(&compound, random) {
            nbt::Decoded::Record(decoded) => *decoded,
            nbt::Decoded::Opaque(_) => record,
        }
    }

    /// The duplicate-UUID policy for a record imported from disk (Paper's default): at most
    /// one live record keeps a UUID in a level. A record whose UUID a live record already
    /// has is discarded when the live record is of the same type less than the delete range
    /// (32 blocks) away, and otherwise receives a fresh UUID; a record with the empty UUID
    /// receives a fresh one too. References to the UUID keep resolving to the live record
    /// that kept it. Returns whether the record is admitted (its imported passengers are
    /// discarded with it when it is not).
    fn resolve_imported_uuid(&mut self, record: &mut Entity) -> bool {
        const DELETE_RANGE: f64 = 32.0;
        let uuid = record.base.uuid;
        // The clash facts, read before any mutable borrow below.
        let clash = uuid != 0
            && self
                .block_changes
                .context
                .entities
                .id_of_uuid(uuid)
                .and_then(|other_id| self.block_changes.context.entities.get(other_id))
                .is_some_and(|other| {
                    other.base.type_id == record.base.type_id
                        && other.base.pos.distance_squared(record.base.pos)
                            < DELETE_RANGE * DELETE_RANGE
                });
        let taken = uuid != 0
            && self
                .block_changes
                .context
                .entities
                .id_of_uuid(uuid)
                .is_some();
        if clash {
            return false;
        }
        if taken {
            warn!(
                "imported entity type {} (uuid {uuid:x}) duplicates a live record; assigning it a fresh uuid",
                record.base.type_id
            );
        }
        if uuid == 0 || taken {
            let mut fresh = plank_game::util::uuid::insecure_uuid(
                &mut self.block_changes.context.entity_random,
            );
            while self
                .block_changes
                .context
                .entities
                .id_of_uuid(fresh)
                .is_some()
            {
                fresh = plank_game::util::uuid::insecure_uuid(
                    &mut self.block_changes.context.entity_random,
                );
            }
            record.base.uuid = fresh;
            // A static record saves its stored compound unchanged: its UUID tag follows.
            // (A vehicle's stored UUID is rewritten by its bridge on save.)
            if let EntityKind::Static(stored) = &mut record.kind
                && stored.raw.contains_key("UUID")
            {
                stored
                    .raw
                    .insert("UUID", plank_game::entity::item::uuid_tag(fresh));
            }
        }
        true
    }

    /// Adds `record` unpaired (riding `vehicle`, when given), then its simulated passengers
    /// (`loadEntityRecursive`: their constructor draws after the vehicle's), recursively; the
    /// ids join `added` in that order. Each record first goes through
    /// [`Self::resolve_imported_uuid`]. Returns the record's id, or `None` when the record
    /// was discarded as a duplicate (its passengers with it).
    pub(crate) fn add_with_passengers(
        &mut self,
        mut record: Entity,
        vehicle: Option<i32>,
        added: &mut Vec<i32>,
    ) -> Option<i32> {
        if !self.resolve_imported_uuid(&mut record) {
            return None;
        }
        let riders =
            nbt::take_passenger_records(&mut record, &mut self.block_changes.context.entity_random);
        let id = self.add_store_entity_unpaired(record);
        added.push(id);
        // M11e: a raider loaded with a saved RaidId rejoins its raid, ridden or riding.
        self.rejoin_saved_raid(id);
        if let Some(vehicle) = vehicle {
            let store = &mut self.block_changes.context.entities;
            if let Some(rider) = store.get_mut(id) {
                rider.base.vehicle = Some(vehicle);
            }
            if let Some(ridden) = store.get_mut(vehicle) {
                ridden.base.passenger_ids.push(id);
            }
        }
        for rider in riders {
            if let Some(rider_id) = self.add_with_passengers(rider, Some(id), added) {
                plank_game::entity::mob::spawn::on_added(&mut self.level_blocks(), rider_id);
            }
        }
        Some(id)
    }

    /// Pushes the level of every chunk holding an entry of the store (D7): HIDDEN with no
    /// `Ready` holder, TRACKED when loaded, TICKING when entity ticking (the chunk manager's
    /// ticking levels, [`super::chunks::ChunkManager::entity_level`]). A level that did not
    /// change is a no-op for the store, so this runs every tick and after every spawn; the first
    /// push ends the store's pull mode. Every loaded (`Ready`) chunk's level is pushed too, empty
    /// or not, so an entity the game spawns into a chunk that held none (a scheduled tick's
    /// falling block) joins the tick list at once, in insertion order, instead of when a later
    /// push finds it (M10 W5: the tick order after a cross-chunk spawn, D7).
    pub(crate) fn push_chunk_levels(&mut self) {
        let store = &mut self.block_changes.context.entities;
        let mut chunks: BTreeSet<ChunkPos> = store.occupied_chunks().into_iter().collect();
        chunks.extend(
            self.world
                .chunks
                .holders
                .iter()
                .filter(|(_, holder)| holder.is_ready())
                .map(|(&pos, _)| pos),
        );
        for chunk in chunks {
            let level = self.world.chunks.entity_level(chunk);
            if !store.levels_pushed() || store.chunk_level(chunk) != level {
                store.set_chunk_level(chunk, level);
            }
        }
    }

    /// `addFreshEntity` for a record of the store: a fresh entity id from the shared allocator
    /// (and a random UUID when it has none), added to the store and paired with its viewers at
    /// once. Returns the entity id.
    pub(crate) fn add_store_entity(&mut self, entity: Entity) -> i32 {
        let id = self.add_store_entity_unpaired(entity);
        self.pair_store_entity(id);
        id
    }

    /// [`Self::add_store_entity`] for a record that pairs after the players' tracker pass
    /// ([`Self::pair_entities_after_players`]).
    pub(crate) fn add_store_entity_after_players(&mut self, entity: Entity) -> i32 {
        let id = self.add_store_entity_unpaired(entity);
        self.entities.pairing_after_players.insert(id);
        id
    }

    /// Pairs the records of [`Self::add_store_entity_after_players`] (those still loaded; a
    /// hidden one pairs with the tracker pass when it loads).
    pub(crate) fn pair_entities_after_players(&mut self) {
        for id in std::mem::take(&mut self.entities.pairing_after_players) {
            self.pair_store_entity(id);
        }
    }

    /// The store part of [`Self::add_store_entity`].
    fn add_store_entity_unpaired(&mut self, mut entity: Entity) -> i32 {
        let context = &mut self.block_changes.context;
        let id = context.entity_ids.assign(&mut entity);
        if entity.base.uuid == 0 {
            // M11a D1: `Mth.createInsecureUUID` from the level's entity random.
            entity.base.uuid = insecure_uuid(&mut context.entity_random);
        }
        self.world.chunks.items.record_added(&entity);
        context.entities.add(entity);
        self.push_chunk_levels();
        id
    }

    /// Resolves the loaded text of the text display `id`, if one is waiting: selectors, scores
    /// and NBT values are read where it was loaded, as the display, at permission level 2. A text that fails
    /// to resolve leaves the one shown before.
    pub(crate) fn resolve_display_text(&mut self, id: i32) {
        let Some(entity) = self.block_changes.context.entities.get(id) else {
            return;
        };
        let EntityKind::Display(display) = &entity.kind else {
            return;
        };
        let Some((pending, pos, rot)) = display.pending_text() else {
            return;
        };
        let pending = pending.clone();
        let holder = Uuid::from_u128(entity.base.uuid).to_string();
        let resolved = match ParsedComponent::decode(&pending) {
            Ok(component) if component.is_dynamic() => {
                let source = CommandSource {
                    sender: Sender::Null,
                    rot,
                    permissions: PermissionSet::level_based(2),
                    store_entity: Some(id),
                    silent: true,
                    ..CommandSource::console(self.world.level, pos)
                };
                // Its selectors and scores name players of every level.
                let opened = self.open_command_view();
                let resolved = component
                    .resolve_for(&source, &StateWorld::new(self), Some(&holder))
                    .ok();
                if opened {
                    self.close_command_view();
                }
                resolved
            }
            // Nothing to resolve: the text is shown as written.
            _ => decode_component(&NbtOps, &pending, 0).ok(),
        };
        let Some(entity) = self.block_changes.context.entities.get_mut(id) else {
            return;
        };
        if let EntityKind::Display(display) = &mut entity.kind {
            display.resolve_text(|_| resolved);
            display.sync(&mut entity.base);
        }
    }

    /// Pairs the store's entity `id` with its viewers at once (a spawn, D8).
    pub(crate) fn pair_store_entity(&mut self, id: i32) {
        self.resolve_display_text(id);
        let store = &self.block_changes.context.entities;
        if !store.visibility(id).is_some_and(Visibility::is_loaded) {
            return;
        }
        let Some((mut view, extras)) = store.get(id).and_then(tracked) else {
            return;
        };
        let range = effective_range(id, store, &self.players);
        if range > view.range {
            view.range = range;
        }
        // The `add_entity` data of a projectile: its owner's id, any stored entity.
        let owner_of = |uuid: u128| {
            store
                .iter()
                .find(|e| e.base.uuid == uuid && e.base.is_alive())
                .map(Entity::id)
        };
        let knot_of = |pos: BlockPos| leash_knot_id(store, pos);
        if self.entities.store_tracked.insert(id) {
            self.tracking
                .add_entity_with(&view, &extras, &mut self.players, &owner_of, &knot_of);
        }
    }

    /// `ChunkMap.move(player)` at a teleport: every tracked store entity re-tests its
    /// viewers now (pairing or unpairing them), instead of waiting for the next tracker
    /// pass, so a between-ticks broadcast reaches the viewers the teleport just gained.
    pub(crate) fn refresh_store_viewers_after_move(&mut self) {
        let store = &self.block_changes.context.entities;
        let mut views: Vec<EntityView> = Vec::new();
        for entity in store.iter() {
            if !self.entities.store_tracked.contains(&entity.base.id) {
                continue;
            }
            let Some((mut view, _)) = tracked(entity) else {
                continue;
            };
            let range = effective_range(entity.base.id, store, &self.players);
            if range > view.range {
                view.range = range;
            }
            views.push(view);
        }
        let owner_of = |uuid: u128| {
            store
                .iter()
                .find(|e| e.base.uuid == uuid && e.base.is_alive())
                .map(Entity::id)
        };
        let knot_of = |pos: BlockPos| leash_knot_id(store, pos);
        for view in &views {
            self.tracking
                .refresh_entity_viewers(view, &mut self.players, &owner_of, &knot_of);
        }
    }

    /// Drains the entity outbox in order (D5, D23): spawns, removals, syncs and sounds go to
    /// the trackers; player requests run the player's pipeline; explosions send their packet
    /// work. Then the disk form of the store's records is refreshed (D9).
    pub(super) fn drain_entity_events(&mut self) {
        // M11a: the players who hurt mobs since the last drain get their UUID in the memory.
        self.fill_last_hurt_by_player();
        // Conversions since the last drain move their team membership to the new UUIDs.
        self.drain_team_transfers();
        // Consecutive commands share one view of every player; no other event sees it.
        let mut view = false;
        for event in self.block_changes.context.events.entities.take() {
            if matches!(
                event,
                EntityEvent::CommandBlock { .. } | EntityEvent::CommandBlockRun { .. }
            ) {
                view |= self.open_command_view();
            } else if std::mem::take(&mut view) {
                self.close_command_view();
            }
            match event {
                EntityEvent::PlayerHurt {
                    target,
                    source,
                    amount,
                } => self.hurt_player(target, &source, amount),
                EntityEvent::PlayerFall { target, fall } => {
                    crate::game::riding::hurt_rider_fall(self, target, &fall);
                }
                EntityEvent::PlayerPush { target, motion } => {
                    if let Some(before) = self.player_motion(target) {
                        self.entities.motion_before_push.insert(target, before);
                    }
                    self.push_player(target, motion);
                }
                EntityEvent::PlayerIgnite { target, ticks } => self.ignite_player(target, ticks),
                EntityEvent::PlayerGeyser {
                    target,
                    launch,
                    max_motion_y,
                } => geyser::launch_player(self, target, launch, max_motion_y),
                EntityEvent::PlayerDied {
                    target,
                    source,
                    silent,
                } => self.port_death(target, &source, silent),
                EntityEvent::Explode(outcome) => self.send_explosion(&outcome),
                EntityEvent::RiderRelease(release) => self.release_rider(&release),
                EntityEvent::CommandBlock {
                    id,
                    command,
                    pos,
                    rot,
                } => {
                    self.run_command_block(id, &command, pos, rot);
                }
                EntityEvent::CommandBlockRun { pos } => {
                    self.execute_command_block_run(pos);
                }
                EntityEvent::StructureBlockTrigger { pos } => {
                    super::structure_blocks::trigger(self, pos);
                }
                EntityEvent::PlayerEffect { target, effect } => {
                    if let Some(connection) = self.connection_of(target) {
                        let _ = self.with_living(connection, |state, ctx| {
                            plank_game::living::effects::add_effect(state, ctx, effect)
                        });
                    }
                }
                // A witnessed kill's `onReputationEventFrom` tail, queued by the death
                // handling so the trading witness's offers go out in the death's own order.
                EntityEvent::MerchantPrices { merchant, player } => {
                    crate::game::village::merchant::refresh_prices_after_witnessed_kill(
                        self, merchant, player,
                    );
                }
                EntityEvent::PlayerKilledEntity {
                    player,
                    victim_uuid,
                    entity_type,
                    victim_pos,
                    source,
                    direct_entity_type,
                    source_entity_type,
                    weapon,
                } => self.player_killed_mob(
                    player,
                    victim_uuid,
                    &entity_type,
                    victim_pos,
                    &source,
                    direct_entity_type.as_deref(),
                    source_entity_type.as_deref(),
                    weapon.as_ref(),
                ),
                other => self.apply_entity_event(&other),
            }
        }
        if view {
            self.close_command_view();
        }
        self.refresh_store_records();
    }

    /// Runs a command block entity's command (M11d MH): a command block minecart queued it
    /// from its activator rail. The source is at the cart, with gamemaster permissions, its
    /// output captured into the cart's `LastOutput` while tracked and each success counted
    /// back; the `command_blocks_work` rule gates it. The source level is the level the
    /// game works on, the cart's own (`createCommandSourceStack` hands it the cart's
    /// level).
    fn run_command_block(
        &mut self,
        id: i32,
        command: &str,
        pos: plank_types::Vec3,
        rot: (f32, f32),
    ) {
        if !self.game_rule_bool("command_blocks_work") {
            return;
        }
        let Some(entity) = self.block_changes.context.entities.get(id) else {
            return;
        };
        // The source name is the cart's display name (`FOR_ENTITY`): its custom name,
        // else the translatable type description.
        let type_name = type_info(entity.base.type_id).map_or("", |info| info.name);
        let display_name = entity
            .base
            .custom_name
            .as_ref()
            .and_then(|tag| {
                plank_items::components::text::decode_component(&plank_items::ops::NbtOps, tag, 0)
                    .ok()
            })
            .unwrap_or_else(|| TextComponent::translatable(description(entity, type_name), vec![]));
        let text_name = render_english(&display_name);
        let track_output = {
            let world = self.level_blocks();
            plank_game::entity::vehicle::command_minecart::track_output(&world, id)
        };
        // `BaseCommandBlock.performCommand` clears the captured output before running,
        // so a command that says nothing leaves none behind.
        if !command.is_empty() {
            let mut world = self.level_blocks();
            plank_game::entity::vehicle::command_minecart::set_last_output(&mut world, id, None);
        }
        let source = CommandSource {
            sender: Sender::CommandBlock {
                target: super::commands::CommandBlockTarget::Entity(id),
                track_output,
            },
            pos,
            rot,
            level: self.world.level,
            permissions: PermissionSet::level_based(self.settings.command_block_permissions_level),
            display_name,
            text_name,
            entity: None,
            store_entity: Some(id),
            silent: false,
            anchor: Anchor::Feet,
            signed_command: None,
            callback: crate::game::commands::ResultCallback::default(),
        };
        let source = source.with_callback(move |state, success, _result| {
            if success {
                state.bump_minecart_success(id);
            }
        });
        // `performPrefixedCommand`: one optional leading slash goes.
        self.dispatch_command(source, command.strip_prefix('/').unwrap_or(command), None);
    }

    /// One more success on the command cart `id` (the `performCommand` callback).
    fn bump_minecart_success(&mut self, id: i32) {
        let mut world = self.level_blocks();
        let count = plank_game::entity::vehicle::command_minecart::success_count(&world, id);
        plank_game::entity::vehicle::command_minecart::set_success_count(
            &mut world,
            id,
            count.wrapping_add(1),
        );
    }

    /// Runs every queued command-block execution now, in queue order, leaving the other
    /// queued side effects for the phase drain. Called between scheduled block ticks so a
    /// run lands where vanilla's inline `execute` lands: before the next scheduled tick.
    /// The command view it opens stays open for the caller to close.
    pub(super) fn drain_command_block_runs(&mut self) {
        loop {
            let runs = self
                .block_changes
                .context
                .events
                .entities
                .take_matching(|event| matches!(event, EntityEvent::CommandBlockRun { .. }));
            if runs.is_empty() {
                break;
            }
            self.open_command_view();
            for event in runs {
                let EntityEvent::CommandBlockRun { pos } = event else {
                    unreachable!("take_matching kept only command block runs");
                };
                self.execute_command_block_run(pos);
            }
        }
    }

    /// A command block's scheduled tick decided to execute it (`CommandBlock.execute`):
    /// its own command runs (or its success count is zeroed when it has none), then the
    /// chain behind its facing runs in this same drain, and only then does its output
    /// signal update for the comparators around it.
    fn execute_command_block_run(&mut self, start: BlockPos) {
        let (command_set, facing) = {
            let world = self.level_blocks();
            match command_block::fields(&world, start) {
                Some(fields) => {
                    let state = world.state(start);
                    (!fields.command.is_empty(), command_block::facing_of(state))
                }
                None => return,
            }
        };
        if command_set {
            self.perform_command_block(start);
        } else {
            let mut world = self.level_blocks();
            command_block::with_fields(&mut world, start, |fields| {
                fields.success_count = 0;
            });
        }
        self.execute_command_block_chain(start, facing);
        let mut world = self.level_blocks();
        let state = world.state(start);
        update_neighbour_for_output_signal(&mut world, start, block_id(state));
    }

    /// `BaseCommandBlock.performCommand` for the block at `pos`: the last-execution gate,
    /// the "Searge" output, the count reset, the run itself (gated by the
    /// `command_blocks_work` rule, at gamemaster permissions from the block's centre,
    /// facing its `facing`, each success counted back), and the last-execution update.
    /// `false` only when the gate refuses (the same game time as the last run).
    fn perform_command_block(&mut self, pos: BlockPos) -> bool {
        let fields = {
            let world = self.level_blocks();
            let Some(fields) = command_block::fields(&world, pos) else {
                return false;
            };
            fields
        };
        if fields.last_execution == self.game_time() {
            return false;
        }
        if fields.command.eq_ignore_ascii_case("Searge") {
            let output = plank_items::components::text::encode_component(
                &plank_items::ops::NbtOps,
                &TextComponent::text("#itzlipofutzli"),
            )
            .ok();
            let mut world = self.level_blocks();
            command_block::with_fields(&mut world, pos, |fields| {
                fields.last_output = output;
                fields.success_count = 1;
            });
            return true;
        }
        {
            let mut world = self.level_blocks();
            command_block::with_fields(&mut world, pos, |fields| {
                fields.success_count = 0;
            });
        }
        if self.game_rule_bool("command_blocks_work") && !fields.command.is_empty() {
            {
                let mut world = self.level_blocks();
                command_block::with_fields(&mut world, pos, |fields| {
                    fields.last_output = None;
                });
            }
            let facing = {
                let world = self.level_blocks();
                command_block::facing_of(world.state(pos))
            };
            let name = fields.name();
            let source = CommandSource {
                sender: Sender::CommandBlock {
                    target: super::commands::CommandBlockTarget::Block(pos),
                    track_output: fields.track_output,
                },
                pos: Vec3::new(
                    f64::from(pos.x) + 0.5,
                    f64::from(pos.y) + 0.5,
                    f64::from(pos.z) + 0.5,
                ),
                rot: (0.0, to_y_rot(facing)),
                level: self.world.level,
                permissions: PermissionSet::level_based(
                    self.settings.command_block_permissions_level,
                ),
                text_name: render_english(&name),
                display_name: name,
                entity: None,
                store_entity: None,
                silent: false,
                anchor: Anchor::Feet,
                signed_command: None,
                callback: crate::game::commands::ResultCallback::default(),
            };
            let source = source.with_callback(move |state, success, _result| {
                if success {
                    state.bump_command_block_success(pos);
                }
            });
            // `performPrefixedCommand`: one optional leading slash goes.
            let stored = fields.command.strip_prefix('/').unwrap_or(&fields.command);
            self.dispatch_command(source, stored, None);
        }
        let time = self.game_time();
        let stored = if fields.update_last_execution {
            time
        } else {
            command_block::NO_LAST_EXECUTION
        };
        let mut world = self.level_blocks();
        command_block::with_fields(&mut world, pos, |fields| {
            fields.last_execution = stored;
        });
        true
    }

    /// One more success on the command block at `pos` (the `performCommand` callback).
    fn bump_command_block_success(&mut self, pos: BlockPos) {
        let mut world = self.level_blocks();
        command_block::with_fields(&mut world, pos, |fields| {
            fields.success_count = fields.success_count.wrapping_add(1);
        });
    }

    /// `CommandBlock.executeChain`: walk the chain blocks behind `start` in its facing
    /// direction, each powered or automatic one marking its condition and running in
    /// this same drain, at most `max_command_sequence_length` steps.
    fn execute_command_block_chain(&mut self, start: BlockPos, mut direction: Direction) {
        let rule = self
            .game_rule_int("max_command_sequence_length")
            .unwrap_or(65536);
        let mut remaining = rule;
        let mut pos = start;
        while remaining > 0 {
            remaining -= 1;
            pos = relative(pos, direction);
            let (state, step) = {
                let world = self.level_blocks();
                let state = world.state(pos);
                let step = command_block::fields(&world, pos)
                    .filter(|_| command_block::mode_of(state) == command_block::Mode::Sequence);
                (state, step)
            };
            let Some(step) = step else {
                break;
            };
            let next = command_block::facing_of(state);
            if step.powered || step.auto {
                let met = {
                    let mut world = self.level_blocks();
                    command_block::mark_condition_met(&mut world, pos)
                };
                if met {
                    if !self.perform_command_block(pos) {
                        break;
                    }
                    let mut world = self.level_blocks();
                    let now = world.state(pos);
                    update_neighbour_for_output_signal(&mut world, pos, block_id(now));
                } else if command_block::conditional_of(state) {
                    let mut world = self.level_blocks();
                    command_block::with_fields(&mut world, pos, |fields| {
                        fields.success_count = 0;
                    });
                }
            }
            direction = next;
        }
        if remaining <= 0 {
            warn!(
                "Command Block chain tried to execute more than {} steps!",
                rule.max(0)
            );
        }
    }

    /// The server-side motion of the player with entity id `id`.
    fn player_motion(&self, id: i32) -> Option<Vec3> {
        let connection = self.player_by_entity_id(id)?;
        self.players
            .get(&connection)
            .map(super::player::Player::body_motion)
    }

    /// Hands the chunk manager the disk form of the store's records (D9).
    pub(crate) fn refresh_store_records(&mut self) {
        self.world
            .chunks
            .items
            .refresh_records(&self.block_changes.context.entities);
    }

    /// The connection of the player with entity id `id`.
    fn player_by_entity_id(&self, id: i32) -> Option<plank_ports::ConnectionId> {
        self.players
            .iter()
            .find(|(_, player)| player.entity_id() == id)
            .map(|(connection, _)| *connection)
    }

    /// `packet` to the viewers of entity `id` (and, for a player, to the player itself:
    /// `sendToTrackingPlayersAndSelf`).
    fn send_to_viewers_and_self(&mut self, id: i32, packet: &Bytes) {
        if let Some(connection) = self.player_by_entity_id(id) {
            self.tracking
                .send_to_player_viewers_and_self(connection, packet, &mut self.players);
        } else {
            self.tracking
                .send_to_entity_viewers(id, packet, &mut self.players);
        }
    }

    /// The tracker side of one entity event (pairing at once, removals, data, syncs,
    /// `take_item_entity`, `entity_event`, sounds, level events, transient blocks, teleports;
    /// M10b's `sound_entity`, `game_event` and pearl tickets).
    #[allow(
        clippy::too_many_lines,
        reason = "one arm per entity event, each a few lines"
    )]
    fn apply_entity_event(&mut self, event: &EntityEvent) {
        match event {
            EntityEvent::Spawned { id } => {
                // A chunk that held no entity has no level in the store yet.
                self.push_chunk_levels();
                self.pair_store_entity(*id);
            }
            EntityEvent::RiderEffect {
                vehicle,
                riders,
                change,
            } => player_port::send_rider_effect(&mut self.players, *vehicle, riders, *change),
            EntityEvent::Removed { id, .. } => {
                self.entities.store_tracked.swap_remove(id);
                self.tracking.remove_entity(*id, &mut self.players);
                // A frame that leaves the level takes its map markers with it
                // (`ItemFrame.remove` calls `removedFromFrame` on every removal, a chunk
                // unload included: Paper's answer to the unload question).
                self.forget_frame_markers(*id);
            }
            EntityEvent::MotionSync { id } => {
                if let Some(entity) = self.block_changes.context.entities.get_mut(*id) {
                    entity.base.sync_velocity = true;
                }
            }
            EntityEvent::PositionSync { id } => {
                if let Some(entity) = self.block_changes.context.entities.get_mut(*id) {
                    entity.base.sync_position = true;
                }
            }
            EntityEvent::TakeItem {
                item,
                collector,
                amount,
            } => {
                if let Some(packet) = encode(&TakeItemEntity {
                    item_id: VarInt(*item),
                    player_id: VarInt(*collector),
                    amount: VarInt(*amount),
                }) {
                    self.tracking
                        .send_to_entity_viewers(*item, &packet, &mut self.players);
                }
            }
            EntityEvent::SwingAnimation {
                id,
                hand,
                kind,
                duration,
            } => {
                let packet = SwingAnimation {
                    entity_id: VarInt(*id),
                    hand: VarInt(*hand),
                    kind: VarInt(*kind),
                    duration: VarInt(*duration),
                };
                if let Some(packet) = encode(&packet) {
                    self.send_to_viewers_and_self(*id, &packet);
                }
            }
            EntityEvent::EntityEvent { id, event } => {
                let packet = plank_protocol::packets::play::EntityEvent::new(*id, *event);
                if let Some(packet) = encode(&packet) {
                    self.send_to_viewers_and_self(*id, &packet);
                }
            }
            // M11a: a stored living entity's `damage_event`.
            EntityEvent::DamageEvent { id, source } => {
                if let Some(packet) = encode(&super::player::living::damage_event(*id, source)) {
                    self.send_to_viewers_and_self(*id, &packet);
                }
            }
            EntityEvent::Sound {
                sound,
                source,
                pos,
                volume,
                pitch,
                except,
            } => {
                if let Some(holder) = SoundEventRef::registry(*sound) {
                    self.send_entity_sound(holder, *source, *pos, *volume, *pitch, *except);
                }
            }
            EntityEvent::DirectSound {
                sound: direct,
                source,
                pos,
                volume,
                pitch,
                except,
            } => {
                let holder = SoundEventRef::Direct {
                    location: direct.location.clone(),
                    fixed_range: direct.fixed_range,
                };
                self.send_entity_sound(holder, *source, *pos, *volume, *pitch, *except);
            }
            EntityEvent::LevelEvent { event, pos, data } => {
                if let Some(packet) = encode(&LevelEvent {
                    event: *event,
                    pos: *pos,
                    data: *data,
                    global: false,
                }) {
                    let at = Vec3::new(f64::from(pos.x), f64::from(pos.y), f64::from(pos.z));
                    self.broadcast_near(None, at, LEVEL_EVENT_RANGE, &packet);
                }
            }
            EntityEvent::AddTransientBlock { id, pos, state } => {
                self.send_falling_landing(*id, *pos, *state);
            }
            EntityEvent::TeleportEntity { id } => {
                if let Some((view, _)) = self
                    .block_changes
                    .context
                    .entities
                    .get(*id)
                    .and_then(tracked)
                {
                    self.tracking.send_teleport(&view, &mut self.players);
                }
            }
            // Player moves by pistons and shulker lids (M10 D40, D42): the box collides, a
            // piston's share is clamped per axis per game tick, a lid's is not.
            EntityEvent::PlayerMove {
                target,
                mover,
                delta,
            } => {
                let game_time = self.game_time();
                let piston = matches!(mover, MoverType::Piston);
                if let Some(connection) = self.connection_of(*target)
                    && let Some(player) = self.players.get_mut(&connection)
                {
                    let level = MoveLevel {
                        chunks: &self.world.chunks,
                        entities: &self.block_changes.context.entities,
                    };
                    player.push_move(level, *delta, piston, game_time);
                    self.file_player_proxies();
                    self.flush_player_game_events(connection);
                }
            }
            // `pushEntitiesUp` and the lids' `teleportRelative` (D40).
            EntityEvent::PlayerTeleportRelative { target, delta } => {
                if let Some(connection) = self.connection_of(*target)
                    && let Some(player) = self.players.get_mut(&connection)
                {
                    player.teleport_relative(*delta);
                    self.file_player_proxies();
                }
            }
            // M10b (B5, B16): `sound_entity` and `game_event` to one player (PX).
            EntityEvent::SoundEntity { .. } | EntityEvent::GameEventTo { .. } => {
                self.send_projectile_event(event);
            }
            EntityEvent::FramedMapRemoved { map, pos, entity } => {
                self.map_removed_from_frame(*map, *pos, *entity);
            }
            // M10b (B22): an ender pearl's ticket (PP).
            EntityEvent::PearlTicket { owner, chunk } => self.pearl_ticket(*owner, *chunk),
            EntityEvent::PetDied {
                id,
                owner,
                credit,
                combat,
                attackers,
            } => self.tell_pet_owner(*id, *owner, *credit, combat, attackers),
            EntityEvent::MobDied {
                line,
                victim,
                credit,
                combat,
                attackers,
            } => self.log_mob_death(*line, victim, *credit, combat, attackers),
            EntityEvent::VillagerStruck {
                victim,
                bolt,
                bolt_pos,
            } => self.log_struck_villager(victim, *bolt, *bolt_pos),
            EntityEvent::ReleasePoi { dimension, claim } => {
                if let Some(world) =
                    LevelId::from_name(dimension).and_then(|level| self.level_world_mut(level))
                {
                    world.chunks.release_poi(*claim);
                }
            }
            // M12 Q3: a pearl's owner in another level crosses into the pearl's level.
            EntityEvent::PearlOwnerTravel {
                owner,
                pos,
                cooldown,
            } => self.pearl_owner_travel(*owner, *pos, *cooldown),
            // M12 Q2: a stored entity's portal fired.
            EntityEvent::Portal { id, kind, entry } => self.entity_portal(*id, *kind, *entry),
            // `ThrownEnderpearl.onInsideBlock`: the pearl's gateway reaches its owner: the
            // `enter_block` trigger in both versions and, in 26.4, the fall distance reset.
            EntityEvent::PlayerInsideBlock {
                player,
                state,
                reset_fall,
            } => {
                if let Some(connection) = self.connection_of(*player) {
                    if *reset_fall && let Some(owner) = self.players.get_mut(&connection) {
                        owner.living_mut().fall_distance = 0.0;
                    }
                    self.trigger(connection, TriggerEvent::EnterBlock(*state));
                }
            }
            // M11c2 BB: a boss bar operation for one player.
            EntityEvent::BossBar(update) => self.send_boss_bar_update(update),
            // The tracker sends dirty data at its next update (`sendChanges` on `isDirty`); the
            // player requests and explosions are handled by the drain itself.
            // M11d LD: the leash link to the viewers of the leashed entity.
            EntityEvent::LeashLink { id, holder } => {
                if let Some(packet) = encode(&SetEntityLink {
                    source: *id,
                    dest: *holder,
                }) {
                    self.send_to_viewers_and_self(*id, &packet);
                }
            }
            EntityEvent::DataDirty { .. }
            | EntityEvent::PlayerHurt { .. }
            | EntityEvent::PlayerFall { .. }
            | EntityEvent::PlayerPush { .. }
            | EntityEvent::PlayerIgnite { .. }
            | EntityEvent::PlayerGeyser { .. }
            | EntityEvent::PlayerDied { .. }
            | EntityEvent::PlayerKilledEntity { .. }
            | EntityEvent::CommandBlock { .. }
            | EntityEvent::CommandBlockRun { .. }
                | EntityEvent::StructureBlockTrigger { .. }
            | EntityEvent::PlayerEffect { .. }
            // The drain refreshes the merchant's prices before this tracker pass.
            | EntityEvent::MerchantPrices { .. }
            | EntityEvent::RiderRelease(_)
            | EntityEvent::Explode(_) => {}
        }
    }

    /// `playSound` of an entity rule: to every player but `except` within
    /// `16 × max(volume, 1)` blocks, with a sound seed.
    #[allow(clippy::too_many_arguments)] // the packet's fields
    fn send_entity_sound(
        &mut self,
        sound: SoundEventRef,
        source: SoundSource,
        pos: Vec3,
        volume: f32,
        pitch: f32,
        except: Option<i32>,
    ) {
        let range = crate::game::broadcast::sound_range(&sound, volume);
        let seed = self.block_changes.next_seed();
        let Some(packet) = encode(&Sound {
            sound,
            source: VarInt(source as i32),
            x: sound_coord(pos.x),
            y: sound_coord(pos.y),
            z: sound_coord(pos.z),
            volume,
            pitch,
            seed,
        }) else {
            return;
        };
        self.broadcast_near(except, pos, range, &packet);
    }

    /// `PlayerList.broadcast(except, x, y, z, range, ...)`: every player but `except` (an
    /// entity id) strictly within `range` of `at`, in connection order.
    fn broadcast_near(&mut self, except: Option<i32>, at: Vec3, range: f64, packet: &Bytes) {
        // M12: only the players of the level worked on (a movement packet does not set the
        // other levels' players aside).
        let level = self.world.level;
        let mut ids: Vec<plank_ports::ConnectionId> = self
            .players
            .iter()
            .filter(|(_, p)| p.level() == level)
            .filter(|(_, p)| Some(p.entity_id()) != except)
            .filter(|(_, p)| p.pos().distance_squared(at) < range * range)
            .map(|(id, _)| *id)
            .collect();
        ids.sort_unstable();
        for id in ids {
            if let Some(player) = self.players.get_mut(&id) {
                player.send_bytes(packet);
            }
        }
    }

    /// The level's non-player entities as entity selectors see them (D43): the store's
    /// records, in entity id order.
    pub(crate) fn selector_entities(&self) -> Vec<EntityTargetView> {
        let level = self.world.level;
        let mut out: Vec<EntityTargetView> = self
            .block_changes
            .context
            .entities
            .iter()
            .filter_map(|entity| self.view_of(entity, level))
            .collect();
        out.sort_by_key(|view| view.id);
        out
    }

    /// The selector view of the record `entity` of `level`.
    fn view_of(&self, entity: &Entity, level: LevelId) -> Option<EntityTargetView> {
        let info = type_info(entity.base.type_id)?;
        let type_id = Identifier::parse(info.name).ok()?;
        #[cfg(test)]
        crate::game::commands::built::add(&crate::game::commands::built::ENTITIES);
        let name = plain_name(entity, info.name);
        let inner = name_component(entity, info.name);
        let shown = display_name(inner.clone(), &type_id, entity.base.uuid);
        let holder = Uuid::from_u128(entity.base.uuid).to_string();
        let team = crate::game::scoreboard::team_for_holder(&self.scoreboard.board, &holder);
        let shown = match &team {
            Some(team) => crate::game::scoreboard::apply_team_format(&shown, inner, team),
            None => shown,
        };
        // An interaction's box is its own, not its type's.
        let (width, height) = match entity.kind {
            EntityKind::Interaction(_) => (entity.base.width, entity.base.height),
            _ => (info.width, info.height),
        };
        Some(EntityTargetView {
            id: entity.base.id,
            uuid: Uuid::from_u128(entity.base.uuid),
            display_name: shown,
            type_id,
            name,
            pos: entity.base.pos,
            rot: (entity.base.pitch, entity.base.yaw),
            width: f64::from(width),
            height: f64::from(height),
            level,
            tags: entity.base.tags.clone(),
            alive: entity.base.is_alive(),
            team_name: team.map_or_else(String::new, |team| team.name.clone()),
            scores: self.scoreboard.board.scores_of(&holder),
            nbt: None,
            // `getEyeHeight`: the pose/baby/scale-aware eye height, not the type's base
            // eye height.
            eye_height: f64::from(plank_game::entity::mob::eye_height_of(entity)),
        })
    }

    /// The view of the stored entity `id`, of whichever level has it.
    pub(crate) fn entity_view(&self, id: i32) -> Option<EntityTargetView> {
        self.entity_stores()
            .find_map(|(level, store)| self.view_of(store.get(id)?, level))
    }

    /// The view of the stored entity with `uuid`, of whichever level has it.
    fn entity_view_by_uuid(&self, uuid: Uuid) -> Option<EntityTargetView> {
        self.entity_stores().find_map(|(level, store)| {
            let id = store.id_of_uuid(uuid.as_u128())?;
            self.view_of(store.get(id)?, level)
        })
    }

    /// The saved NBT without the id of the stored entity `id` (`nbt=` and `nbt` components).
    pub(crate) fn entity_saved_nbt(&self, id: i32) -> Option<plank_nbt::Compound> {
        let mut data = plank_game::entity::nbt::encode(self.stored_in_any_level(id)?)?;
        data.remove("id");
        Some(data)
    }

    /// The entities `selector` can pick from for `source`: only the executing or the named
    /// one for `@s`, a UUID or a player name, so resolving those views no other entity.
    pub(crate) fn command_entities_for(
        &mut self,
        selector: &EntitySelector,
        source: &CommandSource,
    ) -> Vec<EntityTargetView> {
        if selector.is_self_selector() {
            return source
                .store_entity
                .and_then(|id| self.entity_view(id))
                .into_iter()
                .collect();
        }
        if let Some(uuid) = selector.single_uuid() {
            return self.entity_view_by_uuid(uuid).into_iter().collect();
        }
        if selector.names_a_player() {
            return Vec::new();
        }
        self.command_entities()
    }

    /// `Entity.getDisplayName` of the non-player entity `id`, if it exists.
    pub(crate) fn entity_display_name(&self, id: i32) -> Option<TextComponent> {
        self.entity_view(id).map(|view| view.display_name)
    }

    /// The non-player entity `id` as a selector target, if it exists.
    pub(crate) fn selector_target_by_id(&self, id: i32) -> Option<SelectorTarget> {
        self.entity_view(id).map(SelectorTarget::Entity)
    }

    /// Whether any entity (record or player) has the UUID `uuid`.
    pub(crate) fn uuid_in_use(&self, uuid: u128) -> bool {
        self.block_changes
            .context
            .entities
            .iter()
            .any(|entity| entity.base.uuid == uuid)
            || self
                .players
                .values()
                .any(|player| player.uuid().as_u128() == uuid)
    }
}

/// M11a: what Paper resends to a player whose interaction with the mob `id` a plugin
/// cancelled: its non-default data (`refreshEntityData`) and its equipment.
pub(crate) fn mob_resync_packets(context: &plank_game::world::WorldContext, id: i32) -> Vec<Bytes> {
    let Some(entity) = context.entities.get(id) else {
        return Vec::new();
    };
    let Some((view, _)) = tracked(entity) else {
        return Vec::new();
    };
    let mut packets = Vec::new();
    if !view.data.is_empty() {
        packets.extend(encode(&plank_protocol::packets::play::SetEntityData {
            entity_id: VarInt(id),
            items: view.data.clone(),
        }));
    }
    // The pairing's `set_equipment` is its last packet when the mob holds anything.
    if let EntityKind::Mob(mob) = &entity.kind
        && !mob.mob.equipment.is_empty()
    {
        packets.extend(view.pairing.packets.last().cloned());
    }
    packets
}

/// `set_equipment` of every slot of the mob `id`.
pub(crate) fn mob_all_equipment_packet(
    context: &plank_game::world::WorldContext,
    id: i32,
) -> Option<Bytes> {
    match &context.entities.get(id)?.kind {
        EntityKind::Mob(mob) => mob_view::all_equipment(id, mob),
        _ => None,
    }
}

/// `Entity.getDisplayName`: the name (`Entity.getName`) with the entity's hover
/// (`show_entity`) and its UUID as the insertion (no teams, D4).
fn display_name(name: TextComponent, type_id: &Identifier, uuid: u128) -> TextComponent {
    let uuid = Uuid::from_u128(uuid);
    name.clone()
        .insertion(uuid.to_string())
        .hover(HoverEvent::ShowEntity {
            entity_type: type_id.clone(),
            uuid,
            name: Some(Box::new(name)),
        })
}

mod pet_death;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_frozen;
#[cfg(test)]
mod tests_later_viewer;
#[cfg(test)]
mod tests_leash;
#[cfg(test)]
mod tests_m10;
#[cfg(test)]
mod tests_m11a;
#[cfg(test)]
mod tests_mob_items;
#[cfg(test)]
mod tests_mount;
#[cfg(test)]
mod tests_save_latest;
#[cfg(test)]
mod tests_steered;
#[cfg(test)]
mod tests_unload_riders;
