//! Server-side movement handling and validation (M4 design D1, D4, D5, D18; M10 design D42):
//! move packets, teleports and their confirmation, `client_tick_end`, the `player_loaded` gate,
//! "moved too quickly", "moved wrongly", the clip-into-block rejection, the flying kick and the
//! player's server-side motion.
//!
//! It follows the behaviour of the official 26.3 `ServerGamePacketListenerImpl`
//! (`handleMovePlayer`, `handlePlayerPositionChange`, `handleAcceptTeleportPacket`,
//! `updateAwaitingTeleport`, `teleport`, `tickPlayer`) with Paper's changes where they differ:
//! the speed check uses Spigot's `moved-too-quickly-multiplier`, the "large move vectors" fix
//! and the wall-clock `allowedPlayerTicks` allowance; "moved wrongly" rejects at once (Paper's
//! fail-move event with no listener) and the clip check is Paper's `hasNewCollision` after the
//! player was placed at the target. Vanilla's own formula is noted where it differs.
//!
//! The speed check expects the player's server-side motion (`PlayerBody::motion`: knockback,
//! explosion pushes, jumps), which the server-side travel ([`physics::travel`]) evolves once
//! per tick: [`ServerState::players_server_travel`] runs it in the living phase, and a move
//! packet first catches up on the ticks it has not run (the travel needs the world, which
//! the connection tick does not see). The travel's collisions also decide "stands on
//! something", so the first move up from the ground is not counted by the flying kick.
//!
//! Each accepted move is recorded (M10 D25) for the fall check and the movement exhaustion
//! (`player/fall.rs`) and the contact pass of the living tick (`player/living.rs`). Not
//! implemented: the sneaking edge back-off (see `docs/known-differences.md`).
//!
//! M10b (design B31): a gliding player's moves are checked against 300 squared blocks a move
//! instead of 100 (`elytra_movement_check` on), never count as floating, and its server-side
//! travel glides (`fly_into_wall` included, [`ServerState::players_server_travel`]).

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use plank_data::blocks;
use plank_data::shapes::Aabb;
use plank_game::entity::EntityRef;
use plank_game::entity::physics::fluid;
use plank_game::entity::physics::shapes::CollisionContext;
use plank_game::entity::store::EntityStore;
use plank_game::fluids::state::fluid_state;
use plank_game::interaction::shoot;
use plank_game::world::{BlockWorld, PlayerFacts};
use plank_ports::ConnectionId;
use plank_protocol::packets::play::{self, PlayerPosition, SetChunkCacheCenter};
use plank_protocol::types::VarInt;
use plank_types::log_text;
use plank_types::{BlockPos, ChunkPos, GameMode, TextComponent, Vec3};
use tracing::{debug, warn};

use self::physics::{ChunkBlocks, MoveInput, TravelInput, TravelState};
use super::super::ServerState;
use super::super::chunks::ChunkManager;
use super::super::inventory::player_state;
use super::{Player, chunk_of};
use crate::ServerSettings;

mod physics;
#[cfg(test)]
mod tests_m10;

/// The translation key of every invalid-movement kick ("Invalid move player packet
/// received").
const INVALID_MOVEMENT: &str = "multiplayer.disconnect.invalid_player_movement";
/// The translation key of the flying kick ("Flying is not enabled on this server"; Paper's
/// default `messages.kick.flying-player`).
const FLYING: &str = "multiplayer.disconnect.flying";
/// The translation key of a NaN or infinite move-vehicle packet
/// (`multiplayer.disconnect.invalid_vehicle_movement`).
const INVALID_VEHICLE_MOVEMENT: &str = "multiplayer.disconnect.invalid_vehicle_movement";
/// Ticks the client has to send `player_loaded` before it counts as loaded anyway
/// (`restartClientLoadTimerAfterRespawn`).
const CLIENT_LOAD_TIMEOUT_TICKS: i32 = 60;
/// `getMaximumFlyingTicks` for the player's default gravity 0.08: `ceil(80 * max(0.08 /
/// 0.08, 1))`.
const MAX_FLYING_TICKS: i32 = 80;
/// The living flags bit of a Riptide spin (`LivingEntity.isAutoSpinAttack`: synched flag
/// bit 4): a spinning player's moves never count as floating.
const SPIN_FLAG: u8 = plank_game::interaction::shoot::SPIN_FLAG;
/// Spigot's `moved-wrongly-threshold` (vanilla's 0.0625): the squared lateral distance the
/// server's own move may fall short of the client's target.
const MOVED_WRONGLY_THRESHOLD: f64 = 0.0625;
/// At most this many missed travel ticks are caught up before a move (the motion has long
/// settled by then).
const MAX_TRAVEL_CATCH_UP: u32 = 100;
/// Squared blocks a player may move per move packet on foot (`metersPerTick`).
const METERS_PER_TICK: f32 = 100.0;
/// Squared blocks a gliding player may move per move packet (M10b B31).
const GLIDING_METERS_PER_TICK: f32 = 300.0;
/// Paper's `allowedPlayerTicks` after a pause or a teleport.
const ALLOWED_TICKS_RESET: i32 = 20;
/// The most ticks of silence the move allowance counts: 30 seconds, after which a silent client
/// has timed out anyway.
const MAX_ALLOWED_TICKS: i32 = 600;
/// How many blocks the moves of one player may sweep in one tick ([`swept_blocks`]). The moves of
/// a real client sweep some hundred each; a move past the budget is corrected.
const MAX_SWEPT_BLOCKS: f64 = 1_048_576.0;
/// Vanilla's bound on x and z move targets.
const MOVE_XZ: f64 = 3.0E7;
/// Vanilla's bound on y move targets.
const MOVE_Y: f64 = 2.0E7;

/// What a player's move collides with in its level: the blocks and the solid entities. A
/// client's move reads them only inside the box it sweeps, after [`Movement::may_sweep`].
#[derive(Clone, Copy)]
pub(in crate::game) struct MoveLevel<'a> {
    /// The level's blocks.
    pub chunks: &'a ChunkManager,
    /// The level's entities.
    pub entities: &'a EntityStore,
}

impl<'a> MoveLevel<'a> {
    #[allow(
        clippy::large_types_passed_by_value,
        reason = "the facts move into the view"
    )]
    fn blocks(self, player: Option<PlayerFacts>) -> ChunkBlocks<'a> {
        ChunkBlocks::new(self.chunks, player).with_entities(self.entities)
    }
}

/// Per-connection movement state (the movement fields of `ServerGamePacketListenerImpl`).
#[derive(Debug, Clone)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent flags of the connection"
)]
pub(super) struct Movement {
    /// Ticks of this connection (`tickCount`).
    tick_count: i32,
    /// Position at the start of the current server tick: the base of "moved too quickly".
    first_good: Vec3,
    /// Position after the last accepted move.
    last_good: Vec3,
    /// Where the last unconfirmed teleport put the player (`awaitingPositionFromClient`).
    awaiting: Option<Vec3>,
    /// The id of the last teleport sent (`awaitingTeleport`).
    awaiting_id: i32,
    /// `tick_count` at the last teleport send, or the last move while nothing was pending.
    awaiting_time: i32,
    /// Whether the last accepted move left the player floating.
    client_is_floating: bool,
    /// Consecutive ticks spent floating.
    above_ground_ticks: i32,
    /// Consecutive ticks spent floating with a controlled vehicle
    /// (`aboveGroundVehicleTickCount`).
    above_ground_vehicle_ticks: i32,
    /// Move packets that reached the speed check, ever.
    received_move_packets: i32,
    /// `received_move_packets` at the start of the current tick.
    known_move_packets: i32,
    /// A move with a position arrived since the last `client_tick_end`.
    received_position_this_tick: bool,
    /// An accepted move arrived this client tick (`receivedMovementThisTick`).
    received_movement_this_tick: bool,
    /// Ticks until the client counts as loaded without `player_loaded`.
    client_load_timer: i32,
    /// `waitingForRespawn`: dead and not respawned yet (`markClientUnloadedAfterDeath`, M10
    /// D31); the client does not count as loaded meanwhile.
    waiting_for_respawn: bool,
    /// Paper's `allowedPlayerTicks`.
    allowed_player_ticks: i32,
    /// `isChangingDimension` (M12 Q3): set by a change of level, cleared when the client
    /// confirms a teleport; the portal cooldown holds meanwhile.
    pub(super) changing_level: bool,
    /// Paper's `lastTick`: wall-clock milliseconds / 50 at the last checked move, `None` before
    /// the first one.
    last_tick: Option<i64>,
    /// The blocks the moves of this tick have swept, against [`MAX_SWEPT_BLOCKS`].
    swept_blocks: f64,
    /// The living memory beside the living state (M10 D25, D33): the body, the `set_health`
    /// memory and the accepted moves for the fall check and the contact pass
    /// (`player/living.rs`).
    pub(in crate::game) vitals: super::living::Vitals,
    /// `tickRateManager().runsNormally()` when the packet arrived (set by the packet
    /// dispatch from the world's tick state): while `/tick` freezes the game, move packets
    /// are neither counted nor speed-checked.
    pub(in crate::game) runs_normally: bool,
    /// `verticalCollisionBelow` (M10 D42): the last move with a vertical part (the client's or
    /// the server-side travel's) was stopped from below; "stands on something".
    vertical_collision_below: bool,
    /// `horizontalCollision` after the last server-side travel (a wall ends a Riptide spin).
    horizontal_collision: bool,
    /// `lastSupportedBlocksSend`: the listener tick of the last support-block resend.
    last_supported_blocks_send: i32,
    /// The ground state the server-side travel left (`onGround` between packets); `None`
    /// once a move packet set the client's.
    travel_on_ground: Option<bool>,
    /// Ticks whose server-side travel has not run yet (caught up by the next move).
    travel_due: u32,
    /// The shift key is down (crouching pose; refreshed from the tracker by
    /// [`ServerState::players_server_travel`]).
    shift_key_down: bool,
    /// Sprinting (refreshed like `shift_key_down`).
    sprinting: bool,
    /// When the last jump's sprint boost was granted (Paper's `lastJumpTime`): the boost is
    /// granted at most once per 250 ms of real time.
    last_sprint_jump: Option<Instant>,
    /// The pose (`Player.updatePlayerPose`, run by the player's entity tick:
    /// [`Player::update_pose`]); it decides the box the move checks collide.
    pose: physics::Pose,
    /// `isSwimming` (shared flag bit 4, `Entity.updateSwimming`: [`Player::update_swimming`]).
    swimming: bool,
    /// `pistonDeltas` (X, Y, Z) and `pistonDeltasGameTime`: a piston moves the player at most
    /// ±0.51 per axis per game tick.
    piston_deltas: ([f64; 3], i64),
    /// The `fly_into_wall` damage of the gliding travels not applied yet (M10b B31).
    wall_damage: Vec<f32>,
    /// `moveDist` (M10b FX2): the distance the server-side travel walked, for the step
    /// sounds.
    move_dist: f32,
    /// `nextStep`: the walked distance of the next step sound.
    next_step: f32,
    /// `crystalSoundIntensity`: the amethyst chime's rising intensity.
    crystal_sound_intensity: f32,
    /// `lastCrystalSoundPlayTick`: the tick count of the last amethyst chime.
    last_crystal_sound_play_tick: i32,
    /// The step sounds the server-side travel and the accepted moves played, not sent yet.
    step_sounds: Vec<StepSound>,
    /// The movement game events the moves posted, not handed to the level yet (the level's
    /// listener registry lives outside the read-only blocks view).
    game_events: Vec<PendingGameEvent>,
    /// The move-vehicle correction state (M11d SK-R): the vanilla `lastVehicle`,
    /// `vehicleFirstGood*`, `vehicleLastGood*` and `vehiclePositionLastResetAt`.
    vehicle: VehicleMove,
    /// `player_movement_check` (`shouldCheckPlayerMovement`): the speed check runs at all.
    pub(super) player_movement_check: bool,
    /// `elytra_movement_check`: a gliding player's speed check runs too.
    pub(super) elytra_movement_check: bool,
}

/// The move-vehicle correction state of one connection (M11d SK-R).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct VehicleMove {
    /// The last root vehicle the player controlled.
    last: Option<i32>,
    /// The vehicle position at the start of the current server tick.
    first_good: Vec3,
    /// The vehicle position after the last accepted vehicle move.
    last_good: Vec3,
    /// The tick of the last correction reset.
    reset_at: i32,
    /// Set by `tickPlayer` every tick: the next controlled move first resets
    /// `first_good`/`last_good` to the vehicle's position, so the speed check measures
    /// from the start of the current tick (vanilla's `vehicleFirstGood*` reset), never
    /// from where the ride began.
    reset_pending: bool,
    /// Whether the last accepted vehicle move left the vehicle floating
    /// (`clientVehicleIsFloating`), `controlling` whether the player controls the
    /// vehicle, and `max_flying_ticks` its `getMaximumFlyingTicks` (captured at the
    /// move, where the vehicle is reachable).
    floating: bool,
    controlling: bool,
    max_flying_ticks: i32,
}

/// A step sound of the server-side travel (`playStepSound`), heard by the other players.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(in crate::game) struct StepSound {
    /// `minecraft:sound_event` registry id.
    pub sound: u32,
    /// Where the travel's move left the player.
    pub pos: Vec3,
    /// The block's sound volume times 0.15.
    pub volume: f32,
    /// The block's sound pitch.
    pub pitch: f32,
}

/// A movement game event a move posted, waiting for the level's listener registry.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(in crate::game) struct PendingGameEvent {
    /// The event.
    pub event: plank_game::world::game_event::GameEvent,
    /// Where it happened (the player's feet after the move).
    pub origin: Vec3,
    /// Its cause and the affected block state.
    pub context: plank_game::world::game_event::GameEventContext,
}

impl Movement {
    /// State for a player just placed at `pos`.
    pub fn new(pos: Vec3) -> Self {
        Self {
            tick_count: 0,
            first_good: pos,
            last_good: pos,
            awaiting: None,
            awaiting_id: 0,
            awaiting_time: 0,
            client_is_floating: false,
            above_ground_ticks: 0,
            above_ground_vehicle_ticks: 0,
            received_move_packets: 0,
            known_move_packets: 0,
            received_position_this_tick: false,
            received_movement_this_tick: false,
            client_load_timer: CLIENT_LOAD_TIMEOUT_TICKS,
            waiting_for_respawn: false,
            allowed_player_ticks: ALLOWED_TICKS_RESET,
            changing_level: false,
            // Spigot starts `lastTick` at a tick count that is tiny next to wall-clock
            // milliseconds / 50, which gives the first checked move an allowance without an
            // end. Plank starts with the allowance of a client that just stood still.
            last_tick: None,
            swept_blocks: 0.0,
            vitals: super::living::Vitals::default(),
            runs_normally: true,
            vertical_collision_below: false,
            horizontal_collision: false,
            last_supported_blocks_send: 0,
            travel_on_ground: None,
            travel_due: 0,
            shift_key_down: false,
            sprinting: false,
            last_sprint_jump: None,
            pose: physics::Pose::Standing,
            swimming: false,
            piston_deltas: ([0.0; 3], i64::MIN),
            wall_damage: Vec::new(),
            move_dist: 0.0,
            next_step: 1.0,
            crystal_sound_intensity: 0.0,
            last_crystal_sound_play_tick: 0,
            step_sounds: Vec::new(),
            game_events: Vec::new(),
            vehicle: VehicleMove::default(),
            player_movement_check: true,
            elytra_movement_check: true,
        }
    }

    /// Paper's sprint-jump interval: the stamp is set only when a jump's boost is granted,
    /// i.e. when more than 250 ms of real time passed since the stamp (a jump inside the
    /// interval leaves the stamp alone, sprinting or not). Returns whether this jump's
    /// boost is granted.
    fn take_sprint_jump_boost(&mut self, now: Instant) -> bool {
        const MIN_INTERVAL: Duration = Duration::from_millis(250);
        let allowed = self.last_sprint_jump.is_none_or(|stamp| {
            now.checked_duration_since(stamp)
                .is_none_or(|elapsed| elapsed > MIN_INTERVAL)
        });
        if allowed {
            self.last_sprint_jump = Some(now);
        }
        allowed
    }

    /// The player is not judged floating until its next accepted move.
    pub(super) fn stop_floating(&mut self) {
        self.client_is_floating = false;
        self.above_ground_ticks = 0;
    }

    /// `hasClientLoaded`: `player_loaded` arrived or 60 ticks passed, and the player is not
    /// waiting to respawn.
    pub(super) fn has_client_loaded(&self) -> bool {
        !self.waiting_for_respawn && self.client_load_timer <= 0
    }

    /// `markClientUnloadedAfterDeath` (M10 D31).
    pub(super) fn mark_unloaded_after_death(&mut self) {
        self.waiting_for_respawn = true;
    }

    /// `restartClientLoadTimerAfterRespawn` (M10 D32): the load window starts again (60 ticks
    /// or `player_loaded`).
    pub(super) fn restart_load_timer_after_respawn(&mut self) {
        self.waiting_for_respawn = false;
        self.client_load_timer = CLIENT_LOAD_TIMEOUT_TICKS;
    }

    /// Paper's per-move allowance bookkeeping: counts this move packet and returns the packet
    /// count since the start of the tick that the speed check uses. `wall_ticks` is the wall
    /// clock in milliseconds / 50; `changed` whether the move rotates or moves the player.
    fn count_move_packet(&mut self, wall_ticks: i64, changed: bool) -> i32 {
        self.received_move_packets = self.received_move_packets.wrapping_add(1);
        let mut delta_packets = self
            .received_move_packets
            .wrapping_sub(self.known_move_packets);
        // The time since the last checked move, never more than a client may stay silent.
        let elapsed = self
            .last_tick
            .replace(wall_ticks)
            .map_or(0, |last| wall_ticks.saturating_sub(last))
            .clamp(0, i64::from(MAX_ALLOWED_TICKS));
        self.allowed_player_ticks = self
            .allowed_player_ticks
            .saturating_add(i32::try_from(elapsed).unwrap_or(MAX_ALLOWED_TICKS))
            .clamp(1, MAX_ALLOWED_TICKS);
        // Vanilla: `deltaPackets > 5`.
        if delta_packets > self.allowed_player_ticks.max(5) {
            debug!("sending move packets too frequently ({delta_packets} packets since last tick)");
            delta_packets = 1;
        }
        if changed {
            self.allowed_player_ticks -= 1;
        } else {
            self.allowed_player_ticks = ALLOWED_TICKS_RESET;
        }
        delta_packets
    }

    /// Starts a tick's sweep budget. A frozen game needs this too: its players still move.
    pub(super) fn start_sweep_budget(&mut self) {
        self.swept_blocks = 0.0;
    }

    /// Counts a move by `delta` in a level `height` blocks high against the tick's sweep budget:
    /// whether the move may run. The collision pass of a move reads every block of the box it
    /// sweeps, on the game thread, so this holds in the states without a speed check too.
    fn may_sweep(&mut self, delta: Vec3, height: i32) -> bool {
        let swept = self.swept_blocks + swept_blocks(delta, height);
        if swept > MAX_SWEPT_BLOCKS {
            // A refused move reads nothing: what is left still pays for its confirmation.
            return false;
        }
        self.swept_blocks = swept;
        true
    }
}

impl Player {
    // -----------------------------------------------------------------------------------------
    // Movement: packets
    // -----------------------------------------------------------------------------------------

    /// `handleMovePlayer`. Absent fields are `None`; `flags` holds on-ground and horizontal
    /// collision.
    pub(super) fn handle_move(
        &mut self,
        pos: Option<Vec3>,
        rot: Option<(f32, f32)>,
        flags: u8,
        level: MoveLevel<'_>,
        settings: &ServerSettings,
    ) {
        // Absent values are checked as 0, so rotation-only packets check only rotation.
        let checked = pos.unwrap_or(Vec3::ZERO);
        let (checked_yaw, checked_pitch) = rot.unwrap_or((0.0, 0.0));
        if contains_invalid_values(checked, checked_yaw, checked_pitch) {
            self.kick_invalid_movement();
            return;
        }
        if pos.is_some() {
            if self.movement.received_position_this_tick {
                self.kick_invalid_movement();
                return;
            }
            self.movement.received_position_this_tick = true;
        }
        // M12 Q3: a player watching the end credits does not move, nor does one whose exit
        // from the end waits for chunks. Paper's immobile (dead or sleeping) player does not
        // either: its packets change neither the position nor the rotation.
        if self.awaiting_exit() || player_state(self).immobile {
            return;
        }
        if self.movement.tick_count == 0 {
            self.reset_position();
        }
        if !self.movement.has_client_loaded() {
            return;
        }
        let (yaw, pitch) = rot.unwrap_or((self.yaw, self.pitch));
        if self.update_awaiting_teleport() {
            self.snap_rotation(wrap_degrees(yaw), wrap_degrees(pitch));
            return;
        }
        let on_ground = flags & play::move_flags::ON_GROUND != 0;
        self.position_change(
            pos.unwrap_or(self.pos),
            yaw,
            pitch,
            on_ground,
            level,
            settings,
        );
    }

    /// `handleAcceptTeleportPacket`: a stale id is ignored; a confirmation with nothing
    /// pending or with invalid values kicks; otherwise the player is placed where the
    /// teleport put them and the echoed position is validated like a move.
    ///
    /// The echo is validated "not on the ground" (`false, false`), as official: the
    /// next server tick's travel (gravity against the blocks below) puts a player
    /// standing on a block back on the ground before anything else happens, so
    /// digging right after a teleport goes at ground speed (spike S3).
    pub(super) fn handle_accept_teleport(
        &mut self,
        packet: &play::AcceptTeleportation,
        level: MoveLevel<'_>,
        settings: &ServerSettings,
    ) {
        if packet.teleport_id.0 != self.movement.awaiting_id {
            return;
        }
        let echoed = Vec3::new(packet.x, packet.y, packet.z);
        let Some(awaiting) = self.movement.awaiting else {
            self.kick_invalid_movement();
            return;
        };
        if contains_invalid_values(echoed, packet.yaw, packet.pitch) {
            self.kick_invalid_movement();
            return;
        }
        self.set_pos(clamp_horizontal(awaiting));
        self.movement.last_good = awaiting;
        // `hasChangedDimension`.
        self.movement.changing_level = false;
        self.movement.awaiting = None;
        self.position_change(echoed, packet.yaw, packet.pitch, false, level, settings);
    }

    /// `handleClientTickEnd`.
    pub(super) fn handle_client_tick_end(&mut self) {
        // A client tick without an accepted move leaves no known movement (the spear's speed).
        if !self.movement.received_movement_this_tick {
            self.movement.vitals.known_movement = Vec3::ZERO;
        }
        self.movement.received_movement_this_tick = false;
        self.movement.received_position_this_tick = false;
    }

    /// `handlePlayerKnownMovement`: the idle clock (`resetLastActionTime`) resets on a client
    /// move whose displacement is longer than 1e-5; a tick end alone never does.
    fn reset_action_for_movement(&mut self, movement: Vec3) {
        let length_sqr =
            movement.x * movement.x + movement.y * movement.y + movement.z * movement.z;
        if length_sqr > 1.0e-5 {
            self.reset_last_action(crate::game::now_ms());
        }
    }

    /// `handleAcceptPlayerLoad`.
    pub(super) fn handle_player_loaded(&mut self) {
        self.movement.client_load_timer = 0;
    }

    /// `handlePlayerAbilities`: the client may only start flying when it may fly.
    pub(super) fn handle_player_abilities(&mut self, packet: &play::ServerboundPlayerAbilities) {
        self.abilities.flying = packet.is_flying() && self.abilities.may_fly;
    }

    /// `forceSendPlayerSupportBlocks`: when the client claims ground but the server
    /// knows nothing is below, resend the blocks just below the feet (the four box
    /// corners, distinct) and their block-entity data, at most once per 200 ticks.
    /// Corners in chunks Plank has not loaded are skipped (Plank never loads a chunk
    /// on the spot, like the rest of its movement reads).
    #[allow(clippy::cast_possible_truncation, reason = "block coordinates fit i32")]
    fn force_send_player_support_blocks(&mut self, chunks: &ChunkManager, at: Vec3) {
        if self.movement.tick_count < self.movement.last_supported_blocks_send + 200 {
            return;
        }
        self.movement.last_supported_blocks_send = self.movement.tick_count;
        let bbox = self.pose_box(at);
        let below = bbox[1] - 1.0e-5;
        let corner = |x: f64, z: f64| {
            BlockPos::new(x.floor() as i32, below.floor() as i32, z.floor() as i32)
        };
        let mut sent: Vec<BlockPos> = Vec::new();
        for pos in [
            corner(bbox[0], bbox[2]),
            corner(bbox[3], bbox[2]),
            corner(bbox[0], bbox[5]),
            corner(bbox[3], bbox[5]),
        ] {
            if sent.contains(&pos) {
                continue;
            }
            sent.push(pos);
            let Some(chunk) = chunks.get(pos.chunk()) else {
                continue;
            };
            let local = |v: i32| usize::try_from(v.rem_euclid(16)).unwrap_or(16);
            let state = chunk.block(local(pos.x), pos.y, local(pos.z));
            self.send(&play::BlockUpdate {
                pos,
                state: VarInt(i32::from(state)),
            });
            if let Some(packet) = super::super::broadcast::block_entity_packet(chunk, pos, state) {
                self.send(&packet);
            }
        }
    }

    /// `handlePlayerPositionChange`: a passenger's position packets only snap the
    /// rotation (Paper also resets the packet allowance); the rider follows the
    /// vehicle. Sleeping players never reach here (`handle_move` returns first).
    #[allow(clippy::too_many_lines, reason = "vanilla's handler, step by step")]
    fn position_change(
        &mut self,
        requested: Vec3,
        requested_yaw: f32,
        requested_pitch: f32,
        on_ground: bool,
        level: MoveLevel<'_>,
        settings: &ServerSettings,
    ) {
        let chunks = level.chunks;
        // The server-side travel of the ticks since the last move (D42).
        self.catch_up_travel(level);
        let target = Vec3::new(
            requested.x.clamp(-MOVE_XZ, MOVE_XZ),
            requested.y.clamp(-MOVE_Y, MOVE_Y),
            requested.z.clamp(-MOVE_XZ, MOVE_XZ),
        );
        let target_yaw = wrap_degrees(requested_yaw);
        let target_pitch = wrap_degrees(requested_pitch);
        if self.vehicle.is_some() {
            self.snap_rotation(target_yaw, target_pitch);
            self.movement.allowed_player_ticks = ALLOWED_TICKS_RESET;
            self.update_chunk_center(settings);
            return;
        }
        let start = self.pos;
        let first_good = self.movement.first_good;
        let (dx, dy, dz) = (
            target.x - first_good.x,
            target.y - first_good.y,
            target.z - first_good.z,
        );
        // `getDeltaMovement().lengthSqr()`: knockback, explosions and jumps widen the check.
        let motion = self.movement.vitals.body.motion;
        let expected = motion.x * motion.x + motion.y * motion.y + motion.z * motion.z;
        // Paper: "fix large move vectors" also measures from the current and the last good
        // position (vanilla only uses the distance from `first_good`).
        let moved = target
            .distance_squared(first_good)
            .max(target.distance_squared(start) - 1.0)
            .max(target.distance_squared(self.movement.last_good) - 1.0);

        // `tickRateManager().runsNormally()`: while `/tick` freezes the game, moves are
        // neither counted nor speed-checked.
        if self.movement.runs_normally {
            #[allow(clippy::float_cmp, reason = "Java compares the rotations exactly")]
            let changed = self.yaw != target_yaw || self.pitch != target_pitch || moved > 0.0;
            let delta_packets = self.movement.count_move_packet(wall_ticks(), changed);
            let speed = if self.abilities.flying {
                self.abilities.fly_speed * 20.0
            } else {
                self.abilities.walk_speed * 10.0
            };
            // `shouldCheckPlayerMovement`: `player_movement_check`, and for a gliding player
            // `elytra_movement_check` too. Plank has no singleplayer owner and no dimension
            // change here.
            let check = self.movement.player_movement_check
                && (!self.living.fall_flying || self.movement.elytra_movement_check);
            let meters_per_tick = if self.living.fall_flying {
                GLIDING_METERS_PER_TICK
            } else {
                METERS_PER_TICK
            };
            if check
                && moved_too_quickly(
                    moved - expected,
                    delta_packets,
                    f64::from(speed),
                    settings.moved_too_quickly_multiplier,
                    meters_per_tick,
                )
            {
                warn!(
                    "{}",
                    too_quickly_message(&log_text(&self.profile.name), dx, dy, dz)
                );
                self.teleport_to(self.pos, self.yaw, self.pitch);
                return;
            }
        }

        // The server's own move of the player's box with the client's delta (D42).
        let last_good = self.movement.last_good;
        let delta = Vec3::new(
            target.x - last_good.x,
            target.y - last_good.y,
            target.z - last_good.z,
        );
        if !self.movement.may_sweep(delta, chunks.dimension().height) {
            warn!(
                "{}",
                too_quickly_message(&log_text(&self.profile.name), dx, dy, dz)
            );
            self.teleport_to(self.pos, self.yaw, self.pitch);
            return;
        }
        let server_on_ground = self.movement.travel_on_ground.unwrap_or(self.on_ground);
        // `jumpFromGround` when leaving the ground upwards. Its statistic and exhaustion
        // (`ServerPlayer.jumpFromGround`) are applied with the move's record.
        let jumped = server_on_ground && !on_ground && delta.y > 0.0;
        if jumped {
            self.jump_from_ground(chunks);
        }
        let stands_on_something = self.movement.vertical_collision_below;
        // 26.3 resends before the move (the box where the move starts); 26.4 resends
        // after it (below, at the moved-to box).
        let version_26_4 = plank_data::game_data::current() == plank_data::GameVersion::V26_4;
        if !version_26_4 && on_ground && !stands_on_something {
            self.force_send_player_support_blocks(chunks, start);
        }
        let world = level.blocks(None);
        let old_box = self.pose_box(start);
        let context = self.collision_context(start);
        let move_input = self.move_input();
        let body = &mut self.movement.vitals.body;
        let result = physics::entity_move(
            &world,
            &context,
            &old_box,
            delta,
            &move_input,
            server_on_ground,
            &mut body.motion,
            &mut body.stuck_speed,
        );
        self.movement.vertical_collision_below = result.below(stands_on_something);
        // M10b FX2: the move's step sounds (`Entity.move` of `MoverType.PLAYER`), with the
        // ground state the move itself leaves. A move without a vertical part keeps the
        // server's own ground state, the one the last server-side travel left (a player is
        // client authoritative, so `Entity.move` only updates `onGround` when it moves
        // vertically): a still client's position reminder while a knockback carries the
        // player through the air plays no step, the client's ground flag only arrives after
        // the move (`setOnGroundWithMovement` in `handleMovePlayer`).
        if !self.is_spectator() {
            let move_ground = result.vertical.map_or(server_on_ground, |(_, below)| below);
            self.movement_emission(&world, start, result.movement, move_ground, None);
        }
        // Paper (SPIGOT-5810): the move's ground state is replaced by the client's.
        self.movement.travel_on_ground = None;
        self.on_ground = on_ground;
        let moved_to = Vec3::new(
            start.x + result.movement.x,
            start.y + result.movement.y,
            start.z + result.movement.z,
        );
        if version_26_4 && on_ground && !stands_on_something {
            self.force_send_player_support_blocks(chunks, moved_to);
        }
        if result.bounced {
            self.queue_game_event(
                plank_game::world::game_event::GameEvent::BOUNCE,
                moved_to,
                None,
            );
        }
        // Paper's guess at whether the move collided.
        #[allow(clippy::float_cmp, reason = "Paper compares exactly")]
        let did_collide = moved_to != target;
        // "Moved wrongly": vanilla's `yDist > -0.5 || yDist < 0.5` always holds, so only the
        // lateral shortfall counts.
        let (wrong_x, wrong_z) = (target.x - moved_to.x, target.z - moved_to.z);
        let wrongly = wrong_x * wrong_x + wrong_z * wrong_z;
        // `!isInPostImpulseGraceTime`: within the grace after a wind charge, a mace
        // smash or a short impulse (Lunge, Wind Burst) a replay mismatch is accepted.
        let moved_wrongly = wrongly > MOVED_WRONGLY_THRESHOLD
            && self.game_mode != GameMode::Creative
            && self.game_mode != GameMode::Spectator
            && self.living.impulse.grace <= 0;
        if moved_wrongly {
            warn!("{} moved wrongly!", log_text(&self.profile.name));
        }
        // Paper's `hasNewCollision` after placing the player at the target: a spectator
        // (`noPhysics`) or a sleeping player is never refused, and a wrong move is
        // refused outright — Paper removed vanilla's escape for a box that already
        // collided where it started.
        let no_physics = self.game_mode == GameMode::Spectator;
        let sleeping = self.sleeping.is_some();
        let mut allowed = no_physics || sleeping || !moved_wrongly;
        if !no_physics && !sleeping && allowed {
            let new_box = self.pose_box(target);
            #[allow(clippy::float_cmp, reason = "Paper compares the boxes exactly")]
            let box_changed = old_box != new_box;
            if did_collide || box_changed {
                let context = self.collision_context(target);
                allowed = !physics::has_new_collision(&world, &context, &old_box, &new_box);
            }
        }
        if !allowed {
            // `internalTeleport` back to the start, then `doCheckFallDamage` of no movement;
            // the move's contact record is dropped (`removeLatestMovementRecording`).
            self.teleport_to(start, target_yaw, target_pitch);
            self.movement
                .vitals
                .fall_moves
                .push((start, self.pos, jumped, on_ground, false));
            return;
        }

        // The move is accepted.
        let dy_from_last_good = delta.y;
        self.set_pos(target);
        self.snap_rotation(target_yaw, target_pitch); // M12 SP: vanilla's block reads load (or generate) the chunk under the player, so its
        // check always sees real terrain. Plank cannot load on the spot: a move into a chunk
        // that is not loaded yet (a level change or a teleport into ungenerated terrain, the
        // client still on its loading screen) is not judged floating until the client moves
        // there again with the chunk loaded. Paper skips unloaded blocks and judges the rest.
        self.movement.client_is_floating = dy_from_last_good >= -0.03125
            && !stands_on_something
            && self.game_mode != GameMode::Spectator
            && !settings.allow_flight
            && !self.abilities.may_fly
            && !self.has_effect("minecraft:levitation")
            && !self.living.fall_flying
            && self.living.spin_attack_ticks <= 0
            && self.living.use_state.flags & SPIN_FLAG == 0
            && chunks.get(feet_chunk(target)).is_some()
            && no_blocks_around(chunks, &self.pose_box(target));
        // M10 D25: the accepted move's segment, for the fall check and the contact pass.
        self.movement
            .vitals
            .record_move(start, self.pos, jumped, on_ground, delta.y > 0.0);
        // `handlePlayerKnownMovement(clientDeltaMovement)` after the accepted move: a real
        // displacement resets the idle clock.
        self.reset_action_for_movement(Vec3::new(
            self.pos.x - start.x,
            self.pos.y - start.y,
            self.pos.z - start.z,
        ));
        self.movement.received_movement_this_tick = true;
        self.update_chunk_center(settings);
        self.movement.last_good = self.pos;
    }

    /// `updateAwaitingTeleport`: whether a teleport is pending. Vanilla sends a pending
    /// teleport again (with a new id) when a move arrives more than 20 ticks after the last
    /// send; Paper disables that re-send (patch 0026: it breaks clients with more than one
    /// second of round-trip time), so a pending teleport waits for its confirmation.
    fn update_awaiting_teleport(&mut self) -> bool {
        if self.movement.awaiting.is_none() {
            self.movement.awaiting_time = self.movement.tick_count;
            return false;
        }
        self.movement.allowed_player_ticks = ALLOWED_TICKS_RESET;
        true
    }

    /// `Entity.forceSetRotation` (the `/rotate` command): sets the yaw and pitch (the
    /// caller sends the `player_rotation` packet with the original relative flags).
    pub(in crate::game) fn force_set_rotation(&mut self, yaw: f32, pitch: f32) {
        self.yaw = yaw;
        self.pitch = pitch;
    }

    /// `teleport(x, y, z, yRot, xRot)`: places the player, remembers the position until the
    /// client confirms it and sends `player_position` with the next id, no delta and no
    /// relative flags.
    pub(super) fn teleport_to(&mut self, pos: Vec3, yaw: f32, pitch: f32) {
        self.movement.awaiting_time = self.movement.tick_count;
        // Ids start at 1; vanilla wraps to 0 instead of sending `i32::MAX`.
        self.movement.awaiting_id = self.movement.awaiting_id.wrapping_add(1);
        if self.movement.awaiting_id == i32::MAX {
            self.movement.awaiting_id = 0;
        }
        self.set_pos(pos);
        self.yaw = yaw;
        if pitch.is_finite() {
            self.pitch = (pitch % 360.0).clamp(-90.0, 90.0);
        }
        self.movement.awaiting = Some(self.pos);
        self.send(&PlayerPosition {
            teleport_id: VarInt(self.movement.awaiting_id),
            x: pos.x,
            y: pos.y,
            z: pos.z,
            delta_x: 0.0,
            delta_y: 0.0,
            delta_z: 0.0,
            yaw,
            pitch,
            relative: 0,
        });
    }

    /// A command teleport in the player's level (`TeleportCommand.performTeleport` →
    /// `ServerPlayer.teleportTo` → `ServerGamePacketListenerImpl.teleport(destination,
    /// relatives)`): `change` and the angles are absolute values or, for the axes in
    /// `relatives` ([`play::relative`] bits), offsets from the current ones. The player is
    /// placed at once (`PositionMoveRotation.calculateAbsolute`; Plank has no velocity, so the
    /// delta is zero), the position awaits the client's confirmation, `player_position` is sent
    /// with the next id, the speed check restarts from here (`resetPosition`), the flying
    /// counter is reset (`resetFlyingTicks`) and the player is on the ground (`setOnGround`).
    pub(in crate::game) fn command_teleport(
        &mut self,
        change: Vec3,
        yaw: f32,
        pitch: f32,
        relatives: i32,
    ) {
        self.teleport_to_destination(change, Vec3::new(0.0, 0.0, 0.0), yaw, pitch, relatives);
        self.reset_flying_ticks();
        self.on_ground = true;
        self.movement.travel_on_ground = None;
    }

    /// `resetFlyingTicks`: the floating counter restarts (the floating flag itself is only
    /// recomputed by the next accepted move). `ServerPlayer.teleportTo` calls it on success;
    /// a plain `connection.teleport` (a portal, a pearl) does not.
    pub(super) fn reset_flying_ticks(&mut self) {
        self.movement.above_ground_ticks = 0;
    }

    /// `ServerGamePacketListenerImpl.teleport(destination, relatives)` then `resetPosition`
    /// (M12: also the arrival of a level change): `change` and the angles are absolute values
    /// or, for the axes in `relatives`, offsets from the current ones; `motion` is the
    /// destination's delta, sent as it is.
    pub(in crate::game) fn teleport_to_destination(
        &mut self,
        change: Vec3,
        motion: Vec3,
        yaw: f32,
        pitch: f32,
        relatives: i32,
    ) {
        use play::relative;
        let has = |flag: i32| relatives & flag != 0;
        let offset = |flag: i32, value: f64| if has(flag) { value } else { 0.0 };
        self.movement.awaiting_time = self.movement.tick_count;
        self.movement.awaiting_id = self.movement.awaiting_id.wrapping_add(1);
        if self.movement.awaiting_id == i32::MAX {
            self.movement.awaiting_id = 0;
        }
        let target = Vec3::new(
            offset(relative::X, self.pos.x) + change.x,
            offset(relative::Y, self.pos.y) + change.y,
            offset(relative::Z, self.pos.z) + change.z,
        );
        let base_yaw = if has(relative::Y_ROT) { self.yaw } else { 0.0 };
        let base_pitch = if has(relative::X_ROT) {
            self.pitch
        } else {
            0.0
        };
        let new_yaw = base_yaw + yaw;
        let new_pitch = (base_pitch + pitch).clamp(-90.0, 90.0);
        self.pos = target;
        // `setYRot` / `setXRot`: non-finite values are discarded; the pitch is clamped again.
        if new_yaw.is_finite() {
            self.yaw = new_yaw;
        }
        if new_pitch.is_finite() {
            self.pitch = (new_pitch % 360.0).clamp(-90.0, 90.0);
        }
        self.movement.awaiting = Some(self.pos);
        self.send(&PlayerPosition {
            teleport_id: VarInt(self.movement.awaiting_id),
            x: change.x,
            y: change.y,
            z: change.z,
            delta_x: motion.x,
            delta_y: motion.y,
            delta_z: motion.z,
            yaw,
            pitch,
            relative: relatives,
        });
        self.reset_position();
    }

    /// `Entity.lookAt(anchor, target)`: turns the player towards `target` from its feet or
    /// eyes (`eye_height` above the feet). Plank uses the exact `atan2` where vanilla uses
    /// `Mth.atan2`'s table approximation (differences far below the wire's 1/256 turn).
    pub(in crate::game) fn turn_towards(&mut self, eye_height: f64, target: Vec3) {
        let from_y = self.pos.y + eye_height;
        let (dx, dy, dz) = (
            target.x - self.pos.x,
            target.y - from_y,
            target.z - self.pos.z,
        );
        let horizontal = (dx * dx + dz * dz).sqrt();
        // Vanilla computes in double and narrows to float before wrapping.
        #[allow(clippy::cast_possible_truncation)]
        let pitch = wrap_degrees(-(dy.atan2(horizontal) * 180.0 / std::f64::consts::PI) as f32);
        #[allow(clippy::cast_possible_truncation)]
        let yaw = wrap_degrees((dz.atan2(dx) * 180.0 / std::f64::consts::PI) as f32 - 90.0);
        if pitch.is_finite() {
            self.pitch = (pitch % 360.0).clamp(-90.0, 90.0);
        }
        if yaw.is_finite() {
            self.yaw = yaw;
        }
    }

    // -----------------------------------------------------------------------------------------
    // Movement: tick
    // -----------------------------------------------------------------------------------------

    /// The movement part of `tickPlayer` (and `tickClientLoadTimeout`), run once per tick
    /// after the packets of the previous tick. Returns whether the player was kicked. The
    /// tick's server-side travel is due from here on ([`Player::server_travel`]).
    pub(super) fn tick_movement(&mut self) -> bool {
        self.reset_position();
        // `tickPlayer` also resets the vehicle's good positions every tick while the
        // player controls them; the reset lands on the next vehicle move (the vehicle
        // itself is only reachable there). A player riding nothing forgets the vehicle.
        self.movement.vehicle.reset_pending = true;
        if self.vehicle.is_none() {
            self.movement.vehicle.last = None;
        }
        if self.movement.client_load_timer > 0 {
            self.movement.client_load_timer -= 1;
        }
        self.movement.tick_count = self.movement.tick_count.wrapping_add(1);
        self.movement.known_move_packets = self.movement.received_move_packets;
        self.movement.travel_due = (self.movement.travel_due + 1).min(MAX_TRAVEL_CATCH_UP);
        // `tickPlayer`: dead players, sleeping ones and passengers are not counted
        // (`isDeadOrDying`, `isSleeping`, `isPassenger`), and the flag clears in every
        // other case.
        if self.movement.client_is_floating
            && self.sleeping.is_none()
            && self.vehicle.is_none()
            && !self.living.is_dead_or_dying()
        {
            self.movement.above_ground_ticks += 1;
            if self.movement.above_ground_ticks > self.max_flying_ticks() {
                warn!(
                    "{} was kicked for floating too long!",
                    log_text(&self.profile.name)
                );
                self.kick(TextComponent::translatable(FLYING, vec![]));
                return true;
            }
        } else {
            self.movement.client_is_floating = false;
            self.movement.above_ground_ticks = 0;
        }
        // `tickPlayer`'s vehicle half: while the player controls its root vehicle, a
        // floating vehicle counts up to its own maximum; otherwise the vehicle is
        // forgotten (`lastVehicle` null) and the counters clear.
        if self.vehicle.is_some()
            && self.movement.vehicle.last.is_some()
            && self.movement.vehicle.controlling
        {
            if self.movement.vehicle.floating {
                self.movement.above_ground_vehicle_ticks += 1;
                if self.movement.above_ground_vehicle_ticks > self.movement.vehicle.max_flying_ticks
                {
                    warn!(
                        "{} was kicked for floating a vehicle too long!",
                        log_text(&self.profile.name)
                    );
                    self.kick(TextComponent::translatable(FLYING, vec![]));
                    return true;
                }
            } else {
                self.movement.vehicle.floating = false;
                self.movement.above_ground_vehicle_ticks = 0;
            }
        } else {
            self.movement.vehicle.floating = false;
            self.movement.above_ground_vehicle_ticks = 0;
            self.movement.vehicle.last = None;
        }
        false
    }

    /// `getMaximumFlyingTicks` of the player.
    fn max_flying_ticks(&self) -> i32 {
        maximum_flying_ticks(self.gravity())
    }

    // -----------------------------------------------------------------------------------------
    // Movement: server-side physics (M10 D42)
    // -----------------------------------------------------------------------------------------

    /// One tick of the server-side travel (`aiStep`'s `travel` with no input): the motion
    /// evolves and "stands on something" follows the travel's collisions. Marks the tick's
    /// travel as done; [`ServerState::players_server_travel`] calls it once per tick.
    pub(in crate::game) fn server_travel(&mut self, level: MoveLevel<'_>) -> Vec3 {
        self.movement.travel_due = 0;
        self.travel_once(level, true)
    }

    /// The ground state the player facts carry: the server travel's result between
    /// packets (vanilla's one `onGround` field, set by travel collisions alike),
    /// else the client flag.
    pub(in crate::game) fn facts_on_ground(&self) -> bool {
        self.movement.travel_on_ground.unwrap_or(self.on_ground)
    }

    /// Runs the travel of the ticks that have not run it yet (at most
    /// [`MAX_TRAVEL_CATCH_UP`]), from the current position.
    fn catch_up_travel(&mut self, level: MoveLevel<'_>) {
        let due = std::mem::take(&mut self.movement.travel_due);
        for _ in 0..due {
            self.travel_once(level, false);
        }
    }

    /// One travel tick. Vanilla's `doTick` moves the player with the motion and snaps it back
    /// to the last accepted position afterwards (`tickPlayer`): the position stays, but the
    /// move's step sounds (`emit`) are played where the move ended (M10b FX2).
    fn travel_once(&mut self, level: MoveLevel<'_>, emit: bool) -> Vec3 {
        // `Player.tick`: a spectator is not on the ground when its tick starts, and a move
        // with no physics never puts it there. A passenger's flag is cleared by `ride_tick`.
        if self.is_spectator() {
            self.on_ground = false;
            self.movement.travel_on_ground = None;
        }
        // `LivingEntity.aiStep` before the travel: a player's lateral motion under 0.003
        // (squared length under 9e-6) and a vertical one under 0.003 become 0 (M10b FX2).
        let body = &mut self.movement.vitals.body;
        let mut motion = body.motion;
        if motion.x * motion.x + motion.z * motion.z < 9.0e-6 {
            motion.x = 0.0;
            motion.z = 0.0;
        }
        if motion.y.abs() < 0.003 {
            motion.y = 0.0;
        }
        body.motion = motion;
        let pos = self.pos;
        let facts = self.movement_facts(pos);
        let mut world = level.blocks(Some(facts));
        let fluids = physics::fluid_heights(&mut world, self.entity_id());
        let attribute = |name: &str| self.living.attributes.value(name);
        let input = TravelInput {
            pos,
            aabb: self.pose_box(pos),
            context: self.collision_context(pos),
            move_input: self.move_input(),
            gravity: self.gravity(),
            slow_falling: self.has_effect("minecraft:slow_falling"),
            levitation: self.effect_amplifier("minecraft:levitation"),
            dolphins_grace: self.has_effect("minecraft:dolphins_grace"),
            flying: self.abilities.flying,
            sprinting: self.movement.sprinting,
            shift_key_down: self.movement.shift_key_down,
            walks_on_powder_snow: self.walks_on_powder_snow(),
            was_in_powder_snow: self.movement.vitals.body.was_in_powder_snow,
            friction_modifier: attribute("minecraft:friction_modifier"),
            air_drag_modifier: attribute("minecraft:air_drag_modifier"),
            water_movement_efficiency: attribute("minecraft:water_movement_efficiency"),
            fluids,
            fall_flying: self.living.fall_flying,
            yaw: self.yaw,
            pitch: self.pitch,
        };
        let body = &self.movement.vitals.body;
        let mut state = TravelState {
            motion: body.motion,
            stuck: body.stuck_speed,
            on_ground: self.movement.travel_on_ground.unwrap_or(self.on_ground),
            below: self.movement.vertical_collision_below,
            wall_damage: None,
            stop_fall_flying: false,
            moved: Vec3::ZERO,
            emission_motion: Vec3::ZERO,
            ..TravelState::default()
        };
        // `handleOnClimbable`: the travel on a climbable block resets the fall distance.
        let fall_reset = physics::travel(&world, &input, &mut state);
        if emit && !self.is_spectator() {
            self.movement_emission(
                &world,
                pos,
                state.moved,
                state.on_ground,
                input.fluids.in_water.then_some(state.emission_motion),
            );
        }
        let moved_to = Vec3::new(
            pos.x + state.moved.x,
            pos.y + state.moved.y,
            pos.z + state.moved.z,
        );
        if state.bounced {
            self.queue_game_event(
                plank_game::world::game_event::GameEvent::BOUNCE,
                moved_to,
                None,
            );
        }
        if fall_reset {
            self.living.fall_distance = 0.0;
        }
        if state.stop_fall_flying {
            self.living.fall_flying = false;
        }
        if let Some(damage) = state.wall_damage {
            self.movement.wall_damage.push(damage);
        }
        let body = &mut self.movement.vitals.body;
        body.motion = state.motion;
        body.stuck_speed = state.stuck;
        self.movement.travel_on_ground = Some(state.on_ground);
        self.movement.vertical_collision_below = state.below;
        self.movement.horizontal_collision = state.horizontal;
        moved_to
    }

    /// `Entity.applyMovementEmissionAndPlaySound` after the move from `start` by `moved`
    /// (M10b FX2, M11c2 GE): the walked distance grows by 0.6 times the lateral distance (the
    /// whole distance on a climbable block); past the next step, on a block that is not air,
    /// the block under the feet gives its step sound and `step`; the next step comes one block
    /// of walking later. In water, a step past the next one plays `entity.player.swim` (also
    /// when it made a block step) and posts `swim` only when it made none (M10b FX4). No
    /// emission at all while flying or sneaking on the ground (`Player.getMovementEmission`),
    /// and a swimming player makes no step. A step on a crystal sound block also chimes.
    /// `swim_motion` is the motion after a travel's move in water.
    #[allow(
        clippy::too_many_lines,
        reason = "vanilla's emission method, step by step"
    )]
    fn movement_emission(
        &mut self,
        world: &ChunkBlocks<'_>,
        start: Vec3,
        moved: Vec3,
        on_ground: bool,
        swim_motion: Option<Vec3>,
    ) {
        use plank_game::blocks::families::state::in_static_tag;
        use plank_game::entity::physics::support;

        // `Player.getMovementEmission`: `NONE` while flying or sneaking on the ground.
        if self.abilities.flying || (on_ground && self.movement.shift_key_down) {
            return;
        }
        let at = Vec3::new(start.x + moved.x, start.y + moved.y, start.z + moved.z);
        let aabb = self.pose_box(at);
        let probe = [
            aabb[0],
            aabb[1] - 1.0e-6,
            aabb[2],
            aabb[3],
            aabb[1],
            aabb[5],
        ];
        let supporting = if on_ground {
            support::supporting_block(world, &probe)
        } else {
            None
        };
        let on_pos = support::on_pos(world, at, supporting, support::ON_POS_OFFSET);
        let legacy = support::on_pos(world, at, supporting, support::LEGACY_OFFSET);
        let supporting_state = world.state(on_pos);
        let climbable =
            |state: u16| in_static_tag(state, "minecraft:climbable") || is_powder_snow(state);
        let walk = f64::from(0.6_f32);
        #[allow(clippy::cast_possible_truncation, reason = "vanilla's float distances")]
        let (length, lateral) = (
            ((moved.x * moved.x + moved.y * moved.y + moved.z * moved.z).sqrt() * walk) as f32,
            ((moved.x * moved.x + moved.z * moved.z).sqrt() * walk) as f32,
        );
        self.movement.move_dist += if climbable(supporting_state) {
            length
        } else {
            lateral
        };
        if self.movement.move_dist <= self.movement.next_step || blocks::is_air(supporting_state) {
            return;
        }
        // `isCrouching`: the pose, not the key.
        let crouching_still = self.movement.pose == physics::Pose::Crouching && moved.y == 0.0;
        let swimming = self.movement.swimming;
        let steps_on = |state: u16| {
            !blocks::is_air(state)
                && (on_ground || climbable(state) || crouching_still)
                && !swimming
        };
        let in_water = swim_motion.is_some() || self.movement.vitals.body.was_touching_water;
        let legacy_state = world.state(legacy);
        let mut vibrated = steps_on(legacy_state);
        if vibrated {
            // `walkingStepSound`: `playStepSound` (the player's: water, or the primary step
            // block above a carpet or snow layer), then the amethyst chime.
            self.play_step_sound(world, at, legacy, legacy_state, in_water, swim_motion);
            self.play_amethyst_step(at, legacy_state);
        }
        if on_pos != legacy {
            vibrated |= steps_on(supporting_state);
        }
        // The effect-position call vibrates only when it is the supporting one; the second
        // call vibrates for a game-event-emitting entity.
        if on_pos == legacy {
            if steps_on(legacy_state) {
                self.queue_game_event(
                    plank_game::world::game_event::GameEvent::STEP,
                    at,
                    Some(legacy_state),
                );
            }
        } else if steps_on(supporting_state) {
            self.queue_game_event(
                plank_game::world::game_event::GameEvent::STEP,
                at,
                Some(supporting_state),
            );
        }
        if !vibrated && in_water {
            #[allow(
                clippy::cast_possible_truncation,
                reason = "vanilla's `(int) moveDist`"
            )]
            let walked = self.movement.move_dist as i32;
            #[allow(clippy::cast_precision_loss, reason = "a small walked distance")]
            let next = (walked + 1) as f32;
            self.movement.next_step = next;
            let motion = swim_motion.unwrap_or(self.movement.vitals.body.motion);
            self.push_swim_sound(at, motion);
            self.queue_game_event(plank_game::world::game_event::GameEvent::SWIM, at, None);
            return;
        }
        if vibrated {
            #[allow(
                clippy::cast_possible_truncation,
                reason = "vanilla's `(int) moveDist`"
            )]
            let walked = self.movement.move_dist as i32;
            #[allow(clippy::cast_precision_loss, reason = "a small walked distance")]
            let next = (walked + 1) as f32;
            self.movement.next_step = next;
        }
    }

    /// `Player.playStepSound(onPos, onState)`: in water the swim sound and the muffled step;
    /// otherwise the step of the block, or of the block just above it when that one is an
    /// inside or combination step sound block (a combination surface then layers the muffled
    /// step of `on_state` under its own).
    fn play_step_sound(
        &mut self,
        world: &ChunkBlocks<'_>,
        at: Vec3,
        on_pos: BlockPos,
        on_state: u16,
        in_water: bool,
        swim_motion: Option<Vec3>,
    ) {
        use plank_game::blocks::families::state::in_static_tag;
        if in_water {
            let motion = swim_motion.unwrap_or(self.movement.vitals.body.motion);
            self.push_swim_sound(at, motion);
            self.push_block_step(on_state, 0.05, 0.8, at);
            return;
        }
        // `getPrimaryStepSoundBlockPos`: the block above an inside or combination step
        // sound block.
        let above = BlockPos::new(on_pos.x, on_pos.y + 1, on_pos.z);
        let above_state = world.state(above);
        let primary = if in_static_tag(above_state, "minecraft:inside_step_sound_blocks")
            || in_static_tag(above_state, "minecraft:combination_step_sound_blocks")
        {
            above
        } else {
            on_pos
        };
        if primary == on_pos {
            self.push_block_step(on_state, 0.15, 1.0, at);
            return;
        }
        let primary_state = world.state(primary);
        if in_static_tag(primary_state, "minecraft:combination_step_sound_blocks") {
            // `playCombinationStepSounds`: the surface, then `playMuffledStepSound` of the
            // block under it.
            self.push_block_step(primary_state, 0.15, 1.0, at);
            self.push_block_step(on_state, 0.05, 0.8, at);
        } else {
            self.push_block_step(primary_state, 0.15, 1.0, at);
        }
    }

    /// One `Entity.playSound(soundType.getStepSound(), volume × factor, pitch × pitch_factor)`
    /// at `at`: 26.4's block sound sets have optional events, and a missing step event plays
    /// nothing.
    fn push_block_step(&mut self, state: u16, factor: f32, pitch_factor: f32, at: Vec3) {
        let Some(physics) = plank_data::physics::state(state) else {
            return;
        };
        let sound_type = physics.sound_type();
        if let Some(sound) = sound_type.step_event() {
            self.movement.step_sounds.push(StepSound {
                sound,
                pos: at,
                volume: sound_type.volume * factor,
                pitch: sound_type.pitch * pitch_factor,
            });
        }
    }

    /// `Entity.walkingStepSound`'s amethyst chime: on a crystal sound block, at most once
    /// per 20 ticks. The intensity decays by 0.997 per tick since the last chime, rises by
    /// 0.07 (capped at one), and sets the volume `0.1 + 1.2 × intensity` and the pitch
    /// `0.5 + intensity × U × 1.2`.
    fn play_amethyst_step(&mut self, at: Vec3, state: u16) {
        use plank_game::blocks::families::state::in_static_tag;
        if !in_static_tag(state, "minecraft:crystal_sound_blocks") {
            return;
        }
        let tick = self.movement.vitals.body.tick_count;
        let last = self.movement.last_crystal_sound_play_tick;
        if tick < last + 20 {
            return;
        }
        #[allow(clippy::cast_possible_truncation, reason = "vanilla's (float) cast")]
        let decay = 0.997_f64.powf(f64::from(tick - last)) as f32;
        let intensity = (self.movement.crystal_sound_intensity * decay + 0.07).min(1.0);
        self.movement.crystal_sound_intensity = intensity;
        self.movement.last_crystal_sound_play_tick = tick;
        let Some(sound) =
            plank_game::blocks::sign::sound_id("minecraft:block.amethyst_block.chime")
        else {
            return;
        };
        let pitch = 0.5 + intensity * random_unit() * 1.2;
        let volume = 0.1 + intensity * 1.2;
        self.movement.step_sounds.push(StepSound {
            sound,
            pos: at,
            volume,
            pitch,
        });
    }

    /// Queues a movement game event of this player at `origin` with the block `state` it
    /// affected, if any; the context carries the player's sneak and spectator facts.
    fn queue_game_event(
        &mut self,
        event: plank_game::world::game_event::GameEvent,
        origin: Vec3,
        state: Option<u16>,
    ) {
        use plank_game::world::game_event::{GameEventContext, SourceFlags};
        let source = EntityRef::Player(self.entity_id());
        let flags = SourceFlags {
            spectator: self.is_spectator(),
            stepping_carefully: self.movement.shift_key_down,
            dampens_vibrations: false,
        };
        let mut context = GameEventContext::of(source).with_flags(flags);
        if let Some(state) = state {
            context = context.with_state(state);
        }
        self.movement.game_events.push(PendingGameEvent {
            event,
            origin,
            context,
        });
    }

    /// The movement game events the moves posted since the last call.
    pub(in crate::game) fn take_game_events(&mut self) -> Vec<PendingGameEvent> {
        std::mem::take(&mut self.movement.game_events)
    }

    /// `waterSwimSound`: `entity.player.swim` at `at`, its volume
    /// `min(1, sqrt(0.2 x^2 + y^2 + 0.2 z^2) * 0.35)` of the motion and its pitch
    /// `1 + (r - r') * 0.4` (random draws).
    fn push_swim_sound(&mut self, at: Vec3, motion: Vec3) {
        let Some(sound) = plank_game::blocks::sign::sound_id("minecraft:entity.player.swim") else {
            return;
        };
        let fifth = f64::from(0.2_f32);
        #[allow(clippy::cast_possible_truncation, reason = "vanilla's (float) cast")]
        let speed =
            ((motion.x * motion.x * fifth + motion.y * motion.y + motion.z * motion.z * fifth)
                .sqrt() as f32
                * 0.35_f32)
                .min(1.0);
        let bits = uuid::Uuid::new_v4().as_u128();
        #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
        let unit = |shift: u32| ((bits >> shift) & 0xFF_FFFF) as f32 / 16_777_216.0;
        self.movement.step_sounds.push(StepSound {
            sound,
            pos: at,
            volume: speed,
            pitch: 1.0 + (unit(0) - unit(40)) * 0.4,
        });
    }

    /// The step sounds the server-side travel and the accepted moves played since the last
    /// call (M10b FX2).
    pub(in crate::game) fn take_step_sounds(&mut self) -> Vec<StepSound> {
        std::mem::take(&mut self.movement.step_sounds)
    }

    /// The server's part of a Riptide release off the ground: `move(SELF, (0, 1.1999999f, 0))`
    /// (the client does the same itself; M10b FX4).
    pub(in crate::game) fn riptide_lift(&mut self, level: MoveLevel<'_>) {
        self.push_move(
            level,
            Vec3::new(0.0, f64::from(1.199_999_9_f32), 0.0),
            false,
            0,
        );
    }

    /// `LivingEntity.jumpFromGround`: the motion rises to the jump power (`jump_strength` ×
    /// the block jump factor + jump boost); a sprinting jump adds 0.2 forward; the trackers
    /// get the motion at the next pass (`needsSync`).
    fn jump_from_ground(&mut self, chunks: &ChunkManager) {
        let world = ChunkBlocks::new(chunks, None);
        let factor = physics::block_jump_factor(&world, self.pos, &self.pose_box(self.pos));
        #[allow(
            clippy::cast_possible_truncation,
            reason = "vanilla's jump power is a float"
        )]
        let strength = self.living.attributes.value("minecraft:jump_strength") as f32;
        #[allow(clippy::cast_precision_loss, reason = "small amplifiers")]
        let boost = self
            .effect_amplifier("minecraft:jump_boost")
            .map_or(0.0, |amplifier| 0.1 * (amplifier as f32 + 1.0));
        let power = strength * factor + boost;
        if power <= 1.0e-5 {
            return;
        }
        let sprinting = self.movement.sprinting;
        // Paper stamps a jump only when its boost is granted (more than 250 ms since the
        // stamp); a jump inside the interval does not move the stamp.
        let sprint_boost = self.movement.take_sprint_jump_boost(Instant::now());
        let angle = self.yaw * (std::f32::consts::PI / 180.0);
        let body = &mut self.movement.vitals.body;
        body.motion.y = f64::from(power).max(body.motion.y);
        if sprinting && sprint_boost {
            body.motion.x += f64::from(-angle.sin()) * 0.2;
            body.motion.z += f64::from(angle.cos()) * 0.2;
        }
        // `needsSync`: the next tracker pass sends the jump's motion to the trackers (S18)
        // and starts its position step at once.
        body.sync_motion = true;
        body.needs_sync = true;
    }

    /// `Entity.move(PISTON or SHULKER_BOX, delta)` of the player (M10 D40, D42): a piston's
    /// share is clamped to ±0.51 per axis per game tick (only its first non-zero axis counts,
    /// a share of at most 1e-5 is none); the box collides with the blocks (the step-up rule
    /// included), the stuck multiplier is left alone, and the server-side position moves. The
    /// client simulates the same push, so nothing is sent; the next tick's `resetPosition`
    /// takes the new position as the base of the speed check.
    pub(in crate::game) fn push_move(
        &mut self,
        level: MoveLevel<'_>,
        mut delta: Vec3,
        piston: bool,
        game_time: i64,
    ) {
        if piston {
            delta = self.limit_piston_movement(delta, game_time);
            if delta == Vec3::ZERO {
                return;
            }
        }
        let world = level.blocks(None);
        let start = self.pos;
        let aabb = self.pose_box(start);
        let context = self.collision_context(start);
        let move_input = self.move_input();
        let on_ground = self.movement.travel_on_ground.unwrap_or(self.on_ground);
        // A piston's move skips the stuck multiplier.
        let mut no_stuck = Vec3::ZERO;
        let result = physics::entity_move(
            &world,
            &context,
            &aabb,
            delta,
            &move_input,
            on_ground,
            &mut self.movement.vitals.body.motion,
            &mut no_stuck,
        );
        self.movement.vertical_collision_below =
            result.below(self.movement.vertical_collision_below);
        if let Some((_, below)) = result.vertical
            && !move_input.no_physics
        {
            self.movement.travel_on_ground = Some(below);
        }
        let m = result.movement;
        let moved_sqr = m.x * m.x + m.y * m.y + m.z * m.z;
        let delta_sqr = delta.x * delta.x + delta.y * delta.y + delta.z * delta.z;
        if moved_sqr > 1.0e-7 || delta_sqr - moved_sqr < 1.0e-7 {
            let to = Vec3::new(start.x + m.x, start.y + m.y, start.z + m.z);
            self.set_pos(to);
            let movements = &mut self.movement.vitals.movements;
            if movements.len() >= 100 {
                movements.remove(0);
            }
            movements.push((start, self.pos));
        }
    }

    /// `limitPistonMovement`.
    fn limit_piston_movement(&mut self, vec: Vec3, game_time: i64) -> Vec3 {
        if vec.x * vec.x + vec.y * vec.y + vec.z * vec.z <= 1.0e-7 {
            return vec;
        }
        let (deltas, time) = &mut self.movement.piston_deltas;
        if *time != game_time {
            *deltas = [0.0; 3];
            *time = game_time;
        }
        let tiny = |v: f64| v.abs() <= f64::from(1.0e-5_f32);
        let (axis, amount) = if vec.x != 0.0 {
            (0, vec.x)
        } else if vec.y != 0.0 {
            (1, vec.y)
        } else if vec.z != 0.0 {
            (2, vec.z)
        } else {
            return Vec3::ZERO;
        };
        let clamped = (amount + deltas[axis]).clamp(-0.51, 0.51);
        let allowed = clamped - deltas[axis];
        deltas[axis] = clamped;
        if tiny(allowed) {
            return Vec3::ZERO;
        }
        let mut out = [0.0; 3];
        out[axis] = allowed;
        Vec3::new(out[0], out[1], out[2])
    }

    /// `ServerPlayer.teleportRelative(dx, dy, dz)` (push-up blocks, shulker lids): the
    /// connection's teleport with every relative flag: the position moves by `delta`, the
    /// rotation and the motion stay, and `player_position` carries the offset with all nine
    /// relative bits for the client to confirm.
    pub(in crate::game) fn teleport_relative(&mut self, delta: Vec3) {
        const ALL_RELATIVE: i32 = 0x1FF;
        self.movement.awaiting_time = self.movement.tick_count;
        self.movement.awaiting_id = self.movement.awaiting_id.wrapping_add(1);
        if self.movement.awaiting_id == i32::MAX {
            self.movement.awaiting_id = 0;
        }
        let pos = self.pos;
        self.set_pos(Vec3::new(pos.x + delta.x, pos.y + delta.y, pos.z + delta.z));
        self.movement.awaiting = Some(self.pos);
        self.send(&PlayerPosition {
            teleport_id: VarInt(self.movement.awaiting_id),
            x: delta.x,
            y: delta.y,
            z: delta.z,
            delta_x: 0.0,
            delta_y: 0.0,
            delta_z: 0.0,
            yaw: 0.0,
            pitch: 0.0,
            relative: ALL_RELATIVE,
        });
    }

    /// The player's box at `pos` in its pose, scaled.
    pub(in crate::game) fn pose_box(&self, pos: Vec3) -> Aabb {
        physics::player_box(
            pos,
            self.box_pose().size(),
            self.living.attributes.value("minecraft:scale"),
        )
    }

    /// The pose the box follows: the pose of the last entity tick, except that a standing
    /// player whose shift key is down already crouches (the shift key reaches the movement
    /// before the next entity tick; vanilla waits for it, Plank always crouched at once).
    fn box_pose(&self) -> physics::Pose {
        match self.movement.pose {
            physics::Pose::Standing if self.crouching() => physics::Pose::Crouching,
            pose => pose,
        }
    }

    /// The pose of the last entity tick.
    pub(in crate::game) fn pose(&self) -> physics::Pose {
        self.movement.pose
    }

    /// `getEyeHeight`: the box pose's (a crouching player included) eye height at the
    /// player's scale.
    pub(in crate::game) fn eye_height(&self) -> f64 {
        let scale = self.living.attributes.value("minecraft:scale");
        self.box_pose().eye_height(scale)
    }

    /// Half the bounding-box height of the box pose (`Entity.getY(0.5) - getY()`): an
    /// ender eye spawns at the player's feet plus this. The pose sizes are the unscaled
    /// float dimensions, widened.
    pub(in crate::game) fn half_height(&self) -> f64 {
        f64::from(self.box_pose().size().1) * 0.5
    }

    /// `LivingEntity.setPose(Pose.SLEEPING)` (a sleep started).
    pub(in crate::game) fn set_sleeping_pose(&mut self) {
        self.movement.pose = physics::Pose::Sleeping;
    }

    /// `LivingEntity.setPose(Pose.STANDING)` (a wake).
    pub(in crate::game) fn set_standing_pose(&mut self) {
        self.movement.pose = physics::Pose::Standing;
    }

    /// Whether the pose of the last entity tick is one of the 0.6-tall ones (swimming or
    /// crawling, gliding, Riptide's spin).
    pub(in crate::game) fn in_low_pose(&self) -> bool {
        matches!(
            self.movement.pose,
            physics::Pose::Swimming | physics::Pose::FallFlying | physics::Pose::SpinAttack
        )
    }

    /// `isSwimming`.
    pub(in crate::game) fn is_swimming(&self) -> bool {
        self.movement.swimming
    }

    /// `Player.updateSwimming` (`Entity.updateSwimming`, from `baseTick`): never while flying;
    /// a swimming player keeps swimming while sprinting in water, and starts when sprinting
    /// with its eyes under water and water in its block. Plank has no vehicles.
    pub(in crate::game) fn update_swimming(&mut self, chunks: &ChunkManager, sprinting: bool) {
        if self.abilities.flying || !sprinting {
            self.movement.swimming = false;
            return;
        }
        let pos = self.pos;
        let mut world = ChunkBlocks::new(chunks, Some(self.movement_facts(pos)));
        let in_water = physics::fluid_heights(&mut world, self.entity_id()).in_water;
        self.movement.swimming = if self.movement.swimming {
            in_water
        } else {
            let scale = self.living.attributes.value("minecraft:scale");
            let eyes = Vec3::new(pos.x, pos.y + self.movement.pose.eye_height(scale), pos.z);
            let block = BlockPos::new(floor_block(pos.x), floor_block(pos.y), floor_block(pos.z));
            in_water
                && fluid::eyes_in_water_at(&world, eyes)
                && fluid_state(world.state(block)).is_water()
        };
    }

    /// `Player.updatePlayerPose` (end of `Player.tick`): nothing changes where even the
    /// swimming box does not fit; otherwise the desired pose (swimming, gliding, Riptide's
    /// spin, crouching with the shift key down and not flying, else standing) when it fits or
    /// the player is a spectator, else crouching when that fits, else swimming (crawling).
    pub(in crate::game) fn update_pose(
        &mut self,
        chunks: &ChunkManager,
        shift_key_down: bool,
        spin_attack: bool,
    ) {
        use physics::Pose;
        let pos = self.pos;
        let scale = self.living.attributes.value("minecraft:scale");
        let world = ChunkBlocks::new(chunks, None);
        let context = self.collision_context(pos);
        let fits = |pose: Pose| physics::fits(&world, &context, pos, pose, scale);
        if self.sleeping.is_some() {
            // `Player.getDesiredPose`: a sleeping player wants the sleeping pose, which
            // almost always fits (0.2 × 0.2), so the fallback poses never matter.
            if fits(Pose::Sleeping) {
                self.movement.pose = Pose::Sleeping;
                return;
            }
        }
        if !fits(Pose::Swimming) {
            return;
        }
        let desired = if self.movement.swimming {
            Pose::Swimming
        } else if self.living.fall_flying {
            Pose::FallFlying
        } else if spin_attack {
            Pose::SpinAttack
        } else if shift_key_down && !self.abilities.flying {
            Pose::Crouching
        } else {
            Pose::Standing
        };
        let pose = if self.is_spectator() || fits(desired) {
            desired
        } else if fits(Pose::Crouching) {
            Pose::Crouching
        } else {
            Pose::Swimming
        };
        self.movement.pose = pose;
    }

    /// The crouching pose: the shift key is down and the player does not fly.
    fn crouching(&self) -> bool {
        self.movement.shift_key_down && !self.abilities.flying
    }

    /// `CollisionContext.of(player)` at `pos`.
    fn collision_context(&self, pos: Vec3) -> CollisionContext {
        let holds_scaffolding = self
            .inventory()
            .items
            .main_hand()
            .client_view()
            .item()
            .name()
            == "minecraft:scaffolding";
        CollisionContext {
            entity: Some(EntityRef::Player(self.entity_id())),
            entity_bottom: pos.y,
            descending: self.movement.shift_key_down,
            walks_on_powder_snow: self.walks_on_powder_snow(),
            falling_block: false,
            holds_scaffolding,
            fall_distance: self.living.fall_distance,
            stands_on_lava: false,
        }
    }

    /// `PowderSnowBlock.canEntityWalkOnPowderSnow`: leather boots.
    fn walks_on_powder_snow(&self) -> bool {
        self.inventory().items.client_view(36).item().name() == "minecraft:leather_boots"
    }

    /// What `Entity.move` reads about the player.
    fn move_input(&self) -> MoveInput {
        #[allow(
            clippy::cast_possible_truncation,
            reason = "vanilla's step height is a float"
        )]
        let step_height = self.living.attributes.value("minecraft:step_height") as f32;
        MoveInput {
            no_physics: self.game_mode == GameMode::Spectator,
            step_height,
            suppresses_bounce: self.movement.shift_key_down,
            gravity: self.gravity(),
            movement_efficiency: self
                .living
                .attributes
                .value("minecraft:movement_efficiency"),
        }
    }

    /// `getGravity`.
    fn gravity(&self) -> f64 {
        if self.flags.no_gravity {
            return 0.0;
        }
        self.living.attributes.value("minecraft:gravity")
    }

    /// `hasEffect(name)`.
    fn has_effect(&self, name: &str) -> bool {
        self.effect_amplifier(name).is_some()
    }

    /// The amplifier of the effect `name`, if active.
    fn effect_amplifier(&self, name: &str) -> Option<i32> {
        plank_items::registry::id_of("minecraft:mob_effect", name)
            .and_then(|effect| self.living.effects.amplifier(effect))
    }

    /// The player as the fluid scan sees it.
    fn movement_facts(&self, pos: Vec3) -> PlayerFacts {
        let scale = self.living.attributes.value("minecraft:scale");
        PlayerFacts {
            known_movement: self.movement.vitals.known_movement,
            input: self.ride_input(),
            knockback_resistance: self
                .living
                .attributes
                .value("minecraft:knockback_resistance"),
            explosion_knockback_resistance: self
                .living
                .attributes
                .value("minecraft:explosion_knockback_resistance"),
            block_interaction_range: self
                .living
                .attributes
                .value("minecraft:block_interaction_range"),
            luck: self.living.luck(),
            team: None,
            entity_id: self.entity_id(),
            view_distance: 10,
            feet: pos,
            bounding_box: self.pose_box(pos),
            eyes: Vec3::new(pos.x, pos.y + self.box_pose().eye_height(scale), pos.z),
            game_mode: self.game_mode,
            alive: !self.living.is_dead_or_dying(),
            invulnerable_time: self.living.invulnerable_time,
            invulnerable: self.flags.invulnerable,
            silent: self.flags.silent,
            // `isShiftKeyDown`, whatever the pose or flight.
            sneaking: self.movement.shift_key_down,
            creative_flying: self.game_mode == GameMode::Creative && self.abilities.flying,
            spectator: self.game_mode == GameMode::Spectator,
            on_ground: self.facts_on_ground(),
            in_powder_snow: self.vitals().body.is_in_powder_snow,
            vehicle: self.vehicle(),
            // M11a: TK fills the real values.
            sprinting: false,
            swimming: self.movement.swimming,
            invisible: false,
            hands: [plank_items::ItemId::AIR; 2],
            head: plank_items::ItemId::AIR,
            armor: [plank_items::ItemId::AIR; 4],
            uuid: self.uuid().as_u128(),
            time_since_rest: self.rest.ticks(),
            warden_tracker: self.warden_tracker,
            bad_omen: self.effect_amplifier("minecraft:bad_omen"),
            trial_omen: plank_items::registry::id_of(
                "minecraft:mob_effect",
                "minecraft:trial_omen",
            )
            .and_then(|effect| self.living.effects.active.get(&effect))
            .map(|instance| instance.duration),
            spawn_protection: None,
        }
    }

    /// The shift key is down (sneaking).
    pub(in crate::game) fn shift_key_down(&self) -> bool {
        self.movement.shift_key_down
    }

    /// Sets the pose facts the physics reads: the shift key and sprinting.
    pub(in crate::game) fn set_movement_pose(&mut self, shift_key_down: bool, sprinting: bool) {
        self.movement.shift_key_down = shift_key_down;
        self.movement.sprinting = sprinting;
    }

    /// `resetPosition`.
    pub(super) fn reset_position(&mut self) {
        self.movement.first_good = self.pos;
        self.movement.last_good = self.pos;
    }

    /// `Entity.setPos` of a rider (M11d SK-R): the position follows the vehicle with no
    /// packet (the client predicts it), and the movement checks restart from it.
    pub(crate) fn set_rider_pos(&mut self, pos: Vec3) {
        self.set_pos(pos);
        self.reset_position();
    }

    /// The rider's own tick (`LivingEntity.rideTick` and `Player.tick`'s ground flag): no
    /// motion, no fall distance and not on the ground.
    pub(crate) fn ride_tick(&mut self) {
        self.movement.vitals.body.motion = Vec3::ZERO;
        self.movement.travel_on_ground = None;
        self.on_ground = false;
        self.living.fall_distance = 0.0;
    }

    // -----------------------------------------------------------------------------------------
    // Movement: helpers
    // -----------------------------------------------------------------------------------------

    fn kick_invalid_movement(&mut self) {
        self.kick(TextComponent::translatable(INVALID_MOVEMENT, vec![]));
    }

    /// `absSnapTo(x, y, z)`: x and z clamped to ±3.0E7 again, y as given.
    pub(super) fn set_pos(&mut self, pos: Vec3) {
        self.pos = clamp_horizontal(pos);
    }

    /// `absSnapRotationTo`: `setYRot(yRot % 360)`, `setXRot(clamp(xRot, -90, 90) % 360)`, and
    /// `setXRot` clamps once more; non-finite values are discarded.
    pub(in crate::game) fn snap_rotation(&mut self, yaw: f32, pitch: f32) {
        let yaw = yaw % 360.0;
        if yaw.is_finite() {
            self.yaw = yaw;
        }
        let pitch = pitch.clamp(-90.0, 90.0) % 360.0;
        if pitch.is_finite() {
            self.pitch = pitch.clamp(-90.0, 90.0);
        }
    }

    /// Moves the client's chunk cache center when the player entered another chunk
    /// (`getChunkSource().move`).
    pub(super) fn update_chunk_center(&mut self, settings: &ServerSettings) {
        let center = chunk_of(self.pos);
        if center != self.chunks.view().center {
            let view = self.view_for(settings, center);
            self.send(&SetChunkCacheCenter {
                x: VarInt(center.x),
                z: VarInt(center.z),
            });
            self.apply_view(view);
        }
    }

    /// `handleMoveVehicle` (M11d SK-R): the client moved the vehicle it controls, with
    /// Paper's correction rules. The root vehicle is the top of the player's vehicle chain;
    /// only its controlling (first) passenger may move it. A move too fast for the vehicle's
    /// own motion, or one the server cannot reproduce, snaps it back and sends the correction
    /// packet; a player that does not control it gets a correction after 20 ticks or a block.
    #[allow(
        clippy::too_many_lines,
        reason = "one vanilla method, kept in its order"
    )]
    pub(in crate::game) fn handle_move_vehicle(
        &mut self,
        packet: &play::MoveVehicle,
        world: &mut dyn BlockWorld,
        settings: &ServerSettings,
    ) {
        if !packet.x.is_finite()
            || !packet.y.is_finite()
            || !packet.z.is_finite()
            || !packet.yaw.is_finite()
            || !packet.pitch.is_finite()
        {
            self.kick(TextComponent::translatable(
                INVALID_VEHICLE_MOVEMENT,
                vec![],
            ));
            return;
        }
        if self.movement.awaiting.is_some() || !self.client_loaded() || player_state(self).immobile
        {
            return;
        }
        let Some(ridden) = self.vehicle else {
            return;
        };
        let player_id = self.entity_id();
        let mut root = ridden;
        while let Some(up) = world
            .context_ref()
            .entities
            .get(root)
            .and_then(|e| e.base.vehicle)
        {
            root = up;
        }
        let Some(entity) = world.context_ref().entities.get(root) else {
            return;
        };
        let old = entity.base.pos;
        let motion = entity.base.motion;
        let old_box = entity.base.bounding_box();
        // `vehicleRestsOnSomething`: the vehicle's vertical collision flag before the move.
        let vehicle_rests = entity.base.vertical_collision_below;
        // `vehicle.getControllingPassenger() == this.player`.
        let controls = plank_game::entity::riding::controlling_player_in(world.as_dyn(), root)
            == Some(player_id);
        let target = clamp_horizontal(Vec3::new(
            packet.x,
            packet.y.clamp(-MOVE_Y, MOVE_Y),
            packet.z,
        ));
        let target_yaw = wrap_degrees(packet.yaw);
        let target_pitch = wrap_degrees(packet.pitch);
        let tick = self.movement.tick_count;
        // `tickPlayer` resets these to the vehicle's position every tick (the reset is
        // applied here, on the first packet of the tick); a new vehicle starts them at
        // its position too.
        if self.movement.vehicle.last != Some(root) {
            self.movement.vehicle = VehicleMove {
                last: Some(root),
                first_good: old,
                last_good: old,
                reset_at: tick,
                reset_pending: false,
                floating: false,
                controlling: controls,
                max_flying_ticks: MAX_FLYING_TICKS,
            };
        } else if self.movement.vehicle.reset_pending {
            self.movement.vehicle.first_good = old;
            self.movement.vehicle.last_good = old;
            self.movement.vehicle.reset_pending = false;
        }
        self.movement.vehicle.controlling = controls;
        if controls {
            let first_good = self.movement.vehicle.first_good;
            let last_good = self.movement.vehicle.last_good;
            // Paper's "large move vectors" maxima, then its allowance: packets are
            // counted like player moves (the wall-clock `allowedPlayerTicks`), the
            // speed is the player's walk (or fly) speed doubled, and only a move past
            // `max(100, (multiplier * packets * speed)^2)` is too quick.
            let moved = target
                .distance_squared(first_good)
                .max(target.distance_squared(old) - 1.0)
                .max(target.distance_squared(last_good) - 1.0);
            let expected = motion.distance_squared(Vec3::ZERO);
            let delta_packets = self.movement.count_move_packet(wall_ticks(), moved > 0.0);
            let speed = if self.abilities.flying {
                self.abilities.fly_speed * 20.0
            } else {
                self.abilities.walk_speed * 10.0
            } * 2.0;
            let delta = Vec3::new(
                target.x - last_good.x,
                target.y - last_good.y,
                target.z - last_good.z,
            );
            if moved_too_quickly(
                moved - expected,
                delta_packets,
                f64::from(speed),
                settings.moved_too_quickly_multiplier,
                METERS_PER_TICK,
            ) || !self.movement.may_sweep(delta, world.height())
            {
                warn!(
                    "{} (vehicle {root}) moved too quickly! {},{},{}",
                    log_text(&self.profile.name),
                    target.x - first_good.x,
                    target.y - first_good.y,
                    target.z - first_good.z
                );
                self.send_vehicle_correction(root, world);
                return;
            }
            // A living vehicle on a climbable block starts its fall again.
            if plank_game::entity::riding::on_climbable(world.as_dyn(), root)
                && let Some(entity) = world.context().entities.get_mut(root)
            {
                entity.base.fall_distance = 0.0;
            }
            let _outcome = plank_game::entity::physics::movement::move_entity(
                world,
                root,
                plank_game::entity::physics::movement::MoverType::Player,
                delta,
            );
            let after = world
                .context_ref()
                .entities
                .get(root)
                .map_or(target, |e| e.base.pos);
            let mut residual =
                Vec3::new(target.x - after.x, target.y - after.y, target.z - after.z);
            if residual.y > -0.5 || residual.y < 0.5 {
                residual.y = 0.0;
            }
            let fail = residual.distance_squared(Vec3::ZERO) > MOVED_WRONGLY_THRESHOLD;
            // Paper's `hasNewCollision` (not any collision): the box at the moved
            // position, against the vehicle's own collision context, checked only when
            // the move collided or the box changed. A vehicle already touching a block
            // may move within it; only a fresh touch refuses the move.
            #[allow(clippy::float_cmp, reason = "Paper compares exactly")]
            let did_collide = target != after;
            let mut teleport_back = fail;
            if !teleport_back {
                let new_box = world
                    .context_ref()
                    .entities
                    .get(root)
                    .map_or(old_box, |e| e.base.bounding_box());
                #[allow(clippy::float_cmp, reason = "Paper compares the boxes exactly")]
                let box_changed = old_box != new_box;
                if did_collide || box_changed {
                    let context = world.context_ref().entities.get(root).map_or_else(
                        CollisionContext::empty,
                        |e| {
                            let mut context = CollisionContext::of_entity(
                                EntityRef::Stored(root),
                                &e.base,
                                false,
                            );
                            context.stands_on_lava =
                                plank_game::entity::mob::kinds::strider::stands_on_lava(
                                    world.as_dyn(),
                                    root,
                                );
                            context
                        },
                    );
                    teleport_back =
                        physics::has_new_collision(world.as_dyn(), &context, &old_box, &new_box);
                }
            }
            if teleport_back {
                warn!(
                    "{} (vehicle {root}) moved wrongly! {}",
                    log_text(&self.profile.name),
                    residual.distance_squared(Vec3::ZERO).sqrt()
                );
                snap_vehicle(world, root, old, target_yaw, target_pitch);
                self.send_vehicle_correction(root, world);
                return;
            }
            snap_vehicle(world, root, target, target_yaw, target_pitch);
            self.movement.vehicle.last_good = target;
            // `clientVehicleIsFloating`: the move's vertical delta from the last good
            // position, not resting on anything before it, flight not allowed, not a
            // flying or gravity-less vehicle, and no blocks around it.
            let no_gravity = world
                .context_ref()
                .entities
                .get(root)
                .is_some_and(|e| e.base.no_gravity);
            self.movement.vehicle.floating = delta.y >= -0.03125
                && !vehicle_rests
                && !settings.allow_flight
                && !is_flying_vehicle(world.as_dyn(), root)
                && !no_gravity
                && vehicle_no_blocks_around(world.as_dyn(), root);
            self.movement.vehicle.max_flying_ticks =
                maximum_flying_ticks(vehicle_gravity(world.as_dyn(), root));

            // `handleMoveVehicle` after the move: `setOnGroundWithMovement` and
            // `doCheckFallDamage` (26.3) / `updateFallDistanceAndCheckFallDamageForClientControlledEntity`
            // (26.4), one path for both versions (the move never runs the fall of a
            // player-controlled vehicle).
            let client_movement = Vec3::new(target.x - old.x, target.y - old.y, target.z - old.z);
            self.handle_vehicle_known_movement(client_movement);
            // The fall step applies the cart's and every rider's causeFallDamage itself.
            let _ = plank_game::entity::physics::inside::client_vehicle_fall(
                world,
                root,
                client_movement,
                packet.on_ground,
            );
        } else if tick.wrapping_sub(self.movement.vehicle.reset_at) > 20
            || old.distance_squared(target) > 1.0
        {
            warn!(
                "{} was expected to be controlling vehicle {root} but was not. Resetting vehicle position.",
                log_text(&self.profile.name)
            );
            self.send_vehicle_correction(root, world);
            self.movement.vehicle.reset_at = tick;
        }
    }

    /// `handlePlayerKnownMovement` of a vehicle move: the rider's known movement is the
    /// vehicle's, and a real move ends its idle time.
    fn handle_vehicle_known_movement(&mut self, movement: Vec3) {
        if movement.distance_squared(Vec3::ZERO) > f64::from(1.0e-5_f32) {
            self.reset_last_action(crate::game::now_ms());
        }
        self.movement.vitals.known_movement = movement;
        self.movement.received_movement_this_tick = true;
    }

    /// Sends the client the vehicle's real position (`ClientboundMoveVehiclePacket`).
    fn send_vehicle_correction(&mut self, root: i32, world: &dyn BlockWorld) {
        let Some(entity) = world.context_ref().entities.get(root) else {
            return;
        };
        let packet = plank_protocol::packets::play::entity::MoveVehicle {
            x: entity.base.pos.x,
            y: entity.base.pos.y,
            z: entity.base.pos.z,
            yaw: entity.base.yaw,
            pitch: entity.base.pitch,
        };
        self.send(&packet);
    }
}

/// `absSnapTo` of a vehicle: the position and rotation, and a position sync to its viewers.
fn snap_vehicle(world: &mut dyn BlockWorld, root: i32, pos: Vec3, yaw: f32, pitch: f32) {
    let Some(entity) = world.context().entities.get_mut(root) else {
        return;
    };
    entity.base.pos = pos;
    entity.base.old_pos = pos;
    entity.base.yaw = yaw;
    entity.base.pitch = pitch.clamp(-90.0, 90.0);
    entity.base.old_yaw = entity.base.yaw;
    entity.base.old_pitch = entity.base.pitch;
    entity.base.sync_position = true;
    world.context().entities.moved(root);
}

/// `AABB.minmax`: the smallest box holding both.
fn swept_box(from: &Aabb, to: &Aabb) -> Aabb {
    [
        from[0].min(to[0]),
        from[1].min(to[1]),
        from[2].min(to[2]),
        from[3].max(to[3]),
        from[4].max(to[4]),
        from[5].max(to[5]),
    ]
}

/// Whether `state` is powder snow (`isStateClimbable` counts it).
fn is_powder_snow(state: u16) -> bool {
    blocks::block_of_state(state).is_some_and(|block| block.name == "minecraft:powder_snow")
}

impl ServerState {
    /// The server-side travel of every player for this tick (M10 D42; vanilla's `aiStep`
    /// `travel` inside `doTick`), after the living ticks: the pose facts are refreshed from
    /// the tracker first.
    pub(in crate::game) fn players_server_travel(&mut self) {
        // The boxes the pushes meet: every player where its last move left it (vanilla snaps
        // each player back after its tick, so the others stand where the client put them).
        let facts = self.player_facts();
        let mut connections: Vec<ConnectionId> = self.players.keys().copied().collect();
        connections.sort_unstable();
        let mut pushed_mobs = false;
        for &connection in &connections {
            let shift_key_down = self.tracking.is_holding_shift(connection);
            let sprinting = self.tracking.is_sprinting(connection);
            let Some(player) = self.players.get_mut(&connection) else {
                continue;
            };
            if player.disconnected || player.awaiting_exit() {
                continue;
            }
            player.set_movement_pose(shift_key_down, sprinting);
            let before = player.pose_box(player.pos());
            let moved_to = player.server_travel(MoveLevel {
                chunks: &self.world.chunks,
                entities: &self.block_changes.context.entities,
            });
            // `aiStep`'s Riptide check, between the travel and `pushEntities`.
            self.spin_attack(connection, &facts, &before, moved_to);
            // M10b FX2: `aiStep`'s `pushEntities` after the travel, from where the travel's
            // move left the player (D24 pushes between players, now at the moved box).
            let Some(player) = self.players.get_mut(&connection) else {
                continue;
            };
            if player.is_spectator() || player.body_removed() {
                continue;
            }
            let id = player.entity_id();
            let own = player.pose_box(moved_to);
            // The pusher's own collision rule: a `never` team pushes no mob.
            let pusher_team = self.block_changes.context.teams.member_id(player.name());
            // `isPassengerOfSameVehicle`: nothing of one vehicle stack pushes itself.
            let vehicle = player.vehicle();
            let store = &self.block_changes.context.entities;
            let root_of = |vehicle: Option<i32>| {
                let mut root = vehicle?;
                while let Some(below) = store.get(root).and_then(|e| e.base.vehicle) {
                    root = below;
                }
                Some(root)
            };
            let own_root = root_of(vehicle);
            let others: Vec<(i32, Aabb)> = facts
                .iter()
                .filter(|f| f.entity_id != id && !f.spectator)
                .filter(|f| own_root.is_none() || root_of(f.vehicle) != own_root)
                .map(|f| (f.entity_id, f.bounding_box))
                .collect();
            let pushes = plank_game::living::tick::push_entities(moved_to, &own, &others);
            self.apply_player_pushes(connection, &pushes);
            // M11c1 FX: the same `pushEntities` moves the mobs the player overlaps
            // (`ServerPlayer.pushEntities` only while the tick rate runs normally).
            if !self.tick_rate.runs_normally() {
                continue;
            }
            pushed_mobs |= plank_game::entity::mob::push::pushed_by_player(
                &mut self.level_blocks(),
                moved_to,
                &own,
                pusher_team,
                vehicle,
            );
        }
        if pushed_mobs {
            // The pushed mobs' motion is part of their disk form.
            self.refresh_store_records();
        }
        // M10b FX2: the travels' step sounds to the other players, then the motion the
        // entity phase marked, as Paper's next tracker pass sends it.
        let mut connections: Vec<ConnectionId> = self.players.keys().copied().collect();
        connections.sort_unstable();
        self.send_travel_step_sounds(&connections);
        // The travels' movement game events (the level's listeners are outside the travel's
        // read-only blocks view, so the moves queue them).
        for &connection in &connections {
            self.flush_player_game_events(connection);
        }
        for &connection in &connections {
            self.tracking
                .send_motion_after_travel(connection, &mut self.players);
        }
        // M10b (B31, Q1): the gliding travels' `fly_into_wall` hurts, after the travels.
        let mut walls: Vec<(i32, f32)> = Vec::new();
        let mut connections: Vec<ConnectionId> = self.players.keys().copied().collect();
        connections.sort_unstable();
        for connection in connections {
            if let Some(player) = self.players.get_mut(&connection) {
                let id = player.entity_id();
                walls.extend(
                    std::mem::take(&mut player.movement.wall_damage)
                        .into_iter()
                        .map(|damage| (id, damage)),
                );
            }
        }
        for (id, damage) in walls {
            self.apply_wall_damage(id, damage);
        }
    }

    /// The step sounds of the travels, to the other players.
    fn send_travel_step_sounds(&mut self, connections: &[ConnectionId]) {
        for &connection in connections {
            let sounds = match self.players.get_mut(&connection) {
                Some(player) => player.take_step_sounds(),
                None => continue,
            };
            for step in sounds {
                self.send_sound_near(
                    Some(connection),
                    step.sound,
                    step.pos,
                    step.volume,
                    step.pitch,
                );
            }
        }
    }

    /// One tick of `connection`'s Riptide spin over the box its travel from `before` to
    /// `moved_to` swept: a living entity there is attacked, and the server-side motion turns
    /// back.
    fn spin_attack(
        &mut self,
        connection: ConnectionId,
        facts: &[PlayerFacts],
        before: &Aabb,
        moved_to: Vec3,
    ) {
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        if player.body_removed() || player.living.spin_attack_ticks <= 0 {
            return;
        }
        let swept = swept_box(before, &player.pose_box(moved_to));
        let collided = player.movement.horizontal_collision;
        let Some((victim, events)) = self.with_player_living(connection, facts, |state, _, ctx| {
            shoot::spin_attack_tick(state, ctx, &swept, collided)
        }) else {
            return;
        };
        self.apply_living_events(connection, events);
        if let Some(victim) = victim {
            self.spin_attack_touch(connection, victim);
            if let Some(player) = self.players.get_mut(&connection) {
                let body = &mut player.movement.vitals.body;
                body.motion = Vec3::new(
                    body.motion.x * -0.2,
                    body.motion.y * -0.2,
                    body.motion.z * -0.2,
                );
                shoot::finish_spin(&mut player.living);
            }
            self.detect_equipment_updates(connection);
        }
        self.sync_use_flags(connection);
    }

    /// `Entity.push(Entity)` between players (M10 D24, D42): each pushed player (entity id,
    /// share) gains its share of motion and the pusher (`connection`) loses it. The pushes come
    /// from the living tick's `pushEntities` report.
    pub(in crate::game) fn apply_player_pushes(
        &mut self,
        connection: ConnectionId,
        pushes: &[(i32, Vec3)],
    ) {
        for &(target, share) in pushes {
            let Some(target) = self.connection_of(target) else {
                continue;
            };
            // `LivingEntity.push(Entity)` does nothing on a sleeping body: neither moves.
            if self
                .players
                .get(&target)
                .is_some_and(|player| player.sleeping().is_some())
            {
                continue;
            }
            for (who, sign) in [(target, 1.0), (connection, -1.0)] {
                if let Some(player) = self.players.get_mut(&who) {
                    let body = &mut player.movement.vitals.body;
                    body.motion = Vec3::new(
                        body.motion.x + sign * share.x,
                        body.motion.y + sign * share.y,
                        body.motion.z + sign * share.z,
                    );
                    // `Entity.push(x, y, z)`: the viewers get the motion (M10b FX2) and
                    // `needsSync` opens the next update.
                    body.sync_motion = true;
                    body.needs_sync = true;
                }
            }
        }
    }
}

/// `getMaximumFlyingTicks(entity)`: `ceil(80 × max(0.08 / gravity, 1))`, unbounded
/// without gravity.
fn maximum_flying_ticks(gravity: f64) -> i32 {
    if gravity < f64::from(1.0e-5_f32) {
        return i32::MAX;
    }
    let modifier = 0.08 / gravity;
    // At most 80 × 0.08 / 1e-5 = 640 000 ticks.
    #[allow(clippy::cast_possible_truncation, reason = "bounded above")]
    let ticks = (f64::from(MAX_FLYING_TICKS) * modifier.max(1.0)).ceil() as i32;
    ticks
}

/// The gravity `getMaximumFlyingTicks` reads for a vehicle: none with `NoGravity`, a
/// living vehicle's gravity attribute, a boat's or minecart's default 0.04, else none.
fn vehicle_gravity(world: &dyn BlockWorld, root: i32) -> f64 {
    let Some(entity) = world.context_ref().entities.get(root) else {
        return 0.0;
    };
    if entity.base.no_gravity {
        return 0.0;
    }
    match &entity.kind {
        plank_game::entity::EntityKind::Mob(mob) => {
            mob.living.attributes.value("minecraft:gravity")
        }
        plank_game::entity::EntityKind::Vehicle(_) => 0.04,
        _ => 0.0,
    }
}

/// `Entity.isFlyingVehicle`: an adult happy ghast and nothing else.
fn is_flying_vehicle(world: &dyn BlockWorld, root: i32) -> bool {
    let Some(entity) = world.context_ref().entities.get(root) else {
        return false;
    };
    let flying = u16::try_from(entity.base.type_id).ok().and_then(|id| {
        plank_data::entities::entity_type(id).map(|t| t.name == "minecraft:happy_ghast")
    });
    flying.is_some_and(|is_ghast| is_ghast)
        && !matches!(&entity.kind, plank_game::entity::EntityKind::Mob(mob) if mob.is_baby())
}

/// `noBlocksAround` of a vehicle at its current box (Paper's loaded-blocks loop): every
/// block state in the box inflated by 0.0625 and extended 0.55 down is air; a block in a
/// chunk that is not loaded is skipped.
fn vehicle_no_blocks_around(world: &dyn BlockWorld, root: i32) -> bool {
    let Some(entity) = world.context_ref().entities.get(root) else {
        return true;
    };
    let aabb = entity.bounding_box();
    let min = [aabb[0] - 0.0625, aabb[1] - 0.0625 - 0.55, aabb[2] - 0.0625];
    let max = [aabb[3] + 0.0625, aabb[4] + 0.0625, aabb[5] + 0.0625];
    let [x0, y0, z0, x1, y1, z1] =
        [min[0], min[1], min[2], max[0], max[1], max[2]].map(floor_block);
    for x in x0..=x1 {
        for z in z0..=z1 {
            if world.chunk_at(ChunkPos::new(x >> 4, z >> 4)).is_none() {
                continue;
            }
            for y in y0..=y1 {
                if !blocks::is_air(world.state(BlockPos::new(x, y, z))) {
                    return false;
                }
            }
        }
    }
    true
}

/// `containsInvalidValues`: NaN coordinates (infinite ones are clamped later) or non-finite
/// rotation.
fn contains_invalid_values(pos: Vec3, yaw: f32, pitch: f32) -> bool {
    pos.x.is_nan() || pos.y.is_nan() || pos.z.is_nan() || !yaw.is_finite() || !pitch.is_finite()
}

/// The x and z clamp of `absSnapTo`.
fn clamp_horizontal(pos: Vec3) -> Vec3 {
    Vec3::new(
        pos.x.clamp(-MOVE_XZ, MOVE_XZ),
        pos.y,
        pos.z.clamp(-MOVE_XZ, MOVE_XZ),
    )
}

/// Paper's "moved too quickly" condition: `moved > max(metersPerTick, (multiplier * packets *
/// speed)²)`, where `moved` is the squared distance minus the expected one. Vanilla's is
/// `moved > metersPerTick * packets`; both agree for one move packet per tick.
fn moved_too_quickly(
    moved: f64,
    delta_packets: i32,
    speed: f64,
    multiplier: f64,
    meters_per_tick: f32,
) -> bool {
    #[allow(clippy::cast_precision_loss, reason = "Java's `(float) deltaPackets`")]
    let packets = f64::from(delta_packets as f32);
    let scaled = multiplier * packets * speed;
    moved > f64::from(meters_per_tick).max(scaled * scaled)
}

/// About how many blocks the collision pass of a move by `delta` reads in a level `height`
/// blocks high: the box between both ends, with room for the mover itself.
fn swept_blocks(delta: Vec3, height: i32) -> f64 {
    (delta.x.abs() + 4.0) * (delta.y.abs().min(f64::from(height)) + 4.0) * (delta.z.abs() + 4.0)
}

/// Vanilla's (and Paper's) WARN line for a move that was too quick: the distances from the
/// position at the start of the tick, formatted like Java (M4 design D8).
fn too_quickly_message(name: &str, dx: f64, dy: f64, dz: f64) -> String {
    format!(
        "{name} moved too quickly! {},{},{}",
        java_double(dx),
        java_double(dy),
        java_double(dz)
    )
}

/// Wall-clock milliseconds since the Unix epoch divided by 50 (`System.currentTimeMillis() /
/// 50`), for Paper's move allowance.
fn wall_ticks() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis() / 50).ok())
        .unwrap_or(0)
}

/// `Mth.wrapDegrees(float)`: the angle in [-180, 180).
pub(super) fn wrap_degrees(angle: f32) -> f32 {
    let mut wrapped = angle % 360.0;
    if wrapped >= 180.0 {
        wrapped -= 360.0;
    }
    if wrapped < -180.0 {
        wrapped += 360.0;
    }
    wrapped
}

/// `noBlocksAround` (Paper's loop): every block state in the player's box (`aabb`, its
/// pose's), inflated by 0.0625 and extended 0.55 down, is air; a block in a chunk that is not
/// loaded is skipped (`getBlockStateIfLoaded`). States are compared, not shapes: a flower
/// counts as a block.
fn no_blocks_around(chunks: &ChunkManager, aabb: &Aabb) -> bool {
    let min = [aabb[0] - 0.0625, aabb[1] - 0.0625 - 0.55, aabb[2] - 0.0625];
    let max = [aabb[3] + 0.0625, aabb[4] + 0.0625, aabb[5] + 0.0625];
    let [x0, y0, z0, x1, y1, z1] =
        [min[0], min[1], min[2], max[0], max[1], max[2]].map(floor_block);
    for x in x0..=x1 {
        for z in z0..=z1 {
            let Some(chunk) = chunks.get(ChunkPos::new(x >> 4, z >> 4)) else {
                continue;
            };
            // `x & 15` and `z & 15` are 0..=15.
            #[allow(clippy::cast_sign_loss, reason = "masked to 0..=15")]
            let (local_x, local_z) = ((x & 15) as usize, (z & 15) as usize);
            for y in y0..=y1 {
                if !blocks::is_air(chunk.block(local_x, y, local_z)) {
                    return false;
                }
            }
        }
    }
    true
}

/// The chunk holding the feet position `pos`.
fn feet_chunk(pos: Vec3) -> ChunkPos {
    ChunkPos::new(floor_block(pos.x) >> 4, floor_block(pos.z) >> 4)
}

/// `Mth.floor` of a clamped coordinate.
fn floor_block(value: f64) -> i32 {
    // Positions are clamped to ±3.0E7 (y to ±2.0E7) plus a few blocks, so this fits.
    #[allow(clippy::cast_possible_truncation, reason = "coordinates are clamped")]
    let floored = value.floor() as i32;
    floored
}

/// Formats a double like Java's `Double.toString` (JDK 19+): the shortest decimal that
/// rounds to the value (a two-digit one when it is closer and the shortest has one digit),
/// as plain decimal for magnitudes in [1e-3, 1e7) with at least one fraction digit, and as
/// `d.dddE±n` otherwise. Log lines compared with Paper's use it.
pub(super) fn java_double(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_owned();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_owned();
    }
    if value == 0.0 {
        return if value.is_sign_negative() {
            "-0.0"
        } else {
            "0.0"
        }
        .to_owned();
    }
    let (mut digits, mut exponent) = shortest_digits(value);
    if digits.len() == 1 {
        // Java picks the closest decimal of length 1 or 2 when the shortest has one digit.
        let closest = format!("{:.1e}", value.abs());
        if closest.parse::<f64>().ok() == Some(value.abs()) {
            (digits, exponent) = split_exp(&closest);
        }
    }
    let sign = if value < 0.0 { "-" } else { "" };
    let mut text = String::from(sign);
    if (-3..7).contains(&exponent) {
        if exponent >= 0 {
            let int_len = usize::try_from(exponent).unwrap_or(0) + 1;
            if digits.len() <= int_len {
                text.push_str(&digits);
                text.push_str(&"0".repeat(int_len - digits.len()));
                text.push_str(".0");
            } else {
                text.push_str(&digits[..int_len]);
                text.push('.');
                text.push_str(&digits[int_len..]);
            }
        } else {
            text.push_str("0.");
            text.push_str(&"0".repeat(usize::try_from(-exponent - 1).unwrap_or(0)));
            text.push_str(&digits);
        }
    } else {
        text.push_str(&digits[..1]);
        text.push('.');
        text.push_str(if digits.len() > 1 { &digits[1..] } else { "0" });
        text.push('E');
        text.push_str(&exponent.to_string());
    }
    text
}

/// The shortest round-trip significant digits of `|value|` (no trailing zeros) and the
/// decimal exponent of the first digit.
fn shortest_digits(value: f64) -> (String, i32) {
    split_exp(&format!("{:e}", value.abs()))
}

/// Splits Rust's `{:e}` output (`d.ddde±n`) into its digits without the point and trailing
/// zeros, and its exponent.
fn split_exp(text: &str) -> (String, i32) {
    let (mantissa, exponent) = text.split_once('e').unwrap_or((text, "0"));
    let mut digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    while digits.len() > 1 && digits.ends_with('0') {
        digits.pop();
    }
    (digits, exponent.parse().unwrap_or(0))
}

/// One uniform float in `[0, 1)`: this read-only move path has no entity random, so it draws
/// from fresh UUID bits (as the swim sound's pitch does).
fn random_unit() -> f32 {
    let bits = uuid::Uuid::new_v4().as_u128();
    #[allow(clippy::cast_precision_loss, reason = "24 bits fit an f32 exactly")]
    let unit = ((bits >> 40) & 0xFF_FFFF) as f32 / 16_777_216.0;
    unit
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `Pose.eye_height`: each pose's official eye height times the scale attribute,
    /// except sleeping, whose fixed dimensions never scale.
    #[test]
    fn pose_eye_heights_follow_the_pose_and_scale() {
        use physics::Pose;
        let widened = |eye: f32, scale: f32| f64::from(eye * scale);
        assert_eq!(Pose::Standing.eye_height(1.0), widened(1.62, 1.0));
        assert_eq!(Pose::Crouching.eye_height(1.0), widened(1.27, 1.0));
        assert_eq!(Pose::Swimming.eye_height(1.0), widened(0.4, 1.0));
        assert_eq!(Pose::FallFlying.eye_height(2.0), widened(0.4, 2.0));
        assert_eq!(Pose::SpinAttack.eye_height(2.0), widened(0.4, 2.0));
        assert_eq!(Pose::Crouching.eye_height(2.0), widened(1.27, 2.0));
        assert_eq!(
            Pose::Sleeping.eye_height(3.0),
            f64::from(0.2_f32),
            "sleeping dimensions are fixed: the float eye height, unscaled"
        );
    }

    /// The packets after a three second stall, a tick falling among them: the allowance is wall
    /// time on top of what was left, so none of them is taken for too frequent.
    #[test]
    fn a_stall_s_move_packets_keep_their_allowance_across_a_tick() {
        let mut movement = Movement::new(Vec3::ZERO);
        movement.count_move_packet(1000, true);
        movement.known_move_packets = movement.received_move_packets;
        for (tick, packets) in [30, 25].into_iter().enumerate() {
            for packet in 1..=packets {
                let counted = movement.count_move_packet(1060, true);
                assert_eq!(counted, packet, "after {tick} ticks");
            }
            movement.known_move_packets = movement.received_move_packets;
        }
    }

    #[test]
    fn java_double_matches_java() {
        let cases: &[(f64, &str)] = &[
            (11.0, "11.0"),
            (0.0, "0.0"),
            (-0.0, "-0.0"),
            (3.0E7, "3.0E7"),
            (-3.0E7, "-3.0E7"),
            (0.1 + 0.2, "0.30000000000000004"),
            (1.0E-4, "1.0E-4"),
            (0.001, "0.001"),
            (9_999_999.0, "9999999.0"),
            (10_000_000.0, "1.0E7"),
            (2.999_999_95E7, "2.99999995E7"),
            (100.5, "100.5"),
            (-2.25, "-2.25"),
            (1.0, "1.0"),
            (123_456.789, "123456.789"),
            (0.012_5, "0.0125"),
            (1.0E23, "1.0E23"),
            (2.0E23, "2.0E23"),
            (f64::MAX, "1.7976931348623157E308"),
            // Java picks a closer two-digit decimal: Double.MIN_VALUE is 4.9E-324.
            (f64::from_bits(1), "4.9E-324"),
            (f64::NAN, "NaN"),
            (f64::INFINITY, "Infinity"),
            (f64::NEG_INFINITY, "-Infinity"),
        ];
        for (value, expected) in cases {
            assert_eq!(java_double(*value), *expected, "{value:e}");
        }
    }

    #[test]
    fn too_quickly_line_matches_papers() {
        assert_eq!(
            too_quickly_message("Alex", 11.0, 0.0, 0.0),
            "Alex moved too quickly! 11.0,0.0,0.0"
        );
        assert_eq!(
            too_quickly_message("Bob", 2.999_999_95E7, -(0.1 + 0.2), 1.0E-4),
            "Bob moved too quickly! 2.99999995E7,-0.30000000000000004,1.0E-4"
        );
    }

    #[test]
    fn degrees_wrap_like_mth() {
        assert!((wrap_degrees(190.0) - -170.0).abs() < 1e-4);
        assert!((wrap_degrees(-190.0) - 170.0).abs() < 1e-4);
        assert!((wrap_degrees(180.0) - -180.0).abs() < 1e-4);
        assert!((wrap_degrees(720.5) - 0.5).abs() < 1e-4);
        assert!((wrap_degrees(-180.0) - -180.0).abs() < 1e-4);
    }

    #[test]
    fn invalid_values_are_nan_coordinates_or_non_finite_rotations() {
        assert!(contains_invalid_values(
            Vec3::new(f64::NAN, 0.0, 0.0),
            0.0,
            0.0
        ));
        assert!(contains_invalid_values(Vec3::ZERO, f32::INFINITY, 0.0));
        assert!(contains_invalid_values(Vec3::ZERO, 0.0, f32::NAN));
        // Infinite coordinates are clamped, not rejected.
        assert!(!contains_invalid_values(
            Vec3::new(f64::INFINITY, f64::NEG_INFINITY, 0.0),
            0.0,
            0.0
        ));
    }

    #[test]
    fn speed_threshold_is_papers() {
        // One packet: 100 squared blocks (10 blocks) on foot, like vanilla.
        assert!(!moved_too_quickly(100.0, 1, 1.0, 10.0, METERS_PER_TICK));
        assert!(moved_too_quickly(121.0, 1, 1.0, 10.0, METERS_PER_TICK));
        // Two packets: Paper allows (10 * 2)² = 400 (vanilla 200).
        assert!(!moved_too_quickly(399.0, 2, 1.0, 10.0, METERS_PER_TICK));
        assert!(moved_too_quickly(401.0, 2, 1.0, 10.0, METERS_PER_TICK));
        // A faster walk speed widens the allowance.
        assert!(!moved_too_quickly(399.0, 1, 2.0, 10.0, METERS_PER_TICK));
    }

    #[test]
    fn move_allowance_counts_packets_per_tick() {
        let mut movement = Movement::new(Vec3::ZERO);
        // The first move starts with the allowance of a client that stood still, whatever the
        // clock says.
        assert_eq!(movement.count_move_packet(1_000_000_000, true), 1);
        assert_eq!(movement.allowed_player_ticks, ALLOWED_TICKS_RESET - 1);
        for expected in 2..=8 {
            assert_eq!(movement.count_move_packet(1_000_000_000, true), expected);
        }
        // A long silence, a clock set back: never more than the maximum, never below one.
        movement.count_move_packet(2_000_000_000, true);
        assert_eq!(movement.allowed_player_ticks, MAX_ALLOWED_TICKS - 1);
        movement.count_move_packet(5, true);
        assert_eq!(movement.allowed_player_ticks, MAX_ALLOWED_TICKS - 2);
        // With a small allowance, a sixth packet in a tick counts as one.
        let mut movement = Movement::new(Vec3::ZERO);
        movement.last_tick = Some(1_000);
        movement.allowed_player_ticks = 1;
        for expected in 1..=5 {
            assert_eq!(movement.count_move_packet(1_000, true), expected);
        }
        assert_eq!(movement.count_move_packet(1_000, true), 1);
        // A move that changes nothing resets the allowance to 20.
        movement.count_move_packet(1_000, false);
        assert_eq!(movement.allowed_player_ticks, ALLOWED_TICKS_RESET);
    }
}
