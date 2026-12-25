//! M12: changing level (`player::dimension`) and respawning across levels
//! (`player::respawn`): the packet sequence, the tickets and tracking that follow the player,
//! the queue while players are parked, and the respawn level rules (the nether's anchors, the
//! overworld fallback).

use plank_ports::LevelId;
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play::{
    ClientCommand, ClientCommandAction, PlayerCombatKill, PlayerInfoUpdate, PlayerLoaded,
    PlayerPosition, RemoveEntities, Respawn, Serverbound, SetDefaultSpawnPosition, SystemChat,
    UpdateAttributes,
};
use plank_protocol::packets::play::{OptionalVarInt, SetCamera, SpectatorAction};
use plank_types::{TextComponent, Vec3};

use super::levels::{NETHER_UUID, run, saved_in, state_with_levels, three_levels};
use super::*;
use crate::game::player::{LevelChange, LevelTransition};
use plank_game::living::combat_tracker::CombatEntry;
use plank_game::stat::{StatKey, StatKind};

/// Every packet of type `P` the recorder saw, decoded.
pub(super) fn all<P: plank_protocol::Packet + Decode>(recorder: &Recorder) -> Vec<P> {
    recorder
        .0
        .lock()
        .unwrap()
        .iter()
        .filter_map(|m| match m {
            Outbound::Packet(bytes) if packet_id(bytes) == Some(P::ID) => {
                let mut body: &[u8] = bytes;
                VarInt::decode(&mut body).ok()?;
                plank_protocol::decode_exact::<P>(body).ok()
            }
            _ => None,
        })
        .collect()
}

pub(super) fn clear(recorder: &Recorder) {
    recorder.0.lock().unwrap().clear();
}

/// The index of the first `id` in `ids`.
fn at(ids: &[i32], id: i32) -> usize {
    ids.iter()
        .position(|i| *i == id)
        .unwrap_or_else(|| panic!("packet {id} missing in {ids:?}"))
}

fn send(state: &mut ServerState, connection: ConnectionId, packet: Serverbound) {
    state.handle(Inbound::Packet { connection, packet }, Instant::now());
}

fn respawn(state: &mut ServerState, connection: ConnectionId) {
    send(
        state,
        connection,
        Serverbound::ClientCommand(ClientCommand {
            action: ClientCommandAction::PerformRespawn,
        }),
    );
}

/// `/kill Alex` run in the nether (as Alex's own command would be).
fn kill_in_nether(state: &mut ServerState) {
    state.in_level(LevelId::NETHER, false, |state| {
        state.console_command("kill Alex");
    });
}

fn nether_name() -> plank_types::Identifier {
    plank_types::Identifier::parse("minecraft:the_nether").unwrap()
}

fn overworld_name() -> plank_types::Identifier {
    plank_types::Identifier::parse("minecraft:overworld").unwrap()
}

/// A player moved to the nether gets Paper's sequence (respawn keeping everything,
/// difficulty, the permission level and commands, the position, the chunk centre, the
/// abilities, the level info, the player info), leaves the overworld's tickets and tracking
/// (the other player gets `remove_entities`) and loads the nether's chunks.
#[test]
fn change_level_moves_a_player_to_the_nether() {
    let (mut state, storage, rx) = state_with_levels(three_levels(), &[LevelId::NETHER]);
    storage.script_player(uuid_of("Alex"), saved_in(1));
    storage.script_player(uuid_of("Bea"), saved_in(1));
    let alex = join(&mut state, &storage, &rx, 1, "Alex");
    let bea = join(&mut state, &storage, &rx, 2, "Bea");
    run(&mut state, &storage, &rx, 8);
    let alex_id = state.players[&1].entity_id();
    clear(&alex);
    clear(&bea);
    storage.clear_requests();

    let transition = LevelTransition::new(LevelId::NETHER, Vec3::new(8.5, 70.0, -3.5), 90.0, 10.0);
    assert_eq!(state.change_level(1, transition), LevelChange::Moved);
    assert_eq!(state.player_level(1), Some(LevelId::NETHER));
    assert_eq!(
        state.world.level,
        LevelId::OVERWORLD,
        "back in the overworld"
    );
    assert!(!state.players_parked());

    let packet: Respawn = first(&alex).unwrap();
    assert_eq!(packet.spawn.dimension, nether_name());
    assert_eq!(packet.data_to_keep, 3);
    let position: PlayerPosition = first(&alex).unwrap();
    assert_eq!(
        (
            position.x,
            position.y,
            position.z,
            position.yaw,
            position.pitch
        ),
        (8.5, 70.0, -3.5, 90.0, 10.0)
    );
    assert_eq!(position.relative, 0);
    let ids = alex.packet_ids();
    let order = [
        cb::RESPAWN,
        cb::CHANGE_DIFFICULTY,
        cb::ENTITY_EVENT,
        cb::COMMANDS,
        cb::PLAYER_POSITION,
        cb::SET_CHUNK_CACHE_CENTER,
        cb::PLAYER_ABILITIES,
        cb::INITIALIZE_BORDER,
        cb::SET_DEFAULT_SPAWN_POSITION,
        cb::SET_CHUNK_CACHE_RADIUS,
        cb::GAME_EVENT,
        cb::TICKING_STATE,
        cb::CONTAINER_SET_CONTENT,
        cb::UPDATE_ATTRIBUTES,
        cb::SET_ENTITY_DATA,
        cb::SET_HELD_SLOT,
        cb::POST_EFFECTS,
    ];
    let positions: Vec<usize> = order.iter().map(|id| at(&ids, *id)).collect();
    assert!(
        positions.windows(2).all(|w| w[0] < w[1]),
        "Paper's order: {ids:?}"
    );
    // The overworld player saw Alex leave.
    assert!(
        all::<RemoveEntities>(&bea)
            .iter()
            .any(|p| p.entity_ids.iter().any(|id| id.0 == alex_id))
    );

    // The tickets moved: the nether holds the arrival chunk, the overworld lost Alex's.
    let arrival = ChunkPos::new(0, -1);
    assert!(
        state
            .level_world(LevelId::NETHER)
            .unwrap()
            .chunks
            .state(arrival)
            .is_some()
    );
    run(&mut state, &storage, &rx, 6);
    assert!(storage.requests().iter().any(|r| matches!(
        r,
        plank_ports::testing::Request::LoadChunk(key) if key.level == LevelId::NETHER
    )));
    assert!(alex.packet_ids().contains(&cb::LEVEL_CHUNK_WITH_LIGHT));
    // Players of different levels stay apart.
    let bea_id = state.players[&2].entity_id();
    clear(&alex);
    run(&mut state, &storage, &rx, 4);
    assert!(
        !all::<play::AddEntity>(&alex)
            .iter()
            .any(|p| p.entity_id.0 == bea_id)
    );
}

/// A transition into the player's own level is a plain teleport; one into a level that is
/// not loaded is refused.
#[test]
fn same_level_teleports_and_missing_levels_refuse() {
    let (mut state, storage, rx) = state_with_levels(three_levels(), &[LevelId::NETHER]);
    let alex = join(&mut state, &storage, &rx, 1, "Alex");
    run(&mut state, &storage, &rx, 2);
    clear(&alex);
    let here = LevelTransition::new(LevelId::OVERWORLD, Vec3::new(1.5, -60.0, 1.5), 0.0, 0.0);
    assert_eq!(state.change_level(1, here), LevelChange::SameLevel);
    assert!(!alex.packet_ids().contains(&cb::RESPAWN));
    let position: PlayerPosition = first(&alex).unwrap();
    assert_eq!(position.x, 1.5);
    let end = LevelTransition::new(LevelId::END, Vec3::new(0.0, 64.0, 0.0), 0.0, 0.0);
    assert_eq!(state.change_level(1, end), LevelChange::Refused);
    assert_eq!(state.change_level(9, here), LevelChange::Refused);
    assert_eq!(state.player_level(1), Some(LevelId::OVERWORLD));
}

/// While players are parked (a level's tick or world packet) the change waits, and runs
/// once the level's work is over.
#[test]
fn a_change_while_players_are_parked_is_queued() {
    let (mut state, storage, rx) = state_with_levels(three_levels(), &[LevelId::NETHER]);
    join(&mut state, &storage, &rx, 1, "Alex");
    run(&mut state, &storage, &rx, 2);
    let to_nether = LevelTransition::new(LevelId::NETHER, Vec3::new(0.5, 64.0, 0.5), 0.0, 0.0);
    assert_eq!(state.change_level(1, to_nether), LevelChange::Moved);

    // Now Alex is in the nether: working on the overworld parks him.
    let back = LevelTransition::new(LevelId::OVERWORLD, Vec3::new(0.5, -60.0, 0.5), 0.0, 0.0);
    let outcome = state
        .in_level(LevelId::OVERWORLD, true, |state| {
            assert!(state.players_parked());
            state.change_level(1, back)
        })
        .unwrap();
    assert_eq!(outcome, LevelChange::Queued);
    assert_eq!(state.player_level(1), Some(LevelId::NETHER));
    state.run_queued_level_work();
    assert_eq!(state.player_level(1), Some(LevelId::OVERWORLD));
}

/// Dying in the nether without a respawn point respawns at the overworld spawn: the respawn
/// names the overworld, and the nether's tickets are released.
#[test]
fn death_in_the_nether_respawns_in_the_overworld() {
    let (mut state, storage, rx) = state_with_levels(three_levels(), &[LevelId::NETHER]);
    storage.script_player(uuid_of("Alex"), saved_in(NETHER_UUID));
    let alex = join(&mut state, &storage, &rx, 1, "Alex");
    run(&mut state, &storage, &rx, 4);
    send(&mut state, 1, Serverbound::PlayerLoaded(PlayerLoaded));
    kill_in_nether(&mut state);
    run(&mut state, &storage, &rx, 1);
    assert!(state.players[&1].is_dead());
    clear(&alex);
    respawn(&mut state, 1);
    // M12 SP: the world spawn is not loaded; the respawn waits for the walk's chunks.
    assert!(state.respawn_held(1));
    assert!(first::<Respawn>(&alex).is_none());
    run(&mut state, &storage, &rx, 12);
    assert!(!state.respawn_held(1));
    assert_eq!(state.player_level(1), Some(LevelId::OVERWORLD));
    let packet: Respawn = first(&alex).unwrap();
    assert_eq!(packet.spawn.dimension, overworld_name());
    assert_eq!(packet.data_to_keep, 0);
    // The last death location names the nether.
    let death = packet.spawn.last_death_location.unwrap();
    assert_eq!(death.dimension, nether_name());
    assert!(!state.has_players_in(LevelId::NETHER));
    // Alex's tickets left the nether and start in the overworld.
    assert!(state.world.chunks.state(ChunkPos::new(0, 0)).is_some());
    let pos = state.players[&1].pos();
    assert!(
        pos.x.abs() <= 11.0 && pos.z.abs() <= 11.0,
        "near the spawn: {pos:?}"
    );
}

/// A console `/kill`, `/damage` and an instant `/effect` on a player in the nether run the
/// death there: the drops land in the nether, not in the overworld the console works in.
#[test]
fn console_kill_and_damage_run_in_the_players_level() {
    for command in [
        "kill Alex",
        "damage Alex 1000",
        "effect give Alex minecraft:instant_damage 1 100",
    ] {
        let (mut state, storage, rx) = state_with_levels(three_levels(), &[LevelId::NETHER]);
        storage.script_player(uuid_of("Alex"), saved_in(NETHER_UUID));
        let _alex = join(&mut state, &storage, &rx, 1, "Alex");
        run(&mut state, &storage, &rx, 4);
        send(&mut state, 1, Serverbound::PlayerLoaded(PlayerLoaded));
        state.console_command("gamemode survival Alex");
        state.console_command("give Alex minecraft:stone 10");
        run(&mut state, &storage, &rx, 30);
        state.console_command(command);
        // An instant effect acts on the next tick.
        run(&mut state, &storage, &rx, 2);
        assert!(state.players[&1].is_dead(), "{command}");
        assert_eq!(state.world.level, LevelId::OVERWORLD);
        assert_eq!(state.item_count(), 0, "{command}: nothing in the overworld");
        let in_nether = state.in_level(LevelId::NETHER, false, |state| state.item_count());
        assert_eq!(in_nether, Some(1), "{command}: the drop is in the nether");
    }
}

/// With `gamemode=adventure` as the default game mode, a death respawn at the world spawn
/// does not walk `respawn_radius` around it: the player lands on the spawn column itself
/// (`fixupSpawnHeight`), exactly at its centre.
#[test]
fn adventure_default_respawns_on_the_spawn_column() {
    use plank_types::GameMode;

    let (mut state, storage, rx) = state_with_levels(three_levels(), &[LevelId::NETHER]);
    Arc::make_mut(&mut state.settings).game_mode = GameMode::Adventure;
    storage.script_player(uuid_of("Alex"), saved_in(NETHER_UUID));
    let alex = join(&mut state, &storage, &rx, 1, "Alex");
    run(&mut state, &storage, &rx, 4);
    send(&mut state, 1, Serverbound::PlayerLoaded(PlayerLoaded));
    kill_in_nether(&mut state);
    run(&mut state, &storage, &rx, 1);
    assert!(state.players[&1].is_dead());
    clear(&alex);
    respawn(&mut state, 1);
    run(&mut state, &storage, &rx, 12);
    assert!(!state.respawn_held(1));
    assert!(!state.players[&1].is_dead());
    assert_eq!(state.player_level(1), Some(LevelId::OVERWORLD));
    let pos = state.players[&1].pos();
    // The spawn column itself, fixed up: down through the empty column to the floor.
    assert_eq!(
        pos,
        Vec3::new(0.5, -63.0, 0.5),
        "adventure default: no radius walk, fixup at the spawn column: {pos:?}"
    );
}

/// A spectator default game mode skips the walk too, but only since 26.4: there the
/// respawn is the spawn block's bottom centre at once (no chunks waited for); on 26.3 the
/// walk still runs and the respawn waits for its chunks.
#[test]
fn spectator_default_skips_the_walk_only_on_26_4() {
    use plank_types::GameMode;

    for (version, held) in [
        (plank_data::GameVersion::V26_3, true),
        (plank_data::GameVersion::V26_4, false),
    ] {
        plank_data::game_data::with_version(version, || {
            let (mut state, storage, rx) = state_with_levels(three_levels(), &[LevelId::NETHER]);
            Arc::make_mut(&mut state.settings).game_mode = GameMode::Spectator;
            storage.script_player(uuid_of("Alex"), saved_in(NETHER_UUID));
            let alex = join(&mut state, &storage, &rx, 1, "Alex");
            run(&mut state, &storage, &rx, 4);
            send(&mut state, 1, Serverbound::PlayerLoaded(PlayerLoaded));
            kill_in_nether(&mut state);
            run(&mut state, &storage, &rx, 1);
            assert!(state.players[&1].is_dead(), "{version}");
            clear(&alex);
            respawn(&mut state, 1);
            assert_eq!(state.respawn_held(1), held, "{version}");
            run(&mut state, &storage, &rx, 12);
            assert!(!state.respawn_held(1), "{version}");
            assert!(!state.players[&1].is_dead(), "{version}");
            assert_eq!(state.player_level(1), Some(LevelId::OVERWORLD), "{version}");
            if !held {
                let pos = state.players[&1].pos();
                assert_eq!(
                    pos,
                    Vec3::new(0.5, -60.0, 0.5),
                    "{version}: the spawn block's bottom centre, unfixed: {pos:?}"
                );
            }
        });
    }
}

/// On a hardcore world the respawn turns the player into a spectator, and that change
/// reaches every player's tab list (`UPDATE_GAME_MODE`), like `/gamemode` does.
#[test]
fn hardcore_respawn_broadcasts_the_spectator_game_mode() {
    use plank_types::GameMode;

    let mut world = info();
    world.hardcore = true;
    let (mut state, storage, rx) = state_with(2, |_| {}, world);
    let alex = join(&mut state, &storage, &rx, 1, "Alex");
    let bravo = join(&mut state, &storage, &rx, 2, "Bravo");
    run(&mut state, &storage, &rx, 4);
    send(&mut state, 1, Serverbound::PlayerLoaded(PlayerLoaded));
    send(&mut state, 2, Serverbound::PlayerLoaded(PlayerLoaded));
    state.console_command("kill Alex");
    run(&mut state, &storage, &rx, 2);
    assert!(state.players[&1].is_dead());
    clear(&alex);
    clear(&bravo);
    respawn(&mut state, 1);
    run(&mut state, &storage, &rx, 12);
    assert!(!state.players[&1].is_dead());
    assert_eq!(state.players[&1].game_mode(), GameMode::Spectator);
    let updates = all::<PlayerInfoUpdate>(&bravo);
    assert!(
        updates.iter().any(|update| {
            update.actions
                == 1 << plank_protocol::packets::play::player_info_action::UPDATE_GAME_MODE
                && update.entries[0].game_mode == i32::from(GameMode::Spectator.id())
        }),
        "Bravo's tab list never learned Alex is a spectator: {updates:?}"
    );
}

/// The sleep-status overlays sent to `recorder` so far, as `(key, overlay)`.
fn sleep_overlays(recorder: &Recorder) -> Vec<(String, bool)> {
    use plank_types::text::Content;

    all::<SystemChat>(recorder)
        .into_iter()
        .filter_map(|chat| match chat.content.content {
            Content::Translatable { key, .. } if key.starts_with("sleep.") => {
                Some((key, chat.overlay))
            }
            _ => None,
        })
        .collect()
}

/// Alex in bed at night with Bravo awake beside the spawn, sleeping counted 1 of 2.
fn alex_sleeping(
    state: &mut ServerState,
    storage: &MemoryStorage,
    rx: &Channel,
) -> (Recorder, Recorder) {
    use plank_game::world::BlockWorld;
    use plank_game::world::flags::UpdateFlags;

    let alex = join(state, storage, rx, 1, "Alex");
    let bravo = join(state, storage, rx, 2, "Bravo");
    state.tick(Instant::now());
    pump(state, storage, rx);
    state.tick(Instant::now());
    let spawn = state.players.get(&1).unwrap().pos();
    walk(state, 1, spawn.x, spawn.y, spawn.z);
    let _ = state
        .world
        .level_state
        .set_clock_total_ticks("minecraft:overworld", 18_000);
    state.tick(Instant::now());
    let feet = state.players.get(&1).unwrap().pos();
    #[allow(clippy::cast_possible_truncation, reason = "test coordinates")]
    let (x, y, z) = (
        feet.x.floor() as i32,
        feet.y.floor() as i32,
        feet.z.floor() as i32,
    );
    let bed = plank_data::blocks::block("minecraft:red_bed").unwrap();
    for (pos, part) in [
        (BlockPos::new(x, y, z), "foot"),
        (BlockPos::new(x, y, z + 1), "head"),
    ] {
        assert!(
            state.level_blocks().set_block_default(
                pos,
                bed.state_with(&[("facing", "south"), ("part", part)])
                    .unwrap(),
                UpdateFlags::ALL,
            )
        );
    }
    state.handle(
        Inbound::Packet {
            connection: 1,
            packet: Serverbound::UseItemOn(plank_protocol::packets::play::UseItemOn {
                hand: plank_protocol::packets::play::InteractionHand::MainHand,
                hit: plank_protocol::types::BlockHitResult {
                    pos: BlockPos::new(x, y, z),
                    face: 1,
                    cursor: [0.5, 0.5, 0.5],
                    inside: false,
                    world_border_hit: false,
                },
                sequence: VarInt(0),
            }),
        },
        Instant::now(),
    );
    assert!(state.players.get(&1).unwrap().sleeping().is_some());
    (alex, bravo)
}

/// Paper's sleep announcement: the last sleeper getting up says nothing (no sleeper is
/// left to announce), while the sleep starting itself reports the count.
#[test]
fn the_last_sleeper_leaving_sends_no_sleep_status() {
    let (mut state, storage, rx) = state(2);
    let (alex, bravo) = alex_sleeping(&mut state, &storage, &rx);
    assert_eq!(
        sleep_overlays(&bravo),
        [("sleep.players_sleeping".to_owned(), true)],
        "starting to sleep announces the count"
    );
    clear(&alex);
    clear(&bravo);
    let id = state.players.get(&1).unwrap().entity_id();
    send(
        &mut state,
        1,
        Serverbound::PlayerCommand(plank_protocol::packets::play::PlayerCommand {
            entity_id: VarInt(id),
            action: VarInt(plank_protocol::packets::play::player_command_action::STOP_SLEEPING),
            data: VarInt(0),
        }),
    );
    assert!(state.players.get(&1).unwrap().sleeping().is_none());
    assert!(
        sleep_overlays(&bravo).is_empty(),
        "no 0/N overlay when the last sleeper gets up: {:?}",
        sleep_overlays(&bravo)
    );
    assert!(sleep_overlays(&alex).is_empty());
}

/// A player joining the level while another sleeps refreshes the count overlay
/// (`onTrackingStart` updates the sleeping player list).
#[test]
fn a_join_while_someone_sleeps_updates_the_sleep_status() {
    let (mut state, storage, rx) = state(2);
    let (alex, bravo) = alex_sleeping(&mut state, &storage, &rx);
    clear(&alex);
    clear(&bravo);
    let charlie = join(&mut state, &storage, &rx, 3, "Charlie");
    assert_eq!(
        sleep_overlays(&bravo),
        [("sleep.players_sleeping".to_owned(), true)],
        "the join re-announces the count to the level"
    );
    assert_eq!(
        sleep_overlays(&alex),
        [("sleep.players_sleeping".to_owned(), true)]
    );
    assert!(
        !sleep_overlays(&charlie).is_empty(),
        "the newcomer sees the status too"
    );
}

/// Paper's `/difficulty` is per level: the overworld's change leaves the nether at its
/// own difficulty, and the nether's command compares against and sets only the nether's.
#[test]
fn difficulty_is_per_level_like_paper() {
    use plank_types::Difficulty;

    let mut world = three_levels();
    for data in &mut world.levels {
        if data.level == LevelId::NETHER {
            data.difficulty = Difficulty::Peaceful;
        }
    }
    let (mut state, _storage, _rx) = state_with_levels(world, &[LevelId::NETHER]);
    let nether = |state: &mut ServerState| {
        state
            .in_level(LevelId::NETHER, false, |state| state.difficulty())
            .unwrap()
    };
    assert_eq!(state.difficulty(), Difficulty::Easy);
    assert_eq!(nether(&mut state), Difficulty::Peaceful);
    state.console_command("difficulty hard");
    assert_eq!(state.difficulty(), Difficulty::Hard);
    assert_eq!(
        nether(&mut state),
        Difficulty::Peaceful,
        "a difficulty set in the overworld does not reach the nether"
    );
    state.console_command("execute in minecraft:the_nether run difficulty easy");
    assert_eq!(nether(&mut state), Difficulty::Easy);
    assert_eq!(
        state.difficulty(),
        Difficulty::Hard,
        "a difficulty set in the nether does not reach the overworld"
    );
}

/// A charged anchor in the nether is the respawn point there: one charge used, the
/// deplete sound, and the player stays in the nether; a point in the nether whose block is
/// gone sends the player to the overworld with `game_event` 0 and forgets the point.
#[test]
fn anchors_in_the_nether_hold_the_respawn() {
    use plank_game::blocks::families::state::get_int;
    use plank_game::living::respawn::RespawnConfig;
    use plank_game::world::BlockWorld;
    use plank_game::world::flags::UpdateFlags;

    let (mut state, storage, rx) = state_with_levels(three_levels(), &[LevelId::NETHER]);
    storage.script_player(uuid_of("Alex"), saved_in(NETHER_UUID));
    let alex = join(&mut state, &storage, &rx, 1, "Alex");
    run(&mut state, &storage, &rx, 6);
    send(&mut state, 1, Serverbound::PlayerLoaded(PlayerLoaded));
    let anchor_pos = BlockPos::new(4, 64, 4);
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    let anchor = plank_data::blocks::block("minecraft:respawn_anchor")
        .unwrap()
        .state_with(&[("charges", "2")])
        .unwrap();
    state.in_level(LevelId::NETHER, true, |state| {
        let mut world = state.level_blocks();
        for x in 2..7 {
            for z in 2..7 {
                world.set_block_default(BlockPos::new(x, 63, z), stone, UpdateFlags::ALL);
            }
        }
        world.set_block_default(anchor_pos, anchor, UpdateFlags::ALL);
    });
    state
        .players
        .get_mut(&1)
        .unwrap()
        .living_mut()
        .respawn
        .set_config_in(
            "minecraft:the_nether",
            Some(RespawnConfig {
                pos: anchor_pos,
                yaw: 0.0,
                pitch: 0.0,
                forced: false,
            }),
        );
    kill_in_nether(&mut state);
    run(&mut state, &storage, &rx, 1);
    clear(&alex);
    respawn(&mut state, 1);
    assert_eq!(state.player_level(1), Some(LevelId::NETHER));
    let packet: Respawn = first(&alex).unwrap();
    assert_eq!(packet.spawn.dimension, nether_name());
    let charges = state
        .in_level(LevelId::NETHER, true, |state| {
            state.level_blocks().state(anchor_pos)
        })
        .unwrap();
    assert_eq!(get_int(charges, "charges"), Some(1));
    assert!(alex.packet_ids().contains(&cb::SOUND));
    let pos = state.players[&1].pos();
    assert!((pos.y - 64.0).abs() < 1e-9, "beside the anchor: {pos:?}");

    // The anchor is gone: the overworld spawn, `game_event` 0, and the point is forgotten.
    state.in_level(LevelId::NETHER, true, |state| {
        let mut world = state.level_blocks();
        world.set_block_default(anchor_pos, 0, UpdateFlags::ALL);
    });
    run(&mut state, &storage, &rx, 1);
    send(&mut state, 1, Serverbound::PlayerLoaded(PlayerLoaded));
    // The player keeps its hurt window over the respawn: `/kill` waits it out.
    run(&mut state, &storage, &rx, 20);
    kill_in_nether(&mut state);
    run(&mut state, &storage, &rx, 1);
    clear(&alex);
    respawn(&mut state, 1);
    run(&mut state, &storage, &rx, 12);
    assert_eq!(state.player_level(1), Some(LevelId::OVERWORLD));
    let event: play::GameEvent = first(&alex).unwrap();
    assert_eq!(event.event, 0);
    assert!(state.players[&1].living().respawn.config.is_none());
}

/// `restoreFrom` copies the nether entry position: a death and respawn (here at a forced
/// point in the nether) keeps the overworld position where the nether was entered.
#[test]
fn a_respawn_keeps_the_nether_entry_position() {
    use plank_game::living::respawn::RespawnConfig;

    let (mut state, storage, rx) = state_with_levels(three_levels(), &[LevelId::NETHER]);
    storage.script_player(uuid_of("Alex"), saved_in(NETHER_UUID));
    let _alex = join(&mut state, &storage, &rx, 1, "Alex");
    run(&mut state, &storage, &rx, 6);
    send(&mut state, 1, Serverbound::PlayerLoaded(PlayerLoaded));
    let entered = Vec3::new(100.5, 64.0, 200.5);
    {
        let player = state.players.get_mut(&1).unwrap();
        player.living_mut().entered_nether_position = Some(entered);
        player.living_mut().respawn.set_config_in(
            "minecraft:the_nether",
            Some(RespawnConfig {
                pos: BlockPos::new(0, 64, 0),
                yaw: 0.0,
                pitch: 0.0,
                forced: true,
            }),
        );
    }
    kill_in_nether(&mut state);
    run(&mut state, &storage, &rx, 1);
    respawn(&mut state, 1);
    run(&mut state, &storage, &rx, 12);
    assert_eq!(state.player_level(1), Some(LevelId::NETHER));
    assert_eq!(
        state.players[&1].living().entered_nether_position,
        Some(entered)
    );
}

/// Paper's `PlayerList.respawn` calls `triggerDimensionChangeTriggers(level)` when the
/// respawn level differs from the death level. The argument is the destination level and
/// the player is already in it, so the `changed_dimension` trigger fires with the
/// destination on both sides, and a destination that is not the nether clears the nether
/// entry position without firing the travel trigger.
#[test]
fn a_cross_dimension_respawn_fires_the_dimension_change_triggers() {
    use plank_game::advancement::AdvancementManager;
    use plank_game::living::respawn::RespawnConfig;

    let (mut state, storage, rx) = state_with_levels(three_levels(), &[LevelId::NETHER]);
    let _alex = join(&mut state, &storage, &rx, 1, "Alex");
    run(&mut state, &storage, &rx, 6);
    send(&mut state, 1, Serverbound::PlayerLoaded(PlayerLoaded));
    let manager = AdvancementManager::vanilla();
    // Dying in the overworld with a forced point in the nether respawns there.
    {
        let player = state.players.get_mut(&1).unwrap();
        player.living_mut().respawn.set_config_in(
            "minecraft:the_nether",
            Some(RespawnConfig {
                pos: BlockPos::new(0, 64, 0),
                yaw: 0.0,
                pitch: 0.0,
                forced: true,
            }),
        );
    }
    state.console_command("kill Alex");
    run(&mut state, &storage, &rx, 1);
    respawn(&mut state, 1);
    run(&mut state, &storage, &rx, 12);
    assert_eq!(state.player_level(1), Some(LevelId::NETHER));
    let enter = manager.by_id("minecraft:story/enter_the_nether").unwrap();
    assert!(
        state.players[&1].advancements().is_done(enter),
        "the respawn fired changed_dimension into the nether"
    );

    // Back to the overworld: the entry position is cleared, and with the destination as
    // both keys no nether travel fires (the far entry would meet its distance).
    let entered = Vec3::new(100_000.5, 64.0, 0.5);
    {
        let player = state.players.get_mut(&1).unwrap();
        player.living_mut().entered_nether_position = Some(entered);
        player.living_mut().respawn.set_config_in(
            "minecraft:overworld",
            Some(RespawnConfig {
                pos: BlockPos::new(0, -60, 0),
                yaw: 0.0,
                pitch: 0.0,
                forced: true,
            }),
        );
    }
    send(&mut state, 1, Serverbound::PlayerLoaded(PlayerLoaded));
    run(&mut state, &storage, &rx, 1);
    kill_in_nether(&mut state);
    run(&mut state, &storage, &rx, 1);
    respawn(&mut state, 1);
    run(&mut state, &storage, &rx, 12);
    assert_eq!(state.player_level(1), Some(LevelId::OVERWORLD));
    assert_eq!(state.players[&1].living().entered_nether_position, None);
    let fast = manager.by_id("minecraft:nether/fast_travel").unwrap();
    assert!(!state.players[&1].advancements().is_done(fast));
}

/// Cross-level `/tp` (C2's seam): `execute in` the nether moves the player there, and back;
/// `/spawnpoint` run in the nether stores a nether point.
#[test]
fn commands_move_players_across_levels() {
    let (mut state, storage, rx) = state_with_levels(three_levels(), &[LevelId::NETHER]);
    let alex = join(&mut state, &storage, &rx, 1, "Alex");
    run(&mut state, &storage, &rx, 2);
    clear(&alex);
    state.console_command("execute in minecraft:the_nether run tp Alex 0.5 64 0.5");
    assert_eq!(state.player_level(1), Some(LevelId::NETHER));
    let packet: Respawn = first(&alex).unwrap();
    assert_eq!(packet.spawn.dimension, nether_name());
    state.console_command("execute in minecraft:the_nether run spawnpoint Alex 1 64 1");
    let respawn = &state.players[&1].living().respawn;
    assert_eq!(respawn.config_dimension(), "minecraft:the_nether");
    state.console_command("execute in minecraft:overworld run tp Alex 0.5 -60 0.5");
    assert_eq!(state.player_level(1), Some(LevelId::OVERWORLD));
}

/// `/tp` of a non-player entity across dimensions (official 26.3 and 26.4
/// `TeleportCommand.performTeleport` → `Entity.teleportCrossDimension`): a tagged cow in
/// the overworld moves into the nether at the absolute destination, and is gone from the
/// overworld's store.
#[test]
fn tp_moves_a_non_player_across_levels() {
    let (mut state, storage, rx) = state_with_levels(three_levels(), &[LevelId::NETHER]);
    let _alex = join(&mut state, &storage, &rx, 1, "Alex");
    run(&mut state, &storage, &rx, 2);
    state.console_command("summon minecraft:cow 0.5 -59.5 0.5 {Tags:[\"transfer_test\"]}");
    let cows = |state: &mut ServerState, level: LevelId| {
        state
            .in_level(level, false, |state| {
                state
                    .block_changes
                    .context
                    .entities
                    .iter()
                    .filter(|e| {
                        plank_game::entity::types::type_name(e.base.type_id)
                            == Some("minecraft:cow")
                    })
                    .map(|e| e.base.pos)
                    .collect::<Vec<Vec3>>()
            })
            .unwrap_or_default()
    };
    assert_eq!(cows(&mut state, LevelId::OVERWORLD).len(), 1);
    state.console_command(
        "execute as @e[type=minecraft:cow,tag=transfer_test,limit=1] \
         in minecraft:the_nether run tp @s 0.0 80.0 0.0",
    );
    assert!(
        cows(&mut state, LevelId::OVERWORLD).is_empty(),
        "the cow left the overworld"
    );
    assert_eq!(
        cows(&mut state, LevelId::NETHER),
        [Vec3::new(0.0, 80.0, 0.0)]
    );
}

/// `/spreadplayers` sends every target to the level the command runs in (official 26.3 and
/// 26.4 `SpreadPlayersCommand.setPlayerPositions`: `entity.teleportTo(level, ...)` for
/// players and non-players alike): a cow and a player in the nether are spread by a
/// command run in the overworld and end up in the overworld at the chosen spot.
#[test]
fn spreadplayers_moves_targets_into_the_source_level() {
    let (mut state, storage, rx) = state_with_levels(three_levels(), &[LevelId::NETHER]);
    let _alex = join(&mut state, &storage, &rx, 1, "Alex");
    run(&mut state, &storage, &rx, 2);
    // Safe ground in the overworld for the spread search.
    state.console_command("fill -8 -61 -8 8 -61 8 minecraft:stone");
    state.console_command("execute in minecraft:the_nether run summon minecraft:cow 0.5 63.5 0.5");
    let transition = LevelTransition::new(LevelId::NETHER, Vec3::new(0.5, 64.0, 0.5), 0.0, 0.0);
    assert_eq!(state.change_level(1, transition), LevelChange::Moved);
    let cows = |state: &mut ServerState, level: LevelId| {
        state
            .in_level(level, false, |state| {
                state
                    .block_changes
                    .context
                    .entities
                    .iter()
                    .filter(|e| {
                        plank_game::entity::types::type_name(e.base.type_id)
                            == Some("minecraft:cow")
                    })
                    .map(|e| e.base.pos)
                    .collect::<Vec<Vec3>>()
            })
            .unwrap_or_default()
    };
    assert_eq!(cows(&mut state, LevelId::NETHER).len(), 1);
    state.console_command("spreadplayers 0 0 1 10 false @e");
    let spread = cows(&mut state, LevelId::OVERWORLD);
    assert_eq!(spread.len(), 1, "the cow is in the overworld: {spread:?}");
    assert!(
        cows(&mut state, LevelId::NETHER).is_empty(),
        "the cow left the nether"
    );
    let cow = spread[0];
    assert_eq!(cow.y, -60.0, "standing on the overworld floor: {cow:?}");
    assert!(cow.x.abs() <= 10.0 && cow.z.abs() <= 10.0, "{cow:?}");
    assert_eq!(
        state.player_level(1),
        Some(LevelId::OVERWORLD),
        "the player followed"
    );
}

/// A cross-level `/tp` that selects a vehicle and its passenger goes on after the
/// vehicle's move recreates the passenger (official `Entity.teleport` returns null for a
/// removed entity and `performTeleport` skips it silently).
#[test]
fn tp_across_levels_skips_a_target_its_vehicle_already_moved() {
    let (mut state, storage, rx) = state_with_levels(three_levels(), &[LevelId::NETHER]);
    let _alex = join(&mut state, &storage, &rx, 1, "Alex");
    run(&mut state, &storage, &rx, 2);
    state.console_command(
        "summon minecraft:minecart 0.5 -59.5 0.5 {Passengers:[{id:\"minecraft:pig\"}]}",
    );
    state.console_command("summon minecraft:cow 2.5 -59.5 2.5");
    let count = |state: &mut ServerState, level: LevelId| {
        state
            .in_level(level, false, |state| {
                state.block_changes.context.entities.iter().count()
            })
            .unwrap_or_default()
    };
    assert_eq!(count(&mut state, LevelId::OVERWORLD), 3);
    state.console_command("execute in minecraft:the_nether run tp @e[type=!player] 0 80 0");
    assert_eq!(
        count(&mut state, LevelId::NETHER),
        3,
        "every target moved, the recreated passenger included"
    );
    assert_eq!(count(&mut state, LevelId::OVERWORLD), 0);
}

/// A cross-level `/tp` with `~` on Y keeps the entity's vertical motion and on-ground
/// state on the copy: official `performTeleport`'s tail runs on the removed original.
#[test]
fn tp_across_levels_keeps_the_copys_vertical_motion() {
    let (mut state, storage, rx) = state_with_levels(three_levels(), &[LevelId::NETHER]);
    let _alex = join(&mut state, &storage, &rx, 1, "Alex");
    run(&mut state, &storage, &rx, 2);
    state.console_command("summon minecraft:cow 0.5 -59.5 0.5 {Motion:[0.0,0.5,0.0],OnGround:0b}");
    state
        .console_command("execute in minecraft:the_nether run tp @e[type=minecraft:cow] 0.5 ~ 0.5");
    let moved = state
        .in_level(LevelId::NETHER, false, |state| {
            state.block_changes.context.entities.iter().find_map(|e| {
                (plank_game::entity::types::type_name(e.base.type_id) == Some("minecraft:cow"))
                    .then_some((e.base.motion.y, e.base.on_ground))
            })
        })
        .flatten()
        .expect("the cow is in the nether");
    assert_eq!(moved.0, 0.5, "the copy keeps its vertical motion");
    assert!(!moved.1, "the copy keeps its on-ground state");
}

/// `/give` drops what does not fit at a player in the nether, in the nether.
#[test]
fn console_give_overflow_drops_in_the_players_level() {
    let (mut state, storage, rx) = state_with_levels(three_levels(), &[LevelId::NETHER]);
    storage.script_player(uuid_of("Alex"), saved_in(NETHER_UUID));
    let _alex = join(&mut state, &storage, &rx, 1, "Alex");
    run(&mut state, &storage, &rx, 4);
    state.console_command("gamemode survival Alex");
    state.console_command("give Alex minecraft:stone 2400");
    run(&mut state, &storage, &rx, 1);
    assert_eq!(state.item_count(), 0, "nothing in the overworld");
    let in_nether = state.in_level(LevelId::NETHER, false, |state| state.item_count());
    assert!(
        in_nether.is_some_and(|n| n > 0),
        "the overflow is in the nether"
    );
}

/// With the world spawn in the nether, RCON commands still run in the overworld while the
/// console's run in the nether, both at the corner of the spawn block. A `/setworldspawn`
/// over RCON therefore moves the world spawn back to the overworld.
#[test]
fn rcon_stays_in_the_overworld_when_the_world_spawn_is_in_the_nether() {
    let (mut state, _storage, _rx) = state_with_levels(three_levels(), &[LevelId::NETHER]);
    state.console_command("execute in minecraft:the_nether run setworldspawn 40 70 40");
    let corner = Vec3::new(40.0, 70.0, 40.0);
    let console = state.console_source();
    assert_eq!((console.level, console.pos), (LevelId::NETHER, corner));
    let rcon = state.rcon_source(1);
    assert_eq!((rcon.level, rcon.pos), (LevelId::OVERWORLD, corner));

    let (reply, _answer) = flume::bounded(1);
    state.rcon_command(1, "setworldspawn 8 80 8", reply);
    assert_eq!(state.spawn_level(), LevelId::OVERWORLD);
}

/// `/setworldspawn` in the nether stores the spawn there: only the nether's players get the
/// packet (Paper), joining players and the console follow it, and a player who dies
/// respawns at it in the nether.
#[test]
fn a_world_spawn_in_the_nether_moves_respawns_and_joins() {
    let (mut state, storage, rx) = state_with_levels(three_levels(), &[LevelId::NETHER]);
    storage.script_player(uuid_of("Bea"), saved_in(NETHER_UUID));
    let alex = join(&mut state, &storage, &rx, 1, "Alex");
    let bea = join(&mut state, &storage, &rx, 2, "Bea");
    run(&mut state, &storage, &rx, 6);
    send(&mut state, 1, Serverbound::PlayerLoaded(PlayerLoaded));
    send(&mut state, 2, Serverbound::PlayerLoaded(PlayerLoaded));
    clear(&alex);
    clear(&bea);
    state.console_command("execute in minecraft:the_nether run setworldspawn 40 70 40");
    assert!(all::<SetDefaultSpawnPosition>(&alex).is_empty());
    let packets = all::<SetDefaultSpawnPosition>(&bea);
    assert_eq!(packets.len(), 1);
    assert_eq!(packets[0].dimension, nether_name());
    assert_eq!(packets[0].pos, BlockPos::new(40, 70, 40));
    assert_eq!(state.spawn_level(), LevelId::NETHER);
    assert_eq!(state.console_source().level, LevelId::NETHER);

    // Alex dies in the overworld with no respawn point: he comes back in the nether.
    state.console_command("gamemode survival Alex");
    run(&mut state, &storage, &rx, 30);
    state.console_command("kill Alex");
    clear(&alex);
    respawn(&mut state, 1);
    assert_eq!(state.player_level(1), Some(LevelId::NETHER));
    let spawn: SetDefaultSpawnPosition = first(&alex).unwrap();
    assert_eq!(spawn.dimension, nether_name());
    let pos = state.players[&1].pos();
    assert!(
        (pos.x - 40.5).abs() <= 11.0 && (pos.z - 40.5).abs() <= 11.0,
        "{pos:?}"
    );

    // A player joining without data starts there too.
    let cara = join(&mut state, &storage, &rx, 3, "Cara");
    run(&mut state, &storage, &rx, 6);
    assert_eq!(state.player_level(3), Some(LevelId::NETHER));
    let spawn: SetDefaultSpawnPosition = first(&cara).unwrap();
    assert_eq!(spawn.dimension, nether_name());
}

/// The `max_health` instance goes to the viewers with the death that creates it (Paper's death
/// event), not with the next death nor when something created it before.
#[test]
fn a_death_syncs_max_health_only_when_it_creates_the_instance() {
    let (mut state, storage, rx) = state_with_levels(three_levels(), &[]);
    let _alex = join(&mut state, &storage, &rx, 1, "Alex");
    let bea = join(&mut state, &storage, &rx, 2, "Bea");
    run(&mut state, &storage, &rx, 8);
    let alex_id = state.players[&1].entity_id();
    let max_health = plank_data::registry::static_registry("minecraft:attribute")
        .and_then(|registry| registry.id_of("minecraft:max_health"))
        .unwrap();
    let mut deaths = Vec::new();
    for _ in 0..2 {
        send(&mut state, 1, Serverbound::PlayerLoaded(PlayerLoaded));
        clear(&bea);
        state.console_command("kill Alex");
        run(&mut state, &storage, &rx, 3);
        assert!(state.players[&1].is_dead());
        deaths.push(
            all::<UpdateAttributes>(&bea)
                .iter()
                .filter(|packet| packet.entity_id.0 == alex_id)
                .flat_map(|packet| &packet.attributes)
                .filter(|a| u32::try_from(a.attribute.0) == Ok(max_health))
                .count(),
        );
        respawn(&mut state, 1);
        run(&mut state, &storage, &rx, 12);
    }
    assert_eq!(deaths, [1, 0]);
}

/// A command block in the nether runs with the nether as its source level, not the
/// overworld the world spawn is in: `execute if dimension` reads the source level, so
/// only a nether block passes the nether check (vanilla's `createCommandSourceStack`
/// hands the block's own level to the source).
#[test]
fn a_nether_command_block_uses_the_nether_as_its_source_level() {
    use plank_game::world::BlockWorld as _;
    use plank_game::world::flags::UpdateFlags;
    use plank_nbt::Tag;

    let (mut state, storage, rx) = state_with_levels(three_levels(), &[LevelId::NETHER]);
    storage.script_player(uuid_of("Alex"), saved_in(1));
    let _alex = join(&mut state, &storage, &rx, 1, "Alex");
    run(&mut state, &storage, &rx, 8);
    let transition = LevelTransition::new(LevelId::NETHER, Vec3::new(8.5, 70.0, -3.5), 90.0, 10.0);
    assert_eq!(state.change_level(1, transition), LevelChange::Moved);
    run(&mut state, &storage, &rx, 8);

    let block = BlockPos::new(8, 64, -3);
    let marker = BlockPos::new(9, 64, -3);
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    state.in_level(LevelId::NETHER, false, |state| {
        let mut world = state.level_blocks();
        let impulse = plank_data::blocks::block("minecraft:command_block")
            .unwrap()
            .state_with(&[("facing", "east"), ("conditional", "false")])
            .unwrap();
        assert!(world.set_block_default(block, impulse, UpdateFlags::ALL));
        world.block_entity_mut(block).unwrap().nbt.insert(
            "Command",
            Tag::String(
                "execute if dimension minecraft:the_nether run setblock 9 64 -3 minecraft:stone"
                    .into(),
            ),
        );
        let power = plank_data::blocks::default_state("minecraft:redstone_block").unwrap();
        assert!(world.set_block_default(BlockPos::new(8, 65, -3), power, UpdateFlags::ALL));
    });
    run(&mut state, &storage, &rx, 4);
    let seen = state.in_level(LevelId::NETHER, false, |state| {
        state.level_blocks().state(marker)
    });
    assert_eq!(
        seen,
        Some(stone),
        "the nether block's command ran in the nether"
    );
}

/// Alex and Bea (2) joined in the overworld: the state, Alex's packets and Bea's entity id.
fn alex_and_bea() -> (ServerState, Recorder, i32) {
    let (mut state, storage, rx) = state_with_levels(three_levels(), &[LevelId::NETHER]);
    storage.script_player(uuid_of("Alex"), saved_in(1));
    storage.script_player(uuid_of("Bea"), saved_in(1));
    let alex = join(&mut state, &storage, &rx, 1, "Alex");
    let _bea = join(&mut state, &storage, &rx, 2, "Bea");
    run(&mut state, &storage, &rx, 8);
    let bea = state.players[&2].entity_id();
    (state, alex, bea)
}

fn overworld_zombie(state: &mut ServerState) -> i32 {
    let at = state.players[&1].pos();
    let (mut world, _players) = state.entity_phase_parts();
    let type_id = plank_game::entity::types::type_id("minecraft:zombie").unwrap();
    let entity = plank_game::entity::mob::spawn::create(&mut world, type_id, at);
    plank_game::entity::mob::spawn::add_mob(
        &mut world,
        entity,
        plank_game::hooks::SpawnReason::Command,
    )
    .unwrap()
}

/// Alex remembers `player` and `mob` as hurting it just now, then burns to death in lava the
/// way a level tick runs it: with the other levels' players set aside.
fn die_remembering(
    state: &mut ServerState,
    player: Option<i32>,
    mob: Option<plank_game::entity::EntityRef>,
) {
    let level = state.players[&1].level();
    // Each level counts its own game time: stamp the memories on the one Alex dies in.
    let time = state.level_state(level).expect("Alex's level").game_time();
    let living = state.players.get_mut(&1).expect("Alex").living_mut();
    living.kill_credit = player.map(|id| (id, time));
    living.last_hurt_by_mob = mob.map(|entity| (entity, time));
    living.health = 0.0;
    // The killing blow as recorded in a level that sees no killer.
    let blow = plank_game::living::damage::DamageSource::of("minecraft:lava");
    living.combat.record(CombatEntry::new(blow, 4.0, 0.0), time);
    state.in_level(level, true, |state| {
        let source = plank_game::living::damage::DamageSource::of("minecraft:lava");
        state.player_died_from(1, &source, true);
    });
    state.run_queued_level_work();
    assert!(state.players[&1].is_dead());
}

/// The message of Alex's death screen.
fn death_screen(recorder: &Recorder) -> TextComponent {
    let mut kills = all::<PlayerCombatKill>(recorder);
    kills.pop().expect("player_combat_kill").message
}

/// `death.attack.lava`, with the kill credit `killer` when there is one.
fn lava_message(killer: Option<&str>) -> TextComponent {
    let name = |name: &str| crate::game::chat::display_name(name, uuid_of(name));
    match killer {
        Some(killer) => TextComponent::translatable(
            "death.attack.lava.player",
            vec![name("Alex"), name(killer)],
        ),
        None => TextComponent::translatable("death.attack.lava", vec![name("Alex")]),
    }
}

fn killed_by(state: &ServerState, name: &str) -> i32 {
    state.players[&1]
        .stats()
        .get(&StatKey::new(StatKind::KilledBy, name.to_owned()))
}

#[test]
fn a_player_killer_in_another_level_keeps_the_kill_credit() {
    let (mut state, alex, bea) = alex_and_bea();
    let transition = LevelTransition::new(LevelId::NETHER, Vec3::new(8.5, 70.0, -3.5), 0.0, 0.0);
    assert_eq!(state.change_level(2, transition), LevelChange::Moved);
    let zombie = overworld_zombie(&mut state);
    die_remembering(
        &mut state,
        Some(bea),
        Some(plank_game::entity::EntityRef::Stored(zombie)),
    );
    assert_eq!(killed_by(&state, "minecraft:player"), 1);
    assert_eq!(killed_by(&state, "minecraft:zombie"), 0);
    let kills = StatKey::custom(plank_game::stat::custom::PLAYER_KILLS);
    assert_eq!(state.players[&2].stats().get(&kills), 1);
    assert_eq!(death_screen(&alex), lava_message(Some("Bea")));
}

#[test]
fn a_remembered_player_who_left_gives_no_mob_the_kill_credit() {
    let (mut state, alex, _bea) = alex_and_bea();
    let zombie = overworld_zombie(&mut state);
    die_remembering(
        &mut state,
        Some(999_999),
        Some(plank_game::entity::EntityRef::Stored(zombie)),
    );
    assert_eq!(killed_by(&state, "minecraft:player"), 0);
    assert_eq!(killed_by(&state, "minecraft:zombie"), 0);
    assert_eq!(death_screen(&alex), lava_message(None));
}

#[test]
fn a_mob_killer_left_in_another_level_keeps_the_kill_credit() {
    let (mut state, _alex, _bea) = alex_and_bea();
    let zombie = overworld_zombie(&mut state);
    let transition = LevelTransition::new(LevelId::NETHER, Vec3::new(8.5, 70.0, -3.5), 0.0, 0.0);
    assert_eq!(state.change_level(1, transition), LevelChange::Moved);
    die_remembering(
        &mut state,
        None,
        Some(plank_game::entity::EntityRef::Stored(zombie)),
    );
    assert_eq!(killed_by(&state, "minecraft:zombie"), 1);
}

/// Alex, a spectator in the overworld, watching the entity `target` two blocks away.
fn watch_from_the_overworld(
    state: &mut ServerState,
    storage: &MemoryStorage,
    rx: &Channel,
    target: i32,
) {
    send(
        state,
        1,
        Serverbound::SpectatorAction(SpectatorAction {
            target: OptionalVarInt(Some(target)),
        }),
    );
    run(state, storage, rx, 2);
    assert_eq!(state.players[&1].camera(), Some(target));
}

/// `Entity.teleportSpectators`: a watched player or entity that goes to the nether takes its
/// watcher along, which then has its own view.
#[test]
fn a_target_changing_level_takes_its_spectator_along() {
    for player_target in [true, false] {
        let (mut state, storage, rx) = state_with_levels(three_levels(), &[LevelId::NETHER]);
        storage.script_player(uuid_of("Alex"), saved_in(1));
        storage.script_player(uuid_of("Bea"), saved_in(1));
        let alex = join(&mut state, &storage, &rx, 1, "Alex");
        join(&mut state, &storage, &rx, 2, "Bea");
        run(&mut state, &storage, &rx, 8);
        for connection in [1, 2] {
            send(
                &mut state,
                connection,
                Serverbound::PlayerLoaded(PlayerLoaded),
            );
        }
        state.console_command("gamemode spectator Alex");
        let target = if player_target {
            state.players[&2].entity_id()
        } else {
            state.console_command("summon minecraft:cow 2.5 -60 0.5 {NoGravity:1b,NoAI:1b}");
            run(&mut state, &storage, &rx, 3);
            state
                .command_entities()
                .into_iter()
                .find(|e| e.type_id.to_string() == "minecraft:cow")
                .map(|e| e.id)
                .unwrap()
        };
        watch_from_the_overworld(&mut state, &storage, &rx, target);
        clear(&alex);

        let who = if player_target {
            "Bea"
        } else {
            "@e[type=minecraft:cow]"
        };
        state.console_command(&format!(
            "execute in minecraft:the_nether run tp {who} 8.5 70 -3.5"
        ));
        run(&mut state, &storage, &rx, 2);
        assert_eq!(state.player_level(1), Some(LevelId::NETHER), "{who}");
        assert_eq!(state.players[&1].pos(), Vec3::new(8.5, 70.0, -3.5), "{who}");
        assert_eq!(state.players[&1].camera(), None, "{who}");
        let own = state.players[&1].entity_id();
        assert_eq!(
            all::<SetCamera>(&alex).last().map(|c| c.camera_id.0),
            Some(own),
            "{who}"
        );
    }
}
