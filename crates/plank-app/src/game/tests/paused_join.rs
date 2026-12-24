//! A server paused because it is empty (`pause-when-empty-seconds`): joins complete, the
//! chunk lifecycle goes on, and the world's time stands still.

use plank_data::GameVersion;
use plank_ports::{ChunkKey, ChunkLoadResult, LevelId, SpawnGate, SpawnRequest};

use super::levels::{run, state_with_levels, three_levels};
use super::*;

/// Ticks that reach the pause: the threshold below is one second, so 19 ticks run.
const PAUSE: usize = 30;

/// A server that pauses after one empty second.
fn pausing() -> (ServerState, Arc<MemoryStorage>, Channel) {
    state_full(
        2,
        |_| {},
        info(),
        |settings| settings.pause_when_empty_seconds = 1,
        test_ports(),
    )
}

/// [`pausing`], already paused.
fn paused() -> (ServerState, Arc<MemoryStorage>, Channel) {
    let (mut state, storage, rx) = pausing();
    run(&mut state, &storage, &rx, PAUSE);
    assert_eq!(state.tick_count, 19, "paused");
    (state, storage, rx)
}

fn prepare(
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

/// Ticks until `gate` answers.
fn gate_answer(
    state: &mut ServerState,
    storage: &MemoryStorage,
    channel: &Channel,
    gate: &flume::Receiver<SpawnGate>,
) -> SpawnGate {
    for _ in 0..100 {
        pump(state, storage, channel);
        if let Ok(answer) = gate.try_recv() {
            return answer;
        }
        state.tick(Instant::now());
    }
    panic!("the gate never answered");
}

/// The join of a client whose configuration is complete.
fn finish(state: &mut ServerState, connection: ConnectionId, name: &str) {
    request_join(state, connection, name);
    assert!(state.players.contains_key(&connection), "{name} was placed");
}

fn assert_still_paused(state: &ServerState, game_time: i64) {
    assert_eq!(state.tick_count, 19, "the tick count stands still");
    assert_eq!(state.game_time(), game_time, "the game time stands still");
}

fn console(state: &mut ServerState, line: &str) {
    state.handle(
        Inbound::Console {
            line: line.to_owned(),
        },
        Instant::now(),
    );
}

fn leave(state: &mut ServerState, connection: ConnectionId) {
    state.handle(Inbound::Leave { connection }, Instant::now());
}

/// Joins through configuration on a paused server and plays one tick.
fn join_paused(state: &mut ServerState, storage: &MemoryStorage, channel: &Channel) {
    let paused_at = state.tick_count;
    let game_time = state.game_time();
    let gate = prepare(state, 1, "Alex");
    assert_eq!(
        gate_answer(state, storage, channel, &gate),
        SpawnGate::Ready
    );
    assert_eq!(state.tick_count, paused_at, "no tick ran while preparing");
    assert_eq!(state.game_time(), game_time);
    finish(state, 1, "Alex");
    run(state, storage, channel, 1);
    assert_eq!(state.tick_count, paused_at + 1, "the game goes on");
    assert_eq!(state.game_time(), game_time + 1);
}

#[test]
fn a_join_completes_on_a_paused_server_over_missing_chunks() {
    let (mut state, storage, rx) = paused();
    join_paused(&mut state, &storage, &rx);
}

#[test]
fn a_join_completes_on_a_paused_server_over_missing_chunks_26_4() {
    plank_data::game_data::with_version(GameVersion::V26_4, || {
        let (mut state, storage, rx) = paused();
        join_paused(&mut state, &storage, &rx);
    });
}

#[test]
fn a_join_completes_on_a_paused_server_over_stored_chunks() {
    let (mut state, storage, rx) = paused();
    let dimension = state.world.chunks.dimension();
    for x in -3..=3 {
        for z in -3..=3 {
            let pos = ChunkPos::new(x, z);
            storage.script_chunk(
                ChunkKey::new(LevelId::OVERWORLD, pos),
                ChunkLoadResult::Loaded(Box::new(Chunk::empty(pos, dimension, 0))),
            );
        }
    }
    join_paused(&mut state, &storage, &rx);
}

#[test]
fn two_joins_complete_on_a_paused_server() {
    let (mut state, storage, rx) = paused();
    let first = prepare(&mut state, 1, "Alex");
    let second = prepare(&mut state, 2, "Steve");
    assert_eq!(
        gate_answer(&mut state, &storage, &rx, &first),
        SpawnGate::Ready
    );
    assert_eq!(
        gate_answer(&mut state, &storage, &rx, &second),
        SpawnGate::Ready
    );
    assert_still_paused(&state, state.game_time());
    finish(&mut state, 1, "Alex");
    finish(&mut state, 2, "Steve");
    assert_eq!(state.players.len(), 2);
}

#[test]
fn a_join_that_breaks_off_gives_its_chunks_back_and_the_next_one_completes() {
    let (mut state, storage, rx) = paused();
    let game_time = state.game_time();
    let gate = prepare(&mut state, 1, "Alex");
    assert_eq!(
        gate_answer(&mut state, &storage, &rx, &gate),
        SpawnGate::Ready
    );
    assert!(state.world.chunks.loaded_count() > 0);
    leave(&mut state, 1);
    // The spawn ticket's 20 ticks, then the unload delay.
    run(&mut state, &storage, &rx, 260);
    assert_eq!(state.world.chunks.loaded_count(), 0);
    assert_still_paused(&state, game_time);
    join_paused(&mut state, &storage, &rx);
}

#[test]
fn the_server_pauses_again_after_the_last_player_and_takes_the_next_join() {
    let (mut state, storage, rx) = pausing();
    join(&mut state, &storage, &rx, 1, "Alex");
    run(&mut state, &storage, &rx, PAUSE);
    assert_eq!(state.tick_count, 30, "a player keeps the game running");
    leave(&mut state, 1);
    run(&mut state, &storage, &rx, PAUSE);
    assert_eq!(state.tick_count, 30 + 19, "paused again");
    run(&mut state, &storage, &rx, 260);
    assert_eq!(state.world.chunks.loaded_count(), 0);
    join_paused(&mut state, &storage, &rx);
}

#[test]
fn entities_of_a_chunk_that_unloads_and_reloads_while_paused_stay_single() {
    let (mut state, storage, rx) = pausing();
    join(&mut state, &storage, &rx, 1, "Alex");
    run(&mut state, &storage, &rx, 5);
    console(
        &mut state,
        "summon minecraft:cow 0.5 -59.5 0.5 {PersistenceRequired:1b,NoAI:1b,NoGravity:1b}",
    );
    run(&mut state, &storage, &rx, 1);
    leave(&mut state, 1);
    run(&mut state, &storage, &rx, PAUSE + 260);
    assert_eq!(state.world.chunks.loaded_count(), 0);
    let entities = |state: &ServerState| state.block_changes.context.entities.iter().count();
    assert_eq!(entities(&state), 0, "the cow left with its chunk");
    let gate = prepare(&mut state, 1, "Alex");
    assert_eq!(
        gate_answer(&mut state, &storage, &rx, &gate),
        SpawnGate::Ready
    );
    assert_eq!(entities(&state), 1, "the cow is back, once");
}

#[test]
fn a_join_in_another_level_completes_on_a_paused_server() {
    let (mut state, storage, rx) = state_with_levels(three_levels(), &[LevelId::NETHER]);
    Arc::make_mut(&mut state.settings).pause_when_empty_seconds = 1;
    let mut stored = stored_player();
    stored.dimension = Some("minecraft:the_nether".to_owned());
    storage.script_player(uuid_of("Alex"), loaded(stored));
    run(&mut state, &storage, &rx, PAUSE);
    assert_eq!(state.tick_count, 19);
    join_paused(&mut state, &storage, &rx);
    assert_eq!(state.player_level(1), Some(LevelId::NETHER));
}

#[test]
fn a_player_load_that_never_ends_times_out_on_a_paused_server() {
    let (mut state, _storage, rx) = state_full(
        2,
        |tuning| tuning.player_load_timeout_ticks = 3,
        info(),
        |settings| settings.pause_when_empty_seconds = 1,
        test_ports(),
    );
    for _ in 0..PAUSE {
        state.tick(Instant::now());
    }
    let gate = prepare(&mut state, 1, "Alex");
    for _ in 0..5 {
        state.tick(Instant::now());
        deliver(&mut state, &rx);
    }
    assert!(matches!(gate.try_recv(), Ok(SpawnGate::Refused(_))));
    assert!(state.pending.is_empty());
}

#[test]
fn the_pause_saves_the_changed_chunks() {
    let (mut state, storage, rx) = pausing();
    join(&mut state, &storage, &rx, 1, "Alex");
    run(&mut state, &storage, &rx, 5);
    console(&mut state, "setblock 1 -60 1 minecraft:stone");
    leave(&mut state, 1);
    let key = ChunkKey::new(LevelId::OVERWORLD, ChunkPos::new(0, 0));
    assert!(storage.chunk(key).is_none(), "not saved yet");
    run(&mut state, &storage, &rx, PAUSE);
    assert!(storage.chunk(key).is_some(), "saved as the pause began");
}

#[test]
fn console_commands_run_while_paused_and_a_forced_chunk_loads() {
    let (mut state, storage, rx) = paused();
    let game_time = state.game_time();
    console(&mut state, "forceload add 320 320");
    run(&mut state, &storage, &rx, 10);
    assert!(state.world.chunks.is_ready(ChunkPos::new(20, 20)));
    console(&mut state, "save-all");
    assert_still_paused(&state, game_time);
}

#[test]
fn a_sprint_ends_the_pause() {
    let (mut state, storage, rx) = paused();
    console(&mut state, "tick sprint 100");
    run(&mut state, &storage, &rx, 5);
    assert_eq!(state.tick_count, 24);
}

/// The ticks left of the overworld's one portal ticket.
fn portal_left(state: &ServerState) -> Option<i64> {
    state
        .world
        .chunks
        .stored_portal_tickets()
        .first()
        .map(|ticket| ticket.ticks_left)
}

#[test]
fn timed_tickets_wait_while_the_game_is_frozen() {
    let (mut state, storage, rx) = state(2);
    console(&mut state, "tick freeze");
    state.world.chunks.add_portal_ticket(ChunkPos::new(30, 30));
    run(&mut state, &storage, &rx, 5);
    let held = portal_left(&state).expect("the ticket");
    run(&mut state, &storage, &rx, 400);
    assert_eq!(portal_left(&state), Some(held), "frozen: no count-down");
    console(&mut state, "tick step 3");
    run(&mut state, &storage, &rx, 10);
    assert_eq!(portal_left(&state), Some(held - 3), "each step counts");
    console(&mut state, "tick sprint 4");
    for _ in 0..10 {
        state.check_sprint_tick(Instant::now());
        state.tick(Instant::now());
        pump(&mut state, &storage, &rx);
    }
    // The tick that lifts the freeze runs normally before the four that sprint.
    assert_eq!(portal_left(&state), Some(held - 8), "a sprint counts");
    console(&mut state, "tick unfreeze");
    run(&mut state, &storage, &rx, 5);
    assert_eq!(portal_left(&state), Some(held - 13));
}

#[test]
fn timed_tickets_count_down_while_paused_even_frozen() {
    let (mut state, storage, rx) = paused();
    console(&mut state, "tick freeze");
    state.world.chunks.add_portal_ticket(ChunkPos::new(30, 30));
    run(&mut state, &storage, &rx, 400);
    assert_eq!(portal_left(&state), None);
}

/// The autosave at the start of the pause leaves the chunks of a level with saving off
/// (`/save-off`) alone, as the periodic one does.
#[test]
fn the_pause_leaves_the_chunks_alone_while_saving_is_off() {
    let (mut state, storage, rx) = pausing();
    join(&mut state, &storage, &rx, 1, "Alex");
    run(&mut state, &storage, &rx, 5);
    console(&mut state, "save-off");
    console(&mut state, "setblock 1 -60 1 minecraft:stone");
    leave(&mut state, 1);
    run(&mut state, &storage, &rx, PAUSE);
    let key = ChunkKey::new(LevelId::OVERWORLD, ChunkPos::new(0, 0));
    assert!(storage.chunk(key).is_none(), "saving is off");
    assert!(
        storage.player(uuid_of("Alex")).is_some(),
        "the player is saved"
    );
}

/// The block at `x y z` of the overworld.
fn block(state: &ServerState, x: i32, y: i32, z: i32) -> u16 {
    state.block_state_at(BlockPos::new(x, y, z))
}

/// The height of the one entity of the store.
fn height(state: &ServerState) -> f64 {
    let mut entities = state.block_changes.context.entities.iter();
    let entity = entities.next().expect("the item");
    assert!(entities.next().is_none(), "one entity");
    entity.base.pos.y
}

/// What a tick would move stays where it is while a paused server loads a join's chunks: an
/// item in the air, a scheduled block tick (sand over air) and a fluid tick (a water source).
#[test]
fn nothing_moves_while_a_paused_server_prepares_a_join() {
    let (mut state, storage, rx) = paused();
    console(&mut state, "forceload add 320 320");
    run(&mut state, &storage, &rx, 10);
    console(&mut state, "setblock 322 -61 322 minecraft:stone");
    console(&mut state, "setblock 322 -60 322 minecraft:water");
    console(&mut state, "setblock 325 -50 325 minecraft:sand");
    console(
        &mut state,
        "summon minecraft:item 328.5 -50 328.5 {Item:{id:\"minecraft:stone\",count:1}}",
    );
    let sand = block(&state, 325, -50, 325);
    let beside = block(&state, 323, -60, 322);
    run(&mut state, &storage, &rx, 100);
    let gate = prepare(&mut state, 1, "Alex");
    assert_eq!(
        gate_answer(&mut state, &storage, &rx, &gate),
        SpawnGate::Ready
    );
    assert_eq!(state.tick_count, 19, "no tick ran");
    assert_eq!(block(&state, 325, -50, 325), sand, "the sand hangs");
    assert_eq!(block(&state, 323, -60, 322), beside, "the water waits");
    assert_eq!(height(&state), -50.0, "the item hangs");
    finish(&mut state, 1, "Alex");
    run(&mut state, &storage, &rx, 30);
    assert_ne!(block(&state, 325, -50, 325), sand, "the sand fell");
    assert_ne!(block(&state, 323, -60, 322), beside, "the water flowed");
}

/// The ids of what the stored entity slot of chunk `pos` of `level` holds.
fn on_disk(storage: &MemoryStorage, level: LevelId, pos: ChunkPos) -> Vec<String> {
    storage
        .entities(ChunkKey::new(level, pos))
        .map_or_else(Vec::new, |save| {
            save.entities
                .iter()
                .filter_map(|e| e.string("id").map(str::to_owned))
                .collect()
        })
}

const STILL_PIG: &str = "summon minecraft:pig 1000 64 1000 {NoGravity:1b,NoAI:1b}";
const STILL_PIG_CHUNK: ChunkPos = ChunkPos::new(62, 62);

/// A record that appears where nothing loads is written by the paused tick too, also in a
/// level that is otherwise skipped as idle.
#[test]
fn a_paused_server_saves_what_is_summoned_where_nothing_loads() {
    let (mut state, storage, rx) = state_with_levels(three_levels(), &[LevelId::NETHER]);
    Arc::make_mut(&mut state.settings).pause_when_empty_seconds = 1;
    run(&mut state, &storage, &rx, PAUSE);
    assert_eq!(state.tick_count, 19);
    console(&mut state, STILL_PIG);
    console(
        &mut state,
        &format!("execute in minecraft:the_nether run {STILL_PIG}"),
    );
    run(&mut state, &storage, &rx, 5);
    assert_eq!(state.tick_count, 19, "still paused");
    for level in [LevelId::OVERWORLD, LevelId::NETHER] {
        assert_eq!(
            on_disk(&storage, level, STILL_PIG_CHUNK),
            ["minecraft:pig"],
            "{level:?}"
        );
    }
}

/// The save at the start of a pause writes the records of chunks nothing loads before any
/// tick, and leaves them alone while saving is off; a forced save writes them then.
#[test]
fn the_pause_save_writes_strays_unless_saving_is_off() {
    use crate::game::commands::builtin::{save_as_autosave, save_everything};

    for off in [false, true] {
        let (mut state, storage, rx) = state(2);
        run(&mut state, &storage, &rx, 3);
        if off {
            console(&mut state, "save-off");
        }
        console(&mut state, STILL_PIG);
        save_as_autosave(&mut state);
        pump(&mut state, &storage, &rx);
        let written = on_disk(&storage, LevelId::OVERWORLD, STILL_PIG_CHUNK);
        assert_eq!(written.len(), usize::from(!off), "saving off: {off}");
        save_everything(&mut state);
        pump(&mut state, &storage, &rx);
        assert_eq!(
            on_disk(&storage, LevelId::OVERWORLD, STILL_PIG_CHUNK),
            ["minecraft:pig"],
            "saving off: {off}"
        );
    }
}

/// On a running tick the records of an unloaded chunk leave the store with the chunk step
/// itself, before any later phase of the tick can move another record into that chunk.
#[test]
fn a_chunk_step_takes_the_records_of_what_it_unloads() {
    let (mut state, storage, rx) = state(2);
    let pos = ChunkPos::new(20, 20);
    console(&mut state, "forceload add 320 320");
    run(&mut state, &storage, &rx, 10);
    console(
        &mut state,
        "summon minecraft:pig 328.5 64 328.5 {NoGravity:1b,NoAI:1b}",
    );
    run(&mut state, &storage, &rx, 2);
    let held = |state: &ServerState| {
        state
            .block_changes
            .context
            .entities
            .entities_in_chunk(pos)
            .len()
    };
    assert_eq!(held(&state), 1);
    console(&mut state, "forceload remove 320 320");
    for _ in 0..400 {
        state.tick_count += 1;
        state.step_chunks(crate::game::chunks::LifecycleStep::Running);
        if !state.world.chunks.is_ready(pos) {
            break;
        }
    }
    assert!(!state.world.chunks.is_ready(pos), "unloaded");
    assert_eq!(held(&state), 0);
}
