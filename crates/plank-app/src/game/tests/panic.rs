//! What a caught panic leaves behind (`game::levels`): the game is back on the overworld with
//! every player in view, so the panic recovery and the shutdown after a tick panic reach all
//! of them. The panics are raised inside the real message and tick paths, by the doubles the
//! game calls there: a level's generator, a client's sink and the plugin hooks.

use std::sync::atomic::{AtomicI32, Ordering};

use plank_game::hooks::{Command, Death, DeathChange, Decision, GameHooks, Observed, Scope};
use plank_ports::LevelId;
use plank_ports::testing::{MemoryStorage, Request};
use plank_protocol::Packet;
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play::{
    ChatCommand, ClientCommand, ClientCommandAction, KeepAlive, PlayerLoaded, Respawn,
    ServerboundCustomPayload, SetChunkCacheCenter,
};
use plank_protocol::types::{BoundedRawBytes, BoundedString};
use plank_types::Identifier;

use super::levels::{END_UUID, NETHER_UUID, run, saved_in, state_with_levels, three_levels};
use super::*;

/// A generator that panics when the level's tick hands it the tick's facts.
struct PanickingTick;

impl ChunkGenerator for PanickingTick {
    fn generate(
        &self,
        pos: ChunkPos,
        dimension: &'static plank_data::dimension::DimensionType,
    ) -> Chunk {
        TestGenerator.generate(pos, dimension)
    }

    fn spawn_height(&self, dimension: &'static plank_data::dimension::DimensionType) -> i32 {
        TestGenerator.spawn_height(dimension)
    }

    fn set_generation_facts(&self, _facts: plank_ports::GenerationFacts) {
        panic!("injected panic in a level's tick");
    }

    #[allow(clippy::needless_lifetimes, reason = "the trait method's lifetime")]
    fn upscale_retrogen_biomes<'a>(
        &self,
        pos: ChunkPos,
        dimension: &'static plank_data::dimension::DimensionType,
        sections: std::ops::Range<i32>,
        stored_noise: &dyn Fn(i32, i32, i32) -> Option<u32>,
        finished: &dyn Fn(i32, i32) -> Option<&'a Chunk>,
    ) -> Option<Vec<Vec<u32>>> {
        TestGenerator.upscale_retrogen_biomes(pos, dimension, sections, stored_noise, finished)
    }
}

/// Hooks that panic on a command, on a death and on a plugin channel registration.
#[derive(Debug)]
struct PanickingHooks;

impl GameHooks for PanickingHooks {
    fn observes(&self) -> bool {
        true
    }

    fn observe(&self, _scope: Scope, event: &Observed) {
        assert!(
            !matches!(event, Observed::ChannelRegistered { .. }),
            "injected panic in a parked packet"
        );
    }

    fn command(&self, _scope: Scope, _event: &Command) -> Decision<String> {
        panic!("injected panic in a command");
    }

    fn death(&self, _scope: Scope, _event: &Death) -> Decision<DeathChange> {
        panic!("injected panic in a death");
    }
}

/// A recorder that panics once, when the armed packet is sent to it.
#[derive(Clone, Default)]
struct PacketBomb {
    recorder: Recorder,
    armed: Arc<AtomicI32>,
}

/// No packet armed.
const DISARMED: i32 = -1;

impl PacketBomb {
    fn new() -> Self {
        Self {
            recorder: Recorder::default(),
            armed: Arc::new(AtomicI32::new(DISARMED)),
        }
    }

    fn arm(&self, id: i32) {
        self.armed.store(id, Ordering::SeqCst);
    }

    fn fired(&self) -> bool {
        self.armed.load(Ordering::SeqCst) == DISARMED
    }
}

impl ClientSink for PacketBomb {
    fn send(&self, message: Outbound) -> Result<(), SinkClosed> {
        if let Outbound::Packet(bytes) = &message
            && let Some(id) = packet_id(bytes)
            && self
                .armed
                .compare_exchange(id, DISARMED, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
        {
            panic!("injected panic in packet {id}");
        }
        self.recorder.send(message)
    }
}

/// A player of the test: who they are, their level and its world UUID.
#[derive(Clone, Copy)]
struct Who {
    connection: ConnectionId,
    name: &'static str,
    level: LevelId,
    uuid: u128,
}

const fn who(connection: ConnectionId, name: &'static str, level: LevelId) -> Who {
    let uuid = match level {
        LevelId::NETHER => NETHER_UUID,
        LevelId::END => END_UUID,
        _ => 1,
    };
    Who {
        connection,
        name,
        level,
        uuid,
    }
}

struct Setup {
    game: GameLoop,
    storage: Arc<MemoryStorage>,
    channel: Channel,
    clients: Vec<(Who, PacketBomb)>,
    /// Keeps the loop's inbox open.
    _inbox: flume::Sender<Inbound>,
}

/// The three levels with the players joined in theirs, each holding stone.
fn setup(players: &[Who]) -> Setup {
    let (mut state, storage, channel) =
        state_with_levels(three_levels(), &[LevelId::NETHER, LevelId::END]);
    let mut clients = Vec::new();
    for who in players {
        storage.script_player(uuid_of(who.name), saved_in(who.uuid));
        let client = PacketBomb::new();
        state.handle(
            Inbound::Join(JoinRequest {
                connection: who.connection,
                profile: GameProfile::offline(who.name),
                client_info: None,
                latency_ms: 0,
                address: None,
                sink: Box::new(client.clone()),
            }),
            Instant::now(),
        );
        pump(&mut state, &storage, &channel);
        clients.push((*who, client));
    }
    run(&mut state, &storage, &channel, 4);
    for who in players {
        state.console_command(&format!("give {} minecraft:stone 10", who.name));
        state.handle(
            Inbound::Packet {
                connection: who.connection,
                packet: play::Serverbound::PlayerLoaded(PlayerLoaded),
            },
            Instant::now(),
        );
    }
    run(&mut state, &storage, &channel, 1);
    storage.complete_all();
    storage.clear_requests();
    let (inbox_tx, inbox) = flume::unbounded();
    let (credit_tx, _) = flume::bounded(1);
    Setup {
        game: GameLoop {
            state,
            inbox,
            credit_tx,
        },
        storage,
        channel,
        clients,
        _inbox: inbox_tx,
    }
}

fn install_panicking_hooks(state: &mut ServerState) {
    let hooks: Arc<dyn GameHooks> = Arc::new(PanickingHooks);
    state.ports.hooks = Arc::clone(&hooks);
    for changes in state.all_block_changes_mut() {
        changes.context.hooks = Arc::clone(&hooks);
    }
}

/// The player's last save names their level and position and holds their items.
fn assert_saved(storage: &MemoryStorage, who: Who, pos: [f64; 3]) {
    let id = uuid_of(who.name);
    assert!(
        storage.requests().contains(&Request::SavePlayer(id)),
        "{} was not saved",
        who.name
    );
    storage.complete_all();
    let save = storage.player(id).unwrap();
    assert_eq!(
        save.world_uuid,
        Some(Uuid::from_u128(who.uuid)),
        "{}",
        who.name
    );
    assert_eq!(save.fields.dimension, who.level, "{}", who.name);
    assert_eq!(save.fields.pos, pos, "{}", who.name);
    let items = save
        .fields
        .items
        .as_ref()
        .map_or(0, |items| items.inventory.len());
    assert_eq!(items, 1, "{}", who.name);
}

fn position(state: &ServerState, who: Who) -> [f64; 3] {
    let pos = state.players[&who.connection].pos();
    [pos.x, pos.y, pos.z]
}

/// A panic in the tick of either level stops the server; every player of every level is saved
/// and disconnected, and every level is saved.
#[test]
fn a_tick_panic_saves_and_disconnects_the_players_of_every_level() {
    for panicking in [LevelId::OVERWORLD, LevelId::NETHER] {
        let players = [
            who(1, "Alex", LevelId::NETHER),
            who(2, "Bea", LevelId::OVERWORLD),
        ];
        let mut setup = setup(&players);
        let positions: Vec<[f64; 3]> = players
            .iter()
            .map(|who| position(&setup.game.state, *who))
            .collect();
        setup
            .game
            .state
            .level_world_mut(panicking)
            .unwrap()
            .generator = Arc::new(PanickingTick);

        // The first tick panics; the loop saves, stops and returns.
        setup.game.run();

        for ((who, client), pos) in setup.clients.iter().zip(positions) {
            assert_saved(&setup.storage, *who, pos);
            assert!(
                client.recorder.packet_ids().contains(&cb::DISCONNECT),
                "{panicking:?}: {} got no disconnect",
                who.name
            );
        }
        let requests = setup.storage.requests();
        let levels = requests
            .iter()
            .filter(|request| matches!(request, Request::SaveLevel(_)))
            .count();
        assert_eq!(levels, 3, "{panicking:?}: every level is saved");
        assert!(requests.contains(&Request::Shutdown));
    }
}

/// A panic inside a command block's command, which reaches the players of every level, stops
/// the server like any tick panic: nobody is lost, every player is saved in their level.
#[test]
fn a_panic_in_a_command_block_command_saves_every_player() {
    use plank_game::world::BlockWorld as _;
    use plank_game::world::flags::UpdateFlags;

    let players = [
        who(1, "Alex", LevelId::NETHER),
        who(2, "Bea", LevelId::OVERWORLD),
    ];
    let mut setup = setup(&players);
    let positions: Vec<[f64; 3]> = players
        .iter()
        .map(|who| position(&setup.game.state, *who))
        .collect();
    install_panicking_hooks(&mut setup.game.state);
    let pos = plank_types::BlockPos::new(4, -50, 4);
    let mut world = setup.game.state.level_blocks();
    let block = plank_data::blocks::default_state("minecraft:command_block").unwrap();
    assert!(world.set_block_default(pos, block, UpdateFlags::ALL));
    world
        .block_entity_mut(pos)
        .unwrap()
        .nbt
        .insert("Command", plank_nbt::Tag::String("kill @a".into()));
    let power = plank_data::blocks::default_state("minecraft:redstone_block").unwrap();
    assert!(world.set_block_default(
        plank_types::BlockPos::new(4, -49, 4),
        power,
        UpdateFlags::ALL
    ));
    drop(world);

    setup.game.run();

    for ((who, client), pos) in setup.clients.iter().zip(positions) {
        assert_saved(&setup.storage, *who, pos);
        assert!(client.recorder.packet_ids().contains(&cb::DISCONNECT));
    }
}

/// After a recovered panic: the suspect is gone and saved, every other player is still there,
/// saved in their level, ticked and able to move, and the game is on the overworld.
fn assert_recovered(setup: &mut Setup, suspect: Option<Who>, half_moved: Option<ConnectionId>) {
    let state = &mut setup.game.state;
    assert_eq!(state.world.level, LevelId::OVERWORLD);
    assert!(!state.players_parked());
    let others: Vec<(Who, Recorder)> = setup
        .clients
        .iter()
        .filter(|(who, _)| {
            suspect.is_none_or(|s| s.connection != who.connection)
                && half_moved != Some(who.connection)
        })
        .map(|(who, client)| (*who, client.recorder.clone()))
        .collect();
    if let Some(suspect) = suspect {
        assert!(!state.is_placed(suspect.connection), "{}", suspect.name);
        assert!(
            setup
                .storage
                .requests()
                .contains(&Request::SavePlayer(uuid_of(suspect.name)))
        );
    }
    for (who, _) in &others {
        assert!(state.players.contains_key(&who.connection), "{}", who.name);
        assert_eq!(state.player_level(who.connection), Some(who.level));
        assert_saved(&setup.storage, *who, position(state, *who));
    }
    // Later level switches work.
    for level in [LevelId::OVERWORLD, LevelId::NETHER, LevelId::END] {
        assert_eq!(
            state.in_level(level, true, |state| state.world.level),
            Some(level)
        );
    }
    // Ticked (a keep-alive) and able to move.
    let before: Vec<usize> = others
        .iter()
        .map(|(_, client)| decoded::<KeepAlive>(client).len())
        .collect();
    state.tick(Instant::now() + std::time::Duration::from_secs(16));
    pump(state, &setup.storage, &setup.channel);
    for ((who, client), before) in others.iter().zip(before) {
        assert!(
            decoded::<KeepAlive>(client).len() > before,
            "{} is not ticked",
            who.name
        );
        let pos = state.players[&who.connection].pos();
        walk(state, who.connection, pos.x + 2.0, pos.y, pos.z);
        let moved = state.players[&who.connection].pos();
        assert!(
            (moved.x - pos.x - 2.0).abs() < 1.0e-6,
            "{} cannot move: {moved:?}",
            who.name
        );
    }
}

/// A packet handled with the other levels' players parked panics.
#[test]
fn a_panic_in_a_parked_packet_keeps_every_other_player() {
    for suspect_level in [LevelId::NETHER, LevelId::OVERWORLD] {
        let other_level = if suspect_level == LevelId::NETHER {
            LevelId::OVERWORLD
        } else {
            LevelId::NETHER
        };
        let suspect = who(1, "Alex", suspect_level);
        let mut setup = setup(&[suspect, who(2, "Bea", other_level)]);
        install_panicking_hooks(&mut setup.game.state);
        setup.game.handle_message(Inbound::Packet {
            connection: 1,
            packet: play::Serverbound::CustomPayload(ServerboundCustomPayload {
                channel: Identifier::parse("minecraft:register").unwrap(),
                data: BoundedRawBytes(b"plank:test\0".to_vec()),
            }),
        });
        assert_recovered(&mut setup, Some(suspect), None);
    }
}

/// A respawn from the nether panics while the end's player is set aside. The overworld
/// player keeps the spawn chunks loaded, so the respawn runs inside the message.
#[test]
fn a_panic_in_a_respawn_keeps_every_other_player() {
    let suspect = who(1, "Alex", LevelId::NETHER);
    let mut setup = setup(&[
        suspect,
        who(2, "Bea", LevelId::OVERWORLD),
        who(3, "Cid", LevelId::END),
    ]);
    setup.game.state.console_command("kill Alex");
    run(&mut setup.game.state, &setup.storage, &setup.channel, 1);
    setup.storage.clear_requests();
    setup.clients[0].1.arm(Respawn::ID);
    setup.game.handle_message(Inbound::Packet {
        connection: 1,
        packet: play::Serverbound::ClientCommand(ClientCommand {
            action: ClientCommandAction::PerformRespawn,
        }),
    });
    assert!(setup.clients[0].1.fired(), "no panic");
    assert_recovered(&mut setup, Some(suspect), None);
}

/// A console command that moves a player to another level panics while the third level's
/// player is set aside (no player is the suspect): once before the player left their level,
/// once while the new level holds them out of the player map.
#[test]
fn a_panic_in_a_dimension_change_keeps_every_player() {
    for packet in [Respawn::ID, SetChunkCacheCenter::ID] {
        let players = [
            who(1, "Alex", LevelId::OVERWORLD),
            who(2, "Bea", LevelId::END),
        ];
        let mut setup = setup(&players);
        setup.clients[0].1.arm(packet);
        setup.game.handle_message(Inbound::Console {
            line: "execute in minecraft:the_nether run tp Alex 0.5 64 0.5".to_owned(),
        });
        assert!(setup.clients[0].1.fired(), "no panic on {packet}");
        assert!(setup.game.state.is_placed(1), "Alex is lost on {packet}");
        // Alex is half moved; the others are untouched.
        assert_recovered(&mut setup, None, Some(1));
    }
}

/// A tick panic while a player is held out of the map (their damage pipeline) still saves
/// that player at the stop.
#[test]
fn a_tick_panic_with_a_player_held_out_saves_that_player() {
    let players = [
        who(1, "Alex", LevelId::NETHER),
        who(2, "Bea", LevelId::OVERWORLD),
    ];
    let mut setup = setup(&players);
    let positions: Vec<[f64; 3]> = players
        .iter()
        .map(|who| position(&setup.game.state, *who))
        .collect();
    let state = &mut setup.game.state;
    let payload = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        state.in_level(LevelId::OVERWORLD, true, |state| {
            state.with_living(2, |_, _| panic!("injected panic in a damage pipeline"));
        });
    }))
    .unwrap_err();
    state.stop_after_panic(payload.as_ref());
    for (who, pos) in players.iter().zip(positions) {
        assert_saved(&setup.storage, *who, pos);
    }
}

/// A command from a nether player panics with nobody set aside: the level worked on is still
/// put back.
#[test]
fn a_panic_in_a_command_goes_back_to_the_overworld() {
    let suspect = who(1, "Alex", LevelId::NETHER);
    let mut setup = setup(&[suspect, who(2, "Bea", LevelId::OVERWORLD)]);
    install_panicking_hooks(&mut setup.game.state);
    setup.game.handle_message(Inbound::Packet {
        connection: 1,
        packet: play::Serverbound::ChatCommand(ChatCommand {
            command: BoundedString("help".to_owned()),
        }),
    });
    assert_recovered(&mut setup, Some(suspect), None);
}

/// A console `/kill` of a nether player runs in the nether and panics there.
#[test]
fn a_panic_in_a_console_command_in_another_level_goes_back_to_the_overworld() {
    let players = [
        who(1, "Alex", LevelId::NETHER),
        who(2, "Bea", LevelId::OVERWORLD),
    ];
    let mut setup = setup(&players);
    install_panicking_hooks(&mut setup.game.state);
    setup.game.handle_message(Inbound::Console {
        line: "kill Alex".to_owned(),
    });
    assert_eq!(setup.game.state.world.level, LevelId::OVERWORLD);
    assert!(!setup.game.state.players_parked());
    assert_eq!(setup.game.state.player_level(2), Some(LevelId::OVERWORLD));
}

/// Runs a real game loop over `generator` on `MemoryStorage`; the receiver gets, for each
/// stop request, whether storage had already been shut down.
fn run_loop(
    generator: Arc<dyn ChunkGenerator>,
) -> (
    Server,
    std::thread::JoinHandle<()>,
    std::sync::mpsc::Receiver<bool>,
) {
    plank_mojang::testing::install_registries().expect("official server jar");
    let inbox = GameInbox::new();
    let storage = Arc::new(MemoryStorage::new(inbox.io_sink()));
    let world = WorldSetup {
        info: info(),
        generator,
        other_levels: Vec::new(),
        storage: storage.clone(),
        features: None,
    };
    let (server, game) = Server::new(ServerSettings::default(), world, inbox, test_ports());
    let (tx, rx) = std::sync::mpsc::channel();
    server.on_stop_request(move || {
        let _ = tx.send(storage.requests().contains(&Request::Shutdown));
    });
    (server, std::thread::spawn(move || game.run()), rx)
}

/// A panic in a tick ends the process: the world is saved first, then the stop is asked for
/// with the failure flag set.
#[test]
fn a_tick_panic_saves_then_asks_for_a_failed_stop() {
    let (server, thread, asked) = run_loop(Arc::new(PanickingTick));
    let saved_first = asked
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("the loop asks to stop");
    assert!(saved_first, "storage was shut down before the request");
    assert!(server.failure_flag().load(Ordering::SeqCst));
    server.shutdown();
    thread.join().unwrap();

    // A handler installed after the failure still hears of it.
    let (tx, late) = std::sync::mpsc::channel();
    server.on_stop_request(move || {
        let _ = tx.send(());
    });
    assert!(late.try_recv().is_ok());
}

/// An ordinary stop is no failure and asks for nothing.
#[test]
fn an_ordinary_stop_is_not_a_failure() {
    let (server, thread, asked) = run_loop(Arc::new(TestGenerator));
    server.shutdown();
    thread.join().unwrap();
    assert!(!server.failure_flag().load(Ordering::SeqCst));
    assert!(asked.try_recv().is_err());
}

/// The lines that say a panic was caught carry its text on one line: a name or a value in it
/// starts no line of its own.
#[test]
fn a_panic_text_is_one_line_in_the_log() {
    let log = Arc::new(std::sync::Mutex::new(Vec::new()));
    let into = Arc::clone(&log);
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || LogInto(Arc::clone(&into)))
        .with_ansi(false)
        .finish();
    super::with_subscriber(subscriber, || {
        let mut recovering = setup(&[who(1, "Alex", LevelId::OVERWORLD)]);
        let text = String::from("bad name\n[00:00:00 INFO]: forged");
        recovering.game.state.recover_from_panic(&text, None);
        recovering.game.state.stop_after_panic(&text);
    });
    let log = String::from_utf8(log.lock().unwrap().clone()).unwrap();
    assert_eq!(
        log.matches("panicked").count(),
        log.matches("bad name [00:00:00 INFO]: forged").count(),
        "{log}"
    );
    assert_eq!(
        log.matches("bad name [00:00:00 INFO]: forged").count(),
        2,
        "{log}"
    );
}

struct LogInto(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for LogInto {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
