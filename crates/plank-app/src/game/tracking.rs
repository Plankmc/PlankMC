//! Players seeing each other: Paper's entity tracker for player entities (M4 design D9-D11,
//! amendment A1), the tracker of non-player entities (item entities, M7 D26) and the locator
//! bar (D16).
//!
//! # Tracker
//!
//! Every placed player has a [`Tracked`] state, the port of vanilla's `ServerEntity` plus the
//! `seenBy` set of `ChunkMap.TrackedEntity`. [`Tracking::tick`] runs once per tick after the
//! chunk batches and does what Paper's Moonrise `newTrackerTick` does for each player entity,
//! in entity id order:
//!
//! 1. Viewer update (`moonrise$tick` → `updatePlayer`): a player A sees B iff A is not B,
//!    the horizontal distance is at most `min(128 × 100 %, A's view distance × 16)` blocks,
//!    the spectator rule allows it (`ServerPlayer.broadcastToPlayer`) and B's chunk was
//!    **sent** to A (Paper's `isChunkSent`). A new viewer gets the pairing bundle; a viewer
//!    that no longer sees B gets `remove_entities`.
//! 2. `ServerEntity.sendChanges` with Paper patch 0031: a new viewer forces an
//!    `entity_position_sync` to every viewer in the same tick.
//!
//! Non-player entities ([`EntityTracker`]) are tracked by their owner, which calls
//! [`Tracking::add_entity`] when one is added to the level (pairing at once, like vanilla's
//! `ChunkMap.addEntity`), [`Tracking::tick_entity`] once per tick (viewers, then
//! `ServerEntity.sendChanges` with linear paths, the motion first, and Paper patch 0031) and
//! [`Tracking::remove_entity`] when it leaves.
//!
//! Then each player's entity tick runs (vanilla runs it after the tracker): the head yaw
//! follows the yaw (`Player.aiStep`), the pose follows the shift key (`updatePlayerPose`), the
//! arm swing advances, and a player's first tick ends.
//!
//! # Locator bar
//!
//! [`Waypoints`] ports `ServerWaypointManager` with the player connections of
//! `WaypointTransmitter`: block, chunk and azimuth links per (receiver, source). Like vanilla
//! they are updated when a player's position changes (`Entity.setPosRaw`) and on every
//! accepted move packet (`ServerChunkCache.move`). Paper's move handling sets the position
//! three times for one accepted move (vanilla's `move`, `CraftBukkit`'s reset to the start for
//! `PlayerMoveEvent`, then the snap to the target), so a move that crosses a block boundary
//! sends three updates (new, old, new block; capture lines 541-543). Plank replays that.

use std::collections::{BTreeMap, BTreeSet};
use std::f64::consts::PI;
use std::sync::OnceLock;

use bytes::Bytes;
use plank_data::registry::static_registry;
use plank_ports::ConnectionId;
use plank_protocol::packets::play::entity::{
    attribute_operation, hand, player_data, pose, swing_type,
};
use plank_protocol::packets::play::{
    self, AddEntity, AttributeModifier, AttributeSnapshot, BundleDelimiter, DeltaStep,
    EntityDataItem, EntityDataValue, EntityPositionSync, MoveEntityPos, MoveEntityPosRot,
    MoveEntityRot, PositionPath, PositionStep, RemoveEntities, RotateHead, SetEntityData,
    SetEntityMotion, SwingAnimation, TrackedWaypoint, UpdateAttributes, VecDelta, Waypoint,
    WaypointData, WaypointIcon, WaypointId, WaypointOperation, input_flags, pack_degrees,
    player_command_action,
};
use plank_protocol::types::{LpVec3, VarInt};
use plank_protocol::{Encode, Packet, encode_packet};
use plank_types::{BlockPos, ChunkPos, Identifier, Vec3};
use rustc_hash::FxHashMap;
use tracing::warn;
use uuid::Uuid;

use super::chunk_view::ViewArea;
use super::player::Player;

/// Spigot's `entity-tracking-range.players` default, in blocks (D2).
pub(super) const PLAYER_TRACKING_RANGE: i32 = 128;
/// `entity-broadcast-range-percentage` default (D2).
pub(super) const BROADCAST_RANGE_PERCENTAGE: i32 = 100;

/// `EntityTypes.PLAYER.updateInterval`: players are evaluated every second tick.
const UPDATE_INTERVAL: u32 = 2;
/// `ServerEntity.FORCED_POS_UPDATE_PERIOD`.
const FORCED_POS_UPDATE_PERIOD: u32 = 60;
/// `ServerEntity.FORCED_TELEPORT_PERIOD`.
const FORCED_TELEPORT_PERIOD: u32 = 400;
/// `ServerEntity.TOLERANCE_LEVEL_POSITION`, a float literal compared with a double.
const TOLERANCE_LEVEL_POSITION: f64 = 7.629_394_5E-6_f32 as f64;
/// `ServerEntity.TOLERANCE_LEVEL_ROTATION`, in packed angle steps.
const TOLERANCE_LEVEL_ROTATION: i32 = 1;

/// Shared flags bit of a held shift key (`Entity.FLAG_SHIFT_KEY_DOWN` = 1).
const FLAG_SHIFT_KEY_DOWN: u8 = 1 << 1;
/// Shared flags bit of sprinting (`Entity.FLAG_SPRINTING` = 3).
const FLAG_SPRINTING: u8 = 1 << 3;
/// The health every player has in M4 (no damage yet): `DATA_HEALTH_ID` is non-default.
const PLAYER_HEALTH: f32 = 20.0;
/// `SwingAnimation.DEFAULT` (an empty main hand): `WHACK` for 6 ticks.
const DEFAULT_SWING_DURATION: u32 = 6;

/// `WaypointTransmitter.REALLY_FAR_DISTANCE`.
const REALLY_FAR_DISTANCE: f32 = 332.0;
/// `EntityAzimuthConnection.update`: half a degree in radians.
const AZIMUTH_TOLERANCE: f32 = 0.008_726_646;
/// The players' `waypoint_transmit_range` and `waypoint_receive_range` (`Player.createAttributes`).
const WAYPOINT_RANGE: f64 = 6.0E7;

/// Vanilla's angle normalization of a move packet: `Mth.wrapDegrees` on both angles, then
/// `absSnapRotationTo` clamps the pitch to ±90 (`% 360` changes nothing after the wrap).
/// Movement validation (`player/movement.rs`) applies it to accepted moves; kept here as the
/// tracker's reference for its tests.
#[cfg(test)]
pub(super) fn vanilla_rotation(yaw: f32, pitch: f32) -> (f32, f32) {
    (wrap_degrees(yaw), wrap_degrees(pitch).clamp(-90.0, 90.0))
}

/// `Mth.wrapDegrees(float)`: into `[-180, 180)`. Rust's `%` keeps the dividend's sign like Java.
#[cfg(test)]
fn wrap_degrees(degrees: f32) -> f32 {
    let mut wrapped = degrees % 360.0;
    if wrapped >= 180.0 {
        wrapped -= 360.0;
    }
    if wrapped < -180.0 {
        wrapped += 360.0;
    }
    wrapped
}

/// What tracking needs from a serverbound packet, taken before the packet is handled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PacketInput {
    /// `player_input`: whether the shift key is down.
    Input {
        /// The `SHIFT` flag.
        shift: bool,
    },
    /// `player_command` with its action.
    Command(i32),
    /// `punch`: the main hand swings.
    Punch,
    /// A move packet carrying a position.
    Move,
    /// Anything else (a position change from it is a teleport confirmation).
    Other,
}

impl PacketInput {
    pub(super) fn of(packet: &play::Serverbound) -> Self {
        use play::Serverbound as S;
        match packet {
            S::PlayerInput(p) => Self::Input {
                shift: p.flags & input_flags::SHIFT != 0,
            },
            S::PlayerCommand(p) => Self::Command(p.action.0),
            S::Punch(_) => Self::Punch,
            S::MovePlayerPos(_) | S::MovePlayerPosRot(_) => Self::Move,
            _ => Self::Other,
        }
    }
}

// =============================================================================================
// Synched data and attributes
// =============================================================================================

/// The synched data values of a player that M4 can change (every other index keeps its
/// default and is never sent).
#[derive(Debug, Clone, Copy, PartialEq)]
struct AvatarData {
    /// Index 0: shared flags.
    flags: u8,
    /// Index 6: pose id.
    pose: i32,
    /// Index 9: health.
    health: f32,
    /// Index 15: main hand (0 left, 1 right).
    main_hand: i32,
    /// Index 16: displayed skin parts.
    skin_parts: u8,
}

impl AvatarData {
    /// The defaults of `defineSynchedData` (health 1.0, right-handed, standing).
    const DEFAULT: Self = Self {
        flags: 0,
        pose: pose::STANDING,
        health: 1.0,
        main_hand: 1,
        skin_parts: 0,
    };

    /// The indices this model covers, ascending (vanilla's packing order).
    const INDICES: [u8; 5] = [
        player_data::SHARED_FLAGS,
        player_data::POSE,
        player_data::HEALTH,
        player_data::MAIN_HAND,
        player_data::SKIN_PARTS,
    ];

    fn value(&self, index: u8) -> EntityDataValue {
        match index {
            player_data::SHARED_FLAGS => EntityDataValue::Byte(self.flags),
            player_data::POSE => EntityDataValue::Pose(self.pose),
            player_data::HEALTH => EntityDataValue::Float(self.health),
            player_data::MAIN_HAND => EntityDataValue::humanoid_arm(self.main_hand),
            _ => EntityDataValue::Byte(self.skin_parts),
        }
    }

    fn item(&self, index: u8) -> EntityDataItem {
        EntityDataItem {
            index,
            value: self.value(index),
        }
    }

    /// `SynchedEntityData.getNonDefaultValues`.
    fn non_default(&self) -> Vec<EntityDataItem> {
        Self::INDICES
            .into_iter()
            .filter(|&index| self.value(index) != Self::DEFAULT.value(index))
            .map(|index| self.item(index))
            .collect()
    }
}

/// `SynchedEntityData` for [`AvatarData`]: values plus a dirty bit per index.
#[derive(Debug, Clone)]
struct SynchedData {
    values: AvatarData,
    dirty: u32,
}

impl SynchedData {
    /// The values a player is placed with. Vanilla sets them while the player loads, so the
    /// non-default ones start dirty and the first change pass sends them to viewers and self.
    fn placed(player: &Player) -> Self {
        let values = AvatarData {
            health: PLAYER_HEALTH,
            main_hand: player.main_hand(),
            skin_parts: player.skin_parts(),
            ..AvatarData::DEFAULT
        };
        let dirty = values
            .non_default()
            .iter()
            .fold(0, |mask, item| mask | 1 << item.index);
        Self { values, dirty }
    }

    fn is_dirty(&self) -> bool {
        self.dirty != 0
    }

    /// `SynchedEntityData.set`: marks the index dirty only when the value changes.
    fn set(&mut self, index: u8, update: impl FnOnce(&mut AvatarData)) {
        let before = self.values.value(index);
        update(&mut self.values);
        if self.values.value(index) != before {
            self.dirty |= 1 << index;
        }
    }

    fn set_flag(&mut self, flag: u8, on: bool) {
        self.set(player_data::SHARED_FLAGS, |v| {
            if on {
                v.flags |= flag;
            } else {
                v.flags &= !flag;
            }
        });
    }

    /// `SynchedEntityData.packDirty`: the dirty values in index order, clearing them.
    fn pack_dirty(&mut self) -> Option<Vec<EntityDataItem>> {
        if self.dirty == 0 {
            return None;
        }
        let items = AvatarData::INDICES
            .into_iter()
            .filter(|&index| self.dirty & (1 << index) != 0)
            .map(|index| self.values.item(index))
            .collect();
        self.dirty = 0;
        Some(items)
    }
}

/// `minecraft:attribute` ids of the attributes a player syncs in M4.
fn attribute_id(name: &str) -> i32 {
    static_registry("minecraft:attribute")
        .and_then(|registry| registry.id_of(name))
        .and_then(|id| i32::try_from(id).ok())
        .unwrap_or_else(|| panic!("attribute {name} is in the generated registry"))
}

/// The client-syncable attribute instances a joined player has (capture lines 52 and 275):
/// block and entity interaction ranges and movement speed, which carries the sprinting
/// modifier while sprinting.
#[derive(Debug, Clone, Default)]
#[allow(clippy::struct_excessive_bools)] // independent flags of the attribute map
struct Attributes {
    /// Whether the instances exist yet. A fresh player's map is filled during its first tick,
    /// so its first pairing bundle has no `update_attributes` (capture lines 266-269); a
    /// player loaded from a save has them from the start (M7 W5: Paper then sends the
    /// joining player's attributes to the others twice).
    created: bool,
    /// The first sync of a fresh player is due (sent at its next change pass).
    initial_due: bool,
    /// `LivingEntity.SPEED_MODIFIER_SPRINTING` is on movement speed.
    sprinting: bool,
    /// Movement speed changed since the last sync.
    speed_dirty: bool,
}

impl Attributes {
    fn block_interaction_range() -> AttributeSnapshot {
        AttributeSnapshot {
            attribute: VarInt(attribute_id("minecraft:block_interaction_range")),
            base: 4.5,
            modifiers: Vec::new(),
        }
    }

    fn entity_interaction_range() -> AttributeSnapshot {
        AttributeSnapshot {
            attribute: VarInt(attribute_id("minecraft:entity_interaction_range")),
            base: 3.0,
            modifiers: Vec::new(),
        }
    }

    fn movement_speed(&self) -> AttributeSnapshot {
        let modifiers = if self.sprinting {
            vec![AttributeModifier {
                id: Identifier::minecraft("sprinting")
                    .unwrap_or_else(|e| panic!("static identifier minecraft:sprinting: {e}")),
                // `0.3F` widened to the modifier's double amount.
                amount: f64::from(0.3_f32),
                operation: VarInt(attribute_operation::ADD_MULTIPLIED_TOTAL),
            }]
        } else {
            Vec::new()
        };
        AttributeSnapshot {
            attribute: VarInt(attribute_id("minecraft:movement_speed")),
            // `Player.createAttributes`: `0.1F` widened.
            base: f64::from(0.1_f32),
            modifiers,
        }
    }

    /// `getSyncableAttributes` order of an established player (capture line 52).
    fn all(&self) -> Vec<AttributeSnapshot> {
        vec![
            Self::block_interaction_range(),
            Self::entity_interaction_range(),
            self.movement_speed(),
        ]
    }

    /// `getAttributesToSync` order when a fresh player's instances are first synced
    /// (capture line 275; the hash set orders them differently from the map).
    fn initial(&self) -> Vec<AttributeSnapshot> {
        vec![
            Self::block_interaction_range(),
            self.movement_speed(),
            Self::entity_interaction_range(),
        ]
    }

    /// `LivingEntity.setSprinting`: removing the modifier dirties the instance only when it
    /// was there; adding it always does.
    fn set_sprinting(&mut self, sprinting: bool) {
        if sprinting || self.sprinting {
            self.speed_dirty = true;
        }
        self.sprinting = sprinting;
    }
}

/// `LivingEntity.SwingState`, enough to know whether a swing starts.
#[derive(Debug, Clone, Copy, Default)]
struct SwingState {
    /// Duration of the current swing, if any.
    current: Option<u32>,
    ticks: u32,
}

impl SwingState {
    /// A swing cannot restart during the first half of the current one.
    fn start_if_able(&mut self, duration: u32) -> bool {
        if let Some(current) = self.current
            && self.ticks <= current / 2
            && self.ticks > 0
        {
            return false;
        }
        self.current = Some(duration);
        self.ticks = 0;
        true
    }

    fn tick(&mut self) {
        if let Some(current) = self.current {
            let ticks = self.ticks;
            self.ticks += 1;
            if ticks > current {
                self.current = None;
            }
        }
    }
}

// =============================================================================================
// Tracker state
// =============================================================================================

/// The tracker of one player entity: vanilla's `ServerEntity` and `seenBy`.
#[derive(Debug)]
struct Tracked {
    entity_id: i32,
    uuid: Uuid,
    /// The viewers (`seenBy`).
    seen_by: BTreeSet<ConnectionId>,
    /// `positionCodec` base: the last position sent.
    base: Vec3,
    last_yaw: i8,
    last_pitch: i8,
    last_head_yaw: i8,
    /// `yHeadRot`: set to the yaw by every entity tick (`Player.aiStep`), so it lags one tick.
    head_yaw: f32,
    was_on_ground: bool,
    tick_count: u32,
    teleport_delay: u32,
    /// `SteppedInterpolationTracker.ticksSinceLastStep` (starts at -1).
    ticks_since_last_step: i32,
    /// Paper patch 0031: a viewer was added since the last change pass.
    force_resync: bool,
    data: SynchedData,
    /// `trackedDataValues`: the non-default values as of the last data sync (pairing uses it).
    pairing_values: Vec<EntityDataItem>,
    attributes: Attributes,
    swing: SwingState,
    /// `Entity.firstTick`: until the first entity tick ends, no waypoint connection is made.
    first_tick: bool,
}

impl Tracked {
    /// `ServerEntity`'s constructor and `ChunkMap.addEntity` for a placed player.
    fn new(player: &Player) -> Self {
        let data = SynchedData::placed(player);
        let pairing_values = data.values.non_default();
        Self {
            entity_id: player.entity_id(),
            uuid: player.uuid(),
            seen_by: BTreeSet::new(),
            base: player.pos(),
            last_yaw: pack_degrees(player.yaw()),
            last_pitch: pack_degrees(player.pitch()),
            last_head_yaw: pack_degrees(player.yaw()),
            head_yaw: player.yaw(),
            was_on_ground: player.on_ground(),
            tick_count: 0,
            teleport_delay: 0,
            ticks_since_last_step: -1,
            force_resync: false,
            data,
            pairing_values,
            // A player loaded from a save reads its attribute instances from the file
            // (`readAdditionalSaveData`), so they exist before its first tick and its first
            // pairing bundle carries them; the first tick's sync sends them again.
            attributes: Attributes {
                created: player.loaded_from_save(),
                ..Attributes::default()
            },
            swing: SwingState::default(),
            first_tick: true,
        }
    }

    /// `ServerEntity.sendPairingData` as one bundle; `add_entity` carries the current
    /// position (Paper patch 0031).
    fn pairing_bundle(&self, player: &Player) -> Vec<Bytes> {
        let pos = player.pos();
        let mut packets = Vec::with_capacity(6);
        packets.extend(encode(&BundleDelimiter));
        packets.extend(encode(&AddEntity {
            entity_id: VarInt(self.entity_id),
            uuid: self.uuid,
            entity_type: VarInt(player_entity_type()),
            x: pos.x,
            y: pos.y,
            z: pos.z,
            velocity: LpVec3::ZERO,
            pitch: self.last_pitch,
            yaw: self.last_yaw,
            head_yaw: self.last_head_yaw,
            data: VarInt(0),
        }));
        if !self.pairing_values.is_empty() {
            packets.extend(encode(&SetEntityData {
                entity_id: VarInt(self.entity_id),
                items: self.pairing_values.clone(),
            }));
        }
        if self.attributes.created {
            packets.extend(encode(&UpdateAttributes {
                entity_id: VarInt(self.entity_id),
                attributes: self.attributes.all(),
            }));
        }
        // `sendPairingData`: the equipment after the attributes (M7 D24).
        if let Some(equipment) = super::inventory::equipment::pairing_packet(player) {
            packets.extend(encode(&equipment));
        }
        packets.extend(encode(&BundleDelimiter));
        packets
    }
}

/// `minecraft:entity_type` id of `minecraft:player`.
fn player_entity_type() -> i32 {
    static ID: OnceLock<i32> = OnceLock::new();
    *ID.get_or_init(|| {
        static_registry("minecraft:entity_type")
            .and_then(|registry| registry.id_of("minecraft:player"))
            .and_then(|id| i32::try_from(id).ok())
            .unwrap_or_else(|| panic!("minecraft:player is in the generated registry"))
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

fn send_to(players: &mut FxHashMap<ConnectionId, Player>, to: ConnectionId, packet: &Bytes) {
    if let Some(player) = players.get_mut(&to) {
        player.send_bytes(packet);
    }
}

fn chunk_of(pos: Vec3) -> ChunkPos {
    block_of(pos).chunk()
}

/// `Entity.blockPosition`: the floored position (coordinates are clamped to the world).
#[allow(clippy::cast_possible_truncation)] // saturating, like Java's `Mth.floor`
fn block_of(pos: Vec3) -> BlockPos {
    BlockPos::new(
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    )
}

/// `ChunkMap.TrackedEntity.updatePlayer`'s visibility test (Paper: Spigot range, sent chunks).
pub(super) fn can_see(viewer: &Player, entity: &Player) -> bool {
    if viewer.connection_id() == entity.connection_id() {
        return false;
    }
    let range =
        (PLAYER_TRACKING_RANGE * BROADCAST_RANGE_PERCENTAGE / 100).min(viewer.view().radius * 16);
    let dx = viewer.pos().x - entity.pos().x;
    let dz = viewer.pos().z - entity.pos().z;
    let range = f64::from(range);
    // `ServerPlayer.broadcastToPlayer`: spectators see everyone (their camera is themselves);
    // everyone else does not see spectators.
    let broadcast = viewer.is_spectator() || !entity.is_spectator();
    dx * dx + dz * dz <= range * range && broadcast && viewer.is_chunk_sent(chunk_of(entity.pos()))
}

// =============================================================================================
// The tracker
// =============================================================================================

/// Entity tracking and the locator bar for every placed player, and the trackers of the
/// non-player entities.
#[derive(Debug, Default)]
pub(crate) struct Tracking {
    tracked: FxHashMap<ConnectionId, Tracked>,
    waypoints: Waypoints,
    /// Non-player entities by entity id (M7 D26).
    entities: FxHashMap<i32, EntityTracker>,
}

impl Tracking {
    /// A player was placed (`ChunkMap.addEntity` and `ServerWaypointManager.addPlayer`). The
    /// newcomer receives the waypoints of everyone else; their own waypoint is not sent
    /// before their first tick ends.
    pub(super) fn add_player(
        &mut self,
        newcomer: &mut Player,
        others: &FxHashMap<ConnectionId, Player>,
    ) {
        let id = newcomer.connection_id();
        self.tracked.insert(id, Tracked::new(newcomer));
        let mut views = self.waypoint_views(others);
        // Paper's chunk loader has not added the newcomer yet, so no chunk counts as visible
        // to them (capture: Bravo's first waypoint is in chunk form).
        let mut view = self.waypoint_view(newcomer);
        view.view = None;
        views.insert(id, view);
        let mut out = Vec::new();
        self.waypoints.add_player(&views, id, &mut out);
        for (to, packet) in out {
            if to == id
                && let Some(bytes) = encode(&packet)
            {
                newcomer.send_bytes(&bytes);
            }
        }
    }

    /// A player left (`ChunkMap.removeEntity` and `ServerWaypointManager.removePlayer`): each
    /// viewer gets `remove_entities`, then each receiver of their waypoint an untrack. Call it
    /// after removing the player from `players` and before `player_info_remove` (vanilla and
    /// Paper order; capture lines 865-867).
    pub(crate) fn remove_player(
        &mut self,
        connection: ConnectionId,
        players: &mut FxHashMap<ConnectionId, Player>,
    ) {
        let Some(tracked) = self.tracked.remove(&connection) else {
            return;
        };
        if let Some(bytes) = encode(&RemoveEntities::single(tracked.entity_id)) {
            for viewer in &tracked.seen_by {
                send_to(players, *viewer, &bytes);
            }
        }
        for other in self.tracked.values_mut() {
            other.seen_by.remove(&connection);
        }
        for entity in self.entities.values_mut() {
            entity.seen_by.remove(&connection);
        }
        let mut out = Vec::new();
        self.waypoints
            .remove_player(connection, tracked.uuid, &mut out);
        send_waypoints(players, out);
    }

    /// Reacts to a handled serverbound packet: sneaking and sprinting change synched data,
    /// a punch swings the arm for the viewers, and position changes update the locator bar.
    /// `before` is the sender's position before the packet was handled.
    pub(super) fn on_packet(
        &mut self,
        connection: ConnectionId,
        input: PacketInput,
        before: Option<Vec3>,
        players: &mut FxHashMap<ConnectionId, Player>,
    ) {
        let Some(player) = players.get(&connection) else {
            return;
        };
        let Some(tracked) = self.tracked.get_mut(&connection) else {
            return;
        };
        let loaded = player.client_loaded();
        let after = player.pos();
        match input {
            // `handlePlayerInput`: `setShiftKeyDown` once the client has loaded.
            PacketInput::Input { shift } if loaded => {
                tracked.data.set_flag(FLAG_SHIFT_KEY_DOWN, shift);
            }
            // `handlePlayerCommand`: sprinting toggles a flag and the speed modifier.
            PacketInput::Command(action) if loaded => {
                let sprinting = match action {
                    player_command_action::START_SPRINTING => true,
                    player_command_action::STOP_SPRINTING => false,
                    _ => return,
                };
                tracked.data.set_flag(FLAG_SPRINTING, sprinting);
                tracked.attributes.set_sprinting(sprinting);
            }
            // `handlePunch` → `swing(MAIN_HAND, DEFAULT, false)`: viewers only.
            PacketInput::Punch if tracked.swing.start_if_able(DEFAULT_SWING_DURATION) => {
                let packet = SwingAnimation {
                    entity_id: VarInt(tracked.entity_id),
                    hand: VarInt(hand::MAIN_HAND),
                    kind: VarInt(swing_type::WHACK),
                    duration: VarInt(i32::try_from(DEFAULT_SWING_DURATION).unwrap_or(6)),
                };
                if let Some(bytes) = encode(&packet) {
                    let viewers: Vec<ConnectionId> = tracked.seen_by.iter().copied().collect();
                    for viewer in viewers {
                        send_to(players, viewer, &bytes);
                    }
                }
            }
            _ => {}
        }

        // The locator bar: every position the server player passes through.
        let Some(before) = before else {
            return;
        };
        let first_tick = self.tracked.get(&connection).is_none_or(|t| t.first_tick);
        let steps: Vec<Vec3> = if after == before || first_tick {
            Vec::new()
        } else if input == PacketInput::Move {
            vec![after, before, after]
        } else {
            vec![after]
        };
        if steps.is_empty() && input != PacketInput::Move {
            return;
        }
        let mut views = self.waypoint_views(players);
        let mut out = Vec::new();
        for pos in steps {
            if let Some(view) = views.get_mut(&connection) {
                view.pos = pos;
            }
            self.waypoints.update_waypoint(&views, connection, &mut out);
            self.waypoints.update_player(&views, connection, &mut out);
        }
        if input == PacketInput::Move {
            // `ServerChunkCache.move` after an accepted move.
            self.waypoints.update_player(&views, connection, &mut out);
        }
        send_waypoints(players, out);
    }

    /// One tracker tick for every player, then their entity ticks (see the module docs).
    pub(super) fn tick(&mut self, players: &mut FxHashMap<ConnectionId, Player>) {
        let mut order: Vec<(i32, ConnectionId)> = self
            .tracked
            .iter()
            .filter(|(connection, _)| players.contains_key(connection))
            .map(|(connection, tracked)| (tracked.entity_id, *connection))
            .collect();
        order.sort_unstable();

        for &(_, connection) in &order {
            self.sync_client_options(connection, players);
            self.update_viewers(connection, &order, players);
            self.send_changes(connection, players);
        }
        for &(_, connection) in &order {
            self.entity_tick(connection, players);
        }
    }

    /// `ServerPlayer.updateOptions` stores skin parts and main hand in synched data when the
    /// client information arrives; Plank copies them at the next tracker tick, before anything
    /// reads them.
    fn sync_client_options(
        &mut self,
        connection: ConnectionId,
        players: &FxHashMap<ConnectionId, Player>,
    ) {
        let (Some(player), Some(tracked)) =
            (players.get(&connection), self.tracked.get_mut(&connection))
        else {
            return;
        };
        let (skin_parts, main_hand) = (player.skin_parts(), player.main_hand());
        tracked
            .data
            .set(player_data::SKIN_PARTS, |v| v.skin_parts = skin_parts);
        tracked
            .data
            .set(player_data::MAIN_HAND, |v| v.main_hand = main_hand);
    }

    /// `moonrise$tick`: pairs new viewers and unpairs the ones that no longer see the player.
    fn update_viewers(
        &mut self,
        connection: ConnectionId,
        order: &[(i32, ConnectionId)],
        players: &mut FxHashMap<ConnectionId, Player>,
    ) {
        let (Some(entity), Some(tracked)) =
            (players.get(&connection), self.tracked.get_mut(&connection))
        else {
            return;
        };
        let mut added = Vec::new();
        let mut removed = Vec::new();
        for &(_, viewer) in order {
            let Some(viewer_player) = players.get(&viewer) else {
                continue;
            };
            let visible = can_see(viewer_player, entity);
            let seen = tracked.seen_by.contains(&viewer);
            if visible && !seen {
                added.push(viewer);
            } else if !visible && seen {
                removed.push(viewer);
            }
        }
        let bundle = if added.is_empty() {
            Vec::new()
        } else {
            tracked.pairing_bundle(entity)
        };
        for viewer in added {
            tracked.seen_by.insert(viewer);
            tracked.force_resync = true;
            for packet in &bundle {
                send_to(players, viewer, packet);
            }
        }
        if !removed.is_empty()
            && let Some(bytes) = encode(&RemoveEntities::single(tracked.entity_id))
        {
            for viewer in removed {
                tracked.seen_by.remove(&viewer);
                send_to(players, viewer, &bytes);
            }
        }
    }

    /// `ServerEntity.sendChanges` (non-passenger path) with Paper patch 0031.
    #[allow(clippy::too_many_lines)] // one vanilla method, kept in its order
    fn send_changes(
        &mut self,
        connection: ConnectionId,
        players: &mut FxHashMap<ConnectionId, Player>,
    ) {
        let (Some(entity), Some(tracked)) =
            (players.get(&connection), self.tracked.get_mut(&connection))
        else {
            return;
        };
        let current = entity.pos();
        let (yaw, pitch, on_ground) = (entity.yaw(), entity.pitch(), entity.on_ground());

        // `updateTracking`.
        tracked.ticks_since_last_step += 1;
        let gate = tracked.force_resync
            || tracked.tick_count.is_multiple_of(UPDATE_INTERVAL)
            || tracked.data.is_dirty()
            || tracked.attributes.initial_due;
        let mut outgoing: Vec<Bytes> = Vec::new();
        let mut to_self: Vec<Bytes> = Vec::new();
        if gate {
            let yaw_packed = pack_degrees(yaw);
            let pitch_packed = pack_degrees(pitch);
            let should_send_rotation = (i32::from(yaw_packed) - i32::from(tracked.last_yaw)).abs()
                >= TOLERANCE_LEVEL_ROTATION
                || (i32::from(pitch_packed) - i32::from(tracked.last_pitch)).abs()
                    >= TOLERANCE_LEVEL_ROTATION;
            tracked.teleport_delay += 1;
            // `getPositionPath` then `clear`.
            let ticks = tracked.ticks_since_last_step;
            tracked.ticks_since_last_step = 0;
            let path = if ticks > 0 {
                PositionPath::Stepped(vec![PositionStep {
                    position: current,
                    tick_offset: VarInt(ticks),
                }])
            } else {
                PositionPath::Linear(current)
            };
            let delta = Vec3::new(
                current.x - tracked.base.x,
                current.y - tracked.base.y,
                current.z - tracked.base.z,
            );
            let position_changed = delta.x * delta.x + delta.y * delta.y + delta.z * delta.z
                >= TOLERANCE_LEVEL_POSITION;
            let should_send_position =
                position_changed || tracked.tick_count.is_multiple_of(FORCED_POS_UPDATE_PERIOD);

            // `createMovePacket`: (packet, has position, has rotation).
            let sync = |path: PositionPath| EntityPositionSync {
                entity_id: VarInt(tracked.entity_id),
                position: path,
                yaw,
                pitch,
                on_ground,
            };
            let packet: Option<(Option<Bytes>, bool, bool)> = if tracked.force_resync
                || tracked.teleport_delay > FORCED_TELEPORT_PERIOD
                || tracked.was_on_ground != on_ground
            {
                tracked.was_on_ground = on_ground;
                tracked.teleport_delay = 0;
                Some((encode(&sync(path)), true, true))
            } else if should_send_position {
                match encode_delta(tracked.base, &path) {
                    None => Some((encode(&sync(path)), true, true)),
                    Some(delta) if should_send_rotation => Some((
                        encode(&MoveEntityPosRot {
                            entity_id: VarInt(tracked.entity_id),
                            delta,
                            yaw: yaw_packed,
                            pitch: pitch_packed,
                            on_ground,
                        }),
                        true,
                        true,
                    )),
                    Some(delta) => Some((
                        encode(&MoveEntityPos {
                            entity_id: VarInt(tracked.entity_id),
                            delta,
                            on_ground,
                        }),
                        true,
                        false,
                    )),
                }
            } else if should_send_rotation {
                Some((
                    encode(&MoveEntityRot {
                        entity_id: VarInt(tracked.entity_id),
                        on_ground,
                        yaw: yaw_packed,
                        pitch: pitch_packed,
                    }),
                    false,
                    true,
                ))
            } else {
                None
            };

            if let Some((bytes, has_position, has_rotation)) = packet {
                outgoing.extend(bytes);
                if has_position {
                    tracked.base = current;
                }
                if has_rotation {
                    tracked.last_yaw = yaw_packed;
                    tracked.last_pitch = pitch_packed;
                }
            }
            // `sendDirtyEntityData`: viewers and self.
            for bytes in dirty_data(tracked) {
                outgoing.push(bytes.clone());
                to_self.push(bytes);
            }

            let head_packed = pack_degrees(tracked.head_yaw);
            if (i32::from(head_packed) - i32::from(tracked.last_head_yaw)).abs()
                >= TOLERANCE_LEVEL_ROTATION
            {
                outgoing.extend(encode(&RotateHead {
                    entity_id: VarInt(tracked.entity_id),
                    head_yaw: head_packed,
                }));
                tracked.last_head_yaw = head_packed;
            }
            tracked.force_resync = false;
        }
        tracked.tick_count += 1;

        // Viewers get everything in order; self only the synched data and attributes.
        let viewers: Vec<ConnectionId> = tracked.seen_by.iter().copied().collect();
        for viewer in viewers {
            for packet in &outgoing {
                send_to(players, viewer, packet);
            }
        }
        for packet in &to_self {
            send_to(players, connection, packet);
        }
    }

    /// The entity tick of a player, which vanilla runs after the tracker: head yaw, pose,
    /// swing, and the end of the first tick (attributes and waypoint become available).
    fn entity_tick(
        &mut self,
        connection: ConnectionId,
        players: &mut FxHashMap<ConnectionId, Player>,
    ) {
        let Some(player) = players.get(&connection) else {
            return;
        };
        let Some(tracked) = self.tracked.get_mut(&connection) else {
            return;
        };
        // `Player.aiStep`: the head follows the body.
        tracked.head_yaw = player.yaw();
        // `Player.updatePlayerPose` (every pose fits: no collisions in M4).
        let crouching = tracked.data.values.flags & FLAG_SHIFT_KEY_DOWN != 0 && !player.is_flying();
        let pose = if crouching {
            pose::CROUCHING
        } else {
            pose::STANDING
        };
        tracked.data.set(player_data::POSE, |v| v.pose = pose);
        tracked.swing.tick();
        if !tracked.first_tick {
            return;
        }
        tracked.first_tick = false;
        tracked.attributes.created = true;
        tracked.attributes.initial_due = true;
        // The player's waypoint reaches the others now (capture line 272).
        let views = self.waypoint_views(players);
        let mut out = Vec::new();
        self.waypoints.update_waypoint(&views, connection, &mut out);
        send_waypoints(players, out);
    }

    fn waypoint_view(&self, player: &Player) -> WaypointView {
        WaypointView {
            uuid: player.uuid(),
            pos: player.pos(),
            spectator: player.is_spectator(),
            first_tick: self
                .tracked
                .get(&player.connection_id())
                .is_none_or(|t| t.first_tick),
            view: Some(player.view()),
        }
    }

    fn waypoint_views(
        &self,
        players: &FxHashMap<ConnectionId, Player>,
    ) -> BTreeMap<ConnectionId, WaypointView> {
        players
            .iter()
            .filter(|(connection, _)| self.tracked.contains_key(connection))
            .map(|(connection, player)| (*connection, self.waypoint_view(player)))
            .collect()
    }

    /// The viewers of a player (tests).
    #[cfg(test)]
    fn viewers(&self, connection: ConnectionId) -> Vec<ConnectionId> {
        self.tracked
            .get(&connection)
            .map_or_else(Vec::new, |t| t.seen_by.iter().copied().collect())
    }
}

/// `sendDirtyEntityData`: dirty synched data (refreshing the pairing snapshot), then dirty
/// attributes.
fn dirty_data(tracked: &mut Tracked) -> Vec<Bytes> {
    let mut packets = Vec::new();
    if let Some(items) = tracked.data.pack_dirty() {
        tracked.pairing_values = tracked.data.values.non_default();
        packets.extend(encode(&SetEntityData {
            entity_id: VarInt(tracked.entity_id),
            items,
        }));
    }
    let attributes = &mut tracked.attributes;
    let snapshots = if attributes.initial_due {
        attributes.initial_due = false;
        attributes.initial()
    } else if attributes.speed_dirty && attributes.created {
        vec![attributes.movement_speed()]
    } else {
        Vec::new()
    };
    attributes.speed_dirty = false;
    if !snapshots.is_empty() {
        packets.extend(encode(&UpdateAttributes {
            entity_id: VarInt(tracked.entity_id),
            attributes: snapshots,
        }));
    }
    packets
}

/// `VecDeltaCodec.tryEncode`: the path relative to `base`, or `None` when an axis overflows.
fn encode_delta(base: Vec3, path: &PositionPath) -> Option<VecDelta> {
    let axes = |from: Vec3, to: Vec3| {
        Some((
            play::entity::axis_delta(from.x, to.x)?,
            play::entity::axis_delta(from.y, to.y)?,
            play::entity::axis_delta(from.z, to.z)?,
        ))
    };
    match path {
        PositionPath::Linear(pos) => {
            let (xa, ya, za) = axes(base, *pos)?;
            Some(VecDelta::Linear { xa, ya, za })
        }
        PositionPath::Stepped(steps) => {
            let mut from = base;
            let mut deltas = Vec::with_capacity(steps.len());
            for step in steps {
                let (xa, ya, za) = axes(from, step.position)?;
                deltas.push(DeltaStep {
                    ticks: step.tick_offset.0,
                    xa,
                    ya,
                    za,
                });
                from = step.position;
            }
            Some(VecDelta::Stepped(deltas))
        }
    }
}

// =============================================================================================
// Non-player entities (M7 D26)
// =============================================================================================

/// Spigot's `entity-tracking-range.misc` default (item entities), in blocks.
pub(super) const MISC_TRACKING_RANGE: i32 = 96;

/// What the tracker reads from a non-player entity each tick (built by its owner, e.g. the
/// item entity code).
#[derive(Debug, Clone)]
#[allow(clippy::struct_excessive_bools)] // independent entity flags
pub(super) struct EntityView {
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
    /// `EntityType.updateInterval`.
    pub update_interval: u32,
    /// The tracking range in blocks (Spigot's per-category range).
    pub range: i32,
    /// `ServerEntity.isFullPrecisionEncodingRequired` applies (item entities).
    pub is_item: bool,
}

/// `ServerEntity` and `seenBy` of a non-player entity, with Paper patch 0031.
#[derive(Debug)]
pub(super) struct EntityTracker {
    seen_by: BTreeSet<ConnectionId>,
    /// `positionCodec` base.
    base: Vec3,
    last_motion: Vec3,
    last_yaw: i8,
    last_pitch: i8,
    tick_count: u32,
    teleport_delay: u32,
    was_on_ground: bool,
    force_resync: bool,
    /// `trackedDataValues`.
    tracked_values: Vec<EntityDataItem>,
}

impl EntityTracker {
    fn new(view: &EntityView) -> Self {
        Self {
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
        }
    }

    /// `sendPairingData` as one bundle (`add_entity` at the current position, Paper patch
    /// 0031, with the last sent motion; then the tracked data values).
    fn pairing_bundle(&self, view: &EntityView) -> Vec<Bytes> {
        let mut packets = Vec::with_capacity(4);
        packets.extend(encode(&BundleDelimiter));
        packets.extend(encode(&AddEntity {
            entity_id: VarInt(view.id),
            uuid: view.uuid,
            entity_type: VarInt(view.kind),
            x: view.pos.x,
            y: view.pos.y,
            z: view.pos.z,
            velocity: LpVec3(self.last_motion),
            pitch: self.last_pitch,
            yaw: self.last_yaw,
            head_yaw: 0,
            data: VarInt(0),
        }));
        if !self.tracked_values.is_empty() {
            packets.extend(encode(&SetEntityData {
                entity_id: VarInt(view.id),
                items: self.tracked_values.clone(),
            }));
        }
        packets.extend(encode(&BundleDelimiter));
        packets
    }

    /// `updatePlayer` for every player: pairs new viewers, unpairs the others.
    fn update_viewers(&mut self, view: &EntityView, players: &mut FxHashMap<ConnectionId, Player>) {
        let mut ids: Vec<ConnectionId> = players.keys().copied().collect();
        ids.sort_unstable();
        let mut added = Vec::new();
        let mut removed = Vec::new();
        for id in ids {
            let Some(viewer) = players.get(&id) else {
                continue;
            };
            let visible = can_see_entity(viewer, view);
            let seen = self.seen_by.contains(&id);
            if visible && !seen {
                added.push(id);
            } else if !visible && seen {
                removed.push(id);
            }
        }
        if !added.is_empty() {
            let bundle = self.pairing_bundle(view);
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
    fn needs_full_precision(view: &EntityView, delta: &VecDelta) -> bool {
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
    /// and the no-op interpolation tracker of non-player entities (linear paths).
    #[allow(clippy::too_many_lines)] // one vanilla method, kept in its order
    fn send_changes(&mut self, view: &EntityView, players: &mut FxHashMap<ConnectionId, Player>) {
        let mut outgoing: Vec<Bytes> = Vec::new();
        let interval = view.update_interval.max(1);
        if self.force_resync
            || view.needs_sync
            || self.tick_count.is_multiple_of(interval)
            || view.data_dirty
        {
            let yaw = pack_degrees(view.yaw);
            let pitch = pack_degrees(view.pitch);
            let should_send_rotation = (i32::from(yaw) - i32::from(self.last_yaw)).abs()
                >= TOLERANCE_LEVEL_ROTATION
                || (i32::from(pitch) - i32::from(self.last_pitch)).abs()
                    >= TOLERANCE_LEVEL_ROTATION;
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
            let sync = || EntityPositionSync {
                entity_id: VarInt(view.id),
                position: PositionPath::Linear(view.pos),
                yaw: view.yaw,
                pitch: view.pitch,
                on_ground: view.on_ground,
            };
            // `createMovePacket`: (packet, has position, has rotation).
            let packet: Option<(Option<Bytes>, bool, bool)> = if self.force_resync
                || self.teleport_delay > FORCED_TELEPORT_PERIOD
                || self.was_on_ground != view.on_ground
            {
                self.was_on_ground = view.on_ground;
                self.teleport_delay = 0;
                Some((encode(&sync()), true, true))
            } else if should_send_position {
                match encode_delta(self.base, &path) {
                    Some(delta) if !Self::needs_full_precision(view, &delta) => {
                        if should_send_rotation {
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
                    _ => Some((encode(&sync()), true, true)),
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

            // `trackDelta` (every entity type M7 tracks): the motion when it changed.
            let m = view.motion;
            let (dx, dy, dz) = (
                m.x - self.last_motion.x,
                m.y - self.last_motion.y,
                m.z - self.last_motion.z,
            );
            let diff = dx * dx + dy * dy + dz * dz;
            if diff > 1.0E-7 || diff > 0.0 && m.x * m.x + m.y * m.y + m.z * m.z == 0.0 {
                self.last_motion = m;
                outgoing.extend(encode(&SetEntityMotion {
                    entity_id: VarInt(view.id),
                    velocity: LpVec3(m),
                }));
            }
            if let Some((bytes, has_position, has_rotation)) = packet {
                outgoing.extend(bytes);
                if has_position {
                    self.base = view.pos;
                }
                if has_rotation {
                    self.last_yaw = yaw;
                    self.last_pitch = pitch;
                }
            }
            // `sendDirtyEntityData`.
            if view.data_dirty {
                self.tracked_values.clone_from(&view.data);
                outgoing.extend(encode(&SetEntityData {
                    entity_id: VarInt(view.id),
                    items: view.data.clone(),
                }));
            }
            self.force_resync = false;
        }
        self.tick_count += 1;
        for viewer in &self.seen_by {
            for packet in &outgoing {
                send_to(players, *viewer, packet);
            }
        }
    }
}

/// `updatePlayer`'s visibility test for a non-player entity: horizontal distance within
/// `min(range, view distance × 16)` and the entity's chunk sent to the viewer (Paper). Every
/// player sees non-player entities (`Entity.broadcastToPlayer`).
fn can_see_entity(viewer: &Player, view: &EntityView) -> bool {
    let range = (view.range * BROADCAST_RANGE_PERCENTAGE / 100).min(viewer.view().radius * 16);
    let range = f64::from(range);
    let dx = viewer.pos().x - view.pos.x;
    let dz = viewer.pos().z - view.pos.z;
    dx * dx + dz * dz <= range * range && viewer.is_chunk_sent(chunk_of(view.pos))
}

impl Tracking {
    /// `ChunkMap.addEntity` for a non-player entity: starts tracking it and pairs it with the
    /// players that can see it at once (vanilla's `updatePlayers` at add time).
    pub(super) fn add_entity(
        &mut self,
        view: &EntityView,
        players: &mut FxHashMap<ConnectionId, Player>,
    ) {
        let mut tracker = EntityTracker::new(view);
        tracker.update_viewers(view, players);
        self.entities.insert(view.id, tracker);
    }

    /// `ChunkMap.removeEntity`: every viewer gets `remove_entities`.
    pub(super) fn remove_entity(&mut self, id: i32, players: &mut FxHashMap<ConnectionId, Player>) {
        let Some(tracker) = self.entities.remove(&id) else {
            return;
        };
        if let Some(bytes) = encode(&RemoveEntities::single(id)) {
            for viewer in &tracker.seen_by {
                send_to(players, *viewer, &bytes);
            }
        }
    }

    /// The tracker tick of one non-player entity: viewers, then `sendChanges`.
    pub(super) fn tick_entity(
        &mut self,
        view: &EntityView,
        players: &mut FxHashMap<ConnectionId, Player>,
    ) {
        let Some(tracker) = self.entities.get_mut(&view.id) else {
            return;
        };
        tracker.update_viewers(view, players);
        tracker.send_changes(view, players);
    }

    /// `sendToTrackingPlayers`: `packet` to the viewers of entity `id`.
    pub(super) fn send_to_entity_viewers(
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

    /// `swing(MAIN_HAND, DEFAULT, sendToSelf = false)` of a player (a drop): the viewers get
    /// `swing_animation` when a swing may start.
    pub(super) fn swing_main_hand(
        &mut self,
        connection: ConnectionId,
        players: &mut FxHashMap<ConnectionId, Player>,
    ) {
        self.swing_hand(connection, hand::MAIN_HAND, players);
    }

    /// `swing(hand, DEFAULT, sendToSelf = false)` of a player: the viewers get
    /// `swing_animation` for that hand (an `InteractionHand` id, see [`hand`]) when a swing
    /// may start. Both hands share one swing state, like `LivingEntity.swinging`.
    pub(super) fn swing_hand(
        &mut self,
        connection: ConnectionId,
        hand: i32,
        players: &mut FxHashMap<ConnectionId, Player>,
    ) {
        let Some(tracked) = self.tracked.get_mut(&connection) else {
            return;
        };
        if !tracked.swing.start_if_able(DEFAULT_SWING_DURATION) {
            return;
        }
        let packet = SwingAnimation {
            entity_id: VarInt(tracked.entity_id),
            hand: VarInt(hand),
            kind: VarInt(swing_type::WHACK),
            duration: VarInt(i32::try_from(DEFAULT_SWING_DURATION).unwrap_or(6)),
        };
        if let Some(bytes) = encode(&packet) {
            let viewers: Vec<ConnectionId> = tracked.seen_by.iter().copied().collect();
            for viewer in viewers {
                send_to(players, viewer, &bytes);
            }
        }
    }

    /// Whether a player is crouching (its pose), for the eye height of a drop.
    pub(super) fn is_crouching(&self, connection: ConnectionId) -> bool {
        self.tracked
            .get(&connection)
            .is_some_and(|t| t.data.values.pose == pose::CROUCHING)
    }

    /// The viewers of a non-player entity (tests).
    #[cfg(test)]
    pub(super) fn entity_viewers(&self, id: i32) -> Vec<ConnectionId> {
        self.entities
            .get(&id)
            .map_or_else(Vec::new, |t| t.seen_by.iter().copied().collect())
    }
}

// =============================================================================================
// Locator bar
// =============================================================================================

/// What the waypoint logic reads about a player.
#[derive(Debug, Clone, Copy)]
struct WaypointView {
    uuid: Uuid,
    pos: Vec3,
    spectator: bool,
    first_tick: bool,
    /// The chunk view, `None` while the chunk loader has not added the player.
    view: Option<ViewArea>,
}

impl WaypointView {
    /// `Entity.distanceTo`: float components, float square root.
    #[allow(clippy::cast_possible_truncation)] // vanilla computes in float
    fn distance_to(&self, other: &Self) -> f32 {
        let dx = (self.pos.x - other.pos.x) as f32;
        let dy = (self.pos.y - other.pos.y) as f32;
        let dz = (self.pos.z - other.pos.z) as f32;
        (dx * dx + dy * dy + dz * dz).sqrt()
    }

    fn distance_sqr(&self, other: &Self) -> f64 {
        let dx = self.pos.x - other.pos.x;
        let dy = self.pos.y - other.pos.y;
        let dz = self.pos.z - other.pos.z;
        dx * dx + dy * dy + dz * dz
    }

    /// `WaypointTransmitter.isChunkVisible`.
    fn sees_chunk(&self, chunk: ChunkPos) -> bool {
        self.view.is_some_and(|view| view.in_view_distance(chunk))
    }
}

/// `WaypointTransmitter.doesSourceIgnoreReceiver` (Paper: squared distance).
fn ignores(source: &WaypointView, receiver: &WaypointView) -> bool {
    if receiver.spectator {
        return false;
    }
    if source.spectator {
        return true;
    }
    source.distance_sqr(receiver) >= WAYPOINT_RANGE * WAYPOINT_RANGE
}

/// `WaypointTransmitter.isReallyFar`.
fn really_far(source: &WaypointView, receiver: &WaypointView) -> bool {
    source.distance_to(receiver) > REALLY_FAR_DISTANCE
}

/// `EntityAzimuthConnection`'s angle: the direction to the receiver rotated clockwise by 90°.
#[allow(clippy::cast_possible_truncation)] // vanilla casts the angle to float
fn azimuth(source: &WaypointView, receiver: &WaypointView) -> f32 {
    let dx = receiver.pos.x - source.pos.x;
    let dz = receiver.pos.z - source.pos.z;
    // `rotateClockwise90` maps (x, y, z) to (-z, y, x); the angle is atan2(z', x').
    mth_atan2(dx, -dz) as f32
}

/// One waypoint connection (`EntityBlockConnection`, `EntityChunkConnection`,
/// `EntityAzimuthConnection`) with its last sent value.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Link {
    Block(BlockPos),
    Chunk(ChunkPos),
    Azimuth(f32),
}

impl Link {
    fn data(self) -> WaypointData {
        match self {
            Self::Block(pos) => WaypointData::Vec3i {
                x: pos.x,
                y: pos.y,
                z: pos.z,
            },
            Self::Chunk(pos) => WaypointData::Chunk { x: pos.x, z: pos.z },
            Self::Azimuth(angle) => WaypointData::Azimuth(angle),
        }
    }

    /// `Connection.isBroken`.
    fn is_broken(self, source: &WaypointView, receiver: &WaypointView) -> bool {
        match self {
            Self::Block(last) => {
                manhattan(last, block_of(source.pos)) > 1 || ignores(source, receiver)
            }
            Self::Chunk(last) => {
                last.chebyshev_distance(chunk_of(source.pos)) > 1
                    || ignores(source, receiver)
                    || receiver.sees_chunk(last)
            }
            Self::Azimuth(_) => {
                ignores(source, receiver)
                    || receiver.sees_chunk(chunk_of(source.pos))
                    || !really_far(source, receiver)
            }
        }
    }

    /// `Connection.update`: the new value when it moved enough to be sent.
    fn update(self, source: &WaypointView, receiver: &WaypointView) -> Option<Self> {
        match self {
            Self::Block(last) => {
                let current = block_of(source.pos);
                (manhattan(current, last) > 0).then_some(Self::Block(current))
            }
            Self::Chunk(last) => {
                let current = chunk_of(source.pos);
                (current.chebyshev_distance(last) > 0).then_some(Self::Chunk(current))
            }
            Self::Azimuth(last) => {
                let current = azimuth(source, receiver);
                ((current - last).abs() > AZIMUTH_TOLERANCE).then_some(Self::Azimuth(current))
            }
        }
    }
}

fn manhattan(a: BlockPos, b: BlockPos) -> u32 {
    a.x.abs_diff(b.x) + a.y.abs_diff(b.y) + a.z.abs_diff(b.z)
}

fn waypoint(operation: WaypointOperation, uuid: Uuid, data: WaypointData) -> Waypoint {
    Waypoint {
        operation,
        waypoint: TrackedWaypoint {
            id: WaypointId::Uuid(uuid),
            icon: WaypointIcon::default_style(),
            data,
        },
    }
}

fn send_waypoints(
    players: &mut FxHashMap<ConnectionId, Player>,
    out: Vec<(ConnectionId, Waypoint)>,
) {
    for (to, packet) in out {
        if let Some(bytes) = encode(&packet) {
            send_to(players, to, &bytes);
        }
    }
}

/// `ServerWaypointManager` for players (every player transmits and receives: both ranges are
/// 6.0E7; the `locator_bar` gamerule is on, D3).
#[derive(Debug, Default)]
struct Waypoints {
    /// Connections by (receiver, source).
    links: BTreeMap<(ConnectionId, ConnectionId), Link>,
}

impl Waypoints {
    /// `LivingEntity.makeWaypointConnectionWith`.
    fn make_link(source: &WaypointView, receiver: &WaypointView) -> Option<Link> {
        if source.first_tick || ignores(source, receiver) {
            return None;
        }
        Some(if really_far(source, receiver) {
            Link::Azimuth(azimuth(source, receiver))
        } else if receiver.sees_chunk(chunk_of(source.pos)) {
            Link::Block(block_of(source.pos))
        } else {
            Link::Chunk(chunk_of(source.pos))
        })
    }

    /// `createConnection`.
    fn create(
        &mut self,
        views: &BTreeMap<ConnectionId, WaypointView>,
        receiver: ConnectionId,
        source: ConnectionId,
        out: &mut Vec<(ConnectionId, Waypoint)>,
    ) {
        let (Some(source_view), Some(receiver_view)) = (views.get(&source), views.get(&receiver))
        else {
            return;
        };
        if receiver == source {
            return;
        }
        if let Some(link) = Self::make_link(source_view, receiver_view) {
            self.links.insert((receiver, source), link);
            out.push((
                receiver,
                waypoint(WaypointOperation::Track, source_view.uuid, link.data()),
            ));
        } else if self.links.remove(&(receiver, source)).is_some() {
            out.push((receiver, Waypoint::untrack(source_view.uuid)));
        }
    }

    /// `updateConnection`.
    fn update_link(
        &mut self,
        views: &BTreeMap<ConnectionId, WaypointView>,
        receiver: ConnectionId,
        source: ConnectionId,
        out: &mut Vec<(ConnectionId, Waypoint)>,
    ) {
        let (Some(source_view), Some(receiver_view), Some(link)) = (
            views.get(&source),
            views.get(&receiver),
            self.links.get(&(receiver, source)).copied(),
        ) else {
            return;
        };
        if !link.is_broken(source_view, receiver_view) {
            if let Some(updated) = link.update(source_view, receiver_view) {
                self.links.insert((receiver, source), updated);
                out.push((
                    receiver,
                    waypoint(WaypointOperation::Update, source_view.uuid, updated.data()),
                ));
            }
        } else if let Some(fresh) = Self::make_link(source_view, receiver_view) {
            // A replaced connection is not disconnected first (vanilla).
            self.links.insert((receiver, source), fresh);
            out.push((
                receiver,
                waypoint(WaypointOperation::Track, source_view.uuid, fresh.data()),
            ));
        } else {
            self.links.remove(&(receiver, source));
            out.push((receiver, Waypoint::untrack(source_view.uuid)));
        }
    }

    /// `updateWaypoint`: the source moved.
    fn update_waypoint(
        &mut self,
        views: &BTreeMap<ConnectionId, WaypointView>,
        source: ConnectionId,
        out: &mut Vec<(ConnectionId, Waypoint)>,
    ) {
        let connected: Vec<ConnectionId> = self
            .links
            .keys()
            .filter(|(_, s)| *s == source)
            .map(|(r, _)| *r)
            .collect();
        for receiver in &connected {
            self.update_link(views, *receiver, source, out);
        }
        for receiver in views.keys() {
            if *receiver != source && !connected.contains(receiver) {
                self.create(views, *receiver, source, out);
            }
        }
    }

    /// `updatePlayer`: the receiver moved.
    fn update_player(
        &mut self,
        views: &BTreeMap<ConnectionId, WaypointView>,
        receiver: ConnectionId,
        out: &mut Vec<(ConnectionId, Waypoint)>,
    ) {
        let connected: Vec<ConnectionId> = self
            .links
            .range((receiver, ConnectionId::MIN)..=(receiver, ConnectionId::MAX))
            .map(|((_, s), _)| *s)
            .collect();
        for source in &connected {
            self.update_link(views, receiver, *source, out);
        }
        for source in views.keys() {
            if *source != receiver && !connected.contains(source) {
                self.create(views, receiver, *source, out);
            }
        }
    }

    /// `addPlayer`: connections from every transmitter to the newcomer, then the newcomer's
    /// own waypoint (which makes no connection during its first tick).
    fn add_player(
        &mut self,
        views: &BTreeMap<ConnectionId, WaypointView>,
        newcomer: ConnectionId,
        out: &mut Vec<(ConnectionId, Waypoint)>,
    ) {
        for source in views.keys() {
            self.create(views, newcomer, *source, out);
        }
        for receiver in views.keys() {
            self.create(views, *receiver, newcomer, out);
        }
    }

    /// `removePlayer`: the player's own connections go (their client is gone), and every
    /// receiver of their waypoint gets an untrack.
    fn remove_player(
        &mut self,
        player: ConnectionId,
        uuid: Uuid,
        out: &mut Vec<(ConnectionId, Waypoint)>,
    ) {
        self.links.retain(|(receiver, _), _| *receiver != player);
        let receivers: Vec<ConnectionId> = self
            .links
            .keys()
            .filter(|(_, source)| *source == player)
            .map(|(receiver, _)| *receiver)
            .collect();
        for receiver in receivers {
            self.links.remove(&(receiver, player));
            out.push((receiver, Waypoint::untrack(uuid)));
        }
    }
}

// =============================================================================================
// Mth.atan2
// =============================================================================================

/// `Mth.FRAC_BIAS`.
const FRAC_BIAS: f64 = f64::from_bits(4_805_340_802_404_319_232);

/// `Mth.ASIN_TAB` and `Mth.COS_TAB`.
fn atan_tables() -> &'static ([f64; 257], [f64; 257]) {
    static TABLES: OnceLock<([f64; 257], [f64; 257])> = OnceLock::new();
    TABLES.get_or_init(|| {
        let mut asin = [0.0; 257];
        let mut cos = [0.0; 257];
        for (index, (asin, cos)) in asin.iter_mut().zip(cos.iter_mut()).enumerate() {
            #[allow(clippy::cast_precision_loss)] // index <= 256
            let value = index as f64 / 256.0;
            *asin = value.asin();
            *cos = asin.cos();
        }
        (asin, cos)
    })
}

/// `Mth.fastInvSqrt`.
fn fast_inv_sqrt(x: f64) -> f64 {
    let half = 0.5 * x;
    let bits = 6_910_469_410_427_058_090_i64 - (x.to_bits().cast_signed() >> 1);
    let y = f64::from_bits(bits.cast_unsigned());
    y * (1.5 - half * y * y)
}

/// `Mth.atan2`: vanilla's table-based approximation (the locator bar sends its result).
fn mth_atan2(y: f64, x: f64) -> f64 {
    let d2 = x * x + y * y;
    if d2.is_nan() {
        return f64::NAN;
    }
    let (neg_y, y) = (y < 0.0, y.abs());
    let (neg_x, x) = (x < 0.0, x.abs());
    let steep = y > x;
    let (x, y) = if steep { (y, x) } else { (x, y) };
    let rinv = fast_inv_sqrt(d2);
    let (x, y) = (x * rinv, y * rinv);
    let yp = FRAC_BIAS + y;
    // Java's `(int)` of the raw long bits keeps the low 32 bits.
    #[allow(clippy::cast_possible_truncation)]
    let index = yp.to_bits() as u32 as usize;
    let (asin, cos) = atan_tables();
    let phi = asin.get(index).copied().unwrap_or_default();
    let c_phi = cos.get(index).copied().unwrap_or_default();
    let s_phi = yp - FRAC_BIAS;
    let sd = y * c_phi - x * s_phi;
    let d = (6.0 + sd * sd) * sd * 0.166_666_666_666_666_66;
    let mut theta = phi + d;
    if steep {
        theta = PI / 2.0 - theta;
    }
    if neg_x {
        theta = PI - theta;
    }
    if neg_y {
        theta = -theta;
    }
    theta
}

#[cfg(test)]
mod tests;
