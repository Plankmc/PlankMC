//! The move handler's collision checks, server-side motion and flying kick (M10 design D42),
//! through the game loop on a stone floor (top at y = −60).

#![allow(
    clippy::float_cmp,
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    reason = "exact values and small block coordinates in tests"
)]

use std::time::{Duration, Instant};

use plank_ports::testing::MemoryStorage;
use plank_ports::{JoinRequest, Outbound, SpawnPoint, WorldInfo};
use plank_protocol::packets::play::{
    self, AcceptTeleportation, ClientTickEnd, Disconnect, MovePlayerPos, PlayerLoaded,
};
use plank_protocol::{Decode, Packet};
use plank_types::{BlockPos, Difficulty, GameProfile};

use super::super::super::tests::levels::{state_with_levels, three_levels};
use super::super::super::tests::{Channel, Recorder, pump, state_with};
use super::*;
use crate::Inbound;
use crate::game::player::{LevelChange, LevelTransition};

const FLOOR_Y: i32 = -61;

fn world_info() -> WorldInfo {
    plank_mojang::testing::install_registries().expect("official server jar");
    WorldInfo::transient(
        "world",
        5,
        SpawnPoint {
            pos: BlockPos::new(0, -60, 0),
            yaw: 0.0,
            pitch: 0.0,
            ..Default::default()
        },
        Difficulty::Easy,
        false,
    )
}

/// A joined survival player on a stone floor, its join teleport confirmed and loaded.
struct Rig {
    state: ServerState,
    client: Recorder,
    spawn: Vec3,
    storage: std::sync::Arc<MemoryStorage>,
    channel: Channel,
}

impl Rig {
    fn new() -> Self {
        let (state, storage, channel) = state_with(2, |_| {}, world_info());
        Self::assemble(state, storage, channel)
    }

    /// As [`Rig::new`], with the nether loaded beside the overworld.
    fn with_nether() -> Self {
        let (state, storage, channel) =
            state_with_levels(three_levels(), &[plank_ports::LevelId::NETHER]);
        Self::assemble(state, storage, channel)
    }

    fn assemble(
        mut state: ServerState,
        storage: std::sync::Arc<MemoryStorage>,
        channel: Channel,
    ) -> Self {
        let client = Recorder::default();
        state.handle(
            Inbound::Join(JoinRequest {
                connection: 1,
                profile: GameProfile::offline("Alex"),
                client_info: None,
                latency_ms: 0,
                address: None,
                sink: Box::new(client.clone()),
            }),
            Instant::now(),
        );
        pump(&mut state, &storage, &channel);
        state.tick(Instant::now());
        pump(&mut state, &storage, &channel);
        state.tick(Instant::now());
        let spawn = state.players[&1].pos();
        let mut rig = Self {
            state,
            client,
            spawn,
            storage,
            channel,
        };
        for cx in -3..=3 {
            for cz in -3..=3 {
                for x in 0..16 {
                    for z in 0..16 {
                        rig.set_block(
                            BlockPos::new(cx * 16 + x, FLOOR_Y, cz * 16 + z),
                            "minecraft:stone",
                        );
                    }
                }
            }
        }
        rig.send(play::Serverbound::AcceptTeleportation(
            AcceptTeleportation {
                teleport_id: VarInt(1),
                x: spawn.x,
                y: spawn.y,
                z: spawn.z,
                yaw: 0.0,
                pitch: 0.0,
            },
        ));
        rig.send(play::Serverbound::PlayerLoaded(PlayerLoaded));
        rig.tick();
        rig
    }

    /// Places `name`'s default state at `pos` when its chunk is loaded.
    fn set_block(&mut self, pos: BlockPos, name: &str) {
        let state = plank_data::blocks::default_state(name).unwrap();
        self.set_state(pos, state);
    }

    fn set_state(&mut self, pos: BlockPos, state: u16) {
        if let Some(chunk) = self.state.world.chunks.get_mut(pos.chunk()) {
            #[allow(clippy::cast_sign_loss, reason = "masked to 0..=15")]
            chunk.set_block((pos.x & 15) as usize, pos.y, (pos.z & 15) as usize, state);
        }
    }

    fn send(&mut self, packet: play::Serverbound) {
        self.state.handle(
            Inbound::Packet {
                connection: 1,
                packet,
            },
            Instant::now(),
        );
    }

    fn tick(&mut self) {
        self.state.tick(Instant::now());
    }

    fn ticks(&mut self, n: usize) {
        for _ in 0..n {
            self.tick();
        }
    }

    /// One client tick: a move to `at` with `flags`, then `client_tick_end`.
    fn move_to(&mut self, at: Vec3, flags: u8) {
        self.send(play::Serverbound::MovePlayerPos(MovePlayerPos {
            x: at.x,
            y: at.y,
            z: at.z,
            flags,
        }));
        self.send(play::Serverbound::ClientTickEnd(ClientTickEnd));
    }

    fn offset(&self, dx: f64, dy: f64, dz: f64) -> Vec3 {
        Vec3::new(self.spawn.x + dx, self.spawn.y + dy, self.spawn.z + dz)
    }

    fn player(&mut self) -> &mut Player {
        self.state.players.get_mut(&1).unwrap()
    }

    fn pos(&self) -> Vec3 {
        self.state.players[&1].pos()
    }

    fn decoded<P: Packet + Decode>(&self) -> Vec<P> {
        self.client
            .0
            .lock()
            .unwrap()
            .iter()
            .filter_map(|m| match m {
                Outbound::Packet(bytes) => {
                    let mut body: &[u8] = bytes;
                    let id = VarInt::decode(&mut body).ok()?;
                    (id.0 == P::ID)
                        .then(|| plank_protocol::decode_exact::<P>(body).ok())
                        .flatten()
                }
                _ => None,
            })
            .collect()
    }

    fn positions(&self) -> Vec<PlayerPosition> {
        self.decoded()
    }

    fn kicked_for_flying(&self) -> bool {
        self.decoded::<Disconnect>()
            .iter()
            .any(|d| d.reason == TextComponent::translatable(FLYING, vec![]))
    }

    fn online(&self) -> bool {
        self.state
            .players
            .get(&1)
            .is_some_and(|p| !p.is_disconnected())
    }
}

#[test]
fn moved_wrongly_tolerance_and_resync() {
    // A cobweb's stuck multiplier makes the server's own move fall short of the client's.
    // The contact pass sets the multiplier after the tick's travel, so the next move meets it.
    let mut rig = Rig::new();
    let cobweb = Vec3::new(0.25, 0.05, 0.25);
    rig.state.players_server_travel();
    rig.player().movement.vitals.body.stuck_speed = cobweb;
    // 0.3 sideways: the server moves 0.075, 0.225 short (0.050625 squared): tolerated.
    let target = rig.offset(0.3, 0.0, 0.0);
    rig.move_to(target, play::move_flags::ON_GROUND);
    assert_eq!(rig.pos(), target);
    assert_eq!(rig.positions().len(), 1, "only the join teleport");
    // The stuck move zeroes the motion and spends the multiplier.
    assert_eq!(
        rig.player().movement.vitals.body.stuck_speed,
        Vec3::ZERO,
        "spent"
    );
    // Vertical shortfalls never count (vanilla's `yDist` test always holds).
    rig.tick();
    rig.state.players_server_travel();
    rig.player().movement.vitals.body.stuck_speed = cobweb;
    let up = Vec3::new(target.x, target.y + 1.0, target.z);
    rig.move_to(up, 0);
    assert_eq!(rig.pos(), up);
    assert_eq!(rig.positions().len(), 1);
    // 0.4 sideways: 0.3 short (0.09 squared): moved wrongly, resynced to where it started with
    // the move's rotation.
    rig.tick();
    rig.state.players_server_travel();
    rig.player().movement.vitals.body.stuck_speed = cobweb;
    rig.send(play::Serverbound::MovePlayerPosRot(
        play::MovePlayerPosRot {
            x: up.x + 0.4,
            y: up.y,
            z: up.z,
            yaw: 30.0,
            pitch: 10.0,
            flags: 0,
        },
    ));
    rig.send(play::Serverbound::ClientTickEnd(ClientTickEnd));
    let positions = rig.positions();
    assert_eq!(positions.len(), 2);
    let resync = &positions[1];
    assert_eq!(resync.teleport_id.0, 2);
    assert_eq!((resync.x, resync.y, resync.z), (up.x, up.y, up.z));
    assert_eq!((resync.yaw, resync.pitch), (30.0, 10.0));
    assert_eq!(resync.relative, 0);
    assert_eq!(rig.pos(), up);
    assert!(rig.online());
}

#[test]
fn clipping_into_a_block_is_refused() {
    let mut rig = Rig::new();
    let wall_x = rig.spawn.x.floor() as i32 + 2;
    let block_z = rig.spawn.z.floor() as i32;
    for y in [-60, -59] {
        rig.set_block(BlockPos::new(wall_x, y, block_z), "minecraft:stone");
    }
    // The client claims to stand 0.2 inside the wall: the server's move stops at the face
    // (0.2 short, tolerated), but the box at the target touches a block it did not touch.
    // Where a client stops against the wall: the box is 0.3F (as a double) wide each side.
    let face = f64::from(wall_x) - f64::from(0.3_f32);
    let target = Vec3::new(face + 0.2, rig.spawn.y, rig.spawn.z);
    rig.move_to(target, play::move_flags::ON_GROUND);
    assert_eq!(rig.positions().len(), 2, "resynced");
    assert_eq!(rig.pos(), rig.spawn);
    // Up to the face is accepted.
    rig.send(play::Serverbound::AcceptTeleportation(
        AcceptTeleportation {
            teleport_id: VarInt(2),
            x: rig.spawn.x,
            y: rig.spawn.y,
            z: rig.spawn.z,
            yaw: 0.0,
            pitch: 0.0,
        },
    ));
    rig.tick();
    let touching = Vec3::new(face, rig.spawn.y, rig.spawn.z);
    rig.move_to(touching, play::move_flags::ON_GROUND);
    assert_eq!(rig.positions().len(), 2);
    assert_eq!(rig.pos(), touching);
    // Creative players are never "moved wrongly", but still cannot clip into a new block.
    rig.player().game_mode = GameMode::Creative;
    rig.tick();
    rig.move_to(target, play::move_flags::ON_GROUND);
    assert_eq!(rig.positions().len(), 3);
    assert_eq!(rig.pos(), touching);
}

#[test]
fn first_floating_move_not_counted() {
    // Paper: the standing tick's travel collides below, so the move off the ground still
    // "stands on something"; only the next move counts as floating.
    let mut rig = Rig::new();
    rig.tick();
    rig.move_to(rig.offset(0.0, 2.0, 0.0), 0);
    assert!(!rig.player().movement.client_is_floating);
    rig.ticks(100);
    assert!(rig.online(), "a single move up is never kicked");

    // The second move (no vertical change) floats: kicked after 80 ticks.
    rig.move_to(rig.offset(0.0, 2.0, 0.0), 0);
    assert!(rig.player().movement.client_is_floating);
    rig.ticks(80);
    assert!(rig.online(), "80 floating ticks are allowed");
    rig.tick();
    assert!(rig.kicked_for_flying());
}

/// `tickPlayer` counts a floating player only while it is not a passenger: a rider whose
/// vehicle is in the air is never kicked for floating, and the flag clears.
#[test]
fn a_passenger_is_never_counted_as_floating() {
    let mut rig = Rig::new();
    rig.tick();
    rig.move_to(rig.offset(0.0, 2.0, 0.0), 0);
    rig.move_to(rig.offset(0.0, 2.0, 0.0), 0);
    assert!(rig.player().movement.client_is_floating);
    let horse = rig
        .state
        .summon_entity("minecraft:horse", rig.spawn, None)
        .unwrap();
    rig.player().set_vehicle(Some(horse));
    rig.ticks(100);
    assert!(rig.online(), "a passenger is never kicked for floating");
    assert!(!rig.player().movement.client_is_floating);
}

#[test]
fn flying_kick_real_shapes_and_pose() {
    // A stone block above the head: the standing box (inflated by 0.0625) reaches it, the
    // crouching one does not.
    for (crouching, kicked) in [(false, false), (true, true)] {
        let mut rig = Rig::new();
        let block_y = -55;
        // The standing box ends 0.03 under the block, its inflated top 0.0325 into it.
        let feet_y = -56.83;
        let column = BlockPos::new(
            rig.spawn.x.floor() as i32,
            block_y,
            rig.spawn.z.floor() as i32,
        );
        rig.set_block(column, "minecraft:stone");
        // The shift key reaches the pose at the next entity tick, which the tick's travel
        // reads.
        rig.state.tracking.set_shift_key(1, crouching);
        rig.tick();
        let float = Vec3::new(rig.spawn.x, feet_y, rig.spawn.z);
        rig.move_to(float, 0);
        rig.ticks(2);
        rig.move_to(float, 0);
        rig.ticks(81);
        assert_eq!(rig.kicked_for_flying(), kicked, "crouching {crouching}");
    }

    // Standing on a bottom slab (its real shape, 0.5 high): the travel lands on it, so the
    // move off it is not counted either.
    let mut rig = Rig::new();
    let slab = plank_data::blocks::default_state("minecraft:stone_slab").unwrap();
    let cell = BlockPos::new(rig.spawn.x.floor() as i32, -60, rig.spawn.z.floor() as i32);
    rig.set_state(cell, slab);
    let on_slab = rig.offset(0.0, 0.5, 0.0);
    rig.move_to(on_slab, play::move_flags::ON_GROUND);
    assert_eq!(rig.pos(), on_slab);
    rig.ticks(2);
    rig.move_to(rig.offset(0.0, 3.0, 0.0), 0);
    assert!(!rig.player().movement.client_is_floating);

    // Levitation never floats.
    let mut rig = Rig::new();
    let levitation =
        plank_items::registry::id_of("minecraft:mob_effect", "minecraft:levitation").unwrap();
    rig.player()
        .living
        .effects
        .add(plank_game::living::effects::MobEffectInstance::new(
            levitation, 200, 0,
        ));
    rig.move_to(rig.offset(0.0, 2.0, 0.0), 0);
    rig.ticks(2);
    rig.move_to(rig.offset(0.0, 2.0, 0.0), 0);
    assert!(!rig.player().movement.client_is_floating);
}

/// `handlePlayerPositionChange`: a player in a Riptide spin (`isAutoSpinAttack`) never counts
/// as floating, like a fall-flying one.
#[test]
fn a_spinning_player_is_never_counted_as_floating() {
    let mut rig = Rig::new();
    rig.tick();
    rig.player().living.spin_attack_ticks = plank_game::interaction::shoot::RIPTIDE_TICKS;
    rig.player().living.use_state.flags |= plank_game::interaction::shoot::SPIN_FLAG;
    rig.move_to(rig.offset(0.0, 2.0, 0.0), 0);
    rig.ticks(2);
    rig.move_to(rig.offset(0.0, 2.0, 0.0), 0);
    assert!(
        !rig.player().movement.client_is_floating,
        "a spinning player is not floating"
    );
    rig.ticks(100);
    assert!(
        rig.online(),
        "a spinning player is never kicked for floating"
    );
}

/// `ServerPlayer.teleportTo` (the command teleport across levels) resets the flying counter
/// (`resetFlyingTicks`); a plain level transition (a portal, the pearl) does not. The flag
/// itself is not cleared by the reset.
#[test]
fn a_command_level_change_resets_the_flying_ticks() {
    let mut rig = Rig::with_nether();
    rig.tick();
    rig.move_to(rig.offset(0.0, 2.0, 0.0), 0);
    rig.ticks(2);
    rig.move_to(rig.offset(0.0, 2.0, 0.0), 0);
    rig.ticks(79);
    assert_eq!(rig.player().movement.above_ground_ticks, 79);
    assert!(rig.player().movement.client_is_floating);
    let to_nether = LevelTransition::new(
        plank_ports::LevelId::NETHER,
        Vec3::new(8.5, 70.0, 8.5),
        0.0,
        0.0,
    )
    .with_reset_flying_ticks();
    assert_eq!(rig.state.change_level(1, to_nether), LevelChange::Moved);
    assert_eq!(
        rig.player().movement.above_ground_ticks,
        0,
        "teleportTo resets the flying counter"
    );
    assert!(
        rig.player().movement.client_is_floating,
        "resetFlyingTicks clears the counters, not the flag"
    );
    // A transition without the reset (a portal) keeps counting from where it was.
    rig.player().movement.above_ground_ticks = 79;
    let back = LevelTransition::new(
        plank_ports::LevelId::OVERWORLD,
        Vec3::new(0.5, -60.0, 0.5),
        0.0,
        0.0,
    );
    assert_eq!(rig.state.change_level(1, back), LevelChange::Moved);
    assert_eq!(rig.player().movement.above_ground_ticks, 79);
}

/// One step of `sqrt(squared)` blocks along X from the spawn.
fn far_move(rig: &Rig, squared: f64) -> Vec3 {
    rig.offset(squared.sqrt(), 0.0, 0.0)
}

#[test]
fn speed_check_with_knockback_velocity() {
    // 100.1 squared blocks: corrected for a player at rest (expected 0.0784²)...
    let mut rig = Rig::new();
    let target = far_move(&rig, 100.1);
    rig.move_to(target, play::move_flags::ON_GROUND);
    assert_eq!(rig.positions().len(), 2, "corrected at rest");

    // ...accepted right after a knockback (a standing player struck from the west, D26): the
    // tick's travel (on the ground: the stone's friction 0.6 × 0.91) leaves
    // (0.2184, 0.2752, 0), 0.123 squared blocks of allowance.
    let mut rig = Rig::new();
    rig.player().movement.vitals.body.motion = Vec3::new(0.4, 0.3608, 0.0);
    rig.tick();
    let target = far_move(&rig, 100.1);
    rig.move_to(target, play::move_flags::ON_GROUND);
    assert_eq!(rig.positions().len(), 1, "accepted with the knockback");
    assert_eq!(rig.pos(), target);
    let motion = rig.player().movement.vitals.body.motion;
    assert!(
        (motion.x - 0.4 * f64::from(0.6_f32 * 0.91_f32)).abs() < 1e-9,
        "{motion:?}"
    );
    assert!(
        (motion.y - (0.3608 - 0.08) * f64::from(0.98_f32)).abs() < 1e-9,
        "{motion:?}"
    );
}

/// `player_movement_check` off (`shouldCheckPlayerMovement`): the speed check is skipped
/// (the far move is accepted); on (the default) it is corrected.
#[test]
fn the_movement_check_rule_gates_the_speed_check() {
    let mut rig = Rig::new();
    rig.state
        .console_command("gamerule player_movement_check false");
    let target = far_move(&rig, 100.1);
    rig.move_to(target, play::move_flags::ON_GROUND);
    assert_eq!(rig.positions().len(), 1, "the join teleport only");
    assert_eq!(rig.pos(), target);

    let mut rig = Rig::new();
    let target = far_move(&rig, 100.1);
    rig.move_to(target, play::move_flags::ON_GROUND);
    assert_eq!(rig.positions().len(), 2, "corrected with the rule on");
}

/// `elytra_movement_check` off: a gliding player is not speed checked at all; on (the
/// default) a glide beyond the 300-squared-block allowance is corrected.
#[test]
fn the_elytra_movement_check_rule_gates_the_gliding_allowance() {
    let mut rig = Rig::new();
    rig.player().living.fall_flying = true;
    let target = far_move(&rig, 200.0);
    rig.move_to(target, 0);
    assert_eq!(rig.positions().len(), 1, "accepted gliding");

    let mut rig = Rig::new();
    rig.player().living.fall_flying = true;
    rig.state
        .console_command("gamerule elytra_movement_check false");
    let target = far_move(&rig, 400.0);
    rig.move_to(target, 0);
    assert_eq!(rig.positions().len(), 1, "not checked at all");

    let mut rig = Rig::new();
    rig.player().living.fall_flying = true;
    let target = far_move(&rig, 400.0);
    rig.move_to(target, 0);
    assert_eq!(rig.positions().len(), 2, "corrected beyond 300");
}

#[test]
fn explosion_velocity_allowance() {
    // An explosion push (`push_player`) of 1 block per tick upwards allows 0.68 squared blocks
    // more on the next move.
    let mut rig = Rig::new();
    let id = rig.state.players[&1].entity_id();
    rig.state.push_player(id, Vec3::new(0.0, 1.0, 0.0));
    let target = far_move(&rig, 100.5);
    rig.move_to(target, play::move_flags::ON_GROUND);
    assert_eq!(rig.positions().len(), 1, "accepted after the push");

    // Twenty ticks later the motion has settled back to rest: corrected again.
    let mut rig = Rig::new();
    let id = rig.state.players[&1].entity_id();
    rig.state.push_player(id, Vec3::new(0.0, 1.0, 0.0));
    rig.ticks(20);
    let target = far_move(&rig, 100.5);
    rig.move_to(target, play::move_flags::ON_GROUND);
    assert_eq!(rig.positions().len(), 2, "corrected once settled");
    let motion = rig.state.players[&1].movement.vitals.body.motion;
    assert!(
        (motion.y + 0.08 * f64::from(0.98_f32)).abs() < 1e-9,
        "{motion:?}"
    );
}

#[test]
fn travel_rests_falls_and_jumps() {
    let mut rig = Rig::new();
    // At rest on the floor: (0, −0.0784, 0), standing on something.
    rig.player().movement.vitals.body.motion = Vec3::ZERO;
    rig.ticks(3);
    // The first travel has no movement to collide with; the second lands.
    rig.state.players_server_travel();
    rig.state.players_server_travel();
    let player = &rig.state.players[&1];
    assert!((player.movement.vitals.body.motion.y + 0.0784).abs() < 1e-6);
    assert!(player.movement.vertical_collision_below);
    // A jump (leaving the ground upwards) sets the jump power 0.42.
    let up = rig.offset(0.0, 0.42, 0.0);
    rig.move_to(up, 0);
    let motion = rig.state.players[&1].movement.vitals.body.motion;
    assert!((motion.y - f64::from(0.42_f32)).abs() < 1e-9, "{motion:?}");
    // `Entity.needsSync` (the move handler's `jumpFromGround`).
    assert!(rig.state.players[&1].movement.vitals.body.needs_sync);
    // In the air the travel falls under gravity and drag, and stands on nothing.
    rig.state.players_server_travel();
    let player = &rig.state.players[&1];
    assert!(!player.movement.vertical_collision_below);
    let expected = (f64::from(0.42_f32) - 0.08) * f64::from(0.98_f32);
    assert!((player.movement.vitals.body.motion.y - expected).abs() < 1e-9);
}

/// `ServerPlayer.jumpFromGround` awards `minecraft:jump` on a jump off the ground, and only
/// on one: a walk on the ground and an upward move without leaving the ground count nothing.
#[test]
fn a_ground_jump_awards_the_jump_statistic() {
    let mut rig = Rig::new();
    rig.player().movement.vitals.body.motion = Vec3::ZERO;
    rig.ticks(3);
    rig.state.players_server_travel();
    rig.state.players_server_travel();
    let key = plank_game::stat::StatKey::custom(plank_game::stat::custom::JUMP);
    // A walk on the ground: not a jump.
    rig.move_to(rig.offset(0.1, 0.0, 0.0), play::move_flags::ON_GROUND);
    rig.state.flush_awards();
    assert_eq!(rig.state.players[&1].stats().get(&key), 0, "a walk");
    // Leaving the ground upwards: one jump.
    rig.tick();
    rig.state.players_server_travel();
    rig.move_to(rig.offset(0.1, 0.42, 0.0), 0);
    rig.state.flush_awards();
    assert_eq!(rig.state.players[&1].stats().get(&key), 1, "one jump");
    // A move that stays on the ground adds nothing.
    rig.tick();
    rig.state.players_server_travel();
    rig.move_to(rig.offset(0.2, 0.0, 0.0), play::move_flags::ON_GROUND);
    rig.state.flush_awards();
    assert_eq!(rig.state.players[&1].stats().get(&key), 1, "still one");
}

/// A sprinting jump adds the forward boost at most once per 250 ms of real time: an immediate
/// second sprinting jump gets the rise but no boost.
#[test]
fn a_second_sprint_jump_too_soon_gets_no_boost() {
    let mut rig = Rig::new();
    rig.player().movement.vitals.body.motion = Vec3::ZERO;
    rig.ticks(3);
    rig.state.players_server_travel();
    rig.state.players_server_travel();
    let spawn = rig.spawn;
    let reset_ground = |rig: &mut Rig| {
        let player = rig.player();
        player.movement.last_good = spawn;
        player.movement.travel_on_ground = Some(true);
        player.movement.vitals.body.motion = Vec3::ZERO;
        player.movement.sprinting = true;
    };
    // The first sprinting jump (yaw 0: the boost is +z) carries the boost.
    reset_ground(&mut rig);
    rig.move_to(rig.offset(0.0, 0.42, 0.0), 0);
    let motion = rig.state.players[&1].movement.vitals.body.motion;
    assert!((motion.y - f64::from(0.42_f32)).abs() < 1e-9, "{motion:?}");
    assert!(
        (motion.z - 0.2).abs() < 1e-9,
        "first jump boosted: {motion:?}"
    );
    // An immediate second sprinting jump rises without the boost.
    reset_ground(&mut rig);
    rig.move_to(rig.offset(0.0, 0.42, 0.0), 0);
    let motion = rig.state.players[&1].movement.vitals.body.motion;
    assert!((motion.y - f64::from(0.42_f32)).abs() < 1e-9, "{motion:?}");
    assert!(motion.z.abs() < 1e-9, "second jump not boosted: {motion:?}");
    // After the interval the boost is granted again.
    reset_ground(&mut rig);
    rig.player().movement.last_sprint_jump = Some(
        Instant::now()
            .checked_sub(Duration::from_millis(300))
            .unwrap(),
    );
    rig.move_to(rig.offset(0.0, 0.42, 0.0), 0);
    let motion = rig.state.players[&1].movement.vitals.body.motion;
    assert!(
        (motion.z - 0.2).abs() < 1e-9,
        "jump after the interval boosted: {motion:?}"
    );
    // A walking jump also refreshes the stamp: with the last grant 300 ms ago, a walking
    // jump takes the grant, and an immediate sprinting jump gets no boost.
    reset_ground(&mut rig);
    rig.player().movement.sprinting = false;
    rig.player().movement.last_sprint_jump = Some(
        Instant::now()
            .checked_sub(Duration::from_millis(300))
            .unwrap(),
    );
    rig.move_to(rig.offset(0.0, 0.42, 0.0), 0);
    reset_ground(&mut rig);
    rig.move_to(rig.offset(0.0, 0.42, 0.0), 0);
    let motion = rig.state.players[&1].movement.vitals.body.motion;
    assert!(
        motion.z.abs() < 1e-9,
        "the walking jump refreshed the stamp: {motion:?}"
    );
}

#[test]
fn players_push_each_other() {
    let mut rig = Rig::new();
    let id = rig.state.players[&1].entity_id();
    let before = rig.state.players[&1].movement.vitals.body.motion;
    // Pushing oneself cancels out; the pusher loses what the pushed gains.
    rig.state
        .apply_player_pushes(1, &[(id, Vec3::new(0.05, 0.0, 0.0))]);
    assert_eq!(rig.state.players[&1].movement.vitals.body.motion, before);
}

/// `LivingEntity.push` does nothing on a sleeping body: another player walking into a
/// sleeper moves neither.
#[test]
fn a_sleeping_player_takes_no_push() {
    let mut rig = Rig::new();
    rig.state.handle(
        Inbound::Join(JoinRequest {
            connection: 2,
            profile: GameProfile::offline("Steve"),
            client_info: None,
            latency_ms: 0,
            address: None,
            sink: Box::new(Recorder::default()),
        }),
        Instant::now(),
    );
    pump(&mut rig.state, &rig.storage, &rig.channel);
    rig.state.tick(Instant::now());
    let sleeper = rig.state.players[&2].entity_id();
    rig.state.players.get_mut(&2).unwrap().set_sleeping(Some(
        plank_game::entity::players::SleepInfo {
            pos: BlockPos::new(0, FLOOR_Y + 1, 0),
            timer: 0,
        },
    ));
    let motions = |rig: &Rig| [1, 2].map(|c| rig.state.players[&c].movement.vitals.body.motion);
    let before = motions(&rig);
    rig.state
        .apply_player_pushes(1, &[(sleeper, Vec3::new(0.05, 0.0, 0.0))]);
    assert_eq!(motions(&rig), before);
}

#[test]
fn movement_suites_unchanged() {
    // The outcomes the M4 movement captures pin on Paper, on a floor: +11 corrected back to the
    // spawn, +10 accepted, a single move up never kicked, two moves up kicked for flying.
    let mut rig = Rig::new();
    rig.move_to(rig.offset(11.0, 0.0, 0.0), play::move_flags::ON_GROUND);
    let positions = rig.positions();
    assert_eq!(positions.len(), 2);
    assert_eq!(
        (positions[1].x, positions[1].y, positions[1].z),
        (rig.spawn.x, rig.spawn.y, rig.spawn.z)
    );
    assert_eq!(positions[1].teleport_id.0, 2);

    let mut rig = Rig::new();
    let ten = rig.offset(10.0, 0.0, 0.0);
    rig.move_to(ten, play::move_flags::ON_GROUND);
    assert_eq!(rig.positions().len(), 1);
    assert_eq!(rig.pos(), ten);

    let mut rig = Rig::new();
    rig.move_to(rig.offset(0.0, 2.0, 0.0), 0);
    rig.ticks(120);
    assert!(rig.online());

    let mut rig = Rig::new();
    rig.move_to(rig.offset(0.0, 2.0, 0.0), 0);
    rig.ticks(2);
    rig.move_to(rig.offset(0.0, 2.0, 0.0), 0);
    rig.ticks(90);
    assert!(rig.kicked_for_flying());
}

#[test]
fn entity_events_move_the_player() {
    use plank_game::entity::events::EntityEvent;
    use plank_game::entity::physics::movement::MoverType;
    let mut rig = Rig::new();
    let id = rig.state.players[&1].entity_id();
    let push = |rig: &mut Rig, event: EntityEvent| {
        rig.state.block_changes.context.events.entities.push(event);
        rig.state.drain_entity_events();
    };
    // `pushEntitiesUp`: a relative teleport with all nine relative bits.
    let start = rig.pos();
    push(
        &mut rig,
        EntityEvent::PlayerTeleportRelative {
            target: id,
            delta: Vec3::new(0.0, 0.5, 0.0),
        },
    );
    assert_eq!(rig.pos(), Vec3::new(start.x, start.y + 0.5, start.z));
    let last = rig.positions().pop().unwrap();
    assert_eq!((last.y, last.relative), (0.5, 0x1FF));
    // A piston moves the player at most 0.51 per axis per game tick.
    let before = rig.pos();
    for _ in 0..2 {
        push(
            &mut rig,
            EntityEvent::PlayerMove {
                target: id,
                mover: MoverType::Piston,
                delta: Vec3::new(1.0, 0.0, 0.0),
            },
        );
    }
    assert!(
        (rig.pos().x - (before.x + 0.51)).abs() < 1e-9,
        "{:?}",
        rig.pos()
    );
    // A shulker lid is not clamped.
    push(
        &mut rig,
        EntityEvent::PlayerMove {
            target: id,
            mover: MoverType::ShulkerBox,
            delta: Vec3::new(0.0, 0.0, 0.7),
        },
    );
    assert!(
        (rig.pos().z - (before.z + 0.7)).abs() < 1e-9,
        "{:?}",
        rig.pos()
    );
}

/// D6: the players are filed in the entity index, so a TNT explosion finds the player: it is
/// hurt, pushed, and its knockback is recorded in its `explode` packet.
#[test]
fn tnt_explosion_hurts_and_pushes_a_filed_player() {
    use plank_protocol::packets::play::Explode;
    let mut rig = Rig::new();
    rig.ticks(2);
    {
        let living = rig.player().living_mut();
        living.invulnerable_time = 0;
        living.damage_cooldown = 0;
    }
    let health = rig.state.players[&1].living().health;
    let at = rig.offset(1.5, 0.0, 0.0);
    let nbt = plank_nbt::Compound::new()
        .with("fuse", 1_i16)
        .with("NoGravity", true);
    rig.state
        .summon_entity("minecraft:tnt", at, Some(&nbt))
        .unwrap();
    rig.ticks(2);
    let player = &rig.state.players[&1];
    assert!(
        player.living().health < health,
        "{}",
        player.living().health
    );
    let explode = rig.decoded::<Explode>();
    let knockback = explode
        .last()
        .and_then(|e| e.player_knockback)
        .expect("knockback recorded");
    // Pushed away from the TNT (towards −x).
    assert!(knockback.x < 0.0, "{knockback:?}");
}

/// D6, D39: a player standing on a stone pressure plate powers it (the plate's entity query
/// sees the player's proxy).
#[test]
fn a_player_on_a_stone_plate_powers_it() {
    let mut rig = Rig::new();
    let block = BlockPos::new(rig.spawn.x.floor() as i32, -60, rig.spawn.z.floor() as i32);
    let unpowered = plank_data::blocks::default_state("minecraft:stone_pressure_plate").unwrap();
    rig.set_state(block, unpowered);
    // A small move on the plate records the contact for the next living tick.
    rig.move_to(rig.offset(0.01, 0.0, 0.0), play::move_flags::ON_GROUND);
    rig.ticks(3);
    #[allow(clippy::cast_sign_loss, reason = "masked to 0..=15")]
    let state = rig.state.world.chunks.get(block.chunk()).unwrap().block(
        (block.x & 15) as usize,
        block.y,
        (block.z & 15) as usize,
    );
    assert_ne!(state, unpowered, "the plate is powered");
}

/// M10b (B31, design §7 Q1): a gliding player's server-side travel glides (the motion of
/// `updateFallFlyingMovement`), and a sideways collision that slows the glide by more than 0.3
/// a tick deals `fly_into_wall` `(lateral speed before the glide − after the move) × 10 − 3`,
/// after the travels.
#[test]
fn glide_into_wall_deals_fly_into_wall() {
    let mut rig = Rig::new();
    rig.ticks(2);
    let start = rig.offset(0.0, 3.0, 0.0);
    let wall_z = start.z.floor() as i32 + 1;
    for x in -2..=2 {
        for y in FLOOR_Y..FLOOR_Y + 8 {
            rig.set_block(
                BlockPos::new(start.x.floor() as i32 + x, y, wall_z),
                "minecraft:stone",
            );
        }
    }
    {
        let player = rig.player();
        player.pos = start;
        player.yaw = 0.0;
        player.pitch = 0.0;
        player.living.fall_flying = true;
        player.living.invulnerable_time = 0;
        player.living.damage_cooldown = 0;
        player.movement.travel_on_ground = Some(false);
        player.movement.vitals.body.motion = Vec3::new(0.0, 0.0, 1.5);
    }
    // The glide's motion before the move: lift 1 at pitch 0, the fall turned forward, the
    // lateral motion steered to the look, the drag.
    let glide = physics::fall_flying_motion(Vec3::new(0.0, 0.0, 1.5), 0.0, 0.0, 0.08);
    assert!(
        (glide.y - (-0.018 * f64::from(0.98_f32))).abs() < 1e-12,
        "{glide:?}"
    );
    assert!(
        (glide.z - 1.5018 * f64::from(0.99_f32)).abs() < 1e-12,
        "{glide:?}"
    );
    {
        let ServerState {
            players,
            world,
            block_changes,
            ..
        } = &mut rig.state;
        players
            .get_mut(&1)
            .unwrap()
            .server_travel(super::MoveLevel {
                chunks: &world.chunks,
                entities: &block_changes.context.entities,
            });
    }
    let player = &rig.state.players[&1];
    assert_eq!(player.movement.vitals.body.motion.z, 0.0);
    // The lateral speed before the glide's update (1.5) against the one after the move (0).
    let expected = 1.5_f32 * 10.0 - 3.0;
    assert_eq!(player.movement.wall_damage, vec![expected]);
    let health = player.living().health;
    rig.state.players_server_travel();
    let player = &rig.state.players[&1];
    assert!(player.movement.wall_damage.is_empty());
    assert!(
        (player.living().health - (health - expected)).abs() < 1e-4,
        "{}",
        player.living().health
    );
    let (source, _) = player.living().last_damage.clone().unwrap();
    assert_eq!(source.kind, "minecraft:fly_into_wall");
}

/// M10b (B31): `START_FALL_FLYING` with an elytra worn, in the air, sets the gliding flag (and
/// the pose); every 20 gliding ticks the elytra wears by 1; on the ground the flag clears.
/// Without a glider the command only re-sends the flags.
#[test]
fn start_fall_flying_glides_wears_and_lands() {
    let mut rig = Rig::new();
    rig.ticks(2);
    let entity_id = rig.state.players[&1].entity_id();
    let command = || {
        play::Serverbound::PlayerCommand(play::PlayerCommand {
            entity_id: VarInt(entity_id),
            action: VarInt(play::player_command_action::START_FALL_FLYING),
            data: VarInt(0),
        })
    };
    rig.player().on_ground = false;
    rig.send(command());
    assert!(!rig.state.players[&1].is_fall_flying(), "no glider");

    let elytra = plank_items::ItemStack::of(
        plank_items::ItemId::from_name("minecraft:elytra").unwrap(),
        1,
    );
    rig.player().inventory_mut().items.set(
        plank_game::inventory::player::SLOT_CHEST,
        plank_items::ItemSlot::from_stack(elytra),
    );
    rig.send(command());
    assert!(rig.state.players[&1].is_fall_flying());
    let chest = |rig: &Rig| {
        rig.state.players[&1]
            .inventory()
            .items
            .equipment_slot(plank_items::components::equippable::EquipmentSlot::Chest)
            .stack()
            .map(plank_items::ItemStack::damage)
    };
    rig.ticks(19);
    assert_eq!(chest(&rig), Some(0));
    rig.ticks(1);
    assert_eq!(chest(&rig), Some(1));
    assert!(rig.state.players[&1].is_fall_flying());

    rig.player().on_ground = true;
    rig.tick();
    assert!(!rig.state.players[&1].is_fall_flying());
    assert_eq!(rig.state.players[&1].living().fall_fly_ticks, 0);
}

/// M10b FX2 (A1): a knocked-back player's server-side travel moves it and snaps it back (the
/// position stays where the client put it), and the move that lands past the next step plays
/// the floor's step sound where the move ended (the sweep of `combat_hits`: about six ticks).
#[test]
fn knockback_travel_steps_where_it_lands() {
    let mut rig = Rig::new();
    let start = rig.pos();
    let knocked = Vec3::new(
        0.563_816_150_888_115_7,
        0.399_987_792_223_646_55,
        0.114_692_058_841_481_93,
    );
    rig.player().movement.vitals.body.motion = knocked;
    rig.player().movement.travel_on_ground = Some(true);
    let mut steps = Vec::new();
    let mut tick_of_step = None;
    for tick in 1..=12 {
        let state = &mut rig.state;
        let moved_to = state
            .players
            .get_mut(&1)
            .unwrap()
            .server_travel(super::MoveLevel {
                chunks: &state.world.chunks,
                entities: &state.block_changes.context.entities,
            });
        if tick == 1 {
            assert!(
                (moved_to.x - start.x - knocked.x).abs() < 1e-9,
                "{moved_to:?}"
            );
        }
        let sounds = rig.player().take_step_sounds();
        if !sounds.is_empty() && tick_of_step.is_none() {
            tick_of_step = Some(tick);
        }
        steps.extend(sounds);
        assert_eq!(rig.pos(), start, "the position stays");
    }
    let stone =
        plank_data::physics::state(plank_data::blocks::default_state("minecraft:stone").unwrap())
            .unwrap()
            .sound_type();
    assert_eq!(steps.len(), 1, "{steps:?}");
    assert_eq!(tick_of_step, Some(6));
    let step = steps[0];
    assert_eq!(Some(step.sound), stone.step_event());
    assert!((step.volume - 0.15).abs() < 1e-6);
    // Five ticks of lateral decay past the start: 0.546 on the ground, 0.91 in the air.
    let lateral = 0.546 * 0.91_f64.powi(4);
    assert!(
        (step.pos.x - start.x - knocked.x * lateral).abs() < 1e-3,
        "{step:?}"
    );
    assert!(
        (step.pos.z - start.z - knocked.z * lateral).abs() < 1e-3,
        "{step:?}"
    );
    assert_eq!(step.pos.y, start.y);
}

/// 26.4's block sound sets make every event optional, and the official plays nothing for a
/// missing one (`Entity.playStepSound`: `blockSoundSet.stepSound().ifPresent(...)`). An
/// unchecked fallback turns the missing id into the sentinel holder `i32::MAX`, which the
/// encoder refuses: the player is marked disconnected and gets no packet at all.
#[test]
fn a_missing_step_event_sends_no_sound_packet() {
    let mut rig = Rig::new();
    let at = rig.pos();
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        let state = plank_data::blocks::default_state("minecraft:cactus_flower").unwrap();
        let sound_type = plank_data::physics::state(state).unwrap().sound_type();
        assert_eq!(
            sound_type.step_event(),
            None,
            "26.4's cactus flower has no step event"
        );
        // The id an emitter without the `ifPresent` filter would pass on.
        let sound = sound_type
            .step_event()
            .unwrap_or(plank_data::sound::NO_SOUND);
        rig.state.send_sound_near(None, sound, at, 1.0, 1.0);
    });
    assert!(
        rig.decoded::<play::Sound>().is_empty(),
        "a missing step event sends no sound packet"
    );
    assert!(rig.online(), "the player is not disconnected");
}

/// An outbound packet that fails to encode is a fault, not a silent close: the official
/// `Connection.exceptionCaught` logs it and sends the play disconnect with
/// `disconnect.genericReason` ("Internal Exception: ...") before closing (Paper adds only
/// the too-large packet path).
#[test]
fn an_encode_failure_sends_the_official_disconnect() {
    let mut rig = Rig::new();
    rig.player().send(&play::Sound {
        sound: play::SoundEventRef::Registry(i32::MAX),
        source: VarInt(0),
        x: 0,
        y: 0,
        z: 0,
        volume: 1.0,
        pitch: 1.0,
        seed: 0,
    });
    let disconnects = rig.decoded::<Disconnect>();
    assert_eq!(disconnects.len(), 1, "{disconnects:?}");
    match &disconnects[0].reason.content {
        plank_types::text::Content::Translatable { key, args, .. } => {
            assert_eq!(key, "disconnect.genericReason");
            let argument = args.first().and_then(|arg| match arg {
                plank_types::text::TranslationArg::Component(text) => Some(&text.content),
                _ => None,
            });
            let Some(plank_types::text::Content::Text(argument)) = argument else {
                panic!("the reason argument is text: {args:?}");
            };
            assert!(argument.starts_with("Internal Exception: "), "{argument}");
        }
        other => panic!("the official reason is disconnect.genericReason: {other:?}"),
    }
    assert!(!rig.online(), "the player is disconnected after the fault");
}

/// A block sound set with no step event (26.4's water, sound type `empty`) plays no step
/// sound: the packet would carry no valid sound id (the official plays it `ifPresent`).
#[test]
fn a_step_on_a_block_without_a_step_sound_plays_none() {
    let mut rig = Rig::new();
    let start = rig.pos();
    #[allow(
        clippy::cast_possible_truncation,
        reason = "small block coordinates in tests"
    )]
    let (x, z, feet) = (
        start.x.floor() as i32,
        start.z.floor() as i32,
        (start.y - 0.2).floor() as i32,
    );
    // Water has no collision, so the block the step reads is the one just below the feet, and
    // its sound set has no step event.
    for dx in -1..=1 {
        for dz in -1..=1 {
            rig.set_block(BlockPos::new(x + dx, feet, z + dz), "minecraft:water");
        }
    }
    rig.player().movement.next_step = 0.0;
    let state = &mut rig.state;
    let world = ChunkBlocks::new(&state.world.chunks, None);
    state.players.get_mut(&1).unwrap().movement_emission(
        &world,
        start,
        Vec3::new(0.3, 0.0, 0.0),
        true,
        None,
    );
    let sounds = state.players.get_mut(&1).unwrap().take_step_sounds();
    assert!(
        sounds.is_empty(),
        "a sound set without a step event plays no step: {sounds:?}"
    );
}

/// A fast server-side travel past the next step queues the `step` game event for the level,
/// with the player as its source.
#[test]
fn travel_queues_step_game_events() {
    let mut rig = Rig::new();
    let entity_id = rig.player().entity_id();
    rig.player().movement.vitals.body.motion = Vec3::new(2.0, -0.1, 0.0);
    rig.player().movement.travel_on_ground = Some(true);
    let state = &mut rig.state;
    state
        .players
        .get_mut(&1)
        .unwrap()
        .server_travel(super::MoveLevel {
            chunks: &state.world.chunks,
            entities: &state.block_changes.context.entities,
        });
    let events = rig.player().take_game_events();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(
        events[0].event,
        plank_game::world::game_event::GameEvent::STEP
    );
    assert_eq!(
        events[0].context.source,
        Some(plank_game::entity::EntityRef::Player(entity_id))
    );
    assert!(events[0].context.affected_state.is_some());
}

/// M12 FX7: a still client's position reminder while a knockback carries the player through
/// the air plays no step at the client's position: the move has no vertical part, so it keeps
/// the ground state of the server-side travel (in the air), as vanilla's `Entity.move` does for
/// a client authoritative player.
#[test]
fn position_reminder_in_the_air_plays_no_step() {
    let mut rig = Rig::new();
    let start = rig.pos();
    rig.player().movement.vitals.body.motion = Vec3::new(-0.4, 0.360_800_830_128_791_94, 0.0);
    rig.player().movement.travel_on_ground = Some(true);
    // The client's last move stood on the ground.
    rig.player().on_ground = true;
    rig.player().movement.move_dist = 0.0;
    rig.player().movement.next_step = 0.5;
    let travel = |rig: &mut Rig| {
        let state = &mut rig.state;
        state
            .players
            .get_mut(&1)
            .unwrap()
            .server_travel(super::MoveLevel {
                chunks: &state.world.chunks,
                entities: &state.block_changes.context.entities,
            });
        rig.player().take_step_sounds()
    };
    for _ in 1..=4 {
        assert!(travel(&mut rig).is_empty());
    }
    assert_eq!(rig.player().movement.travel_on_ground, Some(false));
    // Past the next step: a move standing on the ground would play one.
    let movement = &rig.player().movement;
    assert!(movement.move_dist > movement.next_step);
    rig.move_to(start, play::move_flags::ON_GROUND);
    // A step would have moved the next one a block of walking further (the move's sounds go
    // out as the move is handled).
    assert!(
        (rig.player().movement.next_step - 0.5).abs() < f32::EPSILON,
        "a reminder in the air plays no step"
    );
}

/// M10b FX2 (A1): a motion marked by the entity phase (after the snapshot of the players'
/// common tick) is not sent by that tick's tracker pass: it goes to the player (and its
/// viewers) after the server-side travel, with the travel's motion. A mark set before the
/// entity phase (a packet) goes out when the phase begins, with the motion as it is.
#[test]
fn entity_phase_marks_wait_for_the_travel() {
    use plank_protocol::packets::play::entity::SetEntityMotion;

    let mut rig = Rig::new();
    let motions = |rig: &Rig| rig.decoded::<SetEntityMotion>();
    let knocked = Vec3::new(0.4, 0.3608, 0.0);

    // Entity phase: the mark comes after the snapshot.
    rig.state.players_common_tick();
    {
        let body = &mut rig.player().movement.vitals.body;
        body.motion = knocked;
        body.hurt_marked = true;
        body.sync_motion = true;
    }
    rig.player().movement.travel_on_ground = Some(true);
    let before = motions(&rig).len();
    rig.state.tracking.tick(
        &mut rig.state.players,
        &rig.state.world.chunks,
        &[],
        &rustc_hash::FxHashMap::default(),
        false,
    );
    assert_eq!(motions(&rig).len(), before, "nothing at the tracker pass");
    assert_eq!(
        rig.state.players[&1]
            .movement
            .vitals
            .body
            .marks_after_travel,
        (true, true)
    );
    rig.state.players_server_travel();
    let sent = motions(&rig);
    assert_eq!(sent.len(), before + 1, "the hurt's motion to self");
    let v = sent.last().unwrap().velocity.0;
    assert!((v.x - 0.2184).abs() < 1e-3, "{v:?}");
    assert!((v.y - (0.3608 - 0.08) * 0.98).abs() < 1e-3, "{v:?}");
    let body = &rig.state.players[&1].movement.vitals.body;
    assert!(!body.hurt_marked && body.marks_after_travel == (false, false));

    // Packet phase: marked before the entity phase, sent as it is when the phase begins (Paper's
    // tracker pass precedes the entities), and not again at the tracker step.
    rig.player().movement.vitals.body.motion = knocked;
    rig.player().movement.vitals.body.hurt_marked = true;
    let before = motions(&rig).len();
    rig.state.players_common_tick();
    let sent = motions(&rig);
    assert_eq!(sent.len(), before + 1);
    assert!((sent.last().unwrap().velocity.0.x - 0.4).abs() < 1e-3);
    rig.state.tracking.tick(
        &mut rig.state.players,
        &rig.state.world.chunks,
        &[],
        &rustc_hash::FxHashMap::default(),
        false,
    );
    assert_eq!(motions(&rig).len(), before + 1);
}

/// The overhead blocks of the swimming test: each lies on the water surface and is thin enough
/// for the 0.6-tall swimming box to pass under it, but not the 1.8-tall standing one.
fn thin_blocks() -> Vec<(&'static str, u16)> {
    use plank_game::blocks::families::state::with_int;
    let default = |name| plank_data::blocks::default_state(name).unwrap();
    vec![
        ("lily pad", default("minecraft:lily_pad")),
        ("bottom slab", default("minecraft:smooth_stone_slab")),
        ("carpet", default("minecraft:white_carpet")),
        ("closed bottom trapdoor", default("minecraft:oak_trapdoor")),
        (
            "snow, two layers",
            with_int(default("minecraft:snow"), "layers", 2),
        ),
    ]
}

/// Sends `START_SPRINTING` (`true`) or `STOP_SPRINTING`.
fn sprint(rig: &mut Rig, on: bool) {
    let entity_id = rig.player().entity_id();
    let action = if on {
        play::player_command_action::START_SPRINTING
    } else {
        play::player_command_action::STOP_SPRINTING
    };
    rig.send(play::Serverbound::PlayerCommand(play::PlayerCommand {
        entity_id: VarInt(entity_id),
        action: VarInt(action),
        data: VarInt(0),
    }));
}

#[test]
fn sprint_swimming_under_thin_blocks_is_not_corrected() {
    // A pool three blocks deep (water from y −63 to −61, surface at about −60.11) with one thin
    // block on the surface over x +3 to +7: a sprint-swimming player (0.6 tall) rises to just
    // below the surface and swims under the blocks. With the standing box the blocks stopped
    // the server's move ("moved wrongly") and every move was corrected.
    for (label, overhead) in thin_blocks() {
        let mut rig = Rig::new();
        let (sx, sz) = (rig.spawn.x.floor() as i32, rig.spawn.z.floor() as i32);
        for x in sx - 1..=sx + 9 {
            for z in sz - 1..=sz + 1 {
                for y in -63..=-61 {
                    rig.set_block(BlockPos::new(x, y, z), "minecraft:water");
                }
            }
            if (sx + 3..=sx + 7).contains(&x) {
                rig.set_state(BlockPos::new(x, -60, sz), overhead);
            }
        }
        rig.move_to(rig.offset(0.0, -2.5, 0.0), 0);
        sprint(&mut rig, true);
        rig.ticks(3);
        assert!(rig.player().is_swimming(), "{label}: swimming");
        assert_eq!(rig.player().pose(), physics::Pose::Swimming, "{label}");
        // Up to 0.05 below the block's bottom (the box is 0.6 tall).
        let top = -60.65 - rig.spawn.y;
        for step in 1..=10 {
            rig.move_to(
                rig.offset(0.0, -2.5 + (top + 2.5) * f64::from(step) / 10.0, 0.0),
                0,
            );
            rig.tick();
        }
        let mut last = rig.pos();
        for step in 1..=35 {
            last = rig.offset(0.2 * f64::from(step), top, 0.0);
            rig.move_to(last, 0);
            rig.tick();
        }
        assert_eq!(rig.positions().len(), 1, "{label}: no correction");
        assert_eq!(rig.pos(), last, "{label}");
        assert_eq!(rig.player().pose(), physics::Pose::Swimming, "{label}");
        // Without sprinting the swim ends, but the standing box does not fit under the block:
        // the player crawls (still the swimming pose).
        sprint(&mut rig, false);
        rig.ticks(2);
        assert!(!rig.player().is_swimming(), "{label}: stopped");
        assert_eq!(
            rig.player().pose(),
            physics::Pose::Swimming,
            "{label}: crawling"
        );
    }
}

#[test]
fn crawling_and_crouching_under_low_ceilings_are_not_corrected() {
    // A ceiling over x +2 to +8 whose bottom is 1 block above the floor (stone, a bottom slab,
    // a closed bottom trapdoor: only the swimming pose fits, the player crawls) or 1.5 blocks
    // (a top slab: the crouching pose fits). The player is teleported under it and walks.
    let top_slab = plank_game::blocks::families::state::with(
        plank_data::blocks::default_state("minecraft:smooth_stone_slab").unwrap(),
        "type",
        "top",
    );
    let default = |name| plank_data::blocks::default_state(name).unwrap();
    for (label, ceiling, pose) in [
        ("stone", default("minecraft:stone"), physics::Pose::Swimming),
        (
            "bottom slab",
            default("minecraft:smooth_stone_slab"),
            physics::Pose::Swimming,
        ),
        (
            "closed bottom trapdoor",
            default("minecraft:oak_trapdoor"),
            physics::Pose::Swimming,
        ),
        ("top slab", top_slab, physics::Pose::Crouching),
    ] {
        let mut rig = Rig::new();
        let (sx, sz) = (rig.spawn.x.floor() as i32, rig.spawn.z.floor() as i32);
        for x in sx + 2..=sx + 8 {
            rig.set_state(BlockPos::new(x, -59, sz), ceiling);
        }
        let under = rig.offset(5.0, 0.0, 0.0);
        rig.player().teleport_to(under, 0.0, 0.0);
        rig.send(play::Serverbound::AcceptTeleportation(
            AcceptTeleportation {
                teleport_id: VarInt(2),
                x: under.x,
                y: under.y,
                z: under.z,
                yaw: 0.0,
                pitch: 0.0,
            },
        ));
        rig.ticks(2);
        assert_eq!(rig.player().pose(), pose, "{label}");
        let mut last = under;
        for step in (1..=30).chain((1..=30).rev()) {
            last = rig.offset(3.5 + 0.1 * f64::from(step), 0.0, 0.0);
            rig.move_to(last, play::move_flags::ON_GROUND);
            rig.tick();
        }
        assert_eq!(rig.positions().len(), 2, "{label}: only the teleport");
        assert_eq!(rig.pos(), last, "{label}");
        assert_eq!(rig.player().pose(), pose, "{label}");
        assert!(rig.online(), "{label}");
    }
}

#[test]
fn lily_pad_collision_is_a_thin_plate() {
    // Vanilla's lily pad: x and z from 1/16 to 15/16, y from 0 to 1.5/16.
    let state = plank_data::blocks::default_state("minecraft:lily_pad").unwrap();
    let shape = plank_game::entity::physics::shapes::default_collision_shape(state);
    assert_eq!(
        shape,
        [[
            1.0 / 16.0,
            0.0,
            1.0 / 16.0,
            15.0 / 16.0,
            1.5 / 16.0,
            15.0 / 16.0
        ]]
    );
}

/// `handleOnClimbable`: the server's travel of a player whose feet are in a climbable block
/// resets the fall distance (a jump onto a vine carries none of the fall into the climb).
#[test]
fn travel_in_a_climbable_block_resets_the_fall_distance() {
    for (block, resets) in [("minecraft:vine", true), ("minecraft:oak_fence", false)] {
        let mut rig = Rig::new();
        let at = rig.offset(0.0, 4.0, 0.0);
        rig.move_to(at, 0);
        let feet = BlockPos::new(
            at.x.floor() as i32,
            at.y.floor() as i32,
            at.z.floor() as i32,
        );
        rig.set_block(feet, block);
        rig.player().living.fall_distance = 2.5;
        rig.state.players_server_travel();
        let distance = rig.player().living.fall_distance;
        assert_eq!(distance == 0.0, resets, "{block}: {distance}");
    }
}

/// `handleClientTickEnd`: the known movement (a spear's speed) is the last accepted move's
/// delta, and a client tick without a move leaves none.
#[test]
fn known_movement_resets_on_a_client_tick_without_a_move() {
    let mut rig = Rig::new();
    let start = rig.pos();
    rig.move_to(Vec3::new(start.x + 0.25, start.y, start.z), 1);
    let moved = rig.player().vitals().known_movement;
    assert!((moved.x - 0.25).abs() < 1e-9, "{moved:?}");
    rig.send(play::Serverbound::ClientTickEnd(ClientTickEnd));
    assert_eq!(rig.player().vitals().known_movement, Vec3::ZERO);
}

// =============================================================================================
// Movement-2 package: vehicle ticks, Paper's vehicle allowance, riding, border, grace
// =============================================================================================

/// A saddled `NoAI` horse at the spawn with the player mounted as its controller.
fn mount_horse(rig: &mut Rig) -> i32 {
    let nbt = plank_nbt::Compound::new().with("NoAI", true);
    let horse = rig
        .state
        .summon_entity("minecraft:horse", rig.spawn, Some(&nbt))
        .unwrap();
    if let plank_game::entity::EntityKind::Mob(mob) = &mut rig
        .state
        .block_changes
        .context
        .entities
        .get_mut(horse)
        .unwrap()
        .kind
    {
        mob.mob.equipment.set(
            plank_items::components::equippable::EquipmentSlot::Saddle,
            plank_items::ItemStack::of(
                plank_items::ItemId::from_name("minecraft:saddle").unwrap(),
                1,
            ),
        );
    }
    let player = rig.player().entity_id();
    rig.state
        .block_changes
        .context
        .entities
        .get_mut(horse)
        .unwrap()
        .base
        .passenger_ids
        .push(player);
    rig.player().set_vehicle(Some(horse));
    horse
}

/// The position of the stored entity `id`.
fn entity_pos(rig: &Rig, id: i32) -> Vec3 {
    rig.state
        .block_changes
        .context
        .entities
        .get(id)
        .unwrap()
        .base
        .pos
}

/// Sends one `move_vehicle` packet to `at`.
fn send_vehicle(rig: &mut Rig, at: Vec3, on_ground: bool) {
    rig.send(play::Serverbound::MoveVehicle(play::MoveVehicle {
        x: at.x,
        y: at.y,
        z: at.z,
        yaw: 0.0,
        pitch: 0.0,
        on_ground,
    }));
}

/// The number of vehicle correction packets (`move_vehicle`) sent to the client.
fn vehicle_corrections(rig: &Rig) -> usize {
    rig.decoded::<plank_protocol::packets::play::entity::MoveVehicle>()
        .len()
}

/// #1: `tickPlayer` resets the vehicle's first/last-good positions every tick, so a ride of
/// more than about 10 blocks is never "moved too quickly" from where it started.
#[test]
fn a_long_vehicle_ride_is_never_corrected() {
    let mut rig = Rig::new();
    let horse = mount_horse(&mut rig);
    let start = entity_pos(&rig, horse);
    for step in 1..=35 {
        send_vehicle(
            &mut rig,
            Vec3::new(start.x + f64::from(step), start.y, start.z),
            true,
        );
        rig.tick();
    }
    assert_eq!(
        vehicle_corrections(&rig),
        0,
        "no correction on a 35-block ride"
    );
    let end = entity_pos(&rig, horse);
    assert!(
        (end.x - (start.x + 35.0)).abs() < 1e-9,
        "the horse rode to {end:?}"
    );
    assert!(rig.online());
}

/// #2: Paper's vehicle speed limit is `max(100, (multiplier * packets * speed)^2)` with
/// `speed = walk_speed * 10 * 2`: bunched packets in one tick (an ice boat after a hiccup)
/// and a single fast packet inside 400 squared blocks are accepted.
#[test]
fn bunched_vehicle_packets_use_papers_allowance() {
    let mut rig = Rig::new();
    let horse = mount_horse(&mut rig);
    let start = entity_pos(&rig, horse);
    // Three packets in one tick, 3.5 blocks each (10.5 from the tick start).
    for step in 1..=3 {
        send_vehicle(
            &mut rig,
            Vec3::new(start.x + 3.5 * f64::from(step), start.y, start.z),
            true,
        );
    }
    assert_eq!(vehicle_corrections(&rig), 0, "bunched packets accepted");
    let at = entity_pos(&rig, horse);
    assert!(
        (at.x - (start.x + 10.5)).abs() < 1e-9,
        "the horse moved to {at:?}"
    );
    // One packet of 15 blocks in a fresh tick: 225 < 400 with the doubled speed.
    rig.tick();
    send_vehicle(&mut rig, Vec3::new(start.x + 25.5, start.y, start.z), true);
    assert_eq!(vehicle_corrections(&rig), 0, "one fast packet accepted");
    // 21 blocks in one packet exceeds (10 * 1 * 2)^2 = 400 and is corrected.
    rig.tick();
    send_vehicle(&mut rig, Vec3::new(start.x + 46.5, start.y, start.z), true);
    assert_eq!(vehicle_corrections(&rig), 1, "too fast corrected");
}

/// A burst of small vehicle moves does not pay for one long move: the packets past the allowance
/// count as one.
#[test]
fn a_burst_of_vehicle_moves_does_not_pay_for_a_long_one() {
    let mut rig = Rig::new();
    let horse = mount_horse(&mut rig);
    let start = entity_pos(&rig, horse);
    for step in 1..=40 {
        send_vehicle(
            &mut rig,
            Vec3::new(start.x + 0.01 * f64::from(step), start.y, start.z),
            true,
        );
    }
    assert_eq!(vehicle_corrections(&rig), 0, "small moves are accepted");
    send_vehicle(&mut rig, Vec3::new(start.x + 40.0, start.y, start.z), true);
    assert_eq!(vehicle_corrections(&rig), 1, "the long move is corrected");
}

/// #3: a controlled vehicle that floats (vertical delta at least -0.03125, not resting on
/// anything) is kicked after `getMaximumFlyingTicks(vehicle)` ticks, as `tickPlayer` does.
#[test]
fn a_floating_vehicle_kicks_after_the_maximum_ticks() {
    let mut rig = Rig::new();
    let horse = mount_horse(&mut rig);
    let start = entity_pos(&rig, horse);
    send_vehicle(&mut rig, Vec3::new(start.x, start.y + 2.0, start.z), false);
    rig.ticks(80);
    assert!(rig.online(), "80 floating vehicle ticks are allowed");
    rig.tick();
    assert!(rig.kicked_for_flying(), "the floating vehicle is kicked");
}

/// #4: a Riptide spin (`isAutoSpinAttack`) never counts as floating.
#[test]
fn a_riptide_spin_is_not_floating() {
    let mut rig = Rig::new();
    rig.tick();
    rig.player().living.spin_attack_ticks = 20;
    rig.move_to(rig.offset(0.0, 2.0, 0.0), 0);
    assert!(
        !rig.player().movement.client_is_floating,
        "the spin clears it"
    );
    rig.move_to(rig.offset(0.0, 2.0, 0.0), 0);
    assert!(!rig.player().movement.client_is_floating);
    rig.ticks(100);
    assert!(rig.online(), "a spinning player is never kicked for flying");
}

/// #5: the player's collision view uses the level's real world border; a move through it is
/// stopped by the border replay and rejected, even a small crossing the replay tolerates.
#[test]
fn player_moves_respect_the_world_border() {
    let mut rig = Rig::new();
    rig.state.world.chunks.world_border.set_size(20.0);
    let place = |rig: &mut Rig, x: f64| {
        let at = Vec3::new(x, rig.spawn.y, rig.spawn.z);
        rig.player().pos = at;
        rig.player().movement.first_good = at;
        rig.player().movement.last_good = at;
        at
    };
    // A long move through the border: the replay stops at it, teleported back to the start.
    let start = place(&mut rig, 8.0);
    rig.move_to(
        Vec3::new(12.0, rig.spawn.y, rig.spawn.z),
        play::move_flags::ON_GROUND,
    );
    assert_eq!(rig.positions().len(), 2, "corrected at the border");
    assert_eq!(rig.pos(), start);
    // Confirm the teleport, then a short crossing the replay tolerates laterally is still
    // refused by the border's new-collision check.
    let id = rig.positions().last().unwrap().teleport_id.0;
    rig.send(play::Serverbound::AcceptTeleportation(
        AcceptTeleportation {
            teleport_id: VarInt(id),
            x: start.x,
            y: start.y,
            z: start.z,
            yaw: 0.0,
            pitch: 0.0,
        },
    ));
    rig.tick();
    let start = place(&mut rig, 9.0);
    rig.move_to(
        Vec3::new(9.9, rig.spawn.y, rig.spawn.z),
        play::move_flags::ON_GROUND,
    );
    assert_eq!(rig.positions().len(), 3, "the short crossing is corrected");
    assert_eq!(rig.pos(), start);
}

/// #7: a move the replay cannot reproduce is refused even when the box it started from
/// already overlapped a block (Paper removed the old-box escape for players and vehicles).
#[test]
fn moved_wrongly_is_not_forgiven_by_an_overlapping_start() {
    let mut rig = Rig::new();
    // A stone block overlapping the standing box's head.
    let head = BlockPos::new(
        rig.spawn.x.floor() as i32,
        rig.spawn.y.floor() as i32 + 1,
        rig.spawn.z.floor() as i32,
    );
    rig.set_block(head, "minecraft:stone");
    // A cobweb's stuck multiplier makes the replay fall short: moved wrongly.
    rig.state.players_server_travel();
    rig.player().movement.vitals.body.stuck_speed = Vec3::new(0.25, 0.05, 0.25);
    let target = rig.offset(0.4, 0.0, 0.0);
    rig.move_to(target, play::move_flags::ON_GROUND);
    assert_eq!(rig.positions().len(), 2, "teleported back");
    assert_eq!(rig.pos(), rig.spawn);
}

/// #8: a vehicle move that stays overlapped with the same block it already touched is not
/// refused for clipping; only a collision with something new counts.
#[test]
fn a_vehicle_grazing_the_same_block_is_not_corrected() {
    let mut rig = Rig::new();
    let horse = mount_horse(&mut rig);
    let start = entity_pos(&rig, horse);
    // A wall column the horse's box already overlaps by a graze on its +x face.
    let wall_x = (start.x + 0.65).floor() as i32;
    for y in [start.y.floor() as i32, start.y.floor() as i32 + 1] {
        rig.set_block(
            BlockPos::new(wall_x, y, start.z.floor() as i32),
            "minecraft:stone",
        );
    }
    // Move away by half the graze: the new box still overlaps the wall it already touched.
    let face = f64::from(wall_x);
    let graze = (start.x + 0.7) - face;
    assert!(graze > 0.01 && graze < 0.7, "graze {graze}");
    let target = Vec3::new(start.x + graze / 2.0, start.y, start.z);
    send_vehicle(&mut rig, target, true);
    assert_eq!(
        vehicle_corrections(&rig),
        0,
        "no correction for the same block"
    );
    let end = entity_pos(&rig, horse);
    assert!(
        (end.x - target.x).abs() < 1e-9,
        "the horse moved to {end:?}, target {target:?}"
    );
}

/// #9: during the post-impulse grace (wind charge, mace smash) a move the replay cannot
/// match exactly is accepted instead of "moved wrongly".
#[test]
fn post_impulse_grace_allows_a_moved_wrongly_move() {
    let mut rig = Rig::new();
    let spawn = rig.spawn;
    rig.player()
        .living
        .impulse
        .set(spawn, plank_game::living::impulse::IMPACT_GRACE);
    rig.state.players_server_travel();
    rig.player().movement.vitals.body.stuck_speed = Vec3::new(0.25, 0.05, 0.25);
    let target = rig.offset(0.4, 0.0, 0.0);
    rig.move_to(target, play::move_flags::ON_GROUND);
    assert_eq!(
        rig.positions().len(),
        1,
        "no teleport back during the grace"
    );
    assert_eq!(rig.pos(), target);
}

/// #12: position packets sent while riding only snap the rotation; the rider follows the
/// vehicle and no move, fall check or statistic runs for them.
#[test]
fn position_packets_while_riding_only_snap_the_rotation() {
    let mut rig = Rig::new();
    let _horse = mount_horse(&mut rig);
    let at = rig.pos();
    rig.send(play::Serverbound::MovePlayerPosRot(
        play::MovePlayerPosRot {
            x: at.x + 5.0,
            y: at.y + 5.0,
            z: at.z,
            yaw: 30.0,
            pitch: 10.0,
            flags: 0,
        },
    ));
    rig.send(play::Serverbound::ClientTickEnd(ClientTickEnd));
    assert_eq!(rig.pos(), at, "the rider does not move by its own packet");
    let player = &rig.state.players[&1];
    assert_eq!(
        (player.yaw() % 360.0, player.pitch()),
        (30.0, 10.0),
        "the rotation snapped"
    );
    assert_eq!(rig.positions().len(), 1, "no correction");
}

/// #13: gliding cannot start while riding (`canGlide` requires not a passenger).
#[test]
fn fall_flying_cannot_start_while_riding() {
    let mut rig = Rig::new();
    rig.ticks(2);
    let entity_id = rig.state.players[&1].entity_id();
    let elytra = plank_items::ItemStack::of(
        plank_items::ItemId::from_name("minecraft:elytra").unwrap(),
        1,
    );
    rig.player().inventory_mut().items.set(
        plank_game::inventory::player::SLOT_CHEST,
        plank_items::ItemSlot::from_stack(elytra),
    );
    rig.player().on_ground = false;
    let _horse = mount_horse(&mut rig);
    rig.send(play::Serverbound::PlayerCommand(play::PlayerCommand {
        entity_id: VarInt(entity_id),
        action: VarInt(play::player_command_action::START_FALL_FLYING),
        data: VarInt(0),
    }));
    assert!(
        !rig.state.players[&1].is_fall_flying(),
        "a passenger cannot start gliding"
    );
}

/// While the game is frozen (`/tick freeze`), `tickPlayer` does not run at all, so the
/// listener tick count does not advance: the support-block resend's 200-tick throttle
/// (and every other tick-counted rule) is measured in unfrozen ticks.
#[test]
fn frozen_ticks_do_not_advance_the_movement_counter() {
    let mut rig = Rig::new();
    rig.state.tick_rate.set_frozen(true);
    let before = rig.player().movement.tick_count;
    rig.ticks(10);
    assert_eq!(
        rig.player().movement.tick_count,
        before,
        "tickPlayer does not run while paused"
    );
    rig.state.tick_rate.set_frozen(false);
    rig.tick();
    assert_eq!(rig.player().movement.tick_count, before + 1);
}

/// The teleport confirmation echo is validated not on the ground (official), so it
/// never triggers the support-block resend, even mid-air past the 200-tick throttle.
#[test]
fn teleport_echo_does_not_resend_support_blocks() {
    let mut rig = Rig::new();
    let at = rig.offset(0.0, 5.0, 0.0);
    rig.player().on_ground = true;
    rig.player().teleport_to(at, 0.0, 0.0);
    let id = rig.positions().last().unwrap().teleport_id.0;
    rig.ticks(3);
    rig.player().movement.tick_count = 250;
    let before = rig
        .decoded::<plank_protocol::packets::play::BlockUpdate>()
        .len();
    rig.send(play::Serverbound::AcceptTeleportation(
        AcceptTeleportation {
            teleport_id: VarInt(id),
            x: at.x,
            y: at.y,
            z: at.z,
            yaw: 0.0,
            pitch: 0.0,
        },
    ));
    let after = rig
        .decoded::<plank_protocol::packets::play::BlockUpdate>()
        .len();
    assert_eq!(after, before, "no support resend from the teleport echo");
    assert_eq!(rig.pos(), at);
}

/// Vanilla's `onGround` is one field: the server travel's landing sets it (and a
/// fall clears it), so ground contact effects see the travel's state between
/// packets, not only the last packet's flag.
#[test]
fn travel_landing_sets_the_ground_state() {
    let mut rig = Rig::new();
    let at = rig.spawn;
    rig.player().on_ground = false;
    rig.player().teleport_to(at, 0.0, 0.0);
    let id = rig.positions().last().unwrap().teleport_id.0;
    rig.send(play::Serverbound::AcceptTeleportation(
        AcceptTeleportation {
            teleport_id: VarInt(id),
            x: at.x,
            y: at.y,
            z: at.z,
            yaw: 0.0,
            pitch: 0.0,
        },
    ));
    assert!(
        !rig.player().on_ground(),
        "the echo validates not on the ground"
    );
    assert!(
        !rig.player().movement_facts(at).on_ground,
        "no ground contact before the travel lands"
    );
    rig.tick();
    assert!(
        rig.player().movement_facts(at).on_ground,
        "the travel landing puts the player back on the ground"
    );
}

/// A hurt's knockback reads the server ground state (the travel's landing), not
/// the client flag the teleport echo left false: on the floor the vertical
/// motion becomes `min(0.4, y / 2 + strength)` (vanilla's `LivingEntity.knockback`,
/// whose `onGround` is the entity's one field).
#[test]
fn knockback_after_a_teleport_echo_uses_the_travel_ground_state() {
    let mut rig = Rig::new();
    assert!(
        !rig.player().on_ground(),
        "the echo left the client flag false"
    );
    assert!(
        rig.player().facts_on_ground(),
        "the server travel landed the player"
    );
    rig.player().movement.vitals.body.motion = Vec3::ZERO;
    let (sx, sy, sz) = (rig.spawn.x - 1.0, rig.spawn.y, rig.spawn.z);
    rig.state.console_command(&format!(
        "damage Alex 1 minecraft:mob_attack at {sx} {sy} {sz}"
    ));
    let motion = rig.player().movement.vitals.body.motion;
    assert_eq!(
        rig.player().living.health,
        19.0,
        "the hurt went through: {motion:?}"
    );
    assert_eq!(motion.y, 0.4, "on-ground knockback vertical: {motion:?}");
}

/// After a teleport echo (validated not on the ground), standing on magma hurts
/// promptly and then on the vanilla 10-tick hurt cadence (cooldown gate `> 10`).
#[test]
fn magma_contact_after_a_teleport_echo() {
    let mut rig = Rig::new();
    let feet = BlockPos::new(
        rig.spawn.x.floor() as i32,
        rig.spawn.y.floor() as i32 - 1,
        rig.spawn.z.floor() as i32,
    );
    rig.set_block(feet, "minecraft:magma_block");
    let spawn = rig.spawn;
    rig.player().teleport_to(spawn, 0.0, 0.0);
    let id = rig.positions().last().unwrap().teleport_id.0;
    rig.send(play::Serverbound::AcceptTeleportation(
        AcceptTeleportation {
            teleport_id: VarInt(id),
            x: rig.spawn.x,
            y: rig.spawn.y,
            z: rig.spawn.z,
            yaw: 0.0,
            pitch: 0.0,
        },
    ));
    let mut hurts = Vec::new();
    let mut health = rig.player().living().health;
    for tick in 1..=35 {
        rig.tick();
        let now = rig.player().living().health;
        if now < health {
            hurts.push(tick);
            health = now;
        }
    }
    assert!(
        hurts.len() >= 2 && hurts[0] <= 3 && hurts[1] - hurts[0] <= 11,
        "magma hurts at {hurts:?}"
    );
}

/// #14: sprinting on the ground inside a climbable block charges no sprint exhaustion
/// (`checkMovementStatistics` has its climbable branch before the ground branch).
#[test]
fn sprinting_on_a_climbable_charges_no_exhaustion() {
    let mut rig = Rig::new();
    let feet = BlockPos::new(
        rig.spawn.x.floor() as i32,
        rig.spawn.y.floor() as i32,
        rig.spawn.z.floor() as i32,
    );
    rig.set_block(feet, "minecraft:ladder");
    rig.set_block(
        BlockPos::new(feet.x + 1, feet.y, feet.z),
        "minecraft:ladder",
    );
    sprint(&mut rig, true);
    rig.tick();
    rig.move_to(rig.offset(1.0, 0.0, 0.0), play::move_flags::ON_GROUND);
    assert_eq!(
        rig.player().living().food.exhaustion,
        0.0,
        "no sprint exhaustion on a climbable"
    );
}

/// The sound type of `name`'s default state.
fn block_sound(name: &str) -> &'static plank_data::sound::SoundType {
    plank_data::sound::of_state(plank_data::blocks::default_state(name).unwrap()).unwrap()
}

/// A carpet over stone is a combination surface (`Player.playStepSound`): the carpet's step
/// at 15% of its volume, then the stone under it muffled to 5% volume and 80% pitch.
#[test]
fn combination_surfaces_layer_the_muffled_step() {
    let mut rig = Rig::new();
    let start = rig.pos();
    #[allow(clippy::cast_possible_truncation, reason = "small block coordinates")]
    let (x, z) = (start.x.floor() as i32, start.z.floor() as i32);
    rig.set_block(BlockPos::new(x, FLOOR_Y + 1, z), "minecraft:white_carpet");
    rig.player().movement.next_step = 0.0;
    let state = &mut rig.state;
    let world = ChunkBlocks::new(&state.world.chunks, None);
    state.players.get_mut(&1).unwrap().movement_emission(
        &world,
        start,
        Vec3::new(0.3, 0.0, 0.0),
        true,
        None,
    );
    let sounds = state.players.get_mut(&1).unwrap().take_step_sounds();
    let carpet = block_sound("minecraft:white_carpet");
    let stone = block_sound("minecraft:stone");
    assert_eq!(sounds.len(), 2, "{sounds:?}");
    assert_eq!(sounds[0].sound, carpet.step_event().unwrap());
    assert!((sounds[0].volume - carpet.volume * 0.15).abs() < 1e-6);
    assert!((sounds[0].pitch - carpet.pitch).abs() < 1e-6);
    assert_eq!(sounds[1].sound, stone.step_event().unwrap());
    assert!((sounds[1].volume - stone.volume * 0.05).abs() < 1e-6);
    assert!((sounds[1].pitch - stone.pitch * 0.8).abs() < 1e-6);
}

/// In water a successful ground step plays the swim sound and the muffled step
/// (`Player.playStepSound`), not the ordinary 15% step alone.
#[test]
fn submerged_steps_play_the_swim_and_muffled_step() {
    let mut rig = Rig::new();
    let start = rig.pos();
    rig.player().movement.vitals.body.was_touching_water = true;
    rig.player().movement.next_step = 0.0;
    let state = &mut rig.state;
    let world = ChunkBlocks::new(&state.world.chunks, None);
    state.players.get_mut(&1).unwrap().movement_emission(
        &world,
        start,
        Vec3::new(0.3, 0.0, 0.0),
        true,
        None,
    );
    let sounds = state.players.get_mut(&1).unwrap().take_step_sounds();
    let stone = block_sound("minecraft:stone");
    let swim = plank_game::blocks::sign::sound_id("minecraft:entity.player.swim").unwrap();
    assert_eq!(sounds.len(), 2, "{sounds:?}");
    assert!(sounds.iter().any(|step| step.sound == swim));
    let muffled = sounds
        .iter()
        .find(|step| step.sound == stone.step_event().unwrap())
        .expect("the muffled stone step");
    assert!((muffled.volume - stone.volume * 0.05).abs() < 1e-6);
    assert!((muffled.pitch - stone.pitch * 0.8).abs() < 1e-6);
}

/// Amethyst steps chime: at most every 20 ticks, with an intensity that decays since the
/// last chime and rises by 0.07 (volume `0.1 + 1.2 × intensity`).
#[test]
fn amethyst_steps_chime_with_rising_intensity() {
    let mut rig = Rig::new();
    let start = rig.pos();
    #[allow(clippy::cast_possible_truncation, reason = "small block coordinates")]
    let (x, z) = (start.x.floor() as i32, start.z.floor() as i32);
    rig.set_block(BlockPos::new(x, FLOOR_Y, z), "minecraft:amethyst_block");
    let chime = plank_game::blocks::sign::sound_id("minecraft:block.amethyst_block.chime").unwrap();
    let run = |rig: &mut Rig, tick: i32| {
        rig.player().movement.vitals.body.tick_count = tick;
        rig.player().movement.next_step = 0.0;
        let start = rig.pos();
        let state = &mut rig.state;
        let world = ChunkBlocks::new(&state.world.chunks, None);
        state.players.get_mut(&1).unwrap().movement_emission(
            &world,
            start,
            Vec3::new(0.3, 0.0, 0.0),
            true,
            None,
        );
        state
            .players
            .get_mut(&1)
            .unwrap()
            .take_step_sounds()
            .into_iter()
            .find(|step| step.sound == chime)
    };
    let first = run(&mut rig, 20).expect("the first chime");
    assert!(
        (first.volume - (0.1 + 0.07 * 1.2)).abs() < 1e-5,
        "{first:?}"
    );
    assert!((0.5..0.6).contains(&first.pitch), "{first:?}");
    assert!(run(&mut rig, 21).is_none(), "20 ticks between chimes");
    let second = run(&mut rig, 40).expect("the second chime");
    let intensity = 0.07 * 0.997_f32.powi(20) + 0.07;
    assert!(
        (second.volume - (0.1 + intensity * 1.2)).abs() < 1e-5,
        "{second:?}"
    );
}

/// Keeps the player standing still six blocks above the floor for 100 ticks and returns
/// whether it was kicked for floating.
fn kicked_while_standing_high(rig: &mut Rig) -> bool {
    let top = rig.offset(0.0, 6.0, 0.0);
    for _ in 0..100 {
        rig.move_to(top, play::move_flags::ON_GROUND);
        rig.tick();
        if !rig.online() {
            return rig.kicked_for_flying();
        }
    }
    false
}

/// [`kicked_while_standing_high`] on top of a `type_name` hanging in the air, with no block
/// near it.
fn kicked_on(type_name: &str, height: f64, nbt: &plank_nbt::Compound) -> bool {
    let mut rig = Rig::new();
    rig.tick();
    rig.state
        .summon_entity(type_name, rig.offset(0.0, 6.0 - height, 0.0), Some(nbt))
        .unwrap();
    kicked_while_standing_high(&mut rig)
}

/// The control of the two tests below: nothing under the feet is a kick, a stone is not.
#[test]
fn standing_in_the_air_is_floating_and_on_a_stone_it_is_not() {
    let mut rig = Rig::new();
    rig.tick();
    assert!(kicked_while_standing_high(&mut rig));

    let mut rig = Rig::new();
    rig.tick();
    let top = rig.offset(0.0, 6.0, 0.0);
    rig.set_block(
        BlockPos::new(
            floor_block(top.x),
            floor_block(top.y) - 1,
            floor_block(top.z),
        ),
        "minecraft:stone",
    );
    assert!(!kicked_while_standing_high(&mut rig));
    assert!(rig.online());
}

/// `HappyGhast.canBeCollidedWith`: an adult that stays still for a player above it carries it,
/// so the player is not floating (`verticalCollisionBelow`).
#[test]
fn a_player_on_a_still_happy_ghast_is_not_floating() {
    assert!(!kicked_on(
        "minecraft:happy_ghast",
        4.0,
        &plank_nbt::Compound::new()
            .with("NoAI", true)
            .with("NoGravity", true)
            .with("still_timeout", 10)
    ));
}

/// The same on a boat, which is solid too (`AbstractBoat.canBeCollidedWith`).
#[test]
fn a_player_on_a_hanging_boat_is_not_floating() {
    assert!(!kicked_on(
        "minecraft:oak_boat",
        0.5625,
        &plank_nbt::Compound::new().with("NoGravity", true)
    ));
}

/// Moves the player 0.7 along x on the floor, where a boat there would overlap its box by
/// less than "moved wrongly" tolerates, and returns how far it got.
fn step_east(rig: &mut Rig, with_boat: bool) -> f64 {
    rig.tick();
    if with_boat {
        let at = rig.offset(1.5, 0.0, 0.0);
        rig.state
            .summon_entity("minecraft:oak_boat", at, None)
            .unwrap();
    }
    let target = rig.offset(0.7, 0.0, 0.0);
    rig.move_to(target, play::move_flags::ON_GROUND);
    rig.pos().x - rig.spawn.x
}

/// Paper's `hasNewCollision` counts solid entities: a move into a boat is taken back.
#[test]
fn a_move_into_a_boat_is_taken_back() {
    assert!((step_east(&mut Rig::new(), false) - 0.7).abs() < 1.0e-9);
    let walked = step_east(&mut Rig::new(), true);
    assert!(walked.abs() < 1.0e-9, "{walked}");
}
