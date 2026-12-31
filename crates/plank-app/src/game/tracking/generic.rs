//! The tracker of non-player entities (M7 D26; M10 design D8, D12): [`EntityView`] and its
//! [`EntityExtras`], the per-entity [`EntityTracker`] (`ServerEntity` and `seenBy` with Paper
//! patch 0031) and the [`Tracking`] methods their owners call.
//!
//! M10 (W1) completes `ServerEntity.sendChanges` for the entity store's kinds (items included
//! since W2):
//!
//! * `add_entity` carries the kind's data ([`EntityExtras::spawn_data`]: a falling block's
//!   state, a frame's facing) for every pairing;
//! * the update interval comes from the type ([`EntityExtras::update_interval`]; `None` never
//!   updates on its own, like vanilla's `UpdateInterval.NEVER`), counted per entity from its
//!   pairing in every server tick, frozen or not (D8 amendment: the first update after pairing
//!   is the forced `entity_position_sync`, and an item resends its dirty stack with it);
//! * `syncPosition` moves the entity's slot to the next interval
//!   ([`EntityExtras::sync_position`], a bounce, D10), `requiresPrecisePosition` sends every
//!   move as `entity_position_sync`, `trackDelta` gates the motion, and `hurtMarked` sends the
//!   motion after the update to the viewers and, for a player, to the player itself
//!   ([`Tracking::sync_player_motion`]);
//! * only the dirty data values go out ([`EntityExtras::dirty_data`], `packDirty`).
//!
//! M10 W4 (ST, design D41) adds what the static entities need ([`Pairing`]): an `add_entity`
//! position other than the tracked one (a frame's or painting's block), packets after the
//! pairing data (an armor stand's `update_attributes` and `set_equipment`), and the values the
//! load set, still dirty when the tracker starts, which go out again with the first update
//! (followed by the attributes; an item frame sends them before the move, from `sendChanges`'
//! frame branch every 10 ticks). Paper's M10 W4 captures: frames, paintings and armor stands
//! pair as `add_entity`, `set_entity_data`, `update_attributes`, `set_equipment`, and their
//! first update repeats the data.
//!
//! M10b W1b (PX, design B5, B16) adds the projectiles' rules ([`Pairing`]'s M10b fields): the
//! owner's entity id in every pairing's `add_entity` data, the arrows' position-and-rotation
//! moves, the hurting projectiles' `set_entity_motion` + `projectile_power` bundles and the
//! values a kind keeps in its own fields (sent again with the first update, then when they
//! change).
//!
//! Split out of `tracking.rs` mechanically in M10 W0 (design D45). EA (W1) and ST (W4) own it.

use super::super::entities::default_item;
#[allow(
    clippy::wildcard_imports,
    reason = "a part of the tracker split out mechanically: it sees the whole module"
)]
use super::*;
use plank_game::attribute::map::AttributeMap;
use plank_protocol::packets::play::{
    PositionMoveRotation, ProjectilePower, SetEntityLink, SetPassengers, TeleportEntity,
};

// =============================================================================================
// Non-player entities (M7 D26)
// =============================================================================================

/// What the tracker reads from a non-player entity each tick (built by its owner, e.g. the
/// item entity code).
#[derive(Debug, Clone)]
#[allow(clippy::struct_excessive_bools)] // independent entity flags
pub(in crate::game) struct EntityView {
    /// Entity id.
    pub id: i32,
    /// UUID.
    pub uuid: Uuid,
    /// `minecraft:entity_type` id.
    pub kind: i32,
    /// Position (`trackingPosition`).
    pub pos: Vec3,
    /// Motion.
    pub motion: Vec3,
    /// Yaw.
    pub yaw: f32,
    /// Pitch.
    pub pitch: f32,
    /// On the ground.
    pub on_ground: bool,
    /// The last move was stopped vertically.
    pub vertical_collision: bool,
    /// The last move was stopped horizontally.
    pub horizontal_collision: bool,
    /// `needsSync`.
    pub needs_sync: bool,
    /// The non-default synched data values (pairing; and the dirty values when `data_dirty`).
    pub data: Vec<EntityDataItem>,
    /// The synched data changed since the last sync.
    pub data_dirty: bool,
    /// The tracking range in blocks (Spigot's per-category range).
    pub range: i32,
    /// `ServerEntity.isFullPrecisionEncodingRequired` applies (item entities).
    pub is_item: bool,
    /// What the kind adds to the generic pairing (static entities, D41); the default for
    /// every other kind.
    pub pairing: Pairing,
}

/// What a kind adds to the generic pairing (M10 D41; the default adds nothing).
#[derive(Debug, Clone, Default)]
#[allow(clippy::struct_excessive_bools)] // independent tracker rules
pub(in crate::game) struct Pairing {
    /// The `add_entity` position when it is not the tracked one (a frame's, painting's or
    /// leash knot's block: `getAddEntityPacket` with the block position).
    pub spawn_pos: Option<Vec3>,
    /// Packets after the data in the pairing bundle (a living entity's `update_attributes`
    /// and `set_equipment`).
    pub packets: Vec<Bytes>,
    /// The values the load set are still dirty when the tracker starts: the first update sends
    /// the view's data again, followed by [`Pairing::dirty_packets`].
    pub dirty_on_add: bool,
    /// Packets sent after the dirty data of that first update (`update_attributes`).
    pub dirty_packets: Vec<Bytes>,
    /// Item frames: dirty data go out before the move, every 10 tracker ticks
    /// (`sendChanges`' frame branch).
    pub data_before_move: bool,
    /// Pairs `(source, linked)` of kind value indices: a source value sent in an update takes
    /// the linked value with it (Paper resends a frame's item with its rotation).
    pub kind_links: Vec<(u8, u8)>,
    /// Every update sends `entity_position_sync`, like `requiresPrecisePosition` (boats and
    /// minecarts: Paper syncs a resting one at each of its updates, M10 W4 capture).
    pub precise_position: bool,
    /// M10b (B5): a projectile's owner UUID. Every pairing resolves it (`getOwner` in
    /// `getAddEntityPacket`): the `add_entity` data is that player's entity id when the owner
    /// is a player in the level, else [`EntityExtras::spawn_data`].
    pub owner: Option<u128>,
    /// An `add_entity` data that depends on the entity's state at the moment of each pairing
    /// (an emerging warden's 1); `None` keeps [`EntityExtras::spawn_data`].
    pub spawn_data: Option<i32>,
    /// M10b (B5): `ServerEntity`'s arrow rule (arrows, spectral arrows, tridents): an update
    /// that moves sends position and rotation together, changed or not.
    pub always_position_and_rotation: bool,
    /// M10b (B5): a hurting projectile's `accelerationPower`: every motion its updates send
    /// goes out in a bundle with `projectile_power`.
    pub projectile_power: Option<f64>,
    /// M10b (B5, B16): the values the kind keeps in its own fields (a projectile's stack,
    /// flags, pierce level, a cloud's radius, ...) at every index the kind owns, defaults
    /// included. Vanilla's `set` marks only a changed value dirty, so the tracker compares
    /// them with the last update's: the first update sends every non-default one again (the
    /// creation set them; Paper resends a thrown item's stack, X1 S2), later updates the
    /// ones that changed. `None` for the other kinds.
    pub kind_values: Option<Vec<EntityDataItem>>,
    /// The view's data is all the kind's synced state: an update sends what differs from
    /// the values of the last one, and the default of a value the data no longer holds.
    pub diff_values: bool,
    /// M11a: a living entity's head yaw (`getYHeadRot`): the pairing's `add_entity` carries
    /// the last one sent, and an update sends `rotate_head` when its packed value moved by at
    /// least one step. `None` for entities without a head (0 in `add_entity`).
    pub head_yaw: Option<f32>,
    /// M11b (design D11): the vehicle the entity rides: its updates send only the rotation
    /// (`ServerEntity.sendChanges`' passenger branch), and the first move after riding is a
    /// position sync (`wasRiding`).
    pub vehicle: Option<i32>,
    /// M11b (design D11): the entity's passengers: a change sends `set_passengers` to the
    /// viewers at the start of the next tracker pass.
    pub passengers: Vec<i32>,
    /// The full passenger list of [`Pairing::vehicle`] at pairing time
    /// (`ServerEntity.sendPairingData` builds the packet from the vehicle, so a rider's
    /// bundle names every passenger of his vehicle, not only himself). Empty when the
    /// list is unknown; the pairing then names only the rider.
    pub vehicle_passengers: Vec<i32>,
    /// The leash holder of a leashed entity (tracking review 1): every pairing ends with
    /// `set_entity_link` to the holder, resolved to its entity id at pairing time.
    pub leash_holder: Option<plank_game::entity::leash::Holder>,
}

impl Pairing {
    /// A living entity's attributes: `update_attributes` with every syncable instance
    /// (`getSyncableAttributes`) in the pairing, and again with the first update's dirty data
    /// (the instances the load created are dirty); nothing when no syncable instance exists.
    pub(in crate::game) fn add_attributes(&mut self, entity_id: i32, map: &AttributeMap) {
        let attributes = super::attributes::pairing(map);
        if attributes.is_empty() {
            return;
        }
        if let Some(packet) = encode(&UpdateAttributes {
            entity_id: VarInt(entity_id),
            attributes,
        }) {
            self.packets.push(packet.clone());
            self.dirty_packets.push(packet);
        }
    }
}

/// What the tracker reads beyond an [`EntityView`] (M10 D8, D12), built from the entity's
/// record each tick by the entity code (`game::entities`).
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // independent entity flags
pub(in crate::game) struct EntityExtras {
    /// The `add_entity` data (`Entity.getAddEntityPacket`): a falling block's state id, a
    /// frame's or painting's facing, 0 otherwise.
    pub spawn_data: i32,
    /// `EntityType.updateInterval` in ticks; `None` for `UpdateInterval.NEVER`.
    pub update_interval: Option<u32>,
    /// `EntityType.trackDeltas`: the motion is sent with the updates.
    pub track_deltas: bool,
    /// `requiresPrecisePosition`: every move goes out as `entity_position_sync`.
    pub requires_precise_position: bool,
    /// `syncPosition`: the next update happens at this tick's pass (the slot moves to the
    /// next interval).
    pub sync_position: bool,
    /// `hurtMarked`: the motion goes to the viewers after the update.
    pub sync_velocity: bool,
    /// The dirty values only (`packDirty`), when the data changed; `None` sends the view's
    /// values when [`EntityView::data_dirty`] is set (the M7 item path).
    pub dirty_data: Option<Vec<EntityDataItem>>,
    /// M11a: a living entity's `update_attributes` of `getAttributesToSync`, sent after the
    /// dirty data by an update that runs (`sendDirtyEntityData`); the owner keeps the
    /// attributes dirty when [`Tracking::tick_entity_with`] reports that no update ran.
    pub dirty_attributes: Option<Bytes>,
}

/// Builds a view's pairing packets when a viewer is added, for a view that was built without
/// them; `None` pairs with the view's own.
pub(in crate::game) type LatePairing<'a> = Option<&'a dyn Fn() -> Vec<Bytes>>;

/// `ServerEntity.sendChanges`' item frame branch runs every 10 ticks.
const ITEM_FRAME_DATA_PERIOD: u32 = 10;

/// `UpdateInterval.nextInterval`: the next multiple of `period` after `tick` (0 for `NEVER`).
fn next_interval(tick: u32, period: Option<u32>) -> u32 {
    match period {
        Some(period) if period > 0 => (tick / period).saturating_add(1).saturating_mul(period),
        _ => 0,
    }
}

/// `UpdateInterval.test`.
fn interval_due(tick: u32, period: Option<u32>) -> bool {
    period.is_some_and(|period| tick.is_multiple_of(period.max(1)))
}

/// `ServerEntity` and `seenBy` of a non-player entity, with Paper patch 0031.
#[derive(Debug)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "ServerEntity's independent flags"
)]
pub(in crate::game) struct EntityTracker {
    /// The entity's level: only its players can see it.
    pub(super) level: LevelId,
    pub(super) seen_by: BTreeSet<ConnectionId>,
    /// `positionCodec` base.
    pub(super) base: Vec3,
    pub(super) last_motion: Vec3,
    pub(super) last_yaw: i8,
    pub(super) last_pitch: i8,
    pub(super) tick_count: u32,
    pub(super) teleport_delay: u32,
    pub(super) was_on_ground: bool,
    pub(super) force_resync: bool,
    /// `trackedDataValues`.
    pub(super) tracked_values: Vec<EntityDataItem>,
    /// The `add_entity` data of every pairing.
    pub(super) spawn_data: i32,
    /// The values the load set are still dirty ([`Pairing::dirty_on_add`]).
    pub(super) loaded_dirty: bool,
    /// M10b: the kind's own values as of the last update ([`Pairing::kind_values`]); `None`
    /// before the first update.
    pub(super) kind_values: Option<Vec<EntityDataItem>>,
    /// M11a: `lastSentYHeadRot` ([`Pairing::head_yaw`]).
    pub(super) last_head_yaw: i8,
    /// M11b: `lastPassengers` (empty at first, so a vehicle's first pass sends its passengers
    /// again).
    pub(super) last_passengers: Vec<i32>,
    /// M11b: `wasRiding`.
    pub(super) was_riding: bool,
    /// `entity-broadcast-range-percentage` at this tracker's creation.
    pub(super) broadcast_range_percentage: i32,
    /// The server view distance at this tracker's creation (the send-distance
    /// cap's server side; see `Player::send_view_distance`).
    pub(super) server_view_distance: i32,
}

/// `getOwner` of a projectile for its `add_entity` data: the entity id of the owner with UUID
/// `owner`, a player while it is in the level (connected, the body not removed) or any stored
/// entity of the level (`owner_of`).
pub(super) fn owner_entity_id(
    players: &FxHashMap<ConnectionId, Player>,
    owner_of: &dyn Fn(u128) -> Option<i32>,
    owner: u128,
) -> Option<i32> {
    players
        .values()
        .find(|p| p.uuid().as_u128() == owner && !p.is_disconnected() && !p.body_removed())
        .map(Player::entity_id)
        .or_else(|| owner_of(owner))
}

/// The holder id of a leash for `set_entity_link`: a player with that UUID in the level, any
/// stored entity `owner_of` finds, or the knot entity at a block (`knot_of`).
fn leash_dest_of(
    holder: plank_game::entity::leash::Holder,
    players: &FxHashMap<ConnectionId, Player>,
    owner_of: &dyn Fn(u128) -> Option<i32>,
    knot_of: &dyn Fn(BlockPos) -> Option<i32>,
) -> Option<i32> {
    use plank_game::entity::leash::Holder;
    match holder {
        Holder::Entity(uuid) => players
            .values()
            .find(|p| p.uuid().as_u128() == uuid && !p.is_disconnected() && !p.body_removed())
            .map(Player::entity_id)
            .or_else(|| owner_of(uuid)),
        Holder::Knot(pos) => knot_of(pos),
    }
}

/// The values of `values` at the indices of `of` (the view's values the kind owns).
fn at_indices(values: &[EntityDataItem], of: &[EntityDataItem]) -> Vec<EntityDataItem> {
    values
        .iter()
        .filter(|v| of.iter().any(|k| k.index == v.index))
        .cloned()
        .collect()
}

/// `base` with every value of `extra` in index order (an extra value replaces one at the same
/// index).
fn merged(base: &[EntityDataItem], extra: &[EntityDataItem]) -> Vec<EntityDataItem> {
    let mut out: Vec<EntityDataItem> = base
        .iter()
        .filter(|v| !extra.iter().any(|e| e.index == v.index))
        .cloned()
        .collect();
    out.extend(extra.iter().cloned());
    out.sort_by_key(|v| v.index);
    out
}

impl EntityTracker {
    /// The changes of a [`Pairing::diff_values`] view since the last update, against the
    /// values kept for later pairings; the first update repeats all of them. `None` when
    /// nothing is due.
    fn changed_values(&self, view: &EntityView) -> Option<Vec<EntityDataItem>> {
        let mut changed: Vec<EntityDataItem> = view
            .data
            .iter()
            .filter(|v| self.loaded_dirty || !self.tracked_values.contains(v))
            .cloned()
            .collect();
        let gone = self
            .tracked_values
            .iter()
            .filter(|t| !view.data.iter().any(|v| v.index == t.index));
        changed.extend(gone.filter_map(|t| default_item(view.kind, t.index)));
        changed.sort_by_key(|v| v.index);
        (!changed.is_empty()).then_some(changed)
    }

    /// The kind's values to send with this update ([`Pairing::kind_values`]): at the first
    /// update every non-default one (the view's values at the kind's indices), later the ones
    /// that differ from the last update's; `None` when nothing is due. The memory moves on.
    fn take_kind_dirty(&mut self, view: &EntityView) -> Option<Vec<EntityDataItem>> {
        let current = view.pairing.kind_values.as_ref()?;
        let dirty = match self.kind_values.as_ref() {
            // The first update repeats the values that are not at their default, and sends
            // those the pairing had that have returned to it since.
            None => {
                let mut first = at_indices(&view.data, current);
                let returned: Vec<EntityDataItem> = current
                    .iter()
                    .filter(|v| !view.data.iter().any(|d| d.index == v.index))
                    .filter(|v| {
                        self.tracked_values
                            .iter()
                            .any(|t| t.index == v.index && t != *v)
                    })
                    .cloned()
                    .collect();
                first.extend(returned);
                first.sort_by_key(|v| v.index);
                first
            }
            Some(last) => current
                .iter()
                .filter(|v| !last.contains(v))
                .cloned()
                .collect(),
        };
        self.kind_values = Some(current.clone());
        let mut dirty = dirty;
        for &(source, linked) in &view.pairing.kind_links {
            if dirty.iter().any(|v| v.index == source)
                && !dirty.iter().any(|v| v.index == linked)
                && let Some(value) = current.iter().find(|v| v.index == linked)
            {
                dirty.push(value.clone());
            }
        }
        dirty.sort_by_key(|v| v.index);
        (!dirty.is_empty()).then_some(dirty)
    }

    pub(super) fn new(
        view: &EntityView,
        extras: &EntityExtras,
        level: LevelId,
        broadcast_range_percentage: i32,
        server_view_distance: i32,
    ) -> Self {
        Self {
            level,
            broadcast_range_percentage,
            server_view_distance,
            seen_by: BTreeSet::new(),
            base: view.pos,
            last_motion: view.motion,
            last_yaw: pack_degrees(view.yaw),
            last_pitch: pack_degrees(view.pitch),
            tick_count: 0,
            teleport_delay: 0,
            was_on_ground: view.on_ground,
            force_resync: false,
            tracked_values: view.data.clone(),
            spawn_data: extras.spawn_data,
            loaded_dirty: view.pairing.dirty_on_add,
            kind_values: None,
            last_head_yaw: view.pairing.head_yaw.map_or(0, pack_degrees),
            last_passengers: Vec::new(),
            was_riding: false,
        }
    }

    /// `sendPairingData` as one bundle (`add_entity` at the current position, or the kind's
    /// spawn position, Paper patch 0031, with the last sent motion and the `add_entity` data
    /// `spawn_data`; then the tracked data values and the kind's pairing packets).
    pub(super) fn pairing_bundle(
        &self,
        view: &EntityView,
        pairing_packets: &[Bytes],
        spawn_data: i32,
        leash_dest: Option<i32>,
    ) -> Vec<Bytes> {
        let mut packets = Vec::with_capacity(4 + pairing_packets.len());
        packets.extend(encode(&BundleDelimiter));
        let at = view.pairing.spawn_pos.unwrap_or(view.pos);
        packets.extend(encode(&AddEntity {
            entity_id: VarInt(view.id),
            uuid: view.uuid,
            entity_type: VarInt(view.kind),
            x: at.x,
            y: at.y,
            z: at.z,
            velocity: LpVec3(self.last_motion),
            pitch: self.last_pitch,
            yaw: self.last_yaw,
            head_yaw: self.last_head_yaw,
            data: VarInt(spawn_data),
        }));
        if !self.tracked_values.is_empty() {
            packets.extend(encode(&SetEntityData {
                entity_id: VarInt(view.id),
                items: self.tracked_values.clone(),
            }));
        }
        packets.extend(pairing_packets.iter().cloned());
        // `sendPairingData`: the vehicle's own passenger list (`ClientboundSetPassengersPacket`
        // of the vehicle), after this entity's passengers and before the leash link.
        if let Some(vehicle) = view.pairing.vehicle
            && let Some(bytes) = encode(&SetPassengers {
                vehicle: VarInt(vehicle),
                passengers: if view.pairing.vehicle_passengers.is_empty() {
                    vec![VarInt(view.id)]
                } else {
                    view.pairing
                        .vehicle_passengers
                        .iter()
                        .copied()
                        .map(VarInt)
                        .collect()
                },
            })
        {
            packets.push(bytes);
        }
        // `sendPairingData`'s last packet: the leash link of a leashed entity.
        if let Some(dest) = leash_dest
            && let Some(bytes) = encode(&SetEntityLink {
                source: view.id,
                dest,
            })
        {
            packets.push(bytes);
        }
        packets.extend(encode(&BundleDelimiter));
        packets
    }

    /// `sendDirtyEntityData`: the dirty values (the extras' packed values, or the view's),
    /// then the kind's dirty packets when the load's values were still dirty.
    /// A kind with values of its own ([`Pairing::kind_values`]) sends the base's dirty values
    /// merged with `kind_dirty`.
    fn dirty_data_packets(
        &mut self,
        view: &EntityView,
        extras: &EntityExtras,
        kind_dirty: Option<&[EntityDataItem]>,
        outgoing: &mut Vec<Bytes>,
    ) {
        self.tracked_values.clone_from(&view.data);
        let items = if view.pairing.kind_values.is_some() || view.pairing.diff_values {
            merged(
                extras.dirty_data.as_deref().unwrap_or_default(),
                kind_dirty.unwrap_or_default(),
            )
        } else {
            extras
                .dirty_data
                .clone()
                .unwrap_or_else(|| view.data.clone())
        };
        if !items.is_empty() {
            outgoing.extend(encode(&SetEntityData {
                entity_id: VarInt(view.id),
                items,
            }));
        }
        if std::mem::take(&mut self.loaded_dirty) {
            outgoing.extend(view.pairing.dirty_packets.iter().cloned());
        }
    }

    /// `updatePlayer` for every player: pairs new viewers, unpairs the others. Players of
    /// another level never see the entity (vanilla's tracker belongs to one level's
    /// `ChunkMap`).
    pub(super) fn update_viewers(
        &mut self,
        view: &EntityView,
        players: &mut FxHashMap<ConnectionId, Player>,
        owner_of: &dyn Fn(u128) -> Option<i32>,
        knot_of: &dyn Fn(BlockPos) -> Option<i32>,
        late: LatePairing<'_>,
    ) {
        let mut ids: Vec<ConnectionId> = players.keys().copied().collect();
        ids.sort_unstable();
        let mut added = Vec::new();
        let mut removed = Vec::new();
        for id in ids {
            let Some(viewer) = players.get(&id) else {
                continue;
            };
            let visible = viewer.level() == self.level
                && can_see_entity(
                    viewer,
                    view,
                    self.broadcast_range_percentage,
                    self.server_view_distance,
                );
            let seen = self.seen_by.contains(&id);
            if visible && !seen {
                added.push(id);
            } else if !visible && seen {
                removed.push(id);
            }
        }
        if !added.is_empty() {
            // M10b (B5): a projectile's owner is looked up at each pairing.
            let spawn_data = view
                .pairing
                .owner
                .and_then(|owner| owner_entity_id(players, owner_of, owner))
                .or(view.pairing.spawn_data)
                .unwrap_or(self.spawn_data);
            let leash_dest = view
                .pairing
                .leash_holder
                .and_then(|holder| leash_dest_of(holder, players, owner_of, knot_of));
            let built = late.map(|build| build());
            let pairing_packets = built.as_deref().unwrap_or(&view.pairing.packets);
            let bundle = self.pairing_bundle(view, pairing_packets, spawn_data, leash_dest);
            for id in added {
                self.seen_by.insert(id);
                self.force_resync = true;
                for packet in &bundle {
                    send_to(players, id, packet);
                }
            }
        }
        if !removed.is_empty()
            && let Some(bytes) = encode(&RemoveEntities::single(view.id))
        {
            for id in removed {
                self.seen_by.remove(&id);
                send_to(players, id, &bytes);
            }
        }
    }

    /// `ServerEntity.isFullPrecisionEncodingRequired`: an item stopped by a block whose
    /// relative move would lose precision on the blocked plane is sent in full.
    pub(super) fn needs_full_precision(view: &EntityView, delta: &VecDelta) -> bool {
        if !view.is_item {
            return false;
        }
        let VecDelta::Linear { xa, za, .. } = delta else {
            return false;
        };
        let loss = |v: f64| (v * 4096.0 + 0.5).floor() / 4096.0 - v;
        let (has_x, has_z) = (*xa != 0, *za != 0);
        (view.vertical_collision
            && (has_x && loss(view.pos.x) != 0.0 || has_z && loss(view.pos.z) != 0.0))
            || (view.horizontal_collision
                && (has_x && loss(view.pos.z) != 0.0 || has_z && loss(view.pos.x) != 0.0))
    }

    /// `ServerEntity.sendChanges` for an entity that is not a passenger, with Paper patch 0031
    /// and the no-op interpolation tracker of non-player entities (linear paths). Returns
    /// whether the update branch ran (M11a: the attributes to sync went out).
    #[allow(clippy::too_many_lines)] // one vanilla method, kept in its order
    pub(super) fn send_changes(
        &mut self,
        view: &EntityView,
        extras: &EntityExtras,
        players: &mut FxHashMap<ConnectionId, Player>,
    ) -> bool {
        let mut outgoing: Vec<Bytes> = Vec::new();
        let mut updated = false;
        // M11b: `set_passengers` when the passengers changed.
        if view.pairing.passengers != self.last_passengers {
            outgoing.extend(encode(&SetPassengers {
                vehicle: VarInt(view.id),
                passengers: view
                    .pairing
                    .passengers
                    .iter()
                    .copied()
                    .map(VarInt)
                    .collect(),
            }));
            self.last_passengers.clone_from(&view.pairing.passengers);
        }
        if extras.sync_position {
            self.tick_count = next_interval(self.tick_count, extras.update_interval);
        }
        // M10b: the kind's own values that are due (the first update's, or the changed ones).
        let kind_dirty = if view.pairing.diff_values {
            self.changed_values(view)
        } else {
            self.take_kind_dirty(view)
        };
        let mut data_dirty = view.data_dirty
            || extras.dirty_data.is_some()
            || self.loaded_dirty
            || kind_dirty.is_some();
        // The item frame branch (every 10 ticks): the dirty data before anything else.
        if view.pairing.data_before_move
            && data_dirty
            && self.tick_count.is_multiple_of(ITEM_FRAME_DATA_PERIOD)
        {
            self.dirty_data_packets(view, extras, kind_dirty.as_deref(), &mut outgoing);
            data_dirty = false;
        }
        if self.force_resync
            || view.needs_sync
            || interval_due(self.tick_count, extras.update_interval)
            || data_dirty
        {
            let yaw = pack_degrees(view.yaw);
            let pitch = pack_degrees(view.pitch);
            let should_send_rotation = (i32::from(yaw) - i32::from(self.last_yaw)).abs()
                >= TOLERANCE_LEVEL_ROTATION
                || (i32::from(pitch) - i32::from(self.last_pitch)).abs()
                    >= TOLERANCE_LEVEL_ROTATION;
            if view.pairing.vehicle.is_some() {
                // M11b: the passenger branch: the rotation only, the base follows the rider.
                if should_send_rotation {
                    outgoing.extend(encode(&MoveEntityRot {
                        entity_id: VarInt(view.id),
                        on_ground: view.on_ground,
                        yaw,
                        pitch,
                    }));
                    self.last_yaw = yaw;
                    self.last_pitch = pitch;
                }
                self.base = view.pos;
                if data_dirty {
                    self.dirty_data_packets(view, extras, kind_dirty.as_deref(), &mut outgoing);
                }
                self.was_riding = true;
                self.finish_update(view, extras, &mut outgoing);
                self.tick_count = self.tick_count.wrapping_add(1);
                self.send_velocity_and_flush(view, extras, outgoing, players);
                return true;
            }
            self.teleport_delay += 1;
            let path = PositionPath::Linear(view.pos);
            let d = Vec3::new(
                view.pos.x - self.base.x,
                view.pos.y - self.base.y,
                view.pos.z - self.base.z,
            );
            let position_changed = d.x * d.x + d.y * d.y + d.z * d.z >= TOLERANCE_LEVEL_POSITION;
            let should_send_position =
                position_changed || self.tick_count.is_multiple_of(FORCED_POS_UPDATE_PERIOD);
            let head_yaw = view.pairing.head_yaw.unwrap_or(view.yaw);
            let sync = || EntityPositionSync {
                entity_id: VarInt(view.id),
                position: PositionPath::Linear(view.pos),
                yaw: view.yaw,
                pitch: view.pitch,
                head_yaw,
                on_ground: view.on_ground,
            };
            // `createMovePacket`: (packet, has position, has rotation).
            let mut sent_sync = false;
            let packet: Option<(Option<Bytes>, bool, bool)> = if extras.requires_precise_position
                || view.pairing.precise_position
                || self.force_resync
                || self.was_riding
                || self.teleport_delay > FORCED_TELEPORT_PERIOD
                || self.was_on_ground != view.on_ground
            {
                self.was_on_ground = view.on_ground;
                self.teleport_delay = 0;
                sent_sync = true;
                Some((encode(&sync()), true, true))
            } else if should_send_position || view.pairing.always_position_and_rotation {
                match encode_delta(self.base, &path) {
                    Some(delta) if !Self::needs_full_precision(view, &delta) => {
                        // M10b (B5): arrows always send both, changed or not.
                        if should_send_rotation || view.pairing.always_position_and_rotation {
                            Some((
                                encode(&MoveEntityPosRot {
                                    entity_id: VarInt(view.id),
                                    delta,
                                    yaw,
                                    pitch,
                                    on_ground: view.on_ground,
                                }),
                                true,
                                true,
                            ))
                        } else {
                            Some((
                                encode(&MoveEntityPos {
                                    entity_id: VarInt(view.id),
                                    delta,
                                    on_ground: view.on_ground,
                                }),
                                true,
                                false,
                            ))
                        }
                    }
                    _ => {
                        sent_sync = true;
                        Some((encode(&sync()), true, true))
                    }
                }
            } else if should_send_rotation {
                Some((
                    encode(&MoveEntityRot {
                        entity_id: VarInt(view.id),
                        on_ground: view.on_ground,
                        yaw,
                        pitch,
                    }),
                    false,
                    true,
                ))
            } else {
                None
            };

            // `trackDelta` (or `needsSync`): the motion when it changed.
            let m = view.motion;
            let (dx, dy, dz) = (
                m.x - self.last_motion.x,
                m.y - self.last_motion.y,
                m.z - self.last_motion.z,
            );
            let diff = dx * dx + dy * dy + dz * dz;
            if (view.needs_sync || extras.track_deltas)
                && (diff > 1.0E-7 || diff > 0.0 && m.x * m.x + m.y * m.y + m.z * m.z == 0.0)
            {
                self.last_motion = m;
                let motion = encode(&SetEntityMotion {
                    entity_id: VarInt(view.id),
                    velocity: LpVec3(m),
                });
                // M10b (B5): a hurting projectile bundles its motion with its power.
                if let Some(power) = view.pairing.projectile_power {
                    outgoing.extend(encode(&BundleDelimiter));
                    outgoing.extend(motion);
                    outgoing.extend(encode(&ProjectilePower {
                        entity_id: VarInt(view.id),
                        acceleration_power: power,
                    }));
                    outgoing.extend(encode(&BundleDelimiter));
                } else {
                    outgoing.extend(motion);
                }
            }
            if let Some((bytes, has_position, has_rotation)) = packet {
                outgoing.extend(bytes);
                if has_position {
                    self.base = view.pos;
                }
                if sent_sync
                    && plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4)
                {
                    // Only 26.4's sync carries the head yaw: no `rotate_head` follows there.
                    self.last_head_yaw = pack_degrees(head_yaw);
                }
                if has_rotation {
                    self.last_yaw = yaw;
                    self.last_pitch = pitch;
                }
            }
            // `sendDirtyEntityData`.
            if data_dirty {
                self.dirty_data_packets(view, extras, kind_dirty.as_deref(), &mut outgoing);
            }
            self.was_riding = false;
            self.finish_update(view, extras, &mut outgoing);
            updated = true;
        }
        self.tick_count = self.tick_count.wrapping_add(1);
        self.send_velocity_and_flush(view, extras, outgoing, players);
        updated
    }

    /// The common tail of an update that ran: the attributes to sync (M11a), `rotate_head`
    /// when the packed head yaw moved (M11a), and the forced resync done.
    fn finish_update(
        &mut self,
        view: &EntityView,
        extras: &EntityExtras,
        outgoing: &mut Vec<Bytes>,
    ) {
        // M11a: its living part, the attributes to sync.
        outgoing.extend(extras.dirty_attributes.iter().cloned());
        // M11a: `rotate_head` when the packed head yaw moved.
        if let Some(head_yaw) = view.pairing.head_yaw {
            let packed = pack_degrees(head_yaw);
            if (i32::from(packed) - i32::from(self.last_head_yaw)).abs() >= TOLERANCE_LEVEL_ROTATION
            {
                outgoing.extend(encode(&RotateHead {
                    entity_id: VarInt(view.id),
                    head_yaw: packed,
                }));
                self.last_head_yaw = packed;
            }
        }
        self.force_resync = false;
    }

    /// `hurtMarked`: the current motion, after the update (`sendToTrackingPlayersAndSelf`; a
    /// non-player entity has no self); then everything goes to the viewers.
    fn send_velocity_and_flush(
        &self,
        view: &EntityView,
        extras: &EntityExtras,
        mut outgoing: Vec<Bytes>,
        players: &mut FxHashMap<ConnectionId, Player>,
    ) {
        if extras.sync_velocity {
            outgoing.extend(encode(&SetEntityMotion {
                entity_id: VarInt(view.id),
                velocity: LpVec3(view.motion),
            }));
        }
        for viewer in &self.seen_by {
            for packet in &outgoing {
                send_to(players, *viewer, packet);
            }
        }
    }
}

/// `updatePlayer`'s visibility test for a non-player entity: horizontal distance within
/// `min(range, view distance × 16)` and the entity's chunk sent to the viewer (Paper). Every
/// player sees non-player entities (`Entity.broadcastToPlayer`), except a dead player whose
/// body was removed (out of the level until it respawns, M10 D31).
pub(super) fn can_see_entity(
    viewer: &Player,
    view: &EntityView,
    percentage: i32,
    server_view_distance: i32,
) -> bool {
    let range = super::scaled_range(view.range, percentage)
        .min(viewer.send_view_distance(server_view_distance) * 16);
    let range = f64::from(range);
    let dx = viewer.pos().x - view.pos.x;
    let dz = viewer.pos().z - view.pos.z;
    dx * dx + dz * dz <= range * range
        && viewer.is_chunk_sent(chunk_of(view.pos))
        && !viewer.body_removed()
}

impl Tracking {
    /// `ChunkMap.addEntity` for a non-player entity with its [`EntityExtras`] (its
    /// `add_entity` data): starts tracking it and pairs it with the players that can see it at
    /// once (vanilla's `updatePlayers` at add time).
    pub(in crate::game) fn add_entity_with(
        &mut self,
        view: &EntityView,
        extras: &EntityExtras,
        players: &mut FxHashMap<ConnectionId, Player>,
        owner_of: &dyn Fn(u128) -> Option<i32>,
        knot_of: &dyn Fn(BlockPos) -> Option<i32>,
    ) {
        let mut tracker = EntityTracker::new(
            view,
            extras,
            self.level,
            self.broadcast_range_percentage,
            self.server_view_distance,
        );
        tracker.update_viewers(view, players, owner_of, knot_of, None);
        self.entities.insert(view.id, tracker);
    }

    /// Whether the tracker of `id` still has the values of its load to send: its next update
    /// sends the view's data and dirty packets.
    pub(in crate::game) fn loaded_dirty(&self, id: i32) -> bool {
        self.entities.get(&id).is_some_and(|t| t.loaded_dirty)
    }

    /// Whether the tracker of `id` is on its item-frame map period (`ServerEntity.tickCount
    /// % 10 == 0`, read before this tick's `sendChanges`): a framed map then updates for the
    /// frame's tracked players (Paper).
    pub(in crate::game) fn frame_map_due(&self, id: i32) -> bool {
        self.entities
            .get(&id)
            .is_some_and(|tracker| tracker.tick_count.is_multiple_of(ITEM_FRAME_DATA_PERIOD))
    }

    /// The viewers tracking the frame `id` (`trackedPlayers` in Paper's item frame branch):
    /// the only players its map ticks for.
    pub(in crate::game) fn frame_viewers(&self, id: i32) -> Vec<ConnectionId> {
        self.entities.get(&id).map_or_else(Vec::new, |tracker| {
            tracker.seen_by.iter().copied().collect()
        })
    }

    /// `ChunkMap.removeEntity`: every viewer gets `remove_entities`.
    pub(in crate::game) fn remove_entity(
        &mut self,
        id: i32,
        players: &mut FxHashMap<ConnectionId, Player>,
    ) {
        let Some(tracker) = self.entities.remove(&id) else {
            return;
        };
        // Vanilla's tracker pass comes before the entity's first tick: values the load left
        // dirty were resent by then, even for an entity that is removed in that very tick.
        if tracker.loaded_dirty
            && !tracker.tracked_values.is_empty()
            && let Some(bytes) = encode(&SetEntityData {
                entity_id: VarInt(id),
                items: tracker.tracked_values.clone(),
            })
        {
            for viewer in &tracker.seen_by {
                send_to(players, *viewer, &bytes);
            }
        }
        if let Some(bytes) = encode(&RemoveEntities::single(id)) {
            for viewer in &tracker.seen_by {
                send_to(players, *viewer, &bytes);
            }
        }
    }

    /// The tracker tick of one non-player entity with its [`EntityExtras`]: viewers, then
    /// `sendChanges`. Returns whether its update branch ran (false for an untracked entity).
    pub(in crate::game) fn tick_entity_with(
        &mut self,
        view: &EntityView,
        extras: &EntityExtras,
        players: &mut FxHashMap<ConnectionId, Player>,
        owner_of: &dyn Fn(u128) -> Option<i32>,
        knot_of: &dyn Fn(BlockPos) -> Option<i32>,
        late: LatePairing<'_>,
    ) -> bool {
        let Some(tracker) = self.entities.get_mut(&view.id) else {
            return false;
        };
        tracker.update_viewers(view, players, owner_of, knot_of, late);
        tracker.send_changes(view, extras, players)
    }

    /// 26.4's chunk-source tracker tick for one entity: viewers only
    /// (`ChunkMap.tick` there updates the players; the changes go out at
    /// `sendEntityChanges` after the entity tick).
    pub(in crate::game) fn update_entity_with(
        &mut self,
        view: &EntityView,
        players: &mut FxHashMap<ConnectionId, Player>,
        owner_of: &dyn Fn(u128) -> Option<i32>,
        knot_of: &dyn Fn(BlockPos) -> Option<i32>,
        late: LatePairing<'_>,
    ) {
        if let Some(tracker) = self.entities.get_mut(&view.id) {
            tracker.update_viewers(view, players, owner_of, knot_of, late);
        }
    }

    /// 26.4's `sendEntityChanges` for one entity: its `sendChanges` only.
    /// Returns whether its update branch ran (false for an untracked entity).
    pub(in crate::game) fn send_entity_changes_with(
        &mut self,
        view: &EntityView,
        extras: &EntityExtras,
        players: &mut FxHashMap<ConnectionId, Player>,
    ) -> bool {
        let Some(tracker) = self.entities.get_mut(&view.id) else {
            return false;
        };
        tracker.send_changes(view, extras, players)
    }

    /// `ChunkMap.move(player)`: a teleported player's pairing refresh at once (every
    /// tracked entity re-tests that one viewer now, pairing or unpairing it), instead of
    /// waiting for the next tracker pass. Without it a between-ticks broadcast (a
    /// `/swing` of a mob the player just teleported back towards) reaches nobody.
    pub(in crate::game) fn refresh_entity_viewers(
        &mut self,
        view: &EntityView,
        players: &mut FxHashMap<ConnectionId, Player>,
        owner_of: &dyn Fn(u128) -> Option<i32>,
        knot_of: &dyn Fn(BlockPos) -> Option<i32>,
    ) {
        if let Some(tracker) = self.entities.get_mut(&view.id) {
            tracker.update_viewers(view, players, owner_of, knot_of, None);
        }
    }

    /// `ClientboundTeleportEntityPacket.teleport` of an entity moved by a command (`/tp`,
    /// `Entity.sendTeleportTransitionToPlayers`): its new position, motion and rotation, no
    /// relative parts, to its viewers at once. The tracker's base is not moved, so its next
    /// update sends the position again (spike S1).
    pub(in crate::game) fn send_teleport(
        &self,
        view: &EntityView,
        players: &mut FxHashMap<ConnectionId, Player>,
    ) {
        let Some(packet) = encode(&TeleportEntity {
            entity_id: VarInt(view.id),
            change: PositionMoveRotation {
                position: view.pos,
                delta: view.motion,
                yaw: view.yaw,
                pitch: view.pitch,
            },
            relatives: 0,
            on_ground: view.on_ground,
        }) else {
            return;
        };
        self.send_to_entity_viewers(view.id, &packet, players);
    }

    /// `hurtMarked` of a player (`sendToTrackingPlayersAndSelf`): `set_entity_motion` with
    /// `motion` to the player's viewers and to the player itself, at once.
    #[allow(
        dead_code,
        reason = "M10 seam: the player's knockback (PL, MR) sends it"
    )]
    pub(in crate::game) fn sync_player_motion(
        &self,
        connection: ConnectionId,
        motion: Vec3,
        players: &mut FxHashMap<ConnectionId, Player>,
    ) {
        let Some(entity_id) = players.get(&connection).map(Player::entity_id) else {
            return;
        };
        if let Some(packet) = encode(&SetEntityMotion {
            entity_id: VarInt(entity_id),
            velocity: LpVec3(motion),
        }) {
            self.send_to_player_viewers_and_self(connection, &packet, players);
        }
    }

    /// `sendToTrackingPlayersAndSelf` of a player: `packet` to the player's viewers, then to
    /// the player.
    pub(in crate::game) fn send_to_player_viewers_and_self(
        &self,
        connection: ConnectionId,
        packet: &Bytes,
        players: &mut FxHashMap<ConnectionId, Player>,
    ) {
        if let Some(tracked) = self.tracked.get(&connection) {
            for viewer in &tracked.seen_by {
                send_to(players, *viewer, packet);
            }
        }
        send_to(players, connection, packet);
    }

    /// `sendToTrackingPlayers` of a player: `packet` to the player's viewers only (M10b: a
    /// partial block's push of the defender, a jab's knockback).
    pub(in crate::game) fn send_to_player_viewers(
        &self,
        connection: ConnectionId,
        packet: &Bytes,
        players: &mut FxHashMap<ConnectionId, Player>,
    ) {
        if let Some(tracked) = self.tracked.get(&connection) {
            for viewer in &tracked.seen_by {
                send_to(players, *viewer, packet);
            }
        }
    }

    /// Marks `passengers` as the last `set_passengers` sent for `vehicle`, so
    /// the tracker diff does not send it again (a mount announced at once,
    /// as with the mount itself).
    pub(in crate::game) fn note_passengers_sent(&mut self, vehicle: i32, passengers: &[i32]) {
        if let Some(tracker) = self.entities.get_mut(&vehicle) {
            tracker.last_passengers = passengers.to_vec();
        }
    }

    /// `sendToTrackingPlayers`: `packet` to the viewers of entity `id`.
    pub(in crate::game) fn send_to_entity_viewers(
        &self,
        id: i32,
        packet: &Bytes,
        players: &mut FxHashMap<ConnectionId, Player>,
    ) {
        if let Some(tracker) = self.entities.get(&id) {
            for viewer in &tracker.seen_by {
                send_to(players, *viewer, packet);
            }
        }
    }

    /// The viewers of a non-player entity (tests).
    #[cfg(test)]
    pub(in crate::game) fn entity_viewers(&self, id: i32) -> Vec<ConnectionId> {
        self.entities
            .get(&id)
            .map_or_else(Vec::new, |t| t.seen_by.iter().copied().collect())
    }
}
