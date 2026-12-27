//! Game loop tests: storage completions through the inbox, the chunk lifecycle behind a real
//! join, and the shutdown sequence, on the in-memory storage double.

use std::sync::Mutex;

use bytes::Bytes;
use plank_ports::testing::{EmptyUserCache, MemoryStorage, NoKeys, Request};
use plank_ports::{
    ChunkGenerator, ClientSink, NullStorage, Outbound, SideFiles, SinkClosed, SpawnPoint, WorldInfo,
};
use plank_protocol::Decode;
use plank_protocol::types::VarInt;
use plank_types::{BlockPos, ChunkPos, Difficulty, GameProfile};
use plank_world::Chunk;

use super::*;
use crate::{AppPorts, GameInbox, Server, StorageTuning};

/// The player file's flags, keys and attributes, and the data a command reads of a player.
mod player_file;

/// Packed and `DUMMY` block entities of loaded chunks.
mod block_entity_load;
/// The boss bar seam (M11c2 BB).
mod boss;
mod built_views;
/// Commands run by a level's tick reach every level.
mod command_views;
/// Cushions through the game loop.
mod cushion;
/// The debug world: flags, fixed blocks, refused writes and no block ticks.
mod debug_level;
/// Changing level and respawning across levels (M12).
mod dimension;
/// The end's dragon fight without the dragon (M12, D3).
mod end;
/// Leaving the end towards a respawn position in unloaded chunks.
mod end_exit;
/// The shared game event helpers: the player post and the capture.
mod entity_view;
mod first_spawn;
mod game_events_helpers;
/// Game events posted for interactions, containers and leashes.
mod game_events_interact;
/// Game events posted for item use, placing and commands.
mod game_events_items;
/// `InhabitedTime` and the creature pass of new chunks with a real player (M11b CG).
mod generation_spawn;
/// Items used by hand through the real use packets.
mod hand_use;
/// The `set_jigsaw_block` packet (jigsaw blocks).
mod jigsaw_blocks;
/// A leash whose holder leaves, dies or changes dimension.
mod leash_holder;
/// The nether and the end beside the overworld (M12).
pub(crate) mod levels;
/// The keys a player's living state owns, through a save and load.
mod living_save;
/// Movement validation through the game loop (M4 W1-B).
mod movement;
/// What a caught panic leaves behind across levels.
mod panic;
/// Joins and the chunk lifecycle on a server paused because it is empty.
mod paused_join;
/// A tamed animal's death tells its owner.
mod pet_death;
/// Spectator camera, rider pickup, underwater dismounts, fire, armour cover and shoulders.
mod player_rules;
/// Plugin hooks and channels (ADR 0022).
mod plugins;
/// Portal travel (M12 Q2).
mod portal;
/// The tag queries of the F3+I debug screen.
mod query;
/// What a player keeps over a death and the end credits.
mod respawn_keeps;
/// Server-wide messages reach the players of every level.
mod server_wide;
/// Joins held until their spawn area exists, respawns held until their chunks load (M12 SP).
mod sleep_wake;
mod spawn_prep;
/// The `set_structure_block` packet (structure blocks).
mod structure_blocks;
/// Tick rate, game rules, weather, difficulty, clocks and spawn (M6 W1-D).
mod world_state;

/// Signed chat through the game loop and the relay (M5 W1-C).
mod signed_chat;

/// Statistics through the game loop: every award reaches the scoreboard (M11).
mod statistics;

/// The auth ports for tests: no keys and no cached names.
pub(super) fn test_ports() -> AppPorts {
    AppPorts {
        profile_keys: Arc::new(NoKeys),
        user_cache: Arc::new(EmptyUserCache),
        hooks: Arc::new(plank_game::hooks::NoHooks),
        plugins: Arc::new(plank_ports::NoPlugins),
        profile_resolver: Arc::new(plank_ports::NoNetworkProfileLookup),
    }
}

/// Installs `hooks` as the plugin hooks of the application and of the level worked on
/// (ADR 0022).
pub(in crate::game) fn install_hooks(
    state: &mut ServerState,
    hooks: Arc<dyn plank_game::hooks::GameHooks>,
) {
    state.ports.hooks = Arc::clone(&hooks);
    state.block_changes.context.hooks = hooks;
}

/// Flat-ish test terrain: empty chunks (the generator itself is not under test).
struct TestGenerator;

impl ChunkGenerator for TestGenerator {
    fn generate(
        &self,
        pos: ChunkPos,
        dimension: &'static plank_data::dimension::DimensionType,
    ) -> Chunk {
        Chunk::empty(pos, dimension, 0)
    }

    fn spawn_height(&self, _dimension: &'static plank_data::dimension::DimensionType) -> i32 {
        -60
    }

    #[allow(clippy::needless_lifetimes, reason = "the trait method's lifetime")]
    fn upscale_retrogen_biomes<'a>(
        &self,
        _pos: ChunkPos,
        _dimension: &'static plank_data::dimension::DimensionType,
        sections: std::ops::Range<i32>,
        _stored_noise: &dyn Fn(i32, i32, i32) -> Option<u32>,
        _finished: &dyn Fn(i32, i32) -> Option<&'a Chunk>,
    ) -> Option<Vec<Vec<u32>>> {
        let plains = plank_data::registry::synced_registry("minecraft:worldgen/biome")?
            .id_of("minecraft:plains")?;
        let count = usize::try_from(sections.end - sections.start).ok()?;
        Some(vec![
            vec![
                plains;
                plank_world::ContainerKind::BlockBiomes.size()
            ];
            count
        ])
    }

    fn place_template(
        &self,
        template: &str,
        pos: BlockPos,
        rotation: u8,
        mirror: u8,
        integrity: f32,
        seed: i64,
        strict: bool,
        level: &mut dyn plank_ports::PlaceLevel,
    ) -> plank_ports::PlaceOutcome {
        plank_worldgen::place_jar_template(
            level, template, pos, rotation, mirror, integrity, seed, strict,
        )
    }

    fn place_jar_template(
        &self,
        template: &str,
        pos: BlockPos,
        rotation: u8,
        mirror: u8,
        ignore_entities: bool,
        integrity: f32,
        seed: i64,
        strict: bool,
        level: &mut dyn plank_ports::PlaceLevel,
    ) -> plank_ports::PlaceOutcome {
        plank_worldgen::place_jar_template_with_entities(
            level,
            template,
            pos,
            rotation,
            mirror,
            ignore_entities,
            integrity,
            seed,
            strict,
        )
    }

    fn place_structure_template(
        &self,
        template_nbt: &plank_nbt::Compound,
        pos: BlockPos,
        rotation: u8,
        mirror: u8,
        ignore_entities: bool,
        integrity: f32,
        seed: i64,
        strict: bool,
        level: &mut dyn plank_ports::PlaceLevel,
    ) -> plank_ports::PlaceOutcome {
        plank_worldgen::place_structure_template(
            level,
            template_nbt,
            pos,
            rotation,
            mirror,
            ignore_entities,
            integrity,
            seed,
            strict,
        )
    }

    fn place_template_nbt(
        &self,
        template_nbt: &plank_nbt::Compound,
        pos: BlockPos,
        rotation: u8,
        mirror: u8,
        integrity: f32,
        seed: i64,
        strict: bool,
        level: &mut dyn plank_ports::PlaceLevel,
    ) -> plank_ports::PlaceOutcome {
        plank_worldgen::place_generated_template(
            level,
            template_nbt,
            pos,
            rotation,
            mirror,
            integrity,
            seed,
            strict,
        )
    }

    fn jar_template_size(&self, id: &str) -> Option<(i32, i32, i32)> {
        plank_worldgen::jar_template_size(id)
    }

    fn generate_jigsaw_block(
        &self,
        pool: &str,
        target: &str,
        levels: i32,
        pos: BlockPos,
        keep_jigsaws: bool,
        random: &mut plank_ports::LevelRandomState,
        level: &mut dyn plank_ports::PlaceLevel,
    ) -> plank_ports::PlaceOutcome {
        // A noise generator (its environment carries the dimension's height bounds,
        // unlike a flat level's command environment).
        static GENERATOR: std::sync::OnceLock<plank_worldgen::pipeline::NoiseChunkGenerator> =
            std::sync::OnceLock::new();
        let generator = GENERATOR.get_or_init(|| {
            plank_worldgen::pipeline::NoiseChunkGenerator::new(
                0,
                plank_worldgen::pipeline::GeneratorSpec::overworld().expect("overworld spec"),
            )
            .expect("the overworld generator")
        });
        generator.generate_jigsaw_block(pool, target, levels, pos, keep_jigsaws, random, level)
    }
}

/// Records what the game sends to one client.
#[derive(Clone, Default)]
pub(super) struct Recorder(pub(super) Arc<Mutex<Vec<Outbound>>>);

impl ClientSink for Recorder {
    fn send(&self, message: Outbound) -> Result<(), SinkClosed> {
        self.0.lock().map_err(|_| SinkClosed)?.push(message);
        Ok(())
    }
}

impl Recorder {
    /// Packet ids sent so far, in order.
    fn packet_ids(&self) -> Vec<i32> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter_map(|m| match m {
                Outbound::Packet(bytes) => packet_id(bytes),
                _ => None,
            })
            .collect()
    }
}

fn packet_id(bytes: &Bytes) -> Option<i32> {
    let mut body: &[u8] = bytes;
    VarInt::decode(&mut body).ok().map(|id| id.0)
}

/// The packets of type `P` `recorder` got so far.
fn decoded<P: plank_protocol::Packet + Decode>(recorder: &Recorder) -> Vec<P> {
    recorder
        .0
        .lock()
        .unwrap()
        .iter()
        .filter_map(|message| match message {
            Outbound::Packet(bytes) => {
                let mut body: &[u8] = bytes;
                let id = VarInt::decode(&mut body).ok()?.0;
                if id != P::ID {
                    return None;
                }
                plank_protocol::decode_exact::<P>(body).ok()
            }
            _ => None,
        })
        .collect()
}

fn info() -> WorldInfo {
    // The transient world reads the synchronized world clocks from the jar.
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

/// The inbox ends a test keeps: the receiver it pumps, and the strong sender that keeps the
/// channel open (the storage sink only holds a weak one).
pub(super) struct Channel {
    rx: flume::Receiver<Inbound>,
    _tx: flume::Sender<Inbound>,
}

/// A server state on `MemoryStorage` whose completions arrive in the inbox (like production).
fn state(view_distance: u8) -> (ServerState, Arc<MemoryStorage>, Channel) {
    state_with(view_distance, |_| {}, info())
}

/// [`state`] with edited tuning and a given world.
pub(super) fn state_with(
    view_distance: u8,
    tune: impl FnOnce(&mut StorageTuning),
    world: WorldInfo,
) -> (ServerState, Arc<MemoryStorage>, Channel) {
    state_full(view_distance, tune, world, |_| {}, test_ports())
}

/// [`state_with`] with edited settings and explicit auth ports.
pub(super) fn state_full(
    view_distance: u8,
    tune: impl FnOnce(&mut StorageTuning),
    world: WorldInfo,
    configure: impl FnOnce(&mut ServerSettings),
    ports: AppPorts,
) -> (ServerState, Arc<MemoryStorage>, Channel) {
    plank_mojang::testing::install_lang().expect("official server jar");
    let inbox = GameInbox::new();
    let storage = Arc::new(MemoryStorage::new(inbox.io_sink()));
    let mut tuning = StorageTuning {
        max_concurrent_loads_per_player: 10_000,
        max_generations_per_tick: 10_000,
        ..StorageTuning::default()
    };
    tune(&mut tuning);
    let mut settings = ServerSettings {
        view_distance,
        storage: tuning,
        white_list: false,
        ..ServerSettings::default()
    };
    configure(&mut settings);
    let settings = Arc::new(settings);
    let setup = WorldSetup {
        info: world,
        generator: Arc::new(TestGenerator),
        other_levels: Vec::new(),
        storage: storage.clone(),
        features: None,
    };
    let GameInbox { tx, rx, .. } = inbox;
    let state = ServerState::new(settings, Arc::new(SharedState::default()), setup, ports);
    (state, storage, Channel { rx, _tx: tx })
}

/// A new server over what `storage` holds, as after a kill: nothing in memory is kept. Its
/// completions still arrive on the channel `storage` was made with.
pub(super) fn restarted(
    storage: &Arc<MemoryStorage>,
    world: WorldInfo,
    others: &[plank_ports::LevelId],
) -> ServerState {
    let settings = Arc::new(ServerSettings {
        view_distance: 2,
        storage: StorageTuning {
            max_concurrent_loads_per_player: 10_000,
            max_generations_per_tick: 10_000,
            ..StorageTuning::default()
        },
        white_list: false,
        ..ServerSettings::default()
    });
    let setup = WorldSetup {
        info: world,
        generator: Arc::new(TestGenerator),
        other_levels: others
            .iter()
            .map(|level| (*level, Arc::new(TestGenerator) as Arc<dyn ChunkGenerator>))
            .collect(),
        storage: storage.clone(),
        features: None,
    };
    ServerState::new(
        settings,
        Arc::new(SharedState::default()),
        setup,
        test_ports(),
    )
}

/// Runs `body` with `subscriber` as this thread's subscriber, to capture the console lines it
/// logs.
///
/// A process-wide sink subscriber is installed first. Without one, a callsite that first runs
/// while no other test's scoped subscriber is registered caches "never interested", and a
/// parallel test then misses the lines it captures (the intermittent failure of
/// `console_lines_match_paper`).
pub(super) fn with_subscriber<S, T>(subscriber: S, body: impl FnOnce() -> T) -> T
where
    S: tracing::Subscriber + Send + Sync + 'static,
{
    static GLOBAL: std::sync::Once = std::sync::Once::new();
    GLOBAL.call_once(|| {
        // Another global subscriber is fine too; only an interested one matters.
        let _ = tracing::subscriber::set_global_default(
            tracing_subscriber::fmt()
                .with_writer(std::io::sink)
                .finish(),
        );
    });
    tracing::subscriber::with_default(subscriber, body)
}

/// Runs storage, then hands every completion to the state, like the loop does between ticks.
pub(super) fn pump(state: &mut ServerState, storage: &MemoryStorage, channel: &Channel) {
    storage.complete_all();
    while let Ok(message) = channel.rx.try_recv() {
        state.handle(message, Instant::now());
    }
}

/// Sends a join; the player waits for their data until storage completes the load.
fn request_join(state: &mut ServerState, connection: ConnectionId, name: &str) -> Recorder {
    let recorder = Recorder::default();
    state.handle(
        Inbound::Join(JoinRequest {
            connection,
            profile: GameProfile::offline(name),
            client_info: None,
            latency_ms: 0,
            address: None,
            sink: Box::new(recorder.clone()),
        }),
        Instant::now(),
    );
    recorder
}

/// Sends a join and completes everything queued in storage, so the player is placed. Called
/// before the first tick, the only queued request is the player load.
fn join(
    state: &mut ServerState,
    storage: &MemoryStorage,
    channel: &Channel,
    connection: ConnectionId,
    name: &str,
) -> Recorder {
    let recorder = request_join(state, connection, name);
    pump(state, storage, channel);
    assert!(state.players.contains_key(&connection), "{name} was placed");
    recorder
}

/// Paper gives a client 30 seconds to answer a keep-alive (the default of its
/// `paper.playerconnection.keepalive` setting) while the interval between sends stays 15
/// seconds; the official server disconnects at the next send instead.
#[test]
fn a_pending_keep_alive_gets_paper_s_grace() {
    use plank_protocol::packets::play::{Disconnect, KeepAlive};

    let (mut state, storage, rx) = state(2);
    let client = join(&mut state, &storage, &rx, 1, "Alex");
    let start = Instant::now();
    state.tick(start + std::time::Duration::from_secs(16));
    assert_eq!(
        decoded::<KeepAlive>(&client).len(),
        1,
        "the first keep-alive"
    );
    // No reply yet: fifteen seconds after the send, Paper keeps waiting.
    state.tick(start + std::time::Duration::from_secs(31));
    assert!(
        decoded::<Disconnect>(&client).is_empty(),
        "kicked fifteen seconds after the keep-alive"
    );
    // Thirty seconds after the send, it times out.
    state.tick(start + std::time::Duration::from_secs(47));
    let kicks = decoded::<Disconnect>(&client);
    assert_eq!(kicks.len(), 1, "{kicks:?}");
}

#[test]
fn a_join_loads_through_storage_and_chunks_follow_once_neighbours_are_ready() {
    let (mut state, storage, rx) = state(2);
    let client = join(&mut state, &storage, &rx, 1, "Alex");
    let chunk_id = plank_protocol::ids::play::clientbound::LEVEL_CHUNK_WITH_LIGHT;

    // Tick 1 issues the 81 loads; nothing can be sent yet.
    state.tick(Instant::now());
    let loads = storage
        .requests()
        .iter()
        .filter(|r| matches!(r, Request::LoadChunk(_)))
        .count();
    assert_eq!(loads, 81);
    assert!(!client.packet_ids().contains(&chunk_id));

    // The completions arrive through the inbox; tick 2 generates and sends the first batch.
    pump(&mut state, &storage, &rx);
    state.tick(Instant::now());
    let sent = client
        .packet_ids()
        .iter()
        .filter(|id| **id == chunk_id)
        .count();
    assert_eq!(sent, 9, "the first batch is nine chunks");
    assert_eq!(state.world.chunks.loaded_count(), 81);
}

/// `spectators_generate_chunks` off: a spectator's join owns no chunk tickets, so nothing
/// loads for them (with the rule on, the join loads the 81 chunks of the view).
#[test]
fn a_spectator_generates_chunks_only_when_the_rule_allows() {
    let (mut state, storage, rx) = state(2);
    state.console_command("gamerule spectators_generate_chunks false");
    let mut stored = stored_player();
    stored.game_type = Some(3);
    storage.script_player(uuid_of("Alex"), loaded(stored));
    join(&mut state, &storage, &rx, 1, "Alex");
    state.tick(Instant::now());
    let loads = storage
        .requests()
        .iter()
        .filter(|r| matches!(r, Request::LoadChunk(_)))
        .count();
    assert_eq!(loads, 0, "a spectator loads no chunk");
    assert_eq!(state.world.chunks.loaded_count(), 0);
}

#[test]
fn leaving_unloads_and_saves_the_generated_chunks() {
    let (mut state, storage, rx) = state(2);
    join(&mut state, &storage, &rx, 1, "Alex");
    state.tick(Instant::now());
    pump(&mut state, &storage, &rx);
    state.tick(Instant::now());
    storage.clear_requests();

    state.handle(Inbound::Leave { connection: 1 }, Instant::now());
    for _ in 0..=200 {
        state.tick(Instant::now());
        pump(&mut state, &storage, &rx);
    }
    let saves = storage
        .requests()
        .iter()
        .filter(|r| matches!(r, Request::SaveChunk(..)))
        .count();
    assert_eq!(saves, 81);
    assert_eq!(state.world.chunks.loaded_count(), 0);
}

#[test]
fn shutdown_saves_every_dirty_chunk_then_shuts_storage_down() {
    let (mut state, storage, rx) = state(2);
    let client = join(&mut state, &storage, &rx, 1, "Alex");
    state.tick(Instant::now());
    pump(&mut state, &storage, &rx);
    state.tick(Instant::now());
    storage.clear_requests();

    state.shutdown();
    // The player save, the 81 chunk saves, the level save, then the shutdown.
    let requests = storage.requests();
    assert_eq!(requests.len(), 84);
    assert_eq!(
        requests[0],
        Request::SavePlayer(GameProfile::offline("Alex").id)
    );
    assert!(matches!(requests[82], Request::SaveLevel(_)));
    assert_eq!(requests[83], Request::Shutdown);
    let saves = &requests[1..82];
    assert!(
        saves
            .iter()
            .all(|r| matches!(r, Request::SaveChunk(_, plank_ports::SaveIntent::Update)))
    );
    // MemoryStorage's shutdown executed the queued writes.
    assert!(
        storage
            .chunk(plank_ports::ChunkKey::overworld(ChunkPos::new(0, 0)))
            .is_some()
    );
    // The player was kicked with the shutdown reason, and the connection closed.
    let ids = client.packet_ids();
    assert_eq!(
        ids.last(),
        Some(&plank_protocol::ids::play::clientbound::DISCONNECT)
    );
    assert_eq!(client.0.lock().unwrap().last(), Some(&Outbound::Close));
    assert!(state.players.is_empty());
}

#[test]
fn a_panic_while_handling_a_message_disconnects_the_player_and_saves() {
    let (mut state, storage, rx) = state(2);
    let client = join(&mut state, &storage, &rx, 1, "Alex");
    state.tick(Instant::now());
    pump(&mut state, &storage, &rx);
    state.tick(Instant::now());
    storage.clear_requests();

    let payload: Box<dyn std::any::Any + Send> = Box::new("boom");
    state.recover_from_panic(payload.as_ref(), Some(1));

    assert!(!state.players.contains_key(&1));
    assert!(
        client
            .packet_ids()
            .contains(&plank_protocol::ids::play::clientbound::DISCONNECT)
    );
    let requests = storage.requests();
    assert!(requests.contains(&Request::SavePlayer(GameProfile::offline("Alex").id)));
    assert!(requests.iter().any(|r| matches!(r, Request::SaveChunk(..))));
    assert!(requests.iter().any(|r| matches!(r, Request::SaveLevel(_))));
}

#[test]
fn a_panic_during_a_tick_saves_and_stops_storage() {
    let (mut state, storage, rx) = state(2);
    join(&mut state, &storage, &rx, 1, "Alex");
    state.tick(Instant::now());
    pump(&mut state, &storage, &rx);
    state.tick(Instant::now());
    storage.clear_requests();

    let payload: Box<dyn std::any::Any + Send> = Box::new("boom");
    state.stop_after_panic(payload.as_ref());

    assert!(storage.requests().contains(&Request::Shutdown));
    assert!(state.players.is_empty());
}

#[test]
fn moving_moves_the_tickets() {
    let (mut state, storage, rx) = state(2);
    join(&mut state, &storage, &rx, 1, "Alex");
    state.tick(Instant::now());
    pump(&mut state, &storage, &rx);
    state.tick(Instant::now());
    // Confirm the join teleport, then walk into chunk (1, 0) in steps short enough for the
    // "moved too quickly" check.
    let spawn = state.players[&1].pos();
    walk(&mut state, 1, 17.5, spawn.y, spawn.z);
    // The square now spans x -3..=5: a new column of 9 holders at x = 5.
    assert_eq!(state.world.chunks.loaded_count(), 90);
    assert!(state.world.chunks.state(ChunkPos::new(5, 0)).is_some());
}

/// A backlog that arrives while ticks are overdue is still handled before the next ticks,
/// like vanilla's `processQueuedPackets` before every tick: with a tick period the tick cannot
/// keep (0.1 ms) and a queue of console lines, an RCON command behind them is answered at once
/// instead of waiting for the next overload jump (about 10 s).
#[test]
fn overdue_ticks_still_handle_waiting_messages() {
    use plank_ports::RconGateway;

    plank_mojang::testing::install_registries().expect("official server jar");
    let inbox = GameInbox::new();
    let storage = Arc::new(NullStorage::new(inbox.io_sink()));
    let world = WorldSetup {
        info: info(),
        generator: Arc::new(TestGenerator),
        other_levels: Vec::new(),
        storage,
        features: None,
    };
    let (server, game) = Server::new(ServerSettings::default(), world, inbox, test_ports());
    let thread = std::thread::spawn(move || game.run());
    let console = server.console_input();
    // 0.1 ms per tick: the ticks cannot keep up, so the loop is overdue from here on.
    assert!(console.submit("tick rate 10000"));
    std::thread::sleep(Duration::from_millis(100));
    for _ in 0..2000 {
        assert!(console.submit("time query gametime"));
    }
    let frontend = server.frontend();
    let (reply, answer) = flume::bounded(1);
    frontend.command(1, "list".to_owned(), reply);
    let got = answer.recv_timeout(Duration::from_secs(5));
    server.shutdown();
    thread.join().unwrap();
    assert!(
        got.is_ok(),
        "the command waited behind the backlog instead of being handled: {got:?}"
    );
}

/// A stop behind a full queue of lines, on a loop that is always behind, still arrives.
#[test]
fn a_stop_gets_through_a_long_queue() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let inbox = GameInbox::new();
    let storage = Arc::new(NullStorage::new(inbox.io_sink()));
    let world = WorldSetup {
        info: info(),
        generator: Arc::new(TestGenerator),
        other_levels: Vec::new(),
        storage,
        features: None,
    };
    let (server, game) = Server::new(ServerSettings::default(), world, inbox, test_ports());
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || {
        game.run();
        let _ = done_tx.send(());
    });
    let console = server.console_input();
    assert!(console.submit("tick rate 10000"));
    for _ in 0..8000 {
        assert!(console.submit("time query gametime"));
    }
    server.shutdown();
    assert!(
        done_rx.recv_timeout(Duration::from_secs(60)).is_ok(),
        "the stop never came through"
    );
    thread.join().unwrap();
}

#[test]
fn dropping_the_server_ends_the_loop_with_its_shutdown() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let inbox = GameInbox::new();
    let storage = Arc::new(NullStorage::new(inbox.io_sink()));
    let world = WorldSetup {
        info: info(),
        generator: Arc::new(TestGenerator),
        other_levels: Vec::new(),
        storage,
        features: None,
    };
    let (server, game) = Server::new(ServerSettings::default(), world, inbox, test_ports());
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || {
        game.run();
        let _ = done_tx.send(());
    });
    drop(server);
    assert!(
        done_rx.recv_timeout(Duration::from_secs(10)).is_ok(),
        "the loop must stop once the server is dropped"
    );
    thread.join().unwrap();
}

#[test]
fn server_shutdown_sets_stopping_before_the_loop_stops() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let inbox = GameInbox::new();
    let storage = Arc::new(NullStorage::new(inbox.io_sink()));
    let world = WorldSetup {
        info: info(),
        generator: Arc::new(TestGenerator),
        other_levels: Vec::new(),
        storage,
        features: None,
    };
    let (server, game) = Server::new(ServerSettings::default(), world, inbox, test_ports());
    let thread = std::thread::spawn(move || game.run());
    assert!(!server.is_stopping());
    server.shutdown();
    assert!(server.is_stopping());
    thread.join().unwrap();
}

// ---------------------------------------------------------------------------------------------
// Persistence: player data, level saves and the shutdown order (W3-A)
// ---------------------------------------------------------------------------------------------

/// The first packet of type `P` the recorder saw, decoded.
fn first<P: plank_protocol::Packet + Decode>(recorder: &Recorder) -> Option<P> {
    recorder.0.lock().unwrap().iter().find_map(|m| match m {
        Outbound::Packet(bytes) if packet_id(bytes) == Some(P::ID) => {
            let mut body: &[u8] = bytes;
            VarInt::decode(&mut body).ok()?;
            plank_protocol::decode_exact::<P>(body).ok()
        }
        _ => None,
    })
}

#[test]
fn declining_a_required_pack_in_play_disconnects() {
    use plank_protocol::packets::configuration::resource_pack_action;
    use plank_protocol::types::VarInt;

    let answer = |action: i32| Inbound::Packet {
        connection: 1,
        packet: play::Serverbound::ResourcePack(play::ResourcePackResponse {
            id: uuid::Uuid::from_u128(7),
            action: VarInt(action),
        }),
    };
    let required =
        TextComponent::translatable("multiplayer.requiredTexturePrompt.disconnect", vec![]);
    let pack = |required: bool| crate::ServerResourcePack {
        id: uuid::Uuid::from_u128(7),
        url: "https://example.com/pack.zip".to_owned(),
        hash: String::new(),
        required,
        prompt: String::new(),
    };

    // A required pack declined in play kicks with the official reason.
    let (mut state, storage, rx) = state_full(
        2,
        |_| {},
        info(),
        |s| {
            s.resource_pack = Some(crate::ServerResourcePack {
                id: uuid::Uuid::from_u128(7),
                url: "https://example.com/pack.zip".to_owned(),
                hash: String::new(),
                required: true,
                prompt: String::new(),
            });
        },
        test_ports(),
    );
    let client = join(&mut state, &storage, &rx, 1, "Alex");
    state.handle(
        answer(resource_pack_action::SUCCESSFULLY_LOADED),
        Instant::now(),
    );
    assert!(
        !client
            .packet_ids()
            .contains(&plank_protocol::ids::play::clientbound::DISCONNECT)
    );
    state.handle(answer(resource_pack_action::DECLINED), Instant::now());
    assert!(
        kicked_with(&client, required.clone()),
        "declined required pack kicks"
    );

    // An optional pack declined in play does nothing.
    let (mut state, storage, rx) = state_full(
        2,
        |_| {},
        info(),
        |s| {
            s.resource_pack = Some(pack(false));
        },
        test_ports(),
    );
    let client = join(&mut state, &storage, &rx, 1, "Alex");
    state.handle(answer(resource_pack_action::DECLINED), Instant::now());
    assert!(
        !client
            .packet_ids()
            .contains(&plank_protocol::ids::play::clientbound::DISCONNECT)
    );

    // Without a configured pack nothing is required.
    let (mut state, storage, rx) = state_full(2, |_| {}, info(), |_| {}, test_ports());
    let client = join(&mut state, &storage, &rx, 1, "Alex");
    state.handle(answer(resource_pack_action::DECLINED), Instant::now());
    assert!(
        !client
            .packet_ids()
            .contains(&plank_protocol::ids::play::clientbound::DISCONNECT)
    );
}

#[test]
fn max_world_size_sets_the_overworld_border_maximum() {
    let (state, _storage, _rx) = state_full(
        2,
        |_| {},
        info(),
        |s| {
            s.max_world_size = 1000;
        },
        test_ports(),
    );
    assert_eq!(state.world.border().absolute_max_size(), 1000);
    let (other, _storage, _rx) = state_full(2, |_| {}, info(), |_| {}, test_ports());
    assert_eq!(other.world.border().absolute_max_size(), 29_999_984);
}

#[test]
fn pause_when_empty_freezes_the_world_after_the_threshold() {
    let (mut state, _storage, _rx) = state_full(
        2,
        |_| {},
        info(),
        |s| {
            s.pause_when_empty_seconds = 1;
        },
        test_ports(),
    );
    // 19 ticks run (the threshold is 20 empty ticks), then the server pauses.
    for _ in 0..30 {
        state.tick(Instant::now());
    }
    assert_eq!(
        state.tick_count, 19,
        "paused: the tick count stops advancing"
    );
}

#[test]
fn pause_when_empty_is_off_by_default() {
    let (mut state, _storage, _rx) = state(2);
    for _ in 0..30 {
        state.tick(Instant::now());
    }
    assert_eq!(state.tick_count, 30);
}

/// Whether the recorder's last two messages are a `Disconnect` with `reason` and `Close`.
fn kicked_with(recorder: &Recorder, reason: TextComponent) -> bool {
    let expected = Bytes::from(encode_packet(&play::Disconnect { reason }).unwrap());
    let messages = recorder.0.lock().unwrap();
    messages.len() >= 2
        && messages[messages.len() - 2] == Outbound::Packet(expected)
        && messages[messages.len() - 1] == Outbound::Close
}

/// Whether the recorder holds a system message with exactly `text`.
fn was_told(recorder: &Recorder, text: &str) -> bool {
    let expected = Bytes::from(
        encode_packet(&play::SystemChat {
            content: TextComponent::text(text),
            overlay: false,
        })
        .unwrap(),
    );
    recorder
        .0
        .lock()
        .unwrap()
        .contains(&Outbound::Packet(expected))
}

fn uuid_of(name: &str) -> Uuid {
    GameProfile::offline(name).id
}

fn count(storage: &MemoryStorage, wanted: impl Fn(&Request) -> bool) -> usize {
    storage.requests().iter().filter(|r| wanted(r)).count()
}

fn player_saves(storage: &MemoryStorage) -> usize {
    count(storage, |r| matches!(r, Request::SavePlayer(_)))
}

/// Hands every queued completion to the state without running storage.
fn deliver(state: &mut ServerState, channel: &Channel) {
    while let Ok(message) = channel.rx.try_recv() {
        state.handle(message, Instant::now());
    }
}

fn stored_player() -> plank_ports::StoredPlayer {
    plank_ports::StoredPlayer {
        pos: Some([100.5, 70.0, -30.5]),
        rotation: Some([90.0, 20.0]),
        on_ground: true,
        dimension: Some("minecraft:overworld".to_owned()),
        game_type: Some(1),
        previous_game_type: Some(2),
        abilities: plank_ports::StoredAbilities {
            flying: true,
            fly_speed: 0.1,
            ..plank_ports::StoredAbilities::default()
        },
        selected_slot: 4,
        health: Some(12.0),
        last_death_location: Some(("minecraft:overworld".to_owned(), [1, 2, 3])),
        portal_cooldown: 7,
        ..plank_ports::StoredPlayer::default()
    }
}

fn loaded(stored: plank_ports::StoredPlayer) -> PlayerLoadResult {
    let mut raw = plank_nbt::Compound::new();
    raw.insert("Marker", plank_nbt::Tag::Int(42));
    PlayerLoadResult::Loaded(Box::new(plank_ports::PlayerData {
        stored,
        raw: Arc::new(raw),
    }))
}

/// Accepts the join teleport (echoing the spawn position), reports the client loaded and
/// walks the player to `(x, y, z)` in steps short enough for the "moved too quickly" check,
/// each followed by `client_tick_end`.
fn walk(state: &mut ServerState, connection: ConnectionId, x: f64, y: f64, z: f64) {
    let spawn = state.players[&connection].pos();
    let mut packets = vec![
        play::Serverbound::AcceptTeleportation(play::AcceptTeleportation {
            teleport_id: VarInt(1),
            x: spawn.x,
            y: spawn.y,
            z: spawn.z,
            yaw: 0.0,
            pitch: 0.0,
        }),
        play::Serverbound::PlayerLoaded(play::PlayerLoaded),
    ];
    let target = plank_types::Vec3::new(x, y, z);
    let distance = spawn.distance_squared(target).sqrt();
    // Ceil of a small positive distance.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let steps = ((distance / 8.0).ceil() as u32).max(1);
    for step in 1..=steps {
        let t = f64::from(step) / f64::from(steps);
        let at = if step == steps {
            target
        } else {
            plank_types::Vec3::new(
                spawn.x + (x - spawn.x) * t,
                spawn.y + (y - spawn.y) * t,
                spawn.z + (z - spawn.z) * t,
            )
        };
        packets.push(play::Serverbound::MovePlayerPos(play::MovePlayerPos {
            x: at.x,
            y: at.y,
            z: at.z,
            flags: play::move_flags::ON_GROUND,
        }));
        packets.push(play::Serverbound::ClientTickEnd(play::ClientTickEnd));
    }
    for packet in packets {
        state.handle(Inbound::Packet { connection, packet }, Instant::now());
    }
}

#[test]
#[allow(clippy::float_cmp)] // positions are copied, not computed
fn login_fields_come_from_stored_data_and_the_level() {
    let mut world = info();
    world.seed = 987_654;
    world.hardcore = true;
    world.difficulty = Difficulty::Hard;
    world.difficulty_locked = true;
    world.game_time = 5_000;
    let (mut state, storage, rx) = state_with(2, |_| {}, world);
    storage.script_player(uuid_of("Alex"), loaded(stored_player()));
    let client = join(&mut state, &storage, &rx, 1, "Alex");

    let login: play::Login = first(&client).unwrap();
    assert!(login.hardcore);
    assert_eq!(login.spawn.hashed_seed, player::hashed_seed(987_654));
    assert_eq!(login.spawn.game_mode, VarInt(1));
    assert_eq!(
        login.spawn.previous_game_mode,
        play::OptionalGameMode(Some(2))
    );
    assert_eq!(
        login.spawn.last_death_location,
        Some(play::GlobalPos {
            dimension: plank_types::Identifier::parse("minecraft:overworld").unwrap(),
            pos: BlockPos::new(1, 2, 3),
        })
    );
    assert_eq!(login.spawn.portal_cooldown, VarInt(7));

    let difficulty: play::ChangeDifficulty = first(&client).unwrap();
    assert_eq!(difficulty.difficulty, VarInt(3));
    assert!(difficulty.locked);
    // Creative keeps the stored flying flag: all four flags, stored speeds.
    let abilities: play::PlayerAbilities = first(&client).unwrap();
    assert_eq!(abilities.flags, 0b1111);
    assert_eq!(abilities.fly_speed, 0.1);
    let slot: play::SetHeldSlot = first(&client).unwrap();
    assert_eq!(slot.slot, VarInt(4));
    let position: play::PlayerPosition = first(&client).unwrap();
    assert_eq!((position.x, position.y, position.z), (100.5, 70.0, -30.5));
    assert_eq!((position.yaw, position.pitch), (90.0, 20.0));
    let time: play::SetTime = first(&client).unwrap();
    assert_eq!(time.game_time, 5_000);

    // The chunk tickets are centred on the stored position (chunk (6, -2)).
    assert!(state.world.chunks.state(ChunkPos::new(6, -2)).is_some());
    assert!(state.world.chunks.state(ChunkPos::new(6 + 4, -2)).is_some());
    assert!(state.world.chunks.state(ChunkPos::new(0, 0)).is_none());
}

#[test]
fn quitting_saves_and_a_rejoin_is_processed_after_the_save() {
    let (mut state, storage, rx) = state(2);
    join(&mut state, &storage, &rx, 1, "Alex");
    // The chunks load first: the move check collides with chunks that are not loaded.
    state.tick(Instant::now());
    pump(&mut state, &storage, &rx);
    state.tick(Instant::now());
    walk(&mut state, 1, 20.5, -60.0, 3.5);
    state.handle(Inbound::Leave { connection: 1 }, Instant::now());
    request_join(&mut state, 2, "Alex");

    // The save was submitted before the new load, so the FIFO serves the load after it.
    let uuid = uuid_of("Alex");
    let requests = storage.requests();
    let save = requests
        .iter()
        .position(|r| *r == Request::SavePlayer(uuid));
    let load = requests
        .iter()
        .rposition(|r| *r == Request::LoadPlayer(uuid));
    assert!(save.is_some() && save < load, "{requests:?}");

    pump(&mut state, &storage, &rx);
    let saved = storage.player(uuid).unwrap();
    assert_eq!(saved.fields.pos, [20.5, -60.0, 3.5]);
    assert!(saved.fields.on_ground);
    assert_eq!(saved.name, "Alex");
    assert_eq!(saved.fields.game_type, 0);
    assert_eq!(saved.fields.previous_game_type, None);
    assert_eq!(saved.fields.selected_slot, 0);
    // The rejoined player stands where they left.
    assert_eq!(
        state.players[&2].pos(),
        plank_types::Vec3::new(20.5, -60.0, 3.5)
    );
}

/// The save carries the player's motion and fall distance (vanilla stores both in
/// `Entity.saveWithoutId`), and a loaded motion reaches the player's body.
#[test]
fn motion_and_fall_distance_round_trip_through_the_save() {
    let (mut state, storage, rx) = state(2);
    let mut stored = stored_player();
    stored.motion = Some([0.1, -0.08, 0.0]);
    let mut raw_doc = plank_nbt::Compound::new();
    raw_doc.insert("fall_distance", plank_nbt::Tag::Double(17.5));
    storage.script_player(
        uuid_of("Alex"),
        PlayerLoadResult::Loaded(Box::new(plank_ports::PlayerData {
            stored,
            raw: Arc::new(raw_doc),
        })),
    );
    join(&mut state, &storage, &rx, 1, "Alex");
    let player = &state.players[&1];
    assert_eq!(
        player.vitals().body.motion,
        plank_types::Vec3::new(0.1, -0.08, 0.0),
        "the loaded motion"
    );
    assert_eq!(
        player.living().fall_distance,
        17.5,
        "the loaded fall distance"
    );

    let falling = state.players.get_mut(&1).unwrap();
    falling.living_mut().fall_distance = 17.5;
    falling.vitals_mut().body.motion = plank_types::Vec3::new(0.25, -1.5, -0.5);
    let save = state.players[&1].save_request(None).unwrap();
    assert_eq!(save.fields.motion, [0.25, -1.5, -0.5]);
    assert_eq!(save.fields.fall_distance, 17.5);
}

#[test]
fn a_riding_player_saves_root_vehicle_and_reattaches_on_rejoin() {
    let (mut state, storage, rx) = state(2);
    join(&mut state, &storage, &rx, 1, "Alex");
    state.tick(Instant::now());
    pump(&mut state, &storage, &rx);
    state.tick(Instant::now());
    let at = state.players[&1].pos();
    let pig = state.summon_entity("minecraft:pig", at, None).unwrap();
    let player_id = state.players[&1].entity_id();
    let pig_uuid = state
        .block_changes
        .context
        .entities
        .get(pig)
        .unwrap()
        .base
        .uuid;
    {
        let (mut world, mut players) = state.entity_phase_parts();
        assert!(plank_game::entity::mount::mount_player(
            &mut world,
            &mut players,
            player_id,
            pig
        ));
    }
    state.handle(Inbound::Leave { connection: 1 }, Instant::now());
    // The stack left the level with the player data.
    assert!(state.block_changes.context.entities.get(pig).is_none());
    pump(&mut state, &storage, &rx);
    let saved = storage.player(uuid_of("Alex")).unwrap();
    let root = saved
        .raw
        .as_ref()
        .and_then(|raw| raw.compound("RootVehicle"))
        .expect("the RootVehicle compound");
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the low 32 bits of the shifted UUID"
    )]
    let words: Vec<i32> = [96, 64, 32, 0]
        .iter()
        .map(|shift| ((pig_uuid >> shift) as u32).cast_signed())
        .collect();
    assert_eq!(root.get("Attach"), Some(&plank_nbt::Tag::IntArray(words)));
    assert_eq!(
        root.compound("Entity").unwrap().string("id"),
        Some("minecraft:pig")
    );

    // Rejoin: one stack, reattached to the direct vehicle.
    request_join(&mut state, 2, "Alex");
    pump(&mut state, &storage, &rx);
    state.tick(Instant::now());
    pump(&mut state, &storage, &rx);
    state.tick(Instant::now());
    let pig_type = i32::from(plank_data::entities::entity_type_id("minecraft:pig").unwrap());
    let pigs: Vec<i32> = state
        .block_changes
        .context
        .entities
        .iter()
        .filter(|e| e.base.type_id == pig_type)
        .map(|e| e.base.id)
        .collect();
    assert_eq!(pigs.len(), 1, "one stack, no duplicate");
    assert_eq!(state.players[&2].vehicle(), Some(pigs[0]));
    assert_eq!(
        state
            .block_changes
            .context
            .entities
            .get(pigs[0])
            .unwrap()
            .base
            .passenger_ids,
        vec![state.players[&2].entity_id()]
    );
}

#[test]
fn a_logout_while_riding_leaves_no_vehicle_in_the_chunk_records() {
    let (mut state, storage, rx) = state(2);
    join(&mut state, &storage, &rx, 1, "Alex");
    state.tick(Instant::now());
    pump(&mut state, &storage, &rx);
    state.tick(Instant::now());
    let at = state.players[&1].pos();
    let pig = state.summon_entity("minecraft:pig", at, None).unwrap();
    let player_id = state.players[&1].entity_id();
    {
        let (mut world, mut players) = state.entity_phase_parts();
        assert!(plank_game::entity::mount::mount_player(
            &mut world,
            &mut players,
            player_id,
            pig
        ));
    }
    let pos = state
        .block_changes
        .context
        .entities
        .get(pig)
        .unwrap()
        .base
        .pos;
    #[allow(clippy::cast_possible_truncation, reason = "a block coordinate")]
    let pig_block = BlockPos::new(
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    );
    let pig_chunk = pig_block.chunk();

    let pigs_in = |state: &mut ServerState| {
        let store = &state.block_changes.context.entities;
        state
            .world
            .chunks
            .items
            .encode_chunk(pig_chunk, Some(store))
            .iter()
            .filter(|record| record.string("id") == Some("minecraft:pig"))
            .count()
    };
    // A save built the records while the pig was ridden in the level.
    state.refresh_store_records();
    assert_eq!(pigs_in(&mut state), 0);
    state.handle(Inbound::Leave { connection: 1 }, Instant::now());
    assert_eq!(
        pigs_in(&mut state),
        0,
        "the pig is saved in RootVehicle only"
    );
}

/// With two player riders on one vehicle, the leaver just dismounts (vanilla's
/// `hasExactlyOnePlayerPassenger` gate in `saveParentVehicle` and `PlayerList.remove` is
/// not met): no `RootVehicle` is saved for them and the vehicle stays with the other rider.
#[test]
fn one_of_two_riders_logging_out_keeps_the_vehicle_with_the_other() {
    let (mut state, storage, rx) = state(2);
    join(&mut state, &storage, &rx, 1, "Alex");
    join(&mut state, &storage, &rx, 2, "Steve");
    state.tick(Instant::now());
    pump(&mut state, &storage, &rx);
    state.tick(Instant::now());
    let at = state.players[&1].pos();
    let boat = state.summon_entity("minecraft:oak_boat", at, None).unwrap();
    let (alex_id, steve_id) = (state.players[&1].entity_id(), state.players[&2].entity_id());
    {
        let (mut world, mut players) = state.entity_phase_parts();
        assert!(plank_game::entity::mount::mount_player(
            &mut world,
            &mut players,
            alex_id,
            boat
        ));
        assert!(plank_game::entity::mount::mount_player(
            &mut world,
            &mut players,
            steve_id,
            boat
        ));
    }
    state.handle(Inbound::Leave { connection: 1 }, Instant::now());
    let store = &state.block_changes.context.entities;
    let kept = store.get(boat).expect("the boat stays in the level");
    assert_eq!(
        kept.base.passenger_ids,
        [steve_id],
        "only the leaver detached"
    );
    assert_eq!(state.players[&2].vehicle(), Some(boat));
    pump(&mut state, &storage, &rx);
    let saved = storage.player(uuid_of("Alex")).unwrap();
    let raw = saved.raw.as_ref().expect("the saved document");
    assert!(
        !raw.contains_key("RootVehicle"),
        "no vehicle stack travels with a shared vehicle's leaver"
    );
}

/// The rider's position is the seat, not the vehicle's: the stored stack keeps the
/// vehicle where it is, so a relog does not move it.
#[test]
fn a_rider_is_saved_with_the_vehicle_at_its_own_position() {
    let (mut state, storage, rx) = state(2);
    join(&mut state, &storage, &rx, 1, "Alex");
    state.tick(Instant::now());
    pump(&mut state, &storage, &rx);
    state.tick(Instant::now());
    let at = state.players[&1].pos();
    let pig = state.summon_entity("minecraft:pig", at, None).unwrap();
    let player_id = state.players[&1].entity_id();
    {
        let (mut world, mut players) = state.entity_phase_parts();
        assert!(plank_game::entity::mount::mount_player(
            &mut world,
            &mut players,
            player_id,
            pig
        ));
    }
    state.tick(Instant::now());
    pump(&mut state, &storage, &rx);
    let vehicle = state
        .block_changes
        .context
        .entities
        .get(pig)
        .unwrap()
        .base
        .pos;
    let seat = state.players[&1].pos();
    assert_ne!(vehicle, seat, "the seat is off the vehicle's position");
    state.handle(Inbound::Leave { connection: 1 }, Instant::now());
    pump(&mut state, &storage, &rx);
    let saved = storage.player(uuid_of("Alex")).unwrap();
    assert_eq!(saved.fields.pos, [seat.x, seat.y, seat.z]);
    // The document the world folder gets, not only what storage was handed.
    let stored = plank_anvil::player::merge_player(&saved, uuid_of("Alex"), 0);
    let entity = stored
        .compound("RootVehicle")
        .and_then(|root| root.compound("Entity"))
        .expect("the stored stack");
    assert_eq!(
        entity.numbers("Pos"),
        Some(vec![vehicle.x, vehicle.y, vehicle.z])
    );
}

/// At shutdown a riding player's vehicle stack is saved with them (vanilla's `saveAll`
/// writes `RootVehicle` through `saveParentVehicle`, and the shutdown disconnect then takes
/// the stack out of the level before the chunks save), so the next join remounts instead of
/// finding them dismounted beside a vehicle kept in the chunk records.
#[test]
fn a_rider_at_shutdown_saves_the_vehicle_stack() {
    let (mut state, storage, rx) = state(2);
    join(&mut state, &storage, &rx, 1, "Alex");
    state.tick(Instant::now());
    pump(&mut state, &storage, &rx);
    state.tick(Instant::now());
    let at = state.players[&1].pos();
    let pig = state.summon_entity("minecraft:pig", at, None).unwrap();
    let player_id = state.players[&1].entity_id();
    {
        let (mut world, mut players) = state.entity_phase_parts();
        assert!(plank_game::entity::mount::mount_player(
            &mut world,
            &mut players,
            player_id,
            pig
        ));
    }
    state.shutdown();
    let saved = storage.player(uuid_of("Alex")).expect("the shutdown save");
    let raw = saved.raw.as_ref().expect("the saved document");
    let root = raw
        .compound("RootVehicle")
        .expect("the RootVehicle the shutdown save carries");
    assert_eq!(
        root.compound("Entity").unwrap().string("id"),
        Some("minecraft:pig")
    );
    assert!(
        state.block_changes.context.entities.get(pig).is_none(),
        "the stack leaves the level with the save, so the chunk save cannot duplicate it"
    );
}

/// A Paper-shaped `RootVehicle` document with a pig at the stored player's position, and the
/// pig's UUID: `Attach` is written unless `attach` is false (the oracle's `boat_missing`).
fn paper_root_vehicle(attach: bool) -> (plank_nbt::Compound, u128) {
    use plank_game::world::BlockWorld as _;
    let mut source = plank_game::world::memory::MemoryWorld::new();
    let pig = source.add_mob("minecraft:pig", plank_types::Vec3::new(100.5, 70.0, -30.5));
    let record = source.context().entities.get(pig).unwrap();
    let pig_uuid = record.base.uuid;
    let entity = plank_game::entity::nbt::encode(record).unwrap();
    let mut root = plank_nbt::Compound::new();
    if attach {
        #[allow(
            clippy::cast_possible_truncation,
            reason = "the low 32 bits of the shifted UUID"
        )]
        let words: Vec<i32> = [96, 64, 32, 0]
            .iter()
            .map(|shift| ((pig_uuid >> shift) as u32).cast_signed())
            .collect();
        root.insert("Attach", plank_nbt::Tag::IntArray(words));
    }
    root.insert("Entity", plank_nbt::Tag::Compound(entity));
    let mut raw = plank_nbt::Compound::new();
    raw.insert("RootVehicle", root);
    (raw, pig_uuid)
}

/// The pigs of the level as ids.
fn pig_ids(state: &ServerState) -> Vec<i32> {
    let pig_type = i32::from(plank_data::entities::entity_type_id("minecraft:pig").unwrap());
    state
        .block_changes
        .context
        .entities
        .iter()
        .filter(|e| e.base.type_id == pig_type)
        .map(|e| e.base.id)
        .collect()
}

#[test]
fn a_paper_root_vehicle_document_reattaches_on_join() {
    plank_mojang::testing::install_registries().expect("official server jar");
    // A document written elsewhere (Paper's shape: Attach ints, Entity NBT) loads and the
    // player reattaches to the directly ridden entity.
    let (raw, _pig_uuid) = paper_root_vehicle(true);
    let (mut state, storage, rx) = state(2);
    storage.script_player(
        uuid_of("Alex"),
        PlayerLoadResult::Loaded(Box::new(plank_ports::PlayerData {
            stored: stored_player(),
            raw: std::sync::Arc::new(raw),
        })),
    );
    join(&mut state, &storage, &rx, 1, "Alex");
    let pigs = pig_ids(&state);
    assert_eq!(pigs.len(), 1, "the saved stack joined once");
    assert_eq!(state.players[&1].vehicle(), Some(pigs[0]));
}

#[test]
fn a_root_vehicle_without_its_attach_target_joins_standing() {
    plank_mojang::testing::install_registries().expect("official server jar");
    // The oracle's `boat_missing`: no Attach, so the player stands and the unreachable root
    // is discarded.
    let (raw, _pig_uuid) = paper_root_vehicle(false);
    let (mut state, storage, rx) = state(2);
    storage.script_player(
        uuid_of("Alex"),
        PlayerLoadResult::Loaded(Box::new(plank_ports::PlayerData {
            stored: stored_player(),
            raw: std::sync::Arc::new(raw),
        })),
    );
    join(&mut state, &storage, &rx, 1, "Alex");
    assert_eq!(state.players[&1].vehicle(), None);
    assert!(pig_ids(&state).is_empty(), "the unreachable root is gone");
}

#[test]
fn the_save_hands_back_the_stored_document_and_owned_values() {
    let mut world = info();
    world.world_uuid = Some(Uuid::from_u128(77));
    let (mut state, storage, rx) = state_with(2, |_| {}, world);
    let mut dead = stored_player();
    dead.health = Some(0.0);
    storage.script_player(uuid_of("Alex"), loaded(dead));
    join(&mut state, &storage, &rx, 1, "Alex");
    state.handle(Inbound::Leave { connection: 1 }, Instant::now());
    storage.complete_all();

    let saved = storage.player(uuid_of("Alex")).unwrap();
    assert_eq!(
        saved.raw.as_ref().and_then(|raw| raw.int("Marker")),
        Some(42)
    );
    assert!(
        !saved.fields.health_reset,
        "a dead join is saved dead, not reset"
    );
    // Kept at the saved position, with the death state in the document.
    assert_eq!(saved.fields.pos, [100.5, 70.0, -30.5]);
    assert_eq!(
        saved.raw.as_ref().and_then(|raw| raw.float("Health")),
        Some(0.0)
    );
    assert_eq!(saved.fields.game_type, 1);
    assert_eq!(saved.fields.previous_game_type, Some(2));
    assert_eq!(saved.fields.selected_slot, 4);
    assert!(saved.fields.abilities.flying);
    assert_eq!(saved.world_uuid, Some(Uuid::from_u128(77)));
}

/// A player who quit on the death screen joins dead at their saved position (vanilla's
/// `PrepareSpawnTask` places the saved position whatever the health, and the client shows
/// the death screen at health 0): the file keeps the death state and the experience while
/// dead, and the respawn click lands at the respawn point with the experience cleared, as
/// `restoreFrom` does.
#[test]
fn a_player_saved_dead_joins_dead_and_respawns_at_the_respawn_point() {
    let (mut state, storage, rx) = state(2);
    let mut dead = stored_player();
    dead.health = Some(0.0);
    let mut raw_doc = plank_nbt::Compound::new();
    raw_doc.insert("Health", plank_nbt::Tag::Float(0.0));
    raw_doc.insert("XpLevel", plank_nbt::Tag::Int(10));
    raw_doc.insert("XpP", plank_nbt::Tag::Float(0.5));
    raw_doc.insert("XpTotal", plank_nbt::Tag::Int(255));
    raw_doc.insert(
        "respawn",
        plank_nbt::Tag::Compound(
            plank_nbt::Compound::new()
                .with("dimension", "minecraft:overworld")
                .with("pos", plank_nbt::Tag::IntArray(vec![6, -60, 6]))
                .with("yaw", plank_nbt::Tag::Float(90.0))
                .with("pitch", plank_nbt::Tag::Float(0.0))
                .with("forced", true),
        ),
    );
    storage.script_player(
        uuid_of("Alex"),
        PlayerLoadResult::Loaded(Box::new(plank_ports::PlayerData {
            stored: dead,
            raw: Arc::new(raw_doc),
        })),
    );
    let client = join(&mut state, &storage, &rx, 1, "Alex");
    {
        let player = &state.players[&1];
        assert!(player.is_dead(), "the saved-dead player joins dead");
        assert_eq!(player.living().health, 0.0);
        assert_eq!(
            player.pos(),
            plank_types::Vec3::new(100.5, 70.0, -30.5),
            "at the saved position, not the world spawn"
        );
        assert_eq!(
            player.living().experience.level,
            10,
            "experience kept while dead"
        );
    }
    state.tick(Instant::now());
    pump(&mut state, &storage, &rx);
    let health = first::<plank_protocol::packets::play::SetHealth>(&client)
        .expect("the join sends the stored health");
    assert_eq!(health.health, 0.0, "the death screen's health");
    // Saving while dead keeps the death state and the experience (the respawn clears them).
    let save = state.players[&1].save_request(None).unwrap();
    let doc = save.raw.as_ref().unwrap();
    assert_eq!(doc.float("Health"), Some(0.0));
    assert_eq!(doc.int("XpLevel"), Some(10));

    state.handle(
        Inbound::Packet {
            connection: 1,
            packet: plank_protocol::packets::play::Serverbound::ClientCommand(
                plank_protocol::packets::play::ClientCommand {
                    action: plank_protocol::packets::play::ClientCommandAction::PerformRespawn,
                },
            ),
        },
        Instant::now(),
    );
    for _ in 0..30 {
        if !state.players[&1].is_dead() {
            break;
        }
        state.tick(Instant::now());
        pump(&mut state, &storage, &rx);
    }
    let player = &state.players[&1];
    assert!(!player.is_dead(), "the respawn click revives the player");
    assert_eq!(player.living().health, 20.0);
    assert_eq!(
        player.living().experience.level,
        0,
        "the respawn clears experience"
    );
    assert_eq!(
        player.pos(),
        plank_types::Vec3::new(6.5, -59.9, 6.5),
        "at the respawn point"
    );
}

/// A stored player document whose raw NBT carries `Tags`, as the official server writes it
/// for a player with tags.
fn loaded_with_tags(tags: &[&str]) -> PlayerLoadResult {
    let mut raw = plank_nbt::Compound::new();
    raw.insert(
        "Tags",
        plank_nbt::Tag::List(
            tags.iter()
                .map(|tag| plank_nbt::Tag::String((*tag).to_owned()))
                .collect(),
        ),
    );
    PlayerLoadResult::Loaded(Box::new(plank_ports::PlayerData {
        stored: stored_player(),
        raw: Arc::new(raw),
    }))
}

/// The `Tags` list of the joined player's next save document, as strings (`None`: no key).
fn saved_tags(state: &ServerState) -> Option<Vec<String>> {
    let raw = state.players[&1].save_request(None).unwrap().raw?;
    raw.list("Tags").map(|tags| {
        tags.iter()
            .map(|tag| match tag {
                plank_nbt::Tag::String(tag) => tag.clone(),
                other => panic!("Tags holds {other:?}, not a string"),
            })
            .collect()
    })
}

#[test]
fn player_tag_save_writes_no_tags_key_without_tags() {
    let (mut state, storage, rx) = state(2);
    join(&mut state, &storage, &rx, 1, "Alex");
    // `Entity.saveWithoutId` stores Tags only when the set is not empty: a player without
    // tags has no key, not an empty list.
    assert_eq!(saved_tags(&state), None);
}

#[test]
fn player_tag_save_writes_the_tags_list() {
    let (mut state, storage, rx) = state(2);
    join(&mut state, &storage, &rx, 1, "Alex");
    state
        .players
        .get_mut(&1)
        .unwrap()
        .tags_mut()
        .extend(["a".to_owned(), "b".to_owned()]);
    assert_eq!(
        saved_tags(&state),
        Some(vec!["a".to_owned(), "b".to_owned()])
    );
}

#[test]
fn player_tag_save_drops_a_loaded_tags_key_when_all_tags_are_removed() {
    let (mut state, storage, rx) = state(2);
    storage.script_player(uuid_of("Alex"), loaded_with_tags(&["a", "b"]));
    join(&mut state, &storage, &rx, 1, "Alex");
    assert_eq!(state.players[&1].tags().len(), 2);
    // `/tag Alex remove a` then `remove b`: the document the player loaded with still
    // carries the old list, and the save must not keep it once the set is empty.
    state.players.get_mut(&1).unwrap().tags_mut().clear();
    assert_eq!(saved_tags(&state), None);
}

#[test]
fn a_duplicate_login_kicks_the_old_session_and_saves_it_first() {
    let (mut state, storage, rx) = state(2);
    let old = join(&mut state, &storage, &rx, 1, "Alex");
    storage.clear_requests();
    request_join(&mut state, 2, "Alex");

    let uuid = uuid_of("Alex");
    assert_eq!(
        storage.requests(),
        [Request::SavePlayer(uuid), Request::LoadPlayer(uuid)]
    );
    assert!(kicked_with(
        &old,
        TextComponent::translatable("multiplayer.disconnect.duplicate_login", vec![])
    ));
    assert!(!state.players.contains_key(&1));
    pump(&mut state, &storage, &rx);
    assert!(state.players.contains_key(&2));
    assert_eq!(state.players.len(), 1);
}

#[test]
fn a_duplicate_pending_join_is_replaced_and_the_stale_load_skipped() {
    let (mut state, storage, rx) = state(2);
    let first_client = request_join(&mut state, 1, "Alex");
    request_join(&mut state, 2, "Alex");
    assert!(kicked_with(
        &first_client,
        TextComponent::translatable("multiplayer.disconnect.duplicate_login", vec![])
    ));

    // The first load completes: it belongs to the replaced join and places nobody.
    assert!(storage.complete_next());
    deliver(&mut state, &rx);
    assert!(state.players.is_empty());
    assert!(state.pending.contains_key(&uuid_of("Alex")));

    pump(&mut state, &storage, &rx);
    assert_eq!(state.players.len(), 1);
    assert!(state.players.contains_key(&2));
    assert!(state.outstanding_loads.is_empty());
}

#[test]
fn leaving_during_the_load_spawns_nothing() {
    let (mut state, storage, rx) = state(2);
    let client = request_join(&mut state, 1, "Alex");
    state.handle(Inbound::Leave { connection: 1 }, Instant::now());
    pump(&mut state, &storage, &rx);
    for _ in 0..5 {
        state.tick(Instant::now());
        pump(&mut state, &storage, &rx);
    }
    assert!(state.players.is_empty());
    assert!(state.pending.is_empty());
    assert_eq!(state.world.chunks.loaded_count(), 0);
    assert_eq!(count(&storage, |r| matches!(r, Request::LoadChunk(_))), 0);
    assert_eq!(player_saves(&storage), 0);
    assert!(client.0.lock().unwrap().is_empty());
}

#[test]
fn a_refused_file_is_never_saved() {
    let (mut state, storage, rx) = state_with(2, |t| t.autosave_period_ticks = 5, info());
    storage.script_player(
        uuid_of("Alex"),
        PlayerLoadResult::Refused {
            data_version: Some(4903),
            side_files: SideFiles::default(),
        },
    );
    storage.script_player(
        uuid_of("Steve"),
        PlayerLoadResult::Refused {
            data_version: Some(9999),
            side_files: SideFiles::default(),
        },
    );
    let alex = join(&mut state, &storage, &rx, 1, "Alex");
    join(&mut state, &storage, &rx, 2, "Steve");
    assert_eq!(
        state.players[&1].persistence(),
        player_data::PlayerPersistence::ReadOnly
    );
    // The player is told: they are not silently a new character.
    assert!(
        was_told(&alex, super::DATA_REFUSED_MESSAGE),
        "a refused file is announced to its player"
    );
    // Rolling saves skip them, the quit path skips them, and so does the shutdown.
    for _ in 0..12 {
        state.tick(Instant::now());
        pump(&mut state, &storage, &rx);
    }
    state.handle(Inbound::Leave { connection: 1 }, Instant::now());
    state.shutdown();
    assert_eq!(player_saves(&storage), 0);
}

#[test]
fn unavailable_data_kicks_with_the_literal_text_and_writes_nothing() {
    let (mut state, storage, rx) = state(2);
    storage.script_player(
        uuid_of("Alex"),
        PlayerLoadResult::Unavailable {
            error: "Access is denied".to_owned(),
        },
    );
    let client = request_join(&mut state, 1, "Alex");
    pump(&mut state, &storage, &rx);
    assert!(state.players.is_empty());
    assert!(kicked_with(
        &client,
        TextComponent::text("Your player data could not be read; please try again later.")
    ));
    state.shutdown();
    assert_eq!(player_saves(&storage), 0);
}

#[test]
fn invalid_data_kicks_without_saving() {
    let (mut state, storage, rx) = state(2);
    let mut bad = stored_player();
    bad.selected_slot = 9;
    storage.script_player(uuid_of("Alex"), loaded(bad));
    let client = request_join(&mut state, 1, "Alex");
    pump(&mut state, &storage, &rx);
    assert!(state.players.is_empty());
    assert!(kicked_with(
        &client,
        TextComponent::translatable("multiplayer.disconnect.invalid_player_data", vec![])
    ));
    state.shutdown();
    assert_eq!(player_saves(&storage), 0);
}

#[test]
fn pending_joins_time_out_and_their_late_load_is_skipped() {
    let (mut state, storage, rx) = state_with(2, |t| t.player_load_timeout_ticks = 3, info());
    let client = request_join(&mut state, 1, "Alex");
    state.tick(Instant::now());
    state.tick(Instant::now());
    assert!(state.pending.contains_key(&uuid_of("Alex")));
    state.tick(Instant::now());
    assert!(state.pending.is_empty());
    assert!(kicked_with(
        &client,
        TextComponent::translatable("disconnect.timeout", vec![])
    ));

    // The player retries before the slow load completes: the stale result is skipped and
    // the retry's own load places them.
    request_join(&mut state, 2, "Alex");
    assert!(storage.complete_next());
    deliver(&mut state, &rx);
    assert!(state.players.is_empty());
    pump(&mut state, &storage, &rx);
    assert!(state.players.contains_key(&2));
    assert!(!state.players.contains_key(&1));
}

#[test]
fn a_join_while_stopping_is_kicked_without_a_load() {
    let (mut state, storage, _rx) = state(2);
    state.shared.stopping.store(true, Ordering::SeqCst);
    let client = request_join(&mut state, 1, "Alex");
    assert!(storage.requests().is_empty());
    assert!(kicked_with(
        &client,
        TextComponent::translatable("multiplayer.disconnect.server_shutdown", vec![])
    ));
}

#[test]
fn the_level_is_saved_every_autosave_period() {
    let mut world = info();
    world.game_time = 1_000;
    let (mut state, storage, rx) = state_with(2, |t| t.autosave_period_ticks = 20, world);
    let level_saves = |storage: &MemoryStorage| {
        storage
            .requests()
            .iter()
            .filter_map(|r| match r {
                Request::SaveLevel(time) => Some(*time),
                _ => None,
            })
            .collect::<Vec<i64>>()
    };
    for _ in 0..19 {
        state.tick(Instant::now());
        pump(&mut state, &storage, &rx);
    }
    assert!(level_saves(&storage).is_empty());
    state.tick(Instant::now());
    assert_eq!(level_saves(&storage), [1_020]);
    for _ in 0..20 {
        state.tick(Instant::now());
    }
    assert_eq!(level_saves(&storage), [1_020, 1_040]);
    storage.complete_all();
    let saved = storage.level().unwrap();
    assert_eq!(saved.game_time, 1_040);
    assert_eq!(saved.default_game_mode, plank_types::GameMode::Survival);
    // The clocks advanced with the game time.
    assert!(saved.clocks.iter().any(|c| c.total_ticks == 40));
}

#[test]
fn rolling_player_saves_are_capped_per_tick() {
    let (mut state, storage, rx) = state_with(
        2,
        |t| {
            t.autosave_period_ticks = 10;
            t.max_player_saves_per_tick = 1;
        },
        info(),
    );
    join(&mut state, &storage, &rx, 1, "Alex");
    join(&mut state, &storage, &rx, 2, "Steve");
    for _ in 0..9 {
        state.tick(Instant::now());
    }
    assert_eq!(player_saves(&storage), 0);
    state.tick(Instant::now());
    assert_eq!(player_saves(&storage), 1);
    state.tick(Instant::now());
    assert_eq!(player_saves(&storage), 2);
    state.tick(Instant::now());
    assert_eq!(player_saves(&storage), 2);
}

#[test]
fn shutdown_saves_players_then_chunks_then_the_level_then_stops_storage() {
    let (mut state, storage, rx) = state(2);
    join(&mut state, &storage, &rx, 1, "Alex");
    join(&mut state, &storage, &rx, 2, "Steve");
    state.tick(Instant::now());
    pump(&mut state, &storage, &rx);
    state.tick(Instant::now());
    let waiting = request_join(&mut state, 3, "Notch");
    storage.clear_requests();

    state.shutdown();
    let requests = storage.requests();
    let kinds: Vec<u8> = requests
        .iter()
        .map(|r| match r {
            Request::SavePlayer(_) => 0,
            Request::SaveChunk(..) => 1,
            Request::SaveLevel(_) => 2,
            Request::Shutdown => 3,
            _ => 9,
        })
        .collect();
    assert!(kinds.is_sorted(), "{requests:?}");
    assert_eq!(kinds.iter().filter(|k| matches!(k, 0)).count(), 2);
    assert!(kinds.contains(&1));
    assert_eq!(kinds.iter().filter(|k| matches!(k, 2)).count(), 1);
    assert_eq!(kinds.last(), Some(&3));
    // The join still waiting for its data was kicked too, and nothing was saved for it.
    assert!(kicked_with(
        &waiting,
        TextComponent::translatable("multiplayer.disconnect.server_shutdown", vec![])
    ));
    assert!(state.pending.is_empty());
    assert!(storage.player(uuid_of("Notch")).is_none());
    assert!(storage.player(uuid_of("Alex")).is_some());
    assert!(storage.level().is_some());
}

/// The players' facts the mobs read follow `isAlive`: a dead player is no longer alive there
/// (no target, pusher or despawn anchor).
#[test]
fn a_dead_player_is_not_alive_in_the_level_facts() {
    let (mut state, storage, rx) = state(2);
    join(&mut state, &storage, &rx, 1, "Alex");
    let alive = |state: &mut ServerState| -> Vec<bool> {
        state
            .level_inputs()
            .players
            .iter()
            .map(|p| p.alive)
            .collect()
    };
    assert_eq!(alive(&mut state), vec![true]);
    state.players.get_mut(&1).unwrap().living_mut().health = 0.0;
    assert_eq!(alive(&mut state), vec![false]);
}

mod chat;

/// The "lost connection" lines.
mod leave_lines;

/// Commands through the game loop (M6 W1-A).
mod commands;

/// The admin commands (M6 W2-a).
mod commands_admin;
/// The player and chat commands (M6 W2-b).
mod commands_players;
/// The world commands (M6 W2-c).
mod commands_world;

#[test]
#[allow(clippy::too_many_lines)] // one scenario: sleep, skip, wake three ways
fn sleeping_in_a_bed_skips_the_night_and_wakes_everyone() {
    use plank_game::blocks::families::state as block_state;
    use plank_game::world::BlockWorld;
    use plank_game::world::flags::UpdateFlags;

    let (mut state, storage, rx) = state(2);
    let client = join(&mut state, &storage, &rx, 1, "Alex");
    state.tick(Instant::now());
    pump(&mut state, &storage, &rx);
    state.tick(Instant::now());
    // Accept the join teleport and report the client loaded (the use needs it).
    let spawn = state.players.get(&1).unwrap().pos();
    walk(&mut state, 1, spawn.x, spawn.y, spawn.z);
    // One sleeper is enough for the night to be skipped.
    state
        .set_game_rule(
            "players_sleeping_percentage",
            crate::game::world_state::game_rules::RuleValue::Int(1),
        )
        .unwrap();
    // Night on the overworld clock; the next tick refreshes the environment from it.
    let _ = state
        .world
        .level_state
        .set_clock_total_ticks("minecraft:overworld", 18_000);
    state.tick(Instant::now());
    assert!(state.block_changes.context.environment.sky_darken >= 4);

    let feet = state.players.get(&1).unwrap().pos();
    #[allow(clippy::cast_possible_truncation, reason = "test coordinates")]
    let (x, y, z) = (
        feet.x.floor() as i32,
        feet.y.floor() as i32,
        feet.z.floor() as i32,
    );
    let foot_pos = BlockPos::new(x, y, z);
    let head_pos = BlockPos::new(x, y, z + 1);
    let bed = plank_data::blocks::block("minecraft:red_bed").unwrap();
    let foot = bed
        .state_with(&[("facing", "south"), ("part", "foot")])
        .unwrap();
    let head = bed
        .state_with(&[("facing", "south"), ("part", "head")])
        .unwrap();
    assert!(
        state
            .level_blocks()
            .set_block_default(foot_pos, foot, UpdateFlags::ALL)
    );
    assert!(
        state
            .level_blocks()
            .set_block_default(head_pos, head, UpdateFlags::ALL)
    );

    // Rain at sleep start: skipping the night resets the weather cycle.
    state.set_weather_rain(LevelId::OVERWORLD, Some(1_000));
    let hit = plank_protocol::types::BlockHitResult {
        pos: foot_pos,
        face: 1,
        cursor: [0.5, 0.5, 0.5],
        inside: false,
        world_border_hit: false,
    };
    state.handle(
        Inbound::Packet {
            connection: 1,
            packet: play::Serverbound::UseItemOn(play::UseItemOn {
                hand: play::InteractionHand::MainHand,
                hit,
                sequence: VarInt(0),
            }),
        },
        Instant::now(),
    );
    let sleep = state.players.get(&1).unwrap().sleeping().unwrap();
    assert_eq!(sleep.pos, head_pos);
    // `LivingEntity.startSleeping`: `needsSync` (the tracking pass reads it next tick).
    assert!(state.players.get(&1).unwrap().vitals().body.needs_sync);
    // Starting to sleep restarts the time since rest (the phantom spawner's insomnia) and
    // counts the sleep statistic.
    assert_eq!(state.players.get(&1).unwrap().time_since_rest(), 0);
    let sleep_stat = plank_game::stat::StatKey::custom(plank_game::stat::custom::SLEEP_IN_BED);
    assert_eq!(state.players.get(&1).unwrap().stats().get(&sleep_stat), 1);
    assert!(block_state::get_bool(
        state.level_blocks().state(head_pos),
        "occupied"
    ));
    // A save while sleeping writes the bed (sleeping_pos); the counter is not saved.
    let raw = state
        .players
        .get(&1)
        .unwrap()
        .save_request(None)
        .unwrap()
        .raw
        .unwrap();
    assert_eq!(
        raw.int_array("sleeping_pos"),
        Some(&[head_pos.x, head_pos.y, head_pos.z][..])
    );

    // 100 sleeping ticks make the player deep asleep; the next tick's level check skips the
    // night and wakes it.
    for i in 0..100 {
        state.tick(Instant::now());
        let Some(player) = state.players.get(&1) else {
            let reason = client.0.lock().unwrap().iter().rev().find_map(|m| match m {
                Outbound::Packet(bytes)
                    if packet_id(bytes)
                        == Some(<play::Disconnect as plank_protocol::Packet>::ID) =>
                {
                    let mut body: &[u8] = bytes;
                    VarInt::decode(&mut body).ok()?;
                    plank_protocol::decode_exact::<play::Disconnect>(body).ok()
                }
                _ => None,
            });
            panic!("player gone at tick {i}: {reason:?}");
        };
        assert!(
            player.sleeping().is_some(),
            "woke at tick {i}: counter {}, spectator {}, time {}",
            player.sleep_counter(),
            player.is_spectator(),
            state.block_changes.context.environment.day_time,
        );
    }
    state.tick(Instant::now());
    assert!(state.players.get(&1).unwrap().sleeping().is_none());
    let morning = state
        .world
        .level_state
        .clock("minecraft:overworld")
        .unwrap()
        .total_ticks;
    assert_eq!(morning.rem_euclid(24_000), 0);
    assert!(!block_state::get_bool(
        state.level_blocks().state(head_pos),
        "occupied"
    ));
    // Awake: the next save drops the sleeping keys.
    let raw = state
        .players
        .get(&1)
        .unwrap()
        .save_request(None)
        .unwrap()
        .raw
        .unwrap();
    assert_eq!(raw.int_array("sleeping_pos"), None);
    // The weather cycle restarted: the rain flags and timers are cleared.
    let weather = state.world.level_state.weather().snapshot();
    assert!(!weather.raining, "{weather:?}");
    assert!(!weather.thundering, "{weather:?}");
    assert_eq!(weather.rain_time, 0);
    assert_eq!(weather.thunder_time, 0);

    // Waking by leaving the bed, by damage and by the bed breaking.
    let click = |state: &mut ServerState| {
        let hit = plank_protocol::types::BlockHitResult {
            pos: foot_pos,
            face: 1,
            cursor: [0.5, 0.5, 0.5],
            inside: false,
            world_border_hit: false,
        };
        state.handle(
            Inbound::Packet {
                connection: 1,
                packet: play::Serverbound::UseItemOn(play::UseItemOn {
                    hand: play::InteractionHand::MainHand,
                    hit,
                    sequence: VarInt(0),
                }),
            },
            Instant::now(),
        );
    };
    let night_again = |state: &mut ServerState| {
        let _ = state
            .world
            .level_state
            .set_clock_total_ticks("minecraft:overworld", 18_000);
        state.tick(Instant::now());
    };
    night_again(&mut state);
    click(&mut state);
    assert!(state.players.get(&1).unwrap().sleeping().is_some());
    let id = state.players.get(&1).unwrap().entity_id();
    state.handle(
        Inbound::Packet {
            connection: 1,
            packet: play::Serverbound::PlayerCommand(play::PlayerCommand {
                entity_id: VarInt(id),
                action: VarInt(play::player_command_action::STOP_SLEEPING),
                data: VarInt(0),
            }),
        },
        Instant::now(),
    );
    assert!(state.players.get(&1).unwrap().sleeping().is_none());
    assert!(!block_state::get_bool(
        state.level_blocks().state(head_pos),
        "occupied"
    ));

    night_again(&mut state);
    click(&mut state);
    assert!(state.players.get(&1).unwrap().sleeping().is_some());
    state.hurt_player(
        id,
        &plank_game::living::damage::DamageSource::of("minecraft:generic"),
        1.0,
    );
    assert!(state.players.get(&1).unwrap().sleeping().is_none());

    night_again(&mut state);
    click(&mut state);
    assert!(state.players.get(&1).unwrap().sleeping().is_some());
    assert!(
        state
            .level_blocks()
            .set_block_default(head_pos, 0, UpdateFlags::ALL)
    );
    state.tick(Instant::now());
    assert!(state.players.get(&1).unwrap().sleeping().is_none());
    // Four sleeps started: the statistic counted each one.
    assert_eq!(state.players.get(&1).unwrap().stats().get(&sleep_stat), 4);
}

/// A straw bed (26.4) sleeps like every other bed — it is not in `#minecraft:beds`, and
/// sleeping accepts every bed the version has — but it awards the straw-bed statistic, never
/// fires `slept_in_bed` (its rule cannot set the spawn), and is destroyed on leave.
#[test]
#[allow(clippy::too_many_lines, reason = "one sleep scenario per bed kind")]
fn sleeping_in_a_straw_bed_awards_its_own_statistic() {
    use plank_game::world::BlockWorld;
    use plank_game::world::flags::UpdateFlags;

    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        let (mut state, storage, rx) = state(2);
        let _client = join(&mut state, &storage, &rx, 1, "Alex");
        state.tick(Instant::now());
        pump(&mut state, &storage, &rx);
        state.tick(Instant::now());
        let spawn = state.players.get(&1).unwrap().pos();
        walk(&mut state, 1, spawn.x, spawn.y, spawn.z);
        let _ = state
            .world
            .level_state
            .set_clock_total_ticks("minecraft:overworld", 18_000);
        state.tick(Instant::now());
        assert!(state.block_changes.context.environment.sky_darken >= 4);

        let feet = state.players.get(&1).unwrap().pos();
        #[allow(clippy::cast_possible_truncation, reason = "test coordinates")]
        let (x, y, z) = (
            feet.x.floor() as i32,
            feet.y.floor() as i32,
            feet.z.floor() as i32,
        );
        let foot_pos = BlockPos::new(x, y, z);
        let head_pos = BlockPos::new(x, y, z + 1);
        let bed = plank_data::blocks::block("minecraft:straw_bed").unwrap();
        let foot = bed
            .state_with(&[("facing", "south"), ("part", "foot")])
            .unwrap();
        let head = bed
            .state_with(&[("facing", "south"), ("part", "head")])
            .unwrap();
        assert!(
            state
                .level_blocks()
                .set_block_default(foot_pos, foot, UpdateFlags::ALL)
        );
        assert!(
            state
                .level_blocks()
                .set_block_default(head_pos, head, UpdateFlags::ALL)
        );

        // Objectives watching both sleep statistics: each bed kind must feed its own
        // objective exactly once, through the one award path.
        for (name, criteria) in [
            ("sleptbeds", "minecraft.custom:minecraft.sleep_in_bed"),
            (
                "sleptstraw",
                "minecraft.custom:minecraft.sleep_in_straw_bed",
            ),
        ] {
            state
                .scoreboard
                .board
                .add_objective(plank_game::scoreboard::Objective {
                    name: name.to_owned(),
                    criteria: criteria.to_owned(),
                    display_name: TextComponent::text(name),
                    render_type: plank_game::scoreboard::RenderType::Integer,
                    display_auto_update: false,
                    number_format: None,
                });
        }
        let hit = plank_protocol::types::BlockHitResult {
            pos: foot_pos,
            face: 1,
            cursor: [0.5, 0.5, 0.5],
            inside: false,
            world_border_hit: false,
        };
        state.handle(
            Inbound::Packet {
                connection: 1,
                packet: play::Serverbound::UseItemOn(play::UseItemOn {
                    hand: play::InteractionHand::MainHand,
                    hit,
                    sequence: VarInt(0),
                }),
            },
            Instant::now(),
        );
        let sleep = state
            .players
            .get(&1)
            .unwrap()
            .sleeping()
            .expect("the straw bed takes the player");
        assert_eq!(sleep.pos, head_pos);
        // The straw statistic, not the bed one, and no slept-in-bed trigger.
        let straw_stat = plank_game::stat::StatKey::custom("minecraft:sleep_in_straw_bed");
        let bed_stat = plank_game::stat::StatKey::custom(plank_game::stat::custom::SLEEP_IN_BED);
        assert_eq!(state.players.get(&1).unwrap().stats().get(&straw_stat), 1);
        assert_eq!(state.players.get(&1).unwrap().stats().get(&bed_stat), 0);
        let score = |state: &ServerState, objective: &str| {
            state
                .scoreboard
                .board
                .score(objective, "Alex")
                .map(|score| score.value)
        };
        assert_eq!(
            score(&state, "sleptstraw"),
            Some(1),
            "the straw objective moves once"
        );
        assert_eq!(
            score(&state, "sleptbeds"),
            None,
            "the bed objective does not move"
        );
        let manager = plank_game::advancement::AdvancementManager::vanilla();
        let advancement = manager.by_id("minecraft:adventure/sleep_in_bed").unwrap();
        assert!(
            !state
                .players
                .get(&1)
                .unwrap()
                .advancements()
                .is_done(advancement),
            "a straw bed cannot set the spawn, so slept_in_bed does not fire"
        );
        // Sleeping holds over the next ticks (the bed still exists there).
        for _ in 0..3 {
            state.tick(Instant::now());
            assert!(state.players.get(&1).unwrap().sleeping().is_some());
        }
        // Leaving destroys the straw bed's head.
        let id = state.players.get(&1).unwrap().entity_id();
        state.hurt_player(
            id,
            &plank_game::living::damage::DamageSource::of("minecraft:generic"),
            1.0,
        );
        assert!(state.players.get(&1).unwrap().sleeping().is_none());
        assert_eq!(
            state.level_blocks().state(head_pos),
            0,
            "the straw bed is destroyed on leave"
        );
        // A normal bed at the same spot: its sleep feeds the bed objective (and only
        // that one), again exactly once.
        let _ = state
            .world
            .level_state
            .set_clock_total_ticks("minecraft:overworld", 18_000);
        state.tick(Instant::now());
        let bed_block = plank_data::blocks::block("minecraft:red_bed").unwrap();
        let red_foot = bed_block
            .state_with(&[("facing", "south"), ("part", "foot")])
            .unwrap();
        let red_head = bed_block
            .state_with(&[("facing", "south"), ("part", "head")])
            .unwrap();
        assert!(
            state
                .level_blocks()
                .set_block_default(foot_pos, red_foot, UpdateFlags::ALL)
        );
        assert!(
            state
                .level_blocks()
                .set_block_default(head_pos, red_head, UpdateFlags::ALL)
        );
        let hit = plank_protocol::types::BlockHitResult {
            pos: foot_pos,
            face: 1,
            cursor: [0.5, 0.5, 0.5],
            inside: false,
            world_border_hit: false,
        };
        state.handle(
            Inbound::Packet {
                connection: 1,
                packet: play::Serverbound::UseItemOn(play::UseItemOn {
                    hand: play::InteractionHand::MainHand,
                    hit,
                    sequence: VarInt(0),
                }),
            },
            Instant::now(),
        );
        assert!(
            state.players.get(&1).unwrap().sleeping().is_some(),
            "the normal bed takes the player"
        );
        assert_eq!(state.players.get(&1).unwrap().stats().get(&bed_stat), 1);
        assert_eq!(state.players.get(&1).unwrap().stats().get(&straw_stat), 1);
        assert_eq!(
            score(&state, "sleptbeds"),
            Some(1),
            "the bed objective moves once"
        );
        assert_eq!(
            score(&state, "sleptstraw"),
            Some(1),
            "the straw objective stays at one"
        );
    });
}

/// `ServerPlayer.readAdditionalSaveData` wakes a player saved asleep before it joins.
#[test]
fn a_player_saved_asleep_joins_awake() {
    let (mut state, storage, rx) = state(2);
    let mut raw = plank_nbt::Compound::new();
    // The keys an older save used; the official data fix turns them into `sleeping_pos`.
    raw.insert("SleepingX", 0);
    raw.insert("SleepingY", 64);
    raw.insert("SleepingZ", 0);
    storage.script_player(
        uuid_of("Alex"),
        PlayerLoadResult::Loaded(Box::new(plank_ports::PlayerData {
            stored: stored_player(),
            raw: Arc::new(raw),
        })),
    );
    join(&mut state, &storage, &rx, 1, "Alex");
    let player = state.players.get(&1).unwrap();
    assert!(player.sleeping().is_none());
    assert_eq!(format!("{:?}", player.pose()), "Standing");
}

/// After a panic while handling a message the player behind it is kicked and removed
/// (their quit path saves them), and the full save that follows a panic happens at most
/// once per interval: a second panic right after must not save the world again.
#[test]
fn panic_recovery_kicks_the_player_and_rate_limits_the_save() {
    let (mut state, storage, rx) = state(2);
    join(&mut state, &storage, &rx, 1, "Alex");
    let level_saves = |storage: &MemoryStorage| {
        storage
            .requests()
            .iter()
            .filter(|request| matches!(request, Request::SaveLevel(_)))
            .count()
    };
    let before = level_saves(&storage);

    state.recover_from_panic(&"boom", Some(1));
    assert!(
        !state.players.contains_key(&1),
        "the player behind the panic is removed"
    );
    assert_eq!(
        level_saves(&storage),
        before + 1,
        "the first panic saves everything"
    );

    state.recover_from_panic(&"boom again", None);
    assert_eq!(
        level_saves(&storage),
        before + 1,
        "a second panic inside the interval saves nothing again"
    );

    // Once the interval has passed, a panic saves again.
    state.last_panic_save = Some(
        Instant::now()
            .checked_sub(PANIC_SAVE_INTERVAL)
            .unwrap()
            .checked_sub(Duration::from_secs(1))
            .unwrap(),
    );
    state.recover_from_panic(&"boom later", None);
    assert_eq!(level_saves(&storage), before + 2);
}

/// In play, nobody asked for a switch to the configuration state or for a cookie answer:
/// an unrequested `configuration_acknowledged` disconnects like the official throw does,
/// and a `cookie_response` disconnects with the unexpected-query message.
#[test]
fn unrequested_config_acknowledgement_and_cookie_response_disconnect_in_play() {
    use plank_protocol::packets::play::{ConfigurationAcknowledged, CookieResponse};
    use plank_types::Identifier;

    let key = Identifier::parse("minecraft:brand").unwrap();
    let cases = [
        (
            play::Serverbound::ConfigurationAcknowledged(ConfigurationAcknowledged),
            "disconnect.genericReason",
        ),
        (
            play::Serverbound::CookieResponse(CookieResponse { key, payload: None }),
            "multiplayer.disconnect.unexpected_query_response",
        ),
    ];
    for (packet, needle) in cases {
        let (mut state, storage, rx) = state(2);
        let client = join(&mut state, &storage, &rx, 1, "Alex");
        state.handle(
            Inbound::Packet {
                connection: 1,
                packet,
            },
            Instant::now(),
        );
        assert!(
            state.players.get(&1).is_some_and(Player::is_disconnected),
            "the packet disconnects its sender"
        );
        let sent = client.0.lock().unwrap();
        let text: String = sent
            .iter()
            .filter_map(|m| match m {
                Outbound::Packet(bytes) => Some(String::from_utf8_lossy(bytes).into_owned()),
                _ => None,
            })
            .collect();
        assert!(
            text.contains(needle),
            "the disconnect reason names {needle}: {text}"
        );
    }
}

/// Whether any stored compound of `list` is a pig.
fn holds_pig(list: &[plank_nbt::Compound]) -> bool {
    list.iter()
        .any(|record| record.string("id") == Some("minecraft:pig"))
}

/// The vehicle of one rider is in the player file of every save and in no chunk record
/// (`saveParentVehicle`, `shouldBeSaved`), so after a kill it is exactly once on disk. A
/// dismounted one is back in the chunk record.
#[test]
#[allow(clippy::too_many_lines, reason = "one ride, its saves and the reload")]
fn the_rolling_save_and_save_all_keep_a_ridden_vehicle_with_the_rider() {
    let (mut state, storage, rx) = state_with(2, |t| t.autosave_period_ticks = 20, info());
    join(&mut state, &storage, &rx, 1, "Alex");
    state.tick(Instant::now());
    pump(&mut state, &storage, &rx);
    state.tick(Instant::now());
    let at = state.players[&1].pos();
    // It stays where it is: the test world has no ground.
    let still = plank_nbt::Compound::new()
        .with("NoGravity", true)
        .with("NoAI", true);
    let pig = state
        .summon_entity("minecraft:pig", at, Some(&still))
        .unwrap();
    let key = plank_ports::ChunkKey::new(plank_ports::LevelId::OVERWORLD, ChunkPos::new(0, 0));
    let chunk_holds_pig = |storage: &MemoryStorage| {
        storage
            .entities(key)
            .is_some_and(|save| holds_pig(&save.entities))
    };
    let player_holds_pig = |storage: &MemoryStorage| {
        storage
            .player(uuid_of("Alex"))
            .and_then(|save| save.raw)
            .and_then(|raw| {
                raw.compound("RootVehicle")?
                    .compound("Entity")
                    .map(|e| e.string("id") == Some("minecraft:pig"))
            })
            .unwrap_or(false)
    };
    // Unridden: the chunk's.
    state.handle(
        Inbound::Console {
            line: "save-all".to_owned(),
        },
        Instant::now(),
    );
    pump(&mut state, &storage, &rx);
    assert!(chunk_holds_pig(&storage) && !player_holds_pig(&storage));

    let player_id = state.players[&1].entity_id();
    {
        let (mut world, mut players) = state.entity_phase_parts();
        assert!(plank_game::entity::mount::mount_player(
            &mut world,
            &mut players,
            player_id,
            pig
        ));
    }
    // Several autosave periods: the rolling player save and the chunk's.
    for _ in 0..50 {
        state.tick(Instant::now());
        pump(&mut state, &storage, &rx);
    }
    assert!(player_holds_pig(&storage), "the rolling save");
    assert!(!chunk_holds_pig(&storage), "the chunk autosave");
    assert!(
        state.block_changes.context.entities.get(pig).is_some(),
        "the pig stays in the level"
    );
    assert_eq!(state.players[&1].vehicle(), Some(pig));

    storage.clear_requests();
    state.handle(
        Inbound::Console {
            line: "save-all".to_owned(),
        },
        Instant::now(),
    );
    pump(&mut state, &storage, &rx);
    assert!(player_holds_pig(&storage), "/save-all");
    assert!(!chunk_holds_pig(&storage));

    state.handle(
        Inbound::Console {
            line: "ride Alex dismount".to_owned(),
        },
        Instant::now(),
    );
    assert_eq!(state.players[&1].vehicle(), None);
    state.handle(
        Inbound::Console {
            line: "save-all".to_owned(),
        },
        Instant::now(),
    );
    pump(&mut state, &storage, &rx);
    assert!(chunk_holds_pig(&storage) && !player_holds_pig(&storage));

    // Riding again, then a kill after the autosaves: the reload has the pig once.
    {
        let (mut world, mut players) = state.entity_phase_parts();
        assert!(plank_game::entity::mount::mount_player_force(
            &mut world,
            &mut players,
            player_id,
            pig
        ));
    }
    for _ in 0..50 {
        state.tick(Instant::now());
        pump(&mut state, &storage, &rx);
    }
    drop(state);
    let mut state = restarted(&storage, info(), &[]);
    join(&mut state, &storage, &rx, 1, "Alex");
    for _ in 0..3 {
        state.tick(Instant::now());
        pump(&mut state, &storage, &rx);
    }
    let pigs = pig_ids(&state);
    assert_eq!(pigs.len(), 1);
    assert_eq!(state.players[&1].vehicle(), Some(pigs[0]));
}
