//! M12 SP: a join held in configuration until its spawn area exists (`game::spawn_prep`),
//! and a respawn held until the chunks its position reads are loaded
//! (`player::respawn_hold`).

use plank_ports::{SpawnGate, SpawnRequest};
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play::{ClientCommand, ClientCommandAction, Serverbound};

use super::levels::run;
use super::*;

/// Asks the game to prepare `name`'s spawn, as the network adapter does once the registries
/// are sent; returns the gate's receiving end.
fn request_prepare(
    state: &mut ServerState,
    connection: ConnectionId,
    name: &str,
) -> flume::Receiver<SpawnGate> {
    let (tx, rx) = flume::bounded(1);
    state.handle(
        Inbound::PrepareSpawn(SpawnRequest {
            connection,
            profile: GameProfile::offline(name),
            address: None,
            gate: tx,
        }),
        Instant::now(),
    );
    rx
}

/// The 7×7 square of chunks around `center`.
fn spawn_square(center: ChunkPos) -> impl Iterator<Item = ChunkPos> {
    (center.x - 3..=center.x + 3)
        .flat_map(move |x| (center.z - 3..=center.z + 3).map(move |z| ChunkPos::new(x, z)))
}

/// The gate stays shut while the chunks within 3 of the spawn chunk are loading, opens once
/// they are all ready, and the join that follows places the player at once, its login first.
#[test]
fn a_prepared_join_waits_for_its_spawn_area_then_places_at_once() {
    let (mut state, storage, rx) = state(2);
    // A saved position: nothing is searched before the spawn area is asked for.
    let mut stored = stored_player();
    stored.pos = Some([0.5, -60.0, 0.5]);
    storage.script_player(uuid_of("Alex"), loaded(stored));
    let gate = request_prepare(&mut state, 1, "Alex");
    // The data load completes; the spawn ticket asks for the 49 chunks at once.
    pump(&mut state, &storage, &rx);
    assert!(gate.try_recv().is_err(), "nothing is loaded yet");
    let loads = count(&storage, |r| matches!(r, Request::LoadChunk(_)));
    assert_eq!(loads, 49);
    assert!(state.players.is_empty());

    let mut ticks = 0;
    let opened = loop {
        if let Ok(outcome) = gate.try_recv() {
            break outcome;
        }
        assert!(ticks < 20, "the gate never opened");
        state.tick(Instant::now());
        pump(&mut state, &storage, &rx);
        ticks += 1;
    };
    assert_eq!(opened, SpawnGate::Ready);
    for pos in spawn_square(ChunkPos::new(0, 0)) {
        assert!(state.world.chunks.is_ready(pos), "{pos:?} is ready");
    }
    assert!(
        state.players.is_empty(),
        "placed only when configuration ends"
    );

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
    assert!(state.players.contains_key(&1));
    assert!(state.pending.is_empty());
    assert_eq!(client.packet_ids().first(), Some(&cb::LOGIN));
}

/// `PlayerSpawnFinder` with `respawn_radius` 0: a new player stands on the surface of the
/// spawn column, also when the spawn block is inside the ground.
#[test]
fn a_new_player_stands_on_the_surface_above_a_buried_world_spawn() {
    let (mut state, storage, rx) = state(2);
    // Another player keeps the spawn area loaded; the test chunks are empty until then.
    join(&mut state, &storage, &rx, 2, "Steve");
    run(&mut state, &storage, &rx, 20);
    state.console_command("setblock 0 -63 0 minecraft:stone");
    state.console_command("setblock 0 -61 0 minecraft:stone");
    state.console_command("gamerule respawn_radius 0");
    state.console_command("setworldspawn 0 -63 0");
    let gate = request_prepare(&mut state, 1, "Alex");
    let mut ticks = 0;
    while gate.try_recv().is_err() {
        assert!(ticks < 40, "the gate never opened");
        pump(&mut state, &storage, &rx);
        state.tick(Instant::now());
        ticks += 1;
    }
    state.handle(
        Inbound::Join(JoinRequest {
            connection: 1,
            profile: GameProfile::offline("Alex"),
            client_info: None,
            latency_ms: 0,
            address: None,
            sink: Box::new(Recorder::default()),
        }),
        Instant::now(),
    );
    let pos = state.players[&1].pos();
    assert_eq!((pos.x, pos.y, pos.z), (0.5, -60.0, 0.5));
}

/// The gate waits for the spawn area to be *lit*, not only `Ready`: with one chunk lit per
/// tick the 7×7 square is all `Ready` long before it is all lit, and the gate stays shut
/// until every chunk of the square is lit (official `FULL`, which follows lighting).
#[test]
fn a_prepared_join_waits_for_the_spawn_area_to_be_lit() {
    let (mut state, storage, rx) = state_full(
        2,
        |_| {},
        info(),
        |settings| settings.light.chunks_per_tick = 1,
        test_ports(),
    );
    let gate = request_prepare(&mut state, 1, "Alex");
    pump(&mut state, &storage, &rx);
    storage.complete_next();
    deliver(&mut state, &rx);

    // Tick until the whole square is Ready; lighting (one a tick) cannot be done by then.
    let mut ticks = 0;
    while !spawn_square(ChunkPos::new(0, 0)).all(|pos| state.world.chunks.is_ready(pos)) {
        assert!(ticks < 40, "the square never became ready");
        state.tick(Instant::now());
        pump(&mut state, &storage, &rx);
        ticks += 1;
    }
    let unlit = spawn_square(ChunkPos::new(0, 0))
        .filter(|pos| !state.world.chunks.is_lit(*pos))
        .count();
    assert!(unlit > 0, "lighting is backlogged, as set up");
    assert!(
        gate.try_recv().is_err(),
        "the gate stays shut while part of the spawn area awaits lighting"
    );

    // It opens once the last chunk is lit.
    let opened = loop {
        if let Ok(outcome) = gate.try_recv() {
            break outcome;
        }
        assert!(ticks < 200, "the gate never opened");
        state.tick(Instant::now());
        pump(&mut state, &storage, &rx);
        ticks += 1;
    };
    assert_eq!(opened, SpawnGate::Ready);
    for pos in spawn_square(ChunkPos::new(0, 0)) {
        assert!(
            state.world.chunks.is_lit(pos),
            "{pos:?} is lit when the gate opens"
        );
    }
}

/// A preparation waits as long as its chunks take (no load timeout once the data arrived),
/// keeps its ticket fresh, and a connection that leaves meanwhile is forgotten: no player, a
/// closed gate, and the spawn ticket runs out.
#[test]
fn a_join_that_leaves_while_its_spawn_loads_is_forgotten() {
    let (mut state, storage, rx) = state_with(2, |t| t.player_load_timeout_ticks = 3, info());
    let gate = request_prepare(&mut state, 1, "Alex");
    storage.complete_next();
    deliver(&mut state, &rx);
    // The chunk loads never complete: the join keeps waiting past the load timeout.
    for _ in 0..10 {
        state.tick(Instant::now());
        deliver(&mut state, &rx);
    }
    assert!(state.pending.contains_key(&uuid_of("Alex")));
    assert!(gate.try_recv().is_err());

    state.handle(Inbound::Leave { connection: 1 }, Instant::now());
    assert!(state.pending.is_empty());
    assert!(matches!(
        gate.try_recv(),
        Err(flume::TryRecvError::Disconnected)
    ));
    // The loads finish and the ticket runs out: the area unloads like any unwanted chunk.
    for _ in 0..400 {
        state.tick(Instant::now());
        pump(&mut state, &storage, &rx);
    }
    assert!(state.players.is_empty());
    assert_eq!(state.world.chunks.loaded_count(), 0);
}

/// Refusals reach the client the way vanilla sends them: a server that is stopping refuses in
/// configuration (through the gate); data that cannot be placed opens the gate and kicks in
/// the play state once configuration finished (`spawnPlayer` fails after the switch).
#[test]
fn refused_preparations_answer_through_the_gate_or_after_configuration() {
    let (mut state, storage, rx) = state(2);
    storage.script_player(
        uuid_of("Alex"),
        PlayerLoadResult::Unavailable {
            error: "disk on fire".to_owned(),
        },
    );
    let gate = request_prepare(&mut state, 1, "Alex");
    pump(&mut state, &storage, &rx);
    assert_eq!(gate.try_recv(), Ok(SpawnGate::Ready));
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
    assert!(kicked_with(
        &client,
        TextComponent::text(DATA_UNAVAILABLE_MESSAGE)
    ));
    assert!(state.players.is_empty() && state.pending.is_empty());

    state.shared.stopping.store(true, Ordering::SeqCst);
    let gate = request_prepare(&mut state, 2, "Steve");
    assert_eq!(gate.try_recv(), Ok(SpawnGate::Refused(server_shutdown())));
}

/// A respawn at the world spawn while the spawn area is unloaded (the player died far away)
/// is held on the death screen until the walk's chunks are loaded, then runs as usual.
#[test]
fn a_respawn_into_an_unloaded_spawn_waits_for_its_chunks() {
    let (mut state, storage, rx) = state(2);
    let client = join(&mut state, &storage, &rx, 1, "Alex");
    run(&mut state, &storage, &rx, 2);
    // Far from the spawn: its chunks unload once Alex's tickets moved away.
    state.console_command("tp Alex 4000.5 -60 4000.5");
    run(&mut state, &storage, &rx, 400);
    assert!(!state.world.chunks.is_ready(ChunkPos::new(0, 0)));
    state.console_command("kill Alex");
    run(&mut state, &storage, &rx, 2);
    assert!(state.players[&1].is_dead());
    client.0.lock().unwrap().clear();

    state.handle(
        Inbound::Packet {
            connection: 1,
            packet: Serverbound::ClientCommand(ClientCommand {
                action: ClientCommandAction::PerformRespawn,
            }),
        },
        Instant::now(),
    );
    assert!(state.respawn_held(1));
    assert!(state.players[&1].is_dead());
    assert!(!client.packet_ids().contains(&cb::RESPAWN));
    run(&mut state, &storage, &rx, 12);
    assert!(!state.respawn_held(1));
    assert!(!state.players[&1].is_dead());
    assert!(client.packet_ids().contains(&cb::RESPAWN));
    let pos = state.players[&1].pos();
    assert!(pos.x.abs() <= 11.0 && pos.z.abs() <= 11.0, "{pos:?}");
}
