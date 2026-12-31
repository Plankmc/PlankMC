//! Players seeing each other: Paper's entity tracker for player entities (M4 design D9-D11,
//! amendment A1), the tracker of non-player entities (item entities, M7 D26) and the locator
//! bar (D16).
//!
//! # Tracker
//!
//! Every placed player has a [`Tracked`] state, following the behaviour of the official
//! `ServerEntity` plus the `seenBy` set of `ChunkMap.TrackedEntity`. [`Tracking::tick`] runs
//! once per tick after the chunk batches and does what Paper's Moonrise `newTrackerTick` does
//! for each player entity, in entity id order:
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
//! Then each player's entity tick runs (vanilla runs it after the tracker): the swimming flag
//! follows sprinting in water (`updateSwimming`), the head yaw follows the yaw
//! (`Player.aiStep`), the pose follows swimming, gliding, the spin and the shift key where it
//! fits the blocks (`updatePlayerPose`), the arm swing advances, and a player's first tick ends.
//!
//! # Locator bar
//!
//! [`Waypoints`] follows `ServerWaypointManager` with the player connections of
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
use std::sync::OnceLock;

use bytes::Bytes;
use plank_data::registry::static_registry;
use plank_game::util::mth::atan2 as mth_atan2;
use plank_ports::{ConnectionId, LevelId};
use plank_protocol::packets::play::entity::{hand, player_data, pose};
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

use super::ServerState;
use super::chunk_view::ViewArea;
use super::player::Player;

/// Spigot's `entity-tracking-range.players` default, in blocks (D2).
pub(super) const PLAYER_TRACKING_RANGE: i32 = 128;
/// `entity-broadcast-range-percentage` default (D2).
pub(super) const BROADCAST_RANGE_PERCENTAGE: i32 = 100;

/// The tracking range scaled by the broadcast percentage (`getScaledTrackingDistance`:
/// `percentage * range / 100`, computed wide so the ender dragon's range cannot wrap).
pub(super) fn scaled_range(range: i32, percentage: i32) -> i32 {
    let scaled = i64::from(range) * i64::from(percentage) / 100;
    i32::try_from(scaled.clamp(i64::from(i32::MIN), i64::from(i32::MAX))).unwrap_or(i32::MAX)
}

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
    /// `player_input`: the held movement keys.
    Input {
        /// The `SHIFT` flag.
        shift: bool,
        /// Every key flag (see `input_flags`).
        flags: u8,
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
                flags: p.flags,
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
pub(in crate::game) use attributes::{
    attribute_snapshots, changed_snapshots, dirty_attribute_names,
};
use generic::EntityTracker;
pub(super) use generic::{EntityExtras, EntityView, LatePairing, Pairing};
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
pub(super) fn can_see(
    viewer: &Player,
    entity: &Player,
    percentage: i32,
    server_view_distance: i32,
) -> bool {
    // M12: players only see the players of their own level.
    if viewer.connection_id() == entity.connection_id() || viewer.level() != entity.level() {
        return false;
    }
    let range = scaled_range(PLAYER_TRACKING_RANGE, percentage)
        .min(viewer.send_view_distance(server_view_distance) * 16);
    let dx = viewer.pos().x - entity.pos().x;
    let dz = viewer.pos().z - entity.pos().z;
    let range = f64::from(range);
    // `ServerPlayer.broadcastToPlayer`: a spectator viewer sees a player only when that
    // player's camera is itself (nobody spectating through another entity); everyone else
    // does not see spectators.
    let broadcast = if viewer.is_spectator() {
        entity.camera().is_none()
    } else {
        !entity.is_spectator()
    };
    dx * dx + dz * dz <= range * range && broadcast && viewer.is_chunk_sent(chunk_of(entity.pos()))
}

// =============================================================================================
// The tracker
// =============================================================================================

/// Entity tracking and the locator bar for every placed player, and the trackers of the
/// non-player entities.
#[derive(Debug)]
pub(crate) struct Tracking {
    tracked: FxHashMap<ConnectionId, Tracked>,
    waypoints: Waypoints,
    /// `entity-broadcast-range-percentage`: tracking ranges scale by this percent.
    broadcast_range_percentage: i32,
    /// The server view distance (`view-distance` setting): with each
    /// viewer's asked distance it gives the send distance visibility is
    /// capped by (see `Player::send_view_distance`).
    server_view_distance: i32,
    /// The team color override per player name (`Waypoint.Icon.cloneAndAssignStyle`:
    /// a black team's color is `0x303030`, any other team's its `rgb()`), refreshed
    /// from the scoreboard by the state before the passes that send waypoints.
    team_rgb: FxHashMap<String, u32>,
    /// Each player's team (name and color override) as last synced, so a team
    /// change is spotted and the waypoint connections remade (Paper remakes
    /// them on any team change, even without a color change).
    team_state: FxHashMap<String, (Option<String>, Option<u32>)>,
    /// Non-player entities by entity id (M7 D26).
    entities: FxHashMap<i32, EntityTracker>,
    /// The level the game works on (M12, `game::levels`): a non-player entity added now
    /// belongs to it, and only that level's players may see it, whoever else is in the
    /// player map at the time (a command runs with every level's players present).
    level: LevelId,
}

impl Default for Tracking {
    fn default() -> Self {
        Self {
            tracked: FxHashMap::default(),
            waypoints: Waypoints::default(),
            broadcast_range_percentage: BROADCAST_RANGE_PERCENTAGE,
            server_view_distance: 10,
            team_rgb: FxHashMap::default(),
            team_state: FxHashMap::default(),
            entities: FxHashMap::default(),
            level: LevelId::default(),
        }
    }
}

impl Tracking {
    /// Sets the broadcast range percentage from `entity-broadcast-range-percentage`.
    pub(in crate::game) fn set_broadcast_range_percentage(&mut self, percentage: i32) {
        self.broadcast_range_percentage = percentage;
    }

    /// Sets the server view distance from `view-distance` (the send-distance
    /// cap's server side; see `Player::send_view_distance`).
    pub(in crate::game) fn set_server_view_distance(&mut self, view_distance: i32) {
        self.server_view_distance = view_distance;
    }

    /// The game now works on `level` (`ServerState::enter_level`).
    pub(in crate::game) fn set_level(&mut self, level: LevelId) {
        self.level = level;
    }

    /// Refreshes the team color overrides from the board
    /// (`Waypoint.Icon.cloneAndAssignStyle`'s team color, with black mapped to
    /// `0x303030`).
    pub(in crate::game) fn set_team_colors(&mut self, board: &plank_game::scoreboard::Scoreboard) {
        self.team_rgb.clear();
        self.team_state.clear();
        for team in board.all_teams() {
            let rgb = team.color.map(team_color_rgb);
            for member in &team.players {
                if let Some(rgb) = rgb {
                    self.team_rgb.insert(member.clone(), rgb);
                }
                self.team_state
                    .insert(member.clone(), (Some(team.name.clone()), rgb));
            }
        }
    }

    /// The stored team color override of `name`, when their team has one.
    pub(in crate::game) fn team_rgb_of(&self, name: &str) -> Option<u32> {
        self.team_rgb.get(name).copied()
    }

    /// The stored team state of `name`: their team and color override as
    /// last synced (`(None, None)` when they had no team).
    pub(in crate::game) fn team_state_of(&self, name: &str) -> (Option<String>, Option<u32>) {
        self.team_state.get(name).cloned().unwrap_or_default()
    }

    /// Paper's waypoint remake on a team change: every receiver's connection
    /// to `source` is recreated (a track with the current icon, no untrack
    /// first). Used when a player's team color override changed.
    pub(in crate::game) fn refresh_waypoint(
        &mut self,
        source: ConnectionId,
        players: &mut FxHashMap<ConnectionId, Player>,
    ) {
        let views = self.waypoint_views(players);
        let mut out = Vec::new();
        self.waypoints.refresh(&views, source, &mut out);
        send_waypoints(players, out);
    }

    /// `MinecraftServer.onGameRuleChanged` for `locator_bar`: off, every waypoint connection
    /// is broken (`breakAllConnections`, an untrack to each receiver); on, every player's
    /// connections are remade (`updatePlayer`).
    pub(in crate::game) fn set_locator_bar(
        &mut self,
        enabled: bool,
        players: &mut FxHashMap<ConnectionId, Player>,
    ) {
        if self.waypoints.locator_bar == enabled {
            return;
        }
        let views = self.waypoint_views(players);
        let mut out = Vec::new();
        self.waypoints.set_locator_bar(&views, enabled, &mut out);
        if enabled {
            for receiver in views.keys().copied().collect::<Vec<_>>() {
                self.waypoints.update_player(&views, receiver, &mut out);
            }
        }
        send_waypoints(players, out);
    }

    /// `ServerWaypointManager.remakeConnections` after a `/waypoint modify`:
    /// every receiver's link to `source` is dropped (an untrack each) and
    /// recreated with the source's new icon.
    pub(in crate::game) fn remake_waypoint(
        &mut self,
        source: ConnectionId,
        players: &mut FxHashMap<ConnectionId, Player>,
    ) {
        let views = self.waypoint_views(players);
        let mut out = Vec::new();
        self.waypoints.remake(&views, source, &mut out);
        send_waypoints(players, out);
    }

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
        for id in self.unpair_viewer(connection, players) {
            if let Some(bytes) = encode(&RemoveEntities::single(id)) {
                send_to(players, connection, &bytes);
            }
        }
    }

    /// Takes `connection` out of every tracker, its viewers getting `remove_entities` for it,
    /// without telling its own client anything. Returns the entities that client shows, in id
    /// order.
    pub(in crate::game) fn unpair_viewer(
        &mut self,
        connection: ConnectionId,
        players: &mut FxHashMap<ConnectionId, Player>,
    ) -> Vec<i32> {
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
        self.remove_player(connection, players);
        seen
    }

    /// `Entity.setPosRaw`'s waypoint updates of a player that moved without a move packet (a
    /// teleport): the source's transmitted waypoint to every receiver, then its own
    /// connections as a receiver.
    pub(in crate::game) fn player_position_changed(
        &mut self,
        connection: ConnectionId,
        players: &mut FxHashMap<ConnectionId, Player>,
    ) {
        let views = self.waypoint_views(players);
        let mut out = Vec::new();
        self.waypoints.update_waypoint(&views, connection, &mut out);
        self.waypoints.update_player(&views, connection, &mut out);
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
            // Paper's `handlePlayerInput`: the last client input is always kept (the ridden
            // mob and the input predicates read it); `setShiftKeyDown` runs once the client
            // has loaded, and only when the input's shift key differs from the last one, so
            // a flag an interact or a dismount set stays until the key moves.
            PacketInput::Input { shift, flags } => {
                let mut changed = false;
                if let Some(player) = players.get_mut(&connection) {
                    changed = player.ride_input().sneak != shift;
                    super::riding::on_player_input(player, flags);
                }
                if loaded && changed {
                    tracked.data.set_flag(FLAG_SHIFT_KEY_DOWN, shift);
                }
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
            // `handlePunch` (M10 D36): the item's attack swing to the viewers, both strength
            // tickers reset (`swing.rs`).
            PacketInput::Punch => self.punch(connection, players),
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
    /// With `defer_sends` (26.4) the per-player `sendChanges` runs later, in
    /// `send_player_changes` (vanilla's `sendEntityChanges` after the entity
    /// tick, beside the store entities' there).
    pub(super) fn tick(
        &mut self,
        players: &mut FxHashMap<ConnectionId, Player>,
        chunks: &crate::game::chunks::ChunkManager,
        mobs: &[MobWaypointView],
        vehicle_passengers: &FxHashMap<i32, Vec<i32>>,
        defer_sends: bool,
    ) {
        let mut order: Vec<(i32, ConnectionId)> = self
            .tracked
            .iter()
            .filter(|(connection, _)| players.contains_key(connection))
            .map(|(connection, tracked)| (tracked.entity_id, *connection))
            .collect();
        order.sort_unstable();

        for &(_, connection) in &order {
            self.sync_client_options(connection, players);
            self.update_viewers(connection, &order, players, vehicle_passengers);
            self.end_spin_pose(connection, players, chunks);
            if !defer_sends {
                self.send_changes(connection, players);
            }
        }
        for &(_, connection) in &order {
            self.entity_tick(connection, players, chunks);
        }
        // Server-side movement (vanilla's `setPosRaw`, which also fires for a push,
        // a fall or a teleport between client packets): every position a player
        // changed this pass relays its waypoint links and its own incoming ones,
        // exactly as the packet path does for a client move.
        let mut moved: Vec<ConnectionId> = Vec::new();
        for &(_, connection) in &order {
            let (Some(player), Some(tracked)) =
                (players.get(&connection), self.tracked.get_mut(&connection))
            else {
                continue;
            };
            if tracked.waypoint_pos != player.pos()
                || tracked.waypoint_spectator != player.is_spectator()
            {
                tracked.waypoint_pos = player.pos();
                tracked.waypoint_spectator = player.is_spectator();
                moved.push(connection);
            }
        }
        if !moved.is_empty() {
            let views = self.waypoint_views(players);
            let mut out = Vec::new();
            for connection in moved {
                self.waypoints.update_waypoint(&views, connection, &mut out);
                self.waypoints.update_player(&views, connection, &mut out);
            }
            send_waypoints(players, out);
        }
        // The mob transmitters: links follow the stored mobs' movement and
        // presence, like the players' (`updateWaypoint` on every move).
        let views = self.waypoint_views(players);
        let mut out = Vec::new();
        self.waypoints.update_mobs(&views, mobs, &mut out);
        send_waypoints(players, out);
    }

    /// 26.4's deferred per-player `sendChanges` (see `tick`'s `defer_sends`):
    /// every player's changes, in entity id order.
    pub(in crate::game) fn send_player_changes(
        &mut self,
        players: &mut FxHashMap<ConnectionId, Player>,
    ) {
        let mut order: Vec<(i32, ConnectionId)> = self
            .tracked
            .iter()
            .filter(|(connection, _)| players.contains_key(connection))
            .map(|(connection, tracked)| (tracked.entity_id, *connection))
            .collect();
        order.sort_unstable();
        for &(_, connection) in &order {
            self.send_changes(connection, players);
        }
    }

    /// A mob transmitter's links remade after its icon changed
    /// (`/waypoint modify`'s untrack and track), in its own level.
    pub(in crate::game) fn remake_mob_waypoint(
        &mut self,
        mobs: &[MobWaypointView],
        players: &mut FxHashMap<ConnectionId, Player>,
    ) {
        let views = self.waypoint_views(players);
        let mut out = Vec::new();
        self.waypoints.remake_mobs(&views, mobs, &mut out);
        send_waypoints(players, out);
    }
}

impl ServerState {
    /// The mob transmitters to track this tick: every stored mob whose
    /// `waypoint_transmit_range` is positive (its instance attribute value,
    /// so `/attribute` changes count), with its transmitted icon.
    pub(crate) fn mob_waypoint_views(&mut self) -> Vec<MobWaypointView> {
        let mut views = Vec::new();
        for level in self.level_ids() {
            if let Some(mut found) = self.in_level(level, false, |state| {
                let mut found = Vec::new();
                for record in state.block_changes.context.entities.iter() {
                    let plank_game::entity::EntityKind::Mob(mob) = &record.kind else {
                        continue;
                    };
                    let range = mob
                        .living
                        .attributes
                        .value("minecraft:waypoint_transmit_range");
                    if range <= 0.0 {
                        continue;
                    }
                    let uuid = Uuid::from_u128(record.base.uuid);
                    let icon = &mob.living.waypoint_icon;
                    found.push(MobWaypointView {
                        entity_id: record.base.id,
                        view: WaypointView {
                            uuid,
                            icon: WaypointIcon {
                                style: icon.style.clone(),
                                color: icon.transmitted_color(
                                    state.tracking.team_rgb_of(&uuid.to_string()),
                                ),
                            },
                            range: range.min(WAYPOINT_RANGE),
                            level,
                            pos: record.base.pos,
                            spectator: false,
                            first_tick: record.base.tick_count == 0,
                            view: None,
                        },
                    });
                }
                found
            }) {
                views.append(&mut found);
            }
        }
        views
    }

    /// `/waypoint modify` on a mob: remake its links with the new icon.
    pub(crate) fn remake_mob_waypoint(&mut self, entity_id: i32) {
        let mobs: Vec<MobWaypointView> = self
            .mob_waypoint_views()
            .into_iter()
            .filter(|mob| mob.entity_id == entity_id)
            .collect();
        self.tracking.set_team_colors(&self.scoreboard.board);
        self.tracking.remake_mob_waypoint(&mobs, &mut self.players);
    }
}

/// One mob waypoint transmitter as the tick sees it: a stored living entity
/// whose `waypoint_transmit_range` is positive.
#[derive(Debug, Clone)]
pub(crate) struct MobWaypointView {
    /// The entity id.
    pub entity_id: i32,
    /// The source view (position, level, transmitted icon, range).
    view: WaypointView,
}

impl Tracking {
    fn waypoint_view(&self, player: &Player) -> WaypointView {
        let living_icon = &player.living().waypoint_icon;
        WaypointView {
            uuid: player.uuid(),
            level: player.level(),
            pos: player.pos(),
            spectator: player.is_spectator(),
            // `cloneAndAssignStyle`: the team's color fills an empty override.
            icon: WaypointIcon {
                style: living_icon.style.clone(),
                color: living_icon.transmitted_color(self.team_rgb.get(player.name()).copied()),
            },
            // `WaypointTransmitter`'s range: the player's own transmit
            // attribute, capped at the receiver-side maximum.
            range: player
                .living()
                .attributes
                .value("minecraft:waypoint_transmit_range")
                .min(WAYPOINT_RANGE),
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

    /// Relays one player's waypoint links now (a seat teleport's
    /// `setPosRaw`, as vanilla relays on the move itself), updating its
    /// last-relayed position so the pass does not relay it again.
    pub(in crate::game) fn relay_player_now(
        &mut self,
        connection: ConnectionId,
        players: &mut FxHashMap<ConnectionId, Player>,
    ) {
        let Some((pos, spectator)) = players
            .get(&connection)
            .map(|p| (p.pos(), p.is_spectator()))
        else {
            return;
        };
        let views = self.waypoint_views(players);
        let mut out = Vec::new();
        self.waypoints.update_waypoint(&views, connection, &mut out);
        self.waypoints.update_player(&views, connection, &mut out);
        send_waypoints(players, out);
        if let Some(tracked) = self.tracked.get_mut(&connection) {
            tracked.waypoint_pos = pos;
            tracked.waypoint_spectator = spectator;
        }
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
        PositionPath::Stepped {
            steps,
            start_immediately,
        } => {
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
            Some(VecDelta::Stepped {
                steps: deltas,
                start_immediately: *start_immediately,
            })
        }
    }
}

// =============================================================================================
// Locator bar
// =============================================================================================

/// The transmitted team color override (`cloneAndAssignStyle`): black maps
/// to `0x303030`, any other color is its `rgb()`.
pub(in crate::game) fn team_color_rgb(color: plank_game::scoreboard::TeamColor) -> u32 {
    if color == plank_game::scoreboard::TeamColor::Black {
        0x0030_3030
    } else {
        color.rgb()
    }
}

/// What the waypoint logic reads about a transmitter (a player, or a mob
/// with a positive transmit range: every living entity transmits like a
/// player, `WaypointTransmitter`).
#[derive(Debug, Clone)]
struct WaypointView {
    uuid: Uuid,
    /// The transmitted icon (`cloneAndAssignStyle` applied).
    icon: WaypointIcon,
    /// The broadcast range in blocks, already the minimum of the source's
    /// `waypoint_transmit_range` and the receiver-side cap (`6.0E7` for
    /// players; a mob's own attribute value otherwise).
    range: f64,
    /// The player's level: waypoints link players of one level (vanilla keeps a waypoint
    /// manager per level).
    level: plank_ports::LevelId,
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
    if source.level != receiver.level {
        return true;
    }
    if receiver.spectator {
        return false;
    }
    if source.spectator {
        return true;
    }
    source.distance_sqr(receiver) >= source.range * source.range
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

fn waypoint(
    operation: WaypointOperation,
    uuid: Uuid,
    icon: WaypointIcon,
    data: WaypointData,
) -> Waypoint {
    Waypoint {
        operation,
        waypoint: TrackedWaypoint {
            id: WaypointId::Uuid(uuid),
            icon,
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
/// 6.0E7) and for mob transmitters (a stored living entity whose transmit range is positive,
/// by entity id).
#[derive(Debug)]
struct Waypoints {
    /// Connections by (receiver, source).
    links: BTreeMap<(ConnectionId, ConnectionId), Link>,
    /// Mob connections by (receiver, entity id).
    mob_links: BTreeMap<(ConnectionId, i32), Link>,
    /// The UUID of each mob with links, for untracks after it leaves.
    mob_uuids: BTreeMap<i32, Uuid>,
    /// Whether the receivers' locator bar is on (`isLocatorBarEnabledFor`, the `locator_bar`
    /// game rule; D3). Off, no connection is made.
    locator_bar: bool,
}

impl Default for Waypoints {
    fn default() -> Self {
        Self {
            links: BTreeMap::new(),
            mob_links: BTreeMap::new(),
            mob_uuids: BTreeMap::new(),
            locator_bar: true,
        }
    }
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
        if !self.locator_bar {
            return;
        }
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
                waypoint(
                    WaypointOperation::Track,
                    source_view.uuid,
                    source_view.icon.clone(),
                    link.data(),
                ),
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
        if !self.locator_bar {
            return;
        }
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
                    waypoint(
                        WaypointOperation::Update,
                        source_view.uuid,
                        source_view.icon.clone(),
                        updated.data(),
                    ),
                ));
            }
        } else if let Some(fresh) = Self::make_link(source_view, receiver_view) {
            // A replaced connection is not disconnected first (vanilla).
            self.links.insert((receiver, source), fresh);
            out.push((
                receiver,
                waypoint(
                    WaypointOperation::Track,
                    source_view.uuid,
                    source_view.icon.clone(),
                    fresh.data(),
                ),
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

    /// `MinecraftServer.onGameRuleChanged` for `locator_bar`: off,
    /// `breakAllConnections` (an untrack to each receiver of every link); on, nothing here
    /// (the caller updates every player's connections).
    fn set_locator_bar(
        &mut self,
        views: &BTreeMap<ConnectionId, WaypointView>,
        enabled: bool,
        out: &mut Vec<(ConnectionId, Waypoint)>,
    ) {
        if self.locator_bar == enabled {
            return;
        }
        self.locator_bar = enabled;
        if enabled {
            return;
        }
        for ((receiver, source), _) in std::mem::take(&mut self.links) {
            if let Some(view) = views.get(&source) {
                out.push((receiver, Waypoint::untrack(view.uuid)));
            }
        }
        for ((receiver, entity_id), _) in std::mem::take(&mut self.mob_links) {
            if let Some(uuid) = self.mob_uuids.get(&entity_id) {
                out.push((receiver, Waypoint::untrack(*uuid)));
            }
        }
    }

    /// `untrackWaypoint` then `trackWaypoint` (`/waypoint modify`'s mutate):
    /// every link to `source` disconnects (an untrack each), then a fresh
    /// connection is created for every other player (a track with the new
    /// icon wherever one is made).
    fn remake(
        &mut self,
        views: &BTreeMap<ConnectionId, WaypointView>,
        source: ConnectionId,
        out: &mut Vec<(ConnectionId, Waypoint)>,
    ) {
        let Some(source_view) = views.get(&source) else {
            return;
        };
        let uuid = source_view.uuid;
        let receivers: Vec<ConnectionId> = self
            .links
            .keys()
            .filter(|(_, s)| *s == source)
            .map(|(r, _)| *r)
            .collect();
        for receiver in receivers {
            self.links.remove(&(receiver, source));
            out.push((receiver, Waypoint::untrack(uuid)));
        }
        for receiver in views.keys() {
            if *receiver != source {
                self.create(views, *receiver, source, out);
            }
        }
    }

    /// `remakeConnections` without the untrack: each receiver's connection
    /// is recreated in place (a track with the current icon).
    fn refresh(
        &mut self,
        views: &BTreeMap<ConnectionId, WaypointView>,
        source: ConnectionId,
        out: &mut Vec<(ConnectionId, Waypoint)>,
    ) {
        for receiver in views.keys() {
            if *receiver != source {
                self.create(views, *receiver, source, out);
            }
        }
    }

    /// `createConnection` for a mob source.
    fn create_mob(
        &mut self,
        receiver_view: &WaypointView,
        source: &WaypointView,
        entity_id: i32,
        receiver: ConnectionId,
        out: &mut Vec<(ConnectionId, Waypoint)>,
    ) {
        if !self.locator_bar {
            return;
        }
        if let Some(link) = Self::make_link(source, receiver_view) {
            self.mob_links.insert((receiver, entity_id), link);
            out.push((
                receiver,
                waypoint(
                    WaypointOperation::Track,
                    source.uuid,
                    source.icon.clone(),
                    link.data(),
                ),
            ));
        } else if self.mob_links.remove(&(receiver, entity_id)).is_some() {
            out.push((receiver, Waypoint::untrack(source.uuid)));
        }
    }

    /// `updateConnection` for a mob source.
    fn update_mob_link(
        &mut self,
        receiver_view: &WaypointView,
        source: &WaypointView,
        entity_id: i32,
        receiver: ConnectionId,
        out: &mut Vec<(ConnectionId, Waypoint)>,
    ) {
        if !self.locator_bar {
            return;
        }
        let Some(link) = self.mob_links.get(&(receiver, entity_id)).copied() else {
            return;
        };
        if !link.is_broken(source, receiver_view) {
            if let Some(updated) = link.update(source, receiver_view) {
                self.mob_links.insert((receiver, entity_id), updated);
                out.push((
                    receiver,
                    waypoint(
                        WaypointOperation::Update,
                        source.uuid,
                        source.icon.clone(),
                        updated.data(),
                    ),
                ));
            }
        } else if let Some(fresh) = Self::make_link(source, receiver_view) {
            self.mob_links.insert((receiver, entity_id), fresh);
            out.push((
                receiver,
                waypoint(
                    WaypointOperation::Track,
                    source.uuid,
                    source.icon.clone(),
                    fresh.data(),
                ),
            ));
        } else {
            self.mob_links.remove(&(receiver, entity_id));
            out.push((receiver, Waypoint::untrack(source.uuid)));
        }
    }

    /// One tick of the mob transmitters: untrack the gone ones, then update
    /// or create each receiver's link (`updateWaypoint` and the potential
    /// receivers vanilla's manager tries on every update).
    fn update_mobs(
        &mut self,
        views: &BTreeMap<ConnectionId, WaypointView>,
        mobs: &[MobWaypointView],
        out: &mut Vec<(ConnectionId, Waypoint)>,
    ) {
        let current: BTreeMap<i32, Uuid> = mobs
            .iter()
            .map(|mob| (mob.entity_id, mob.view.uuid))
            .collect();
        let gone: Vec<(ConnectionId, i32)> = self
            .mob_links
            .keys()
            .filter(|(_, entity_id)| !current.contains_key(entity_id))
            .copied()
            .collect();
        for (receiver, entity_id) in gone {
            self.mob_links.remove(&(receiver, entity_id));
            if let Some(uuid) = self.mob_uuids.get(&entity_id) {
                out.push((receiver, Waypoint::untrack(*uuid)));
            }
        }
        self.mob_uuids
            .retain(|entity_id, _| current.contains_key(entity_id));
        self.mob_uuids
            .extend(current.iter().map(|(id, uuid)| (*id, *uuid)));
        for mob in mobs {
            let connected: Vec<ConnectionId> = self
                .mob_links
                .keys()
                .filter(|(_, id)| *id == mob.entity_id)
                .map(|(receiver, _)| *receiver)
                .collect();
            for receiver in &connected {
                if let Some(receiver_view) = views.get(receiver) {
                    self.update_mob_link(receiver_view, &mob.view, mob.entity_id, *receiver, out);
                }
            }
            for (receiver, receiver_view) in views {
                if !connected.contains(receiver) {
                    self.create_mob(receiver_view, &mob.view, mob.entity_id, *receiver, out);
                }
            }
        }
    }

    /// `/waypoint modify` on a mob: untrack every receiver's link to it,
    /// then recreate them with the new icon.
    fn remake_mobs(
        &mut self,
        views: &BTreeMap<ConnectionId, WaypointView>,
        mobs: &[MobWaypointView],
        out: &mut Vec<(ConnectionId, Waypoint)>,
    ) {
        for mob in mobs {
            let receivers: Vec<ConnectionId> = self
                .mob_links
                .keys()
                .filter(|(_, id)| *id == mob.entity_id)
                .map(|(receiver, _)| *receiver)
                .collect();
            for receiver in receivers {
                self.mob_links.remove(&(receiver, mob.entity_id));
                out.push((receiver, Waypoint::untrack(mob.view.uuid)));
            }
            for (receiver, receiver_view) in views {
                self.create_mob(receiver_view, &mob.view, mob.entity_id, *receiver, out);
            }
        }
    }
}

#[cfg(test)]
mod tests;
