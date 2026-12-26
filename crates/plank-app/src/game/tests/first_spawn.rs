//! The first position of a new player (`player::first_spawn`, `PlayerSpawnFinder`) over
//! fixed terrain, for a join held in configuration.

use plank_ports::{LevelId, SpawnGate, SpawnRequest};
use plank_protocol::packets::play;
use plank_types::{GameMode, Vec3};

use super::levels::{run, three_levels};
use super::*;

/// The blocks of a fixed terrain.
type Terrain = fn(i32, i32, i32) -> u16;

fn block(name: &str) -> u16 {
    plank_data::blocks::default_state(&format!("minecraft:{name}")).unwrap()
}

struct Fixed(Terrain);

impl ChunkGenerator for Fixed {
    #[allow(clippy::cast_sign_loss, reason = "0..16")]
    fn generate(
        &self,
        pos: ChunkPos,
        dimension: &'static plank_data::dimension::DimensionType,
    ) -> Chunk {
        let mut chunk = Chunk::empty(pos, dimension, 0);
        for x in 0..16_i32 {
            for z in 0..16_i32 {
                for y in dimension.min_y..dimension.min_y + 192 {
                    let state = (self.0)(pos.x * 16 + x, y, pos.z * 16 + z);
                    if state != 0 {
                        chunk.set_block(x as usize, y, z as usize, state);
                    }
                }
            }
        }
        chunk
    }

    fn spawn_height(&self, _dimension: &'static plank_data::dimension::DimensionType) -> i32 {
        -60
    }
}

/// Stone up to y −51 everywhere: the surface is at −50.
fn hill(_: i32, y: i32, _: i32) -> u16 {
    if y <= -51 { block("stone") } else { 0 }
}

/// A stone floor at y −61.
fn floor(_: i32, y: i32, _: i32) -> u16 {
    if y == -61 { block("stone") } else { 0 }
}

/// A stone floor at y −61 with a tower from −60 to −55 on the column (0, 0).
fn tower(x: i32, y: i32, z: i32) -> u16 {
    if y == -61 || (x == 0 && z == 0 && (-60..=-55).contains(&y)) {
        block("stone")
    } else {
        0
    }
}

fn void(_: i32, _: i32, _: i32) -> u16 {
    0
}

/// One stone block at (0, −61, 0).
fn platform(x: i32, y: i32, z: i32) -> u16 {
    if (x, y, z) == (0, -61, 0) {
        block("stone")
    } else {
        0
    }
}

/// A sea floor at y −61 under three blocks of water.
fn ocean(_: i32, y: i32, _: i32) -> u16 {
    match y {
        -61 => block("stone"),
        -60..=-58 => block("water"),
        _ => 0,
    }
}

/// A floor at y −61 with water on the column (0, 0).
fn pond(x: i32, y: i32, z: i32) -> u16 {
    match y {
        -61 => block("stone"),
        -60 if x == 0 && z == 0 => block("water"),
        _ => 0,
    }
}

/// A nether with a floor up to y 40, a cavity and a bedrock roof at 121..=127.
fn cavern(_: i32, y: i32, _: i32) -> u16 {
    match y {
        0..=40 => block("netherrack"),
        121..=127 => block("bedrock"),
        _ => 0,
    }
}

/// A server whose overworld is `terrain`, with a nether of [`cavern`].
struct Server {
    state: ServerState,
    storage: Arc<MemoryStorage>,
    channel: Channel,
    next: ConnectionId,
}

impl Server {
    fn new(terrain: Terrain) -> Self {
        Self::unloading_after(terrain, StorageTuning::default().chunk_unload_delay_ticks)
    }

    /// [`Server::new`] with chunks nobody wants unloaded after `delay` ticks.
    fn unloading_after(terrain: Terrain, delay: u64) -> Self {
        plank_mojang::testing::install_registries().expect("official server jar");
        plank_mojang::testing::install_lang().expect("official server jar");
        let inbox = GameInbox::new();
        let storage = Arc::new(MemoryStorage::new(inbox.io_sink()));
        let settings = Arc::new(ServerSettings {
            view_distance: 2,
            storage: StorageTuning {
                chunk_unload_delay_ticks: delay,
                max_concurrent_loads_per_player: 10_000,
                max_generations_per_tick: 10_000,
                ..StorageTuning::default()
            },
            white_list: false,
            ..ServerSettings::default()
        });
        let setup = WorldSetup {
            info: three_levels(),
            generator: Arc::new(Fixed(terrain)),
            other_levels: vec![(LevelId::NETHER, Arc::new(Fixed(cavern)))],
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
        Self {
            state,
            storage,
            channel: Channel { rx, _tx: tx },
            next: 0,
        }
    }

    fn command(&mut self, command: &str) {
        self.state.console_command(command);
    }

    fn mode(&mut self, mode: GameMode) {
        Arc::make_mut(&mut self.state.settings).game_mode = mode;
    }

    fn step(&mut self) {
        pump(&mut self.state, &self.storage, &self.channel);
        self.state.tick(Instant::now());
    }

    fn prepare(&mut self, name: &str) -> (ConnectionId, flume::Receiver<SpawnGate>) {
        self.next += 1;
        let (tx, rx) = flume::bounded(1);
        self.state.handle(
            Inbound::PrepareSpawn(SpawnRequest {
                connection: self.next,
                profile: GameProfile::offline(name),
                address: None,
                gate: tx,
            }),
            Instant::now(),
        );
        (self.next, rx)
    }

    /// Waits for the gate, finishes configuration and returns where the player stands.
    fn finish(
        &mut self,
        connection: ConnectionId,
        gate: &flume::Receiver<SpawnGate>,
        name: &str,
    ) -> Vec3 {
        let mut ticks = 0;
        while gate.try_recv().is_err() {
            assert!(ticks < 2000, "the gate never opened");
            self.step();
            ticks += 1;
        }
        self.state.handle(
            Inbound::Join(JoinRequest {
                connection,
                profile: GameProfile::offline(name),
                client_info: None,
                latency_ms: 0,
                address: None,
                sink: Box::new(Recorder::default()),
            }),
            Instant::now(),
        );
        let player = self.state.players.get(&connection);
        match player {
            Some(player) => player.pos(),
            None => self
                .state
                .levels
                .away
                .get(&connection)
                .expect("placed")
                .pos(),
        }
    }

    fn join_new(&mut self, name: &str) -> Vec3 {
        let (connection, gate) = self.prepare(name);
        self.finish(connection, &gate, name)
    }
}

/// Whether `pos` is the bottom centre of a column within `reach` of the origin at `y`.
fn stands(pos: Vec3, reach: f64, y: f64) -> bool {
    (pos.y - y).abs() < f64::EPSILON
        && (pos.x - 0.5).abs() <= reach
        && (pos.z - 0.5).abs() <= reach
        && (pos.x - pos.x.floor() - 0.5).abs() < f64::EPSILON
        && (pos.z - pos.z.floor() - 0.5).abs() < f64::EPSILON
}

#[test]
fn a_new_player_stands_on_the_surface_inside_the_radius_square() {
    let mut server = Server::new(hill);
    server.command("setworldspawn 0 -60 0");
    let places: Vec<Vec3> = (0..8).map(|n| server.join_new(&format!("P{n}"))).collect();
    for pos in &places {
        assert!(stands(*pos, 10.0, -50.0), "{pos:?}");
    }
    assert!(places.iter().any(|pos| *pos != places[0]), "{places:?}");
}

#[test]
fn radius_zero_leaves_neither_inside_the_ground_nor_in_the_air() {
    for spawn_y in [-60, -30] {
        let mut server = Server::new(hill);
        server.command("gamerule respawn_radius 0");
        server.command(&format!("setworldspawn 0 {spawn_y} 0"));
        assert_eq!(
            server.join_new("Alex"),
            Vec3::new(0.5, -50.0, 0.5),
            "{spawn_y}"
        );
    }
}

#[test]
fn an_adventure_default_takes_the_first_free_place_of_the_spawn_column() {
    let mut server = Server::new(tower);
    server.mode(GameMode::Adventure);
    server.command("setworldspawn 0 -60 0");
    assert_eq!(server.join_new("Alex"), Vec3::new(0.5, -54.0, 0.5));
}

#[test]
fn a_spectator_default_takes_the_spawn_block_since_26_4_and_walks_before() {
    for (version, searched) in [
        (plank_data::GameVersion::V26_3, true),
        (plank_data::GameVersion::V26_4, false),
    ] {
        plank_data::game_data::with_version(version, || {
            let mut server = Server::new(hill);
            server.mode(GameMode::Spectator);
            server.command("gamerule respawn_radius 0");
            server.command("setworldspawn 0 -60 0");
            let y = if searched { -50.0 } else { -60.0 };
            assert_eq!(server.join_new("Alex"), Vec3::new(0.5, y, 0.5), "{version}");
        });
    }
}

#[test]
fn a_void_column_ends_above_the_world_floor_and_a_platform_is_found() {
    for (terrain, y) in [(void as Terrain, -63.0), (platform, -60.0)] {
        let mut server = Server::new(terrain);
        server.command("gamerule respawn_radius 2");
        server.command("setworldspawn 0 -50 0");
        assert_eq!(server.join_new("Alex"), Vec3::new(0.5, y, 0.5));
    }
}

#[test]
fn a_new_player_is_not_put_on_the_sea_floor() {
    let mut server = Server::new(ocean);
    server.command("gamerule respawn_radius 3");
    server.command("setworldspawn 0 -60 0");
    assert_eq!(server.join_new("Alex"), Vec3::new(0.5, -57.0, 0.5));
}

#[test]
fn a_nether_world_spawn_puts_a_new_player_below_the_roof() {
    for radius in [0, 10] {
        let mut server = Server::new(floor);
        server.command(&format!("gamerule respawn_radius {radius}"));
        server.command("execute in minecraft:the_nether run setworldspawn 0 70 0");
        let pos = server.join_new("Alex");
        assert!(stands(pos, f64::from(radius), 41.0), "{radius}: {pos:?}");
    }
}

/// A border that leaves the spawn within a block of it walks 3×3 even at radius 0.
#[test]
fn a_near_border_walks_three_by_three_at_radius_zero() {
    let mut server = Server::new(pond);
    server.command("gamerule respawn_radius 0");
    server.command("setworldspawn 0 -60 0");
    server.command("worldborder center 0 0");
    server.command("worldborder set 2");
    let pos = server.join_new("Alex");
    assert!(stands(pos, 1.0, -60.0), "{pos:?}");
    assert_ne!(pos, Vec3::new(0.5, -60.0, 0.5));
}

#[test]
fn a_large_radius_waits_for_its_columns_and_lands_on_terrain() {
    let mut server = Server::new(floor);
    server.command("gamerule respawn_radius 500");
    server.command("setworldspawn 0 -60 0");
    let (connection, gate) = server.prepare("Alex");
    server.step();
    assert!(gate.try_recv().is_err(), "the columns are not loaded yet");
    let pos = server.finish(connection, &gate, "Alex");
    assert!(stands(pos, 500.0, -60.0), "{pos:?}");
    assert_ne!(pos, Vec3::new(0.5, -60.0, 0.5));
}

/// The search keeps what it captured when it started.
#[test]
fn a_world_spawn_moved_during_the_wait_does_not_move_the_join() {
    let mut server = Server::new(floor);
    server.command("gamerule respawn_radius 0");
    server.command("setworldspawn 0 -60 0");
    let (connection, gate) = server.prepare("Alex");
    server.step();
    server.command("setworldspawn 4000 -60 4000");
    assert_eq!(
        server.finish(connection, &gate, "Alex"),
        Vec3::new(0.5, -60.0, 0.5)
    );
}

#[test]
fn a_file_without_a_position_is_searched_and_a_saved_position_is_not_moved() {
    for stored_pos in [None, Some([0.5, -60.0, 0.5])] {
        let mut server = Server::new(hill);
        server.command("gamerule respawn_radius 0");
        server.command("setworldspawn 0 -60 0");
        let mut stored = stored_player();
        stored.pos = stored_pos;
        stored.dimension = None;
        server
            .storage
            .script_player(GameProfile::offline("Alex").id, loaded(stored));
        let y = if stored_pos.is_some() { -60.0 } else { -50.0 };
        assert_eq!(server.join_new("Alex"), Vec3::new(0.5, y, 0.5));
    }
}

#[test]
fn a_join_that_leaves_while_searching_keeps_nothing() {
    let mut server = Server::new(ocean);
    server.command("gamerule respawn_radius 500");
    server.command("setworldspawn 0 -60 0");
    let (connection, gate) = server.prepare("Alex");
    for _ in 0..20 {
        server.step();
    }
    assert!(
        server
            .state
            .pending
            .contains_key(&GameProfile::offline("Alex").id)
    );
    server
        .state
        .handle(Inbound::Leave { connection }, Instant::now());
    assert!(server.state.pending.is_empty());
    assert!(matches!(
        gate.try_recv(),
        Err(flume::TryRecvError::Disconnected)
    ));
    for _ in 0..400 {
        server.step();
    }
    assert_eq!(server.state.world.chunks.loaded_count(), 0);
}

/// The position sent with the login is the searched one.
#[test]
fn the_client_is_told_the_searched_position() {
    let mut server = Server::new(hill);
    server.command("gamerule respawn_radius 0");
    server.command("setworldspawn 0 -60 0");
    let (connection, gate) = server.prepare("Alex");
    let mut ticks = 0;
    while gate.try_recv().is_err() {
        assert!(ticks < 200, "the gate never opened");
        server.step();
        ticks += 1;
    }
    let client = Recorder::default();
    server.state.handle(
        Inbound::Join(JoinRequest {
            connection,
            profile: GameProfile::offline("Alex"),
            client_info: None,
            latency_ms: 0,
            address: None,
            sink: Box::new(client.clone()),
        }),
        Instant::now(),
    );
    run(&mut server.state, &server.storage, &server.channel, 2);
    let sent: play::PlayerPosition = first(&client).unwrap();
    assert_eq!((sent.x, sent.y, sent.z), (0.5, -50.0, 0.5));
}

impl Server {
    /// Kills `name` and sends the death screen's respawn.
    fn die_and_ask(&mut self, connection: ConnectionId, name: &str) {
        // A client that has not finished loading cannot be hurt.
        for _ in 0..4 {
            self.step();
        }
        self.state.handle(
            Inbound::Packet {
                connection,
                packet: play::Serverbound::PlayerLoaded(play::PlayerLoaded),
            },
            Instant::now(),
        );
        let level = self.state.player_level(connection).expect("placed");
        self.state.in_level(level, false, |state| {
            state.console_command(&format!("kill {name}"));
        });
        self.step();
        let player = self
            .state
            .players
            .get(&connection)
            .or_else(|| self.state.levels.away.get(&connection));
        assert!(player.is_some_and(Player::is_dead), "{name} died");
        self.state.handle(
            Inbound::Packet {
                connection,
                packet: play::Serverbound::ClientCommand(play::ClientCommand {
                    action: play::ClientCommandAction::PerformRespawn,
                }),
            },
            Instant::now(),
        );
    }

    /// Ticks until the player of `connection` lives again, at most `ticks` times.
    fn respawned(&mut self, connection: ConnectionId, ticks: usize) -> Vec3 {
        for _ in 0..ticks {
            let player = self
                .state
                .players
                .get(&connection)
                .or_else(|| self.state.levels.away.get(&connection));
            if let Some(player) = player.filter(|player| !player.is_dead()) {
                return player.pos();
            }
            self.step();
        }
        panic!("no respawn after {ticks} ticks");
    }

    /// Stores the chunk of the column (0, 0) as [`floor`] with a boat on that column: a
    /// stored chunk is ready as soon as it is delivered, before the entity phase takes its
    /// records.
    fn store_boat(&mut self) {
        self.store_boat_in(LevelId::OVERWORLD, "minecraft:overworld", floor, -60.0);
    }

    /// [`Server::store_boat`] in `level` of dimension type `dimension`, the chunk as
    /// `terrain` and the boat at height `y`.
    fn store_boat_in(&mut self, level: LevelId, dimension: &str, terrain: Terrain, y: f64) {
        let dimension = plank_data::dimension::dimension_type(dimension).unwrap();
        let mut chunk = Fixed(terrain).generate(ChunkPos::new(0, 0), dimension);
        chunk.mark_saved();
        let key = plank_ports::ChunkKey::new(level, ChunkPos::new(0, 0));
        self.storage
            .script_chunk(key, plank_ports::ChunkLoadResult::Loaded(Box::new(chunk)));
        let double = plank_nbt::Tag::Double;
        let boat = plank_nbt::Compound::new()
            .with("id", "minecraft:oak_boat")
            .with(
                "Pos",
                plank_nbt::Tag::List(vec![double(0.5), double(y), double(0.5)]),
            );
        self.storage.script_entities(
            key,
            plank_ports::EntityLoadResult::Loaded(Box::new(plank_ports::StoredEntities {
                entities: vec![boat],
                raw: Arc::new(plank_nbt::Compound::new()),
            })),
        );
    }
}

/// A stored boat takes its place in the fit, though its chunk has only just been loaded.
#[test]
fn a_join_sees_the_stored_boat_of_a_column_it_waited_for() {
    let mut server = Server::new(floor);
    server.store_boat();
    server.command("gamerule respawn_radius 0");
    server.command("setworldspawn 0 -60 0");
    let pos = server.join_new("Alex");
    assert!(pos.y > -60.0, "not inside the boat: {pos:?}");
}

/// The wait for the stored entities ends on a server paused for being empty, whose ticks
/// run the chunk lifecycle and the entity lifecycle and nothing else.
#[test]
fn the_entity_wait_ends_while_the_server_is_paused() {
    let mut server = Server::new(floor);
    Arc::make_mut(&mut server.state.settings).pause_when_empty_seconds = 1;
    server.command("gamerule respawn_radius 0");
    server.command("setworldspawn 0 -60 0");
    for _ in 0..30 {
        server.step();
    }
    assert_eq!(server.state.tick_count, 19, "paused");
    server.store_boat();
    let pos = server.join_new("Alex");
    assert!(pos.y > -60.0, "not inside the boat: {pos:?}");
}

#[test]
fn the_entity_wait_ends_while_the_game_is_frozen() {
    let mut server = Server::new(floor);
    server.command("tick freeze");
    server.command("gamerule respawn_radius 0");
    server.command("setworldspawn 0 -60 0");
    server.step();
    server.store_boat();
    let pos = server.join_new("Alex");
    assert!(pos.y > -60.0, "not inside the boat: {pos:?}");
}

/// The world spawn in a level no player was ever in.
#[test]
fn the_entity_wait_ends_in_a_level_without_players() {
    let mut server = Server::new(floor);
    server.command("gamerule respawn_radius 0");
    server.command("execute in minecraft:the_nether run setworldspawn 0 41 0");
    server.store_boat_in(LevelId::NETHER, "minecraft:the_nether", cavern, 41.0);
    let pos = server.join_new("Alex");
    assert!(pos.y > 41.0, "not inside the boat: {pos:?}");
}

#[test]
fn a_held_respawn_sees_the_stored_boat_of_a_column_it_waited_for() {
    let mut server = Server::new(floor);
    server.command("gamerule respawn_radius 0");
    server.command("setworldspawn 4000 -60 4000");
    let (connection, gate) = server.prepare("Alex");
    server.finish(connection, &gate, "Alex");
    server.store_boat();
    server.command("setworldspawn 0 -60 0");
    server.die_and_ask(connection, "Alex");
    let pos = server.respawned(connection, 200);
    assert!(pos.y > -60.0, "not inside the boat: {pos:?}");
}

/// The held walk goes on from the column it reached: started again every tick, its first
/// columns would be unloaded again before the walk's end, for ever.
#[test]
fn a_held_respawn_finishes_a_wide_walk() {
    let mut server = Server::unloading_after(ocean, 20);
    server.command("gamerule respawn_radius 0");
    server.command("setworldspawn 0 -60 0");
    let (connection, gate) = server.prepare("Alex");
    server.finish(connection, &gate, "Alex");
    server.command("tp Alex 8000 -50 8000");
    server.command("gamerule respawn_radius 500");
    server.die_and_ask(connection, "Alex");
    let pos = server.respawned(connection, 2500);
    assert_eq!(pos, Vec3::new(0.5, -57.0, 0.5));
}

/// The walk's start is drawn from a source of its own, as
/// `RandomSource.createThreadLocalInstance`: the level's random is left alone.
#[test]
fn a_join_does_not_draw_from_the_level_random() {
    use plank_game::loot::random::{LegacyRandom, RandomSource};

    let mut server = Server::new(floor);
    server.command("gamerule respawn_radius 10");
    server.command("setworldspawn 0 -60 0");
    server.state.block_changes.context.random = LegacyRandom::new(5);
    server.prepare("Alex");
    pump(&mut server.state, &server.storage, &server.channel);
    assert_eq!(
        server.state.block_changes.context.random.next_long(),
        LegacyRandom::new(5).next_long()
    );
}

/// The official respawn answers in one request: a world spawn moved while the chunks load
/// changes neither the place nor the angles.
#[test]
fn a_held_respawn_keeps_the_world_spawn_it_began_with() {
    let mut server = Server::unloading_after(floor, 0);
    server.command("gamerule respawn_radius 0");
    server.command("setworldspawn 0 -60 0 0 0");
    let (connection, gate) = server.prepare("Alex");
    server.finish(connection, &gate, "Alex");
    server.command("tp Alex 8000 -60 8000");
    for _ in 0..30 {
        server.step();
    }
    server.die_and_ask(connection, "Alex");
    assert!(
        server.state.respawn_held(connection),
        "the spawn is unloaded"
    );
    server.command("setworldspawn 4000 -60 4000 90 30");
    assert_eq!(
        server.respawned(connection, 200),
        Vec3::new(0.5, -60.0, 0.5)
    );
    let player = &server.state.players[&connection];
    assert_eq!((player.yaw(), player.pitch()), (0.0, 0.0));
}

/// The heightmaps a level keeps answer like a scan of the blocks, from its negative lowest
/// layer up; stale or missing ones answer nothing.
#[test]
fn column_tops_answer_like_the_blocks_or_not_at_all() {
    use plank_game::living::respawn::column_tops_of_blocks;
    use plank_game::world::BlockWorld;
    use plank_world::HeightmapKind;

    fn columns(x: i32, y: i32, z: i32) -> u16 {
        match (x, y) {
            (1, -64) | (2 | 3, -61) | (4, 10) if z == 0 => block("stone"),
            (2, -60) if z == 0 => block("water"),
            // Persistent: decaying leaves would set the water beside them flowing.
            (3, -60) if z == 0 => plank_data::blocks::block("minecraft:oak_leaves")
                .and_then(|leaves| leaves.state_with(&[("persistent", "true")]))
                .unwrap(),
            _ => 0,
        }
    }
    // World surface, ocean floor, motion blocking; -65 is one below the lowest block.
    let expected = [
        [-65, -65, -65],
        [-64, -64, -64],
        [-60, -61, -60],
        [-60, -60, -60],
        [10, 10, 10],
    ];
    let mut server = Server::new(columns);
    server.command("forceload add 0 0 31 0");
    for _ in 0..40 {
        server.step();
    }
    for (x, tops) in (0..).zip(expected) {
        let world = server.state.level_blocks();
        assert_eq!(column_tops_of_blocks(&world, x, 0), tops, "blocks {x}");
        assert_eq!(world.column_tops(x, 0), Some(tops), "heightmaps {x}");
    }
    let origin = ChunkPos::new(0, 0);
    let chunk = server.state.world.chunks.get_mut(origin).unwrap();
    assert!(chunk.section_mut(0).is_some());
    assert_eq!(server.state.level_blocks().column_tops(4, 0), None, "stale");
    let next = ChunkPos::new(1, 0);
    let chunk = server.state.world.chunks.get_mut(next).unwrap();
    assert!(
        chunk
            .heightmaps_mut()
            .remove(HeightmapKind::OceanFloor)
            .is_some()
    );
    assert_eq!(
        server.state.level_blocks().column_tops(16, 0),
        None,
        "missing"
    );
}
