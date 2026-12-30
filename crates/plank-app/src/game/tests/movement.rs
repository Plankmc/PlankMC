//! Movement validation through the game loop: every rule of M4 design D18 with its exact
//! kick text or corrective `player_position`.

#![allow(clippy::float_cmp)] // positions and rotations are copied or exactly representable

use plank_data::GameVersion;
use plank_protocol::Packet;
use plank_protocol::packets::play::{
    AcceptTeleportation, ClientTickEnd, MovePlayerPos, MovePlayerPosRot, MovePlayerRot,
    PlayerLoaded, PlayerPosition, ServerboundPlayerAbilities,
};
use plank_types::{GameMode, Vec3};

use super::*;

/// Classic-flat-like terrain: one stone layer at y = -61, so a player at y = -60 stands on it.
struct FloorGenerator;

impl ChunkGenerator for FloorGenerator {
    fn generate(
        &self,
        pos: ChunkPos,
        dimension: &'static plank_data::dimension::DimensionType,
    ) -> Chunk {
        let mut chunk = Chunk::empty(pos, dimension, 0);
        let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
        for x in 0..16 {
            for z in 0..16 {
                chunk.set_block(x, -61, z, stone);
            }
        }
        chunk
    }

    fn spawn_height(&self, _dimension: &'static plank_data::dimension::DimensionType) -> i32 {
        -60
    }
}

const INVALID: &str = "multiplayer.disconnect.invalid_player_movement";
const FLYING: &str = "multiplayer.disconnect.flying";

fn kick(key: &str) -> TextComponent {
    TextComponent::translatable(key, vec![])
}

/// A server on the floor terrain with `settings` (view distance 2, generous load caps).
fn floor_state(settings: ServerSettings) -> (ServerState, Arc<MemoryStorage>, Channel) {
    plank_mojang::testing::install_registries().expect("official server jar");
    let inbox = GameInbox::new();
    let storage = Arc::new(MemoryStorage::new(inbox.io_sink()));
    let settings = Arc::new(ServerSettings {
        view_distance: 2,
        storage: StorageTuning {
            max_concurrent_loads_per_player: 10_000,
            max_generations_per_tick: 10_000,
            ..StorageTuning::default()
        },
        white_list: false,
        ..settings
    });
    let setup = WorldSetup {
        info: info(),
        generator: Arc::new(FloorGenerator),
        other_levels: Vec::new(),
        storage: storage.clone(),
        features: None,
    };
    let GameInbox { tx, rx, .. } = inbox;
    let state = ServerState::new(
        settings,
        Arc::new(SharedState::default()),
        setup,
        test_ports(),
    );
    (state, storage, Channel { rx, _tx: tx })
}

/// A joined player whose chunks are loaded, whose join teleport is confirmed and who reported
/// `player_loaded`; one tick has passed since, so the next move starts a fresh tick.
struct Joined {
    state: ServerState,
    client: Recorder,
    spawn: Vec3,
    _storage: Arc<MemoryStorage>,
    _channel: Channel,
}

impl Joined {
    fn new(settings: ServerSettings) -> Self {
        let mut joined = Self::unconfirmed(settings);
        joined.confirm(1, joined.spawn);
        joined.send(play::Serverbound::PlayerLoaded(PlayerLoaded));
        joined.tick();
        joined
    }

    /// Joined with loaded chunks, nothing answered yet.
    fn unconfirmed(settings: ServerSettings) -> Self {
        let (mut state, storage, channel) = floor_state(settings);
        let client = join(&mut state, &storage, &channel, 1, "Alex");
        state.tick(Instant::now());
        pump(&mut state, &storage, &channel);
        state.tick(Instant::now());
        let spawn = state.players[&1].pos();
        Self {
            state,
            client,
            spawn,
            _storage: storage,
            _channel: channel,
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

    fn confirm(&mut self, id: i32, at: Vec3) {
        self.send(play::Serverbound::AcceptTeleportation(
            AcceptTeleportation {
                teleport_id: VarInt(id),
                x: at.x,
                y: at.y,
                z: at.z,
                yaw: 0.0,
                pitch: 0.0,
            },
        ));
    }

    /// `move_player_pos` with the given flags, without `client_tick_end`.
    fn move_raw(&mut self, at: Vec3, flags: u8) {
        self.send(play::Serverbound::MovePlayerPos(MovePlayerPos {
            x: at.x,
            y: at.y,
            z: at.z,
            flags,
        }));
    }

    /// One client tick: an on-ground move then `client_tick_end`.
    fn move_tick(&mut self, at: Vec3) {
        self.move_raw(at, play::move_flags::ON_GROUND);
        self.send(play::Serverbound::ClientTickEnd(ClientTickEnd));
    }

    fn offset(&self, dx: f64, dy: f64, dz: f64) -> Vec3 {
        Vec3::new(self.spawn.x + dx, self.spawn.y + dy, self.spawn.z + dz)
    }

    fn pos(&self) -> Vec3 {
        self.state.players[&1].pos()
    }

    /// Every `player_position` sent so far, decoded.
    fn positions(&self) -> Vec<PlayerPosition> {
        self.client
            .0
            .lock()
            .unwrap()
            .iter()
            .filter_map(|m| match m {
                Outbound::Packet(bytes) if packet_id(bytes) == Some(PlayerPosition::ID) => {
                    let mut body: &[u8] = bytes;
                    VarInt::decode(&mut body).ok()?;
                    plank_protocol::decode_exact::<PlayerPosition>(body).ok()
                }
                _ => None,
            })
            .collect()
    }

    fn kicked(&self, key: &str) -> bool {
        kicked_with(&self.client, kick(key))
    }

    fn online(&self) -> bool {
        self.state
            .players
            .get(&1)
            .is_some_and(|p| !p.is_disconnected())
    }
}

/// A player who only walks is never idle-kicked; one who stands still is.
///
/// `ServerGamePacketListenerImpl.handlePlayerKnownMovement` resets the idle clock when the
/// client's movement is longer than 1e-5, and `tick` kicks past the timeout.
#[test]
fn walking_resets_the_idle_clock() {
    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        plank_data::game_data::with_version(version, || {
            let old = crate::game::now_ms() - 120_000;
            // Standing still: the idle kick.
            let mut still = Joined::new(ServerSettings::default());
            still.state.set_player_idle_timeout(1);
            still
                .state
                .players
                .get_mut(&1)
                .unwrap()
                .set_last_action_ms(old);
            still.tick();
            assert!(!still.online(), "{version}: an idle player is kicked");
            // Walking: the accepted move resets the clock.
            let mut walking = Joined::new(ServerSettings::default());
            walking.state.set_player_idle_timeout(1);
            walking
                .state
                .players
                .get_mut(&1)
                .unwrap()
                .set_last_action_ms(old);
            walking.move_tick(walking.offset(0.5, 0.0, 0.0));
            assert!(
                walking.state.players[&1].last_action_ms() > old,
                "{version}: the move did not reset the idle clock"
            );
            walking.tick();
            assert!(
                walking.online(),
                "{version}: a walking player is not kicked"
            );
        });
    }
}

/// The corrective teleport vanilla sends: the next id, the given position and rotation, no
/// delta and no relative flags.
fn assert_correction(packet: &PlayerPosition, id: i32, pos: Vec3, yaw: f32, pitch: f32) {
    assert_eq!(packet.teleport_id.0, id);
    assert_eq!((packet.x, packet.y, packet.z), (pos.x, pos.y, pos.z));
    assert_eq!(
        (packet.delta_x, packet.delta_y, packet.delta_z),
        (0.0, 0.0, 0.0)
    );
    assert_eq!((packet.yaw, packet.pitch), (yaw, pitch));
    assert_eq!(packet.relative, 0);
}

#[test]
fn eleven_blocks_in_one_tick_are_corrected() {
    let mut p = Joined::new(ServerSettings::default());
    assert_eq!(p.positions().len(), 1, "only the join teleport");
    p.move_tick(p.offset(11.0, 0.0, 0.0));
    let positions = p.positions();
    assert_eq!(positions.len(), 2);
    assert_correction(&positions[1], 2, p.spawn, 0.0, 0.0);
    assert_eq!(p.pos(), p.spawn);
    assert!(p.online());

    // After the confirmation a short move is accepted without a further correction.
    p.confirm(2, p.spawn);
    p.tick();
    p.move_tick(p.offset(5.0, 0.0, 0.0));
    assert_eq!(p.positions().len(), 2);
    assert_eq!(p.pos(), p.offset(5.0, 0.0, 0.0));
}

#[test]
#[allow(clippy::cast_possible_truncation, reason = "block coordinates fit i32")]
fn standing_in_the_air_resends_the_support_blocks() {
    use plank_protocol::packets::play::{BlockEntityData, BlockUpdate};

    fn collect<T: plank_protocol::Decode + plank_protocol::Packet>(
        p: &Joined,
        from: usize,
    ) -> Vec<T> {
        p.client
            .0
            .lock()
            .unwrap()
            .iter()
            .filter_map(|m| match m {
                Outbound::Packet(bytes) if packet_id(bytes) == Some(T::ID) => {
                    let mut body: &[u8] = bytes;
                    VarInt::decode(&mut body).ok()?;
                    plank_protocol::decode_exact::<T>(body).ok()
                }
                _ => None,
            })
            .skip(from)
            .collect()
    }
    fn count(p: &Joined, id: i32) -> usize {
        p.client
            .0
            .lock()
            .unwrap()
            .iter()
            .filter(|m| matches!(m, Outbound::Packet(bytes) if packet_id(bytes) == Some(id)))
            .count()
    }

    let mut p = Joined::new(ServerSettings::default());
    // The resend is throttled to one per 200 listener ticks.
    for _ in 0..205 {
        p.tick();
    }
    // Up into the air; the next move knows nothing is below.
    let pos = p.pos();
    let air = Vec3::new(pos.x, pos.y + 2.0, pos.z);
    p.move_raw(air, 0);
    p.send(play::Serverbound::ClientTickEnd(ClientTickEnd));
    p.tick();
    assert_eq!(p.pos(), air);
    // A banner (which sends block entity data and does not stop a fall) where the
    // blocks below will be looked up; one tick puts it in the chunk store and
    // broadcasts it, which the baselines below skip.
    let feet = p.pos();
    let below = BlockPos::new(
        feet.x.floor() as i32,
        (feet.y - 0.001).floor() as i32,
        feet.z.floor() as i32,
    );
    p.state.console_command(&format!(
        "setblock {} {} {} minecraft:white_banner",
        below.x, below.y, below.z
    ));
    p.tick();
    let updates_before = count(&p, BlockUpdate::ID);
    let data_before = count(&p, BlockEntityData::ID);
    // Claiming ground in the air resends the blocks just below (and the banner's data).
    p.move_raw(p.pos(), play::move_flags::ON_GROUND);
    let updates: Vec<BlockUpdate> = collect(&p, updates_before);
    assert!(!updates.is_empty(), "nothing was resent");
    assert!(
        updates.iter().all(|update| update.pos.y == below.y),
        "resent blocks not below the feet: {updates:?}"
    );
    assert!(
        updates.iter().any(|update| update.pos == below),
        "the block below was not resent: {updates:?}"
    );
    let datas: Vec<BlockEntityData> = collect(&p, data_before);
    assert!(
        datas.iter().any(|data| data.pos == below),
        "no block entity data for the block below: {datas:?}"
    );
    // An immediate repeat is throttled away.
    let total = count(&p, BlockUpdate::ID);
    p.move_raw(p.pos(), play::move_flags::ON_GROUND);
    assert_eq!(
        count(&p, BlockUpdate::ID),
        total,
        "the resend was not throttled"
    );
}

#[test]
fn a_teleport_confirmation_validates_not_on_the_ground() {
    // Official: the echo is validated with onGround false; the next ground move
    // (and the travel tick before it) puts the player back on the ground (S3).
    for on_ground in [true, false] {
        let mut p = Joined::new(ServerSettings::default());
        let flags = if on_ground {
            play::move_flags::ON_GROUND
        } else {
            0
        };
        p.move_raw(p.spawn, flags);
        p.send(play::Serverbound::ClientTickEnd(ClientTickEnd));
        assert_eq!(p.state.players[&1].on_ground(), on_ground);
        p.tick();
        // A correction teleport (id 2), then its confirmation.
        p.move_tick(p.offset(11.0, 0.0, 0.0));
        assert_eq!(p.positions().len(), 2);
        p.confirm(2, p.spawn);
        assert_eq!(p.pos(), p.spawn);
        assert!(
            !p.state.players[&1].on_ground(),
            "the echo validates not on the ground"
        );
        p.move_raw(p.spawn, play::move_flags::ON_GROUND);
        p.send(play::Serverbound::ClientTickEnd(ClientTickEnd));
        assert!(p.state.players[&1].on_ground());
    }
}

#[test]
fn while_frozen_moves_are_not_speed_checked() {
    // `/tick freeze` (M6 D16): vanilla neither counts nor checks moves while the game does
    // not run normally.
    let mut p = Joined::new(ServerSettings::default());
    p.state.tick_freeze(true);
    p.tick();
    let target = p.offset(11.0, 0.0, 0.0);
    p.move_tick(target);
    assert_eq!(p.positions().len(), 1, "no correction");
    assert_eq!(p.pos(), target);
}

#[test]
fn ten_blocks_in_one_tick_are_accepted() {
    let mut p = Joined::new(ServerSettings::default());
    let target = p.offset(10.0, 0.0, 0.0);
    p.move_tick(target);
    assert_eq!(p.positions().len(), 1);
    assert_eq!(p.pos(), target);
    // Diagonal 6, 6, 6 is 108 squared blocks: corrected (y counts).
    p.tick();
    p.move_tick(Vec3::new(target.x + 6.0, target.y + 6.0, target.z + 6.0));
    assert_eq!(p.positions().len(), 2);
    assert_correction(&p.positions()[1], 2, target, 0.0, 0.0);
}

#[test]
fn creative_players_are_corrected_too() {
    let mut p = Joined::new(ServerSettings {
        game_mode: GameMode::Creative,
        ..ServerSettings::default()
    });
    p.move_tick(p.offset(11.0, 0.0, 0.0));
    assert_eq!(p.positions().len(), 2);
}

#[test]
fn infinite_coordinates_are_clamped_and_corrected_not_kicked() {
    let mut p = Joined::new(ServerSettings::default());
    p.move_tick(Vec3::new(f64::INFINITY, p.spawn.y, f64::NEG_INFINITY));
    assert!(p.online());
    assert_eq!(p.positions().len(), 2);
    assert_correction(&p.positions()[1], 2, p.spawn, 0.0, 0.0);
}

#[test]
fn nan_coordinates_kick() {
    let mut p = Joined::new(ServerSettings::default());
    p.move_tick(Vec3::new(p.spawn.x, f64::NAN, p.spawn.z));
    assert!(p.kicked(INVALID));
}

#[test]
fn non_finite_rotation_kicks() {
    let mut p = Joined::new(ServerSettings::default());
    p.send(play::Serverbound::MovePlayerRot(MovePlayerRot {
        yaw: f32::INFINITY,
        pitch: 0.0,
        flags: 0,
    }));
    assert!(p.kicked(INVALID));

    let mut p = Joined::new(ServerSettings::default());
    p.send(play::Serverbound::MovePlayerPosRot(MovePlayerPosRot {
        x: p.spawn.x,
        y: p.spawn.y,
        z: p.spawn.z,
        yaw: 0.0,
        pitch: f32::NAN,
        flags: 0,
    }));
    assert!(p.kicked(INVALID));
}

#[test]
fn a_second_position_before_client_tick_end_kicks() {
    let mut p = Joined::new(ServerSettings::default());
    // Rotation-only packets do not count.
    p.move_raw(p.offset(0.5, 0.0, 0.0), play::move_flags::ON_GROUND);
    p.send(play::Serverbound::MovePlayerRot(MovePlayerRot {
        yaw: 10.0,
        pitch: 0.0,
        flags: 0,
    }));
    assert!(p.online());
    p.move_raw(p.offset(1.0, 0.0, 0.0), play::move_flags::ON_GROUND);
    assert!(p.kicked(INVALID));
}

#[test]
fn positions_separated_by_client_tick_end_are_accepted() {
    let mut p = Joined::new(ServerSettings::default());
    for step in 1..=3 {
        p.move_tick(p.offset(f64::from(step), 0.0, 0.0));
    }
    assert!(p.online());
    assert_eq!(p.pos(), p.offset(3.0, 0.0, 0.0));
}

#[test]
fn moves_wait_for_player_loaded_or_60_ticks() {
    let mut p = Joined::unconfirmed(ServerSettings::default());
    p.confirm(1, p.spawn);
    p.move_tick(p.offset(3.0, 0.0, 0.0));
    assert_eq!(p.pos(), p.spawn, "ignored before player_loaded");
    // Two ticks passed in `unconfirmed`; the client counts as loaded after 60.
    for _ in 0..57 {
        p.tick();
    }
    p.move_tick(p.offset(3.0, 0.0, 0.0));
    assert_eq!(p.pos(), p.spawn, "still ignored after 59 ticks");
    p.tick();
    p.move_tick(p.offset(3.0, 0.0, 0.0));
    assert_eq!(p.pos(), p.offset(3.0, 0.0, 0.0), "accepted after 60 ticks");
}

#[test]
fn a_pending_teleport_applies_rotation_only_and_is_never_resent() {
    let mut p = Joined::new(ServerSettings::default());
    p.move_tick(p.offset(11.0, 0.0, 0.0));
    assert_eq!(p.positions().len(), 2);

    // While id 2 is pending, positions are ignored and rotation is wrapped.
    p.send(play::Serverbound::MovePlayerPosRot(MovePlayerPosRot {
        x: p.spawn.x + 1.0,
        y: p.spawn.y,
        z: p.spawn.z,
        yaw: 190.0,
        pitch: 30.0,
        flags: play::move_flags::ON_GROUND,
    }));
    p.send(play::Serverbound::ClientTickEnd(ClientTickEnd));
    assert_eq!(p.pos(), p.spawn);

    // Neither ticks nor late moves re-send it (Paper disables vanilla's 20-tick re-send).
    for _ in 0..25 {
        p.tick();
    }
    p.move_tick(p.offset(1.0, 0.0, 0.0));
    assert_eq!(p.positions().len(), 2);
    assert_eq!(p.pos(), p.spawn);
    // A wrong id is ignored; the pending one is accepted and moves work again.
    p.confirm(3, p.spawn);
    assert!(p.online());
    p.confirm(2, p.spawn);
    p.tick();
    p.move_tick(p.offset(1.0, 0.0, 0.0));
    assert_eq!(p.pos(), p.offset(1.0, 0.0, 0.0));
}

#[test]
fn accepted_moves_wrap_yaw_and_clamp_pitch() {
    let mut p = Joined::new(ServerSettings::default());
    p.send(play::Serverbound::MovePlayerRot(MovePlayerRot {
        yaw: 370.0,
        pitch: 100.0,
        flags: play::move_flags::ON_GROUND,
    }));
    // The corrective teleport carries the stored rotation.
    p.tick();
    p.move_tick(p.offset(11.0, 0.0, 0.0));
    assert_correction(&p.positions()[1], 2, p.spawn, 10.0, 90.0);
}

#[test]
fn a_confirmation_without_a_pending_teleport_kicks() {
    let mut p = Joined::new(ServerSettings::default());
    p.confirm(1, p.spawn);
    assert!(p.kicked(INVALID));
}

#[test]
fn a_confirmation_with_invalid_values_kicks() {
    let mut p = Joined::unconfirmed(ServerSettings::default());
    p.confirm(1, Vec3::new(f64::NAN, 0.0, 0.0));
    assert!(p.kicked(INVALID));
}

#[test]
fn a_confirmation_with_another_id_is_ignored() {
    let mut p = Joined::unconfirmed(ServerSettings::default());
    p.confirm(7, p.spawn);
    assert!(p.online());
    p.send(play::Serverbound::PlayerLoaded(PlayerLoaded));
    p.move_tick(p.offset(1.0, 0.0, 0.0));
    assert_eq!(p.pos(), p.spawn, "the join teleport is still pending");
}

#[test]
fn the_echoed_position_is_validated_like_a_move() {
    let mut p = Joined::unconfirmed(ServerSettings::default());
    p.send(play::Serverbound::PlayerLoaded(PlayerLoaded));
    p.confirm(1, p.offset(50.0, 0.0, 0.0));
    let positions = p.positions();
    assert_eq!(positions.len(), 2);
    assert_correction(&positions[1], 2, p.spawn, 0.0, 0.0);
    assert!(p.online());
}

#[test]
fn floating_for_more_than_80_ticks_kicks() {
    // As on Paper (M4's `floating_kick` case): the first move up still stands on the ground it
    // left, so it takes a second move to the same spot a couple of ticks later to float.
    let mut p = Joined::new(ServerSettings::default());
    p.move_raw(p.offset(0.0, 2.0, 0.0), 0);
    p.send(play::Serverbound::ClientTickEnd(ClientTickEnd));
    assert_eq!(p.pos(), p.offset(0.0, 2.0, 0.0));
    p.tick();
    p.tick();
    p.move_raw(p.offset(0.0, 2.0, 0.0), 0);
    p.send(play::Serverbound::ClientTickEnd(ClientTickEnd));
    for _ in 0..80 {
        p.tick();
    }
    assert!(p.online(), "80 floating ticks are allowed");
    p.tick();
    assert!(p.kicked(FLYING));
}

#[test]
fn landing_resets_the_floating_ticks() {
    let mut p = Joined::new(ServerSettings::default());
    p.move_raw(p.offset(0.0, 2.0, 0.0), 0);
    p.send(play::Serverbound::ClientTickEnd(ClientTickEnd));
    for _ in 0..60 {
        p.tick();
    }
    p.move_tick(p.spawn);
    for _ in 0..100 {
        p.tick();
    }
    assert!(p.online());
}

#[test]
fn allow_flight_creative_and_spectators_are_not_kicked_for_flying() {
    for settings in [
        ServerSettings {
            allow_flight: true,
            ..ServerSettings::default()
        },
        ServerSettings {
            game_mode: GameMode::Creative,
            ..ServerSettings::default()
        },
        ServerSettings {
            game_mode: GameMode::Spectator,
            ..ServerSettings::default()
        },
    ] {
        let mut p = Joined::new(settings);
        p.move_raw(p.offset(0.0, 2.0, 0.0), 0);
        p.send(play::Serverbound::ClientTickEnd(ClientTickEnd));
        for _ in 0..100 {
            p.tick();
        }
        assert!(p.online());
    }
}

#[test]
fn only_players_who_may_fly_can_start_flying() {
    let flying = ServerboundPlayerAbilities {
        flags: ServerboundPlayerAbilities::FLYING,
    };
    let mut p = Joined::new(ServerSettings::default());
    p.send(play::Serverbound::PlayerAbilities(flying.clone()));
    let abilities = p.state.players[&1]
        .save_request(None)
        .unwrap()
        .fields
        .abilities;
    assert!(!abilities.flying);

    let mut p = Joined::new(ServerSettings {
        game_mode: GameMode::Creative,
        ..ServerSettings::default()
    });
    p.send(play::Serverbound::PlayerAbilities(flying));
    let abilities = p.state.players[&1]
        .save_request(None)
        .unwrap()
        .fields
        .abilities;
    assert!(abilities.flying);
    p.send(play::Serverbound::PlayerAbilities(
        ServerboundPlayerAbilities { flags: 0 },
    ));
    let abilities = p.state.players[&1]
        .save_request(None)
        .unwrap()
        .fields
        .abilities;
    assert!(!abilities.flying);
}

/// `getMaximumFlyingTicks` of an entity without gravity: no floating is too long.
#[test]
fn a_player_without_gravity_is_not_kicked_for_floating() {
    let (mut state, storage, channel) = floor_state(ServerSettings::default());
    storage.script_player(
        GameProfile::offline("Alex").id,
        PlayerLoadResult::Loaded(Box::new(plank_ports::PlayerData {
            stored: plank_ports::StoredPlayer {
                pos: Some([0.5, -60.0, 0.5]),
                rotation: Some([0.0, 0.0]),
                on_ground: true,
                ..plank_ports::StoredPlayer::default()
            },
            raw: Arc::new(plank_nbt::Compound::new().with("NoGravity", true)),
        })),
    );
    let client = join(&mut state, &storage, &channel, 1, "Alex");
    state.tick(Instant::now());
    pump(&mut state, &storage, &channel);
    state.tick(Instant::now());
    let spawn = state.players[&1].pos();
    let mut p = Joined {
        state,
        client,
        spawn,
        _storage: storage,
        _channel: channel,
    };
    p.confirm(1, spawn);
    p.send(play::Serverbound::PlayerLoaded(PlayerLoaded));
    p.tick();
    p.move_raw(p.offset(0.0, 2.0, 0.0), 0);
    p.send(play::Serverbound::ClientTickEnd(ClientTickEnd));
    p.tick();
    p.tick();
    p.move_raw(p.offset(0.0, 2.0, 0.0), 0);
    p.send(play::Serverbound::ClientTickEnd(ClientTickEnd));
    for _ in 0..200 {
        p.tick();
    }
    assert!(p.online());
}

/// A respawn far from the place of death: the moves that come back before the next tick are
/// measured from the respawn position (`resetPosition`), so none is "too quick".
#[test]
fn a_move_right_after_a_far_respawn_is_measured_from_the_respawn() {
    let mut p = Joined::new(ServerSettings::default());
    let far = p.offset(200.0, 0.0, 0.0);
    p.state
        .players
        .get_mut(&1)
        .unwrap()
        .command_teleport(far, 0.0, 0.0, 0);
    p.confirm(2, far);
    p.tick();
    p.state.console_command("kill Alex");
    p.tick();
    assert!(p.state.players[&1].is_dead());
    p.send(play::Serverbound::ClientCommand(
        plank_protocol::packets::play::ClientCommand {
            action: plank_protocol::packets::play::ClientCommandAction::PerformRespawn,
        },
    ));
    let teleports = p.positions();
    assert_eq!(teleports.len(), 3, "the respawn answers at once");
    let at = p.pos();
    assert!(at.distance_squared(far) > 100.0 * 100.0, "{at:?}");
    // No tick: the client's answers are handled right behind the respawn.
    p.confirm(teleports[2].teleport_id.0, at);
    p.send(play::Serverbound::PlayerLoaded(PlayerLoaded));
    p.send(play::Serverbound::MovePlayerPosRot(MovePlayerPosRot {
        x: at.x,
        y: at.y,
        z: at.z,
        yaw: 0.0,
        pitch: 0.0,
        flags: play::move_flags::ON_GROUND,
    }));
    assert_eq!(p.positions().len(), 3, "no teleport back");
    assert_eq!(p.pos(), at);
}

/// A client that never sends an unchanged move, not even with its first confirmation, gets no
/// allowance without an end: a burst of turns does not pay for one long move.
#[test]
fn a_burst_of_turns_does_not_pay_for_a_long_move() {
    let mut p = Joined::unconfirmed(ServerSettings::default());
    p.send(play::Serverbound::AcceptTeleportation(
        AcceptTeleportation {
            teleport_id: VarInt(1),
            x: p.spawn.x,
            y: p.spawn.y,
            z: p.spawn.z,
            yaw: 45.0,
            pitch: 0.0,
        },
    ));
    p.send(play::Serverbound::PlayerLoaded(PlayerLoaded));
    p.tick();
    for turn in 0..300_u16 {
        p.send(play::Serverbound::MovePlayerRot(MovePlayerRot {
            yaw: f32::from(turn % 90),
            pitch: 0.0,
            flags: play::move_flags::ON_GROUND,
        }));
    }
    p.move_tick(p.offset(40.0, 0.0, 0.0));
    assert_eq!(p.pos(), p.spawn, "the long move is corrected");
    assert_eq!(p.positions().len(), 2);
    assert!(p.online());
}

/// Where no speed check runs (a frozen game here), the moves of one tick may still not make the
/// server read the blocks of huge boxes without an end; the next tick moves again.
#[test]
fn huge_moves_are_limited_without_a_speed_check_too() {
    // Creative: the way back down is a long fall.
    let mut p = Joined::new(ServerSettings {
        game_mode: GameMode::Creative,
        ..ServerSettings::default()
    });
    p.state.tick_freeze(true);
    p.tick();
    let far = p.offset(30.0, 379.0, 30.0);
    p.move_tick(far);
    assert_eq!(p.pos(), far, "one long move is accepted");
    p.move_tick(p.spawn);
    assert_eq!(p.pos(), p.spawn, "and the way back");
    p.move_tick(far);
    assert_eq!(p.pos(), p.spawn, "the third is past the budget");
    assert_eq!(p.positions().len(), 2);
    p.confirm(2, p.spawn);
    p.tick();
    p.move_tick(far);
    assert_eq!(p.pos(), far, "the budget is per tick");
}
