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
//!
//! # Parts (M10 design D45)
//!
//! Split mechanically out of one file in M10 W0, with no behaviour change: `player` (the
//! player tracker), `generic` (non-player entities), `attributes` (the synced attributes) and
//! `swing` (arm swings); the locator bar and the shared helpers stay here.

use std::collections::{BTreeMap, BTreeSet};
use std::f64::consts::PI;
use std::sync::OnceLock;

use bytes::Bytes;
use plank_data::registry::static_registry;
use plank_ports::ConnectionId;
use plank_protocol::packets::play::entity::{hand, player_data, pose, swing_type};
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

// The parts split out in M10 W0 (design D45).
mod attributes;
mod generic;
mod player;
mod swing;

use attributes::Attributes;
use generic::EntityTracker;
pub(super) use generic::{EntityExtras, EntityView};
pub(in crate::game) use player::LivingData;
use player::Tracked;
use swing::SwingState;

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
        // M10 D22: the saved living state (attributes, health, air, ...) before pairing.
        newcomer.load_saved_living();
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

    /// A dead player's body is removed (M10 D31, S9; `ChunkMap.removeEntity` of a player still
    /// connected): the dead player gets `remove_entities` for every entity it sees, in entity
    /// id order, then [`Self::remove_player`] unpairs it from its viewers. It stays unpaired
    /// until the respawn adds it again ([`Self::add_player`]); the non-player trackers skip it
    /// meanwhile (`Player::body_removed`).
    pub(in crate::game) fn remove_dead_player(
        &mut self,
        connection: ConnectionId,
        players: &mut FxHashMap<ConnectionId, Player>,
    ) {
        let mut seen: Vec<i32> = self
            .tracked
            .iter()
            .filter(|(_, tracked)| tracked.seen_by.contains(&connection))
            .map(|(_, tracked)| tracked.entity_id)
            .chain(
                self.entities
                    .iter()
                    .filter(|(_, tracker)| tracker.seen_by.contains(&connection))
                    .map(|(id, _)| *id),
            )
            .collect();
        seen.sort_unstable();
        for id in seen {
            if let Some(bytes) = encode(&RemoveEntities::single(id)) {
                send_to(players, connection, &bytes);
            }
        }
        self.remove_player(connection, players);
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
                if let Some(player) = players.get_mut(&connection) {
                    attributes::set_sprinting(player, sprinting);
                }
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
}

impl Tracking {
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
