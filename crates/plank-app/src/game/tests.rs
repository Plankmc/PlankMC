//! Game loop tests: storage completions through the inbox, the chunk lifecycle behind a real
//! join, and the shutdown sequence, on the in-memory storage double.

use std::sync::Mutex;

use bytes::Bytes;
use plank_ports::testing::{MemoryStorage, Request};
use plank_ports::{
    ChunkGenerator, ClientSink, NullStorage, Outbound, SinkClosed, SpawnPoint, WorldInfo,
};
use plank_protocol::Decode;
use plank_protocol::types::VarInt;
use plank_types::{BlockPos, ChunkPos, Difficulty, GameProfile};
use plank_world::Chunk;

use super::*;
use crate::{GameInbox, Server, StorageTuning};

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
}

/// Records what the game sends to one client.
#[derive(Clone, Default)]
struct Recorder(Arc<Mutex<Vec<Outbound>>>);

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

fn info() -> WorldInfo {
    WorldInfo::transient(
        "world",
        5,
        SpawnPoint {
            pos: BlockPos::new(0, -60, 0),
            yaw: 0.0,
            pitch: 0.0,
        },
        Difficulty::Easy,
        false,
    )
}

/// The inbox ends a test keeps: the receiver it pumps, and the strong sender that keeps the
/// channel open (the storage sink only holds a weak one).
struct Channel {
    rx: flume::Receiver<Inbound>,
    _tx: flume::Sender<Inbound>,
}

/// A server state on `MemoryStorage` whose completions arrive in the inbox (like production).
fn state(view_distance: u8) -> (ServerState, Arc<MemoryStorage>, Channel) {
    let inbox = GameInbox::new();
    let storage = Arc::new(MemoryStorage::new(inbox.io_sink()));
    let settings = Arc::new(ServerSettings {
        view_distance,
        storage: StorageTuning {
            max_concurrent_loads_per_player: 10_000,
            max_generations_per_tick: 10_000,
            ..StorageTuning::default()
        },
        ..ServerSettings::default()
    });
    let setup = WorldSetup {
        info: info(),
        generator: Arc::new(TestGenerator),
        storage: storage.clone(),
    };
    let GameInbox { tx, rx } = inbox;
    let state = ServerState::new(settings, Arc::new(SharedState::default()), setup);
    (state, storage, Channel { rx, _tx: tx })
}

/// Runs storage, then hands every completion to the state, like the loop does between ticks.
fn pump(state: &mut ServerState, storage: &MemoryStorage, channel: &Channel) {
    storage.complete_all();
    while let Ok(message) = channel.rx.try_recv() {
        state.handle(message, Instant::now());
    }
}

fn join(state: &mut ServerState, connection: ConnectionId, name: &str) -> Recorder {
    let recorder = Recorder::default();
    state.handle(
        Inbound::Join(JoinRequest {
            connection,
            profile: GameProfile::offline(name),
            client_info: None,
            sink: Box::new(recorder.clone()),
        }),
        Instant::now(),
    );
    recorder
}

#[test]
fn a_join_loads_through_storage_and_chunks_follow_once_neighbours_are_ready() {
    let (mut state, storage, rx) = state(2);
    let client = join(&mut state, 1, "Alex");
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

#[test]
fn leaving_unloads_and_saves_the_generated_chunks() {
    let (mut state, storage, rx) = state(2);
    join(&mut state, 1, "Alex");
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
    let client = join(&mut state, 1, "Alex");
    state.tick(Instant::now());
    pump(&mut state, &storage, &rx);
    state.tick(Instant::now());
    storage.clear_requests();

    state.shutdown();
    let requests = storage.requests();
    assert_eq!(requests.last(), Some(&Request::Shutdown));
    let saves = &requests[..requests.len() - 1];
    assert_eq!(saves.len(), 81);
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
fn moving_moves_the_tickets() {
    let (mut state, storage, rx) = state(2);
    join(&mut state, 1, "Alex");
    state.tick(Instant::now());
    pump(&mut state, &storage, &rx);
    state.tick(Instant::now());
    // Confirm the join teleport, then walk into chunk (1, 0).
    let teleport = play::Serverbound::AcceptTeleportation(play::AcceptTeleportation {
        teleport_id: VarInt(1),
        x: 0.5,
        y: -60.0,
        z: 0.5,
        yaw: 0.0,
        pitch: 0.0,
    });
    state.handle(
        Inbound::Packet {
            connection: 1,
            packet: teleport,
        },
        Instant::now(),
    );
    let step = play::Serverbound::MovePlayerPos(play::MovePlayerPos {
        x: 17.5,
        y: -60.0,
        z: 0.5,
        flags: play::move_flags::ON_GROUND,
    });
    state.handle(
        Inbound::Packet {
            connection: 1,
            packet: step,
        },
        Instant::now(),
    );
    // The square now spans x -3..=5: a new column of 9 holders at x = 5.
    assert_eq!(state.world.chunks.loaded_count(), 90);
    assert!(state.world.chunks.state(ChunkPos::new(5, 0)).is_some());
}

#[test]
fn dropping_the_server_ends_the_loop_with_its_shutdown() {
    let inbox = GameInbox::new();
    let storage = Arc::new(NullStorage::new(inbox.io_sink()));
    let world = WorldSetup {
        info: info(),
        generator: Arc::new(TestGenerator),
        storage,
    };
    let (server, game) = Server::new(ServerSettings::default(), world, inbox);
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
    let inbox = GameInbox::new();
    let storage = Arc::new(NullStorage::new(inbox.io_sink()));
    let world = WorldSetup {
        info: info(),
        generator: Arc::new(TestGenerator),
        storage,
    };
    let (server, game) = Server::new(ServerSettings::default(), world, inbox);
    let thread = std::thread::spawn(move || game.run());
    assert!(!server.is_stopping());
    server.shutdown();
    assert!(server.is_stopping());
    thread.join().unwrap();
}
