//! M12: the nether and the end loaded beside the overworld (`game::levels`): vanilla's level
//! order, joins in the saved level, chunk completions routed by level, players of different
//! levels kept apart, and every level saved.

use plank_ports::testing::{MemoryStorage, Request};
use plank_ports::{ChunkKey, FlatSettings, LevelData, LevelId, StoredGenerator};
use plank_protocol::ids::play::clientbound as cb;
use plank_types::Identifier;

use super::*;

pub(crate) const NETHER_UUID: u128 = 0x2;
pub(super) const END_UUID: u128 = 0x3;

/// A world that stores all three level stems, with the overworld's and the other levels'
/// world UUIDs.
pub(crate) fn three_levels() -> WorldInfo {
    let mut world = info();
    world.world_uuid = Some(Uuid::from_u128(1));
    for (level, uuid) in [(LevelId::NETHER, NETHER_UUID), (LevelId::END, END_UUID)] {
        world
            .dimensions
            .push((level, StoredGenerator::Flat(FlatSettings::classic())));
        world.levels.push(LevelData {
            portal_tickets: Vec::new(),
            forced_chunks: Vec::new(),
            raids: None,
            level,
            world_uuid: Uuid::from_u128(uuid),
            end_fight: None,
            border: plank_ports::BorderSettings::DEFAULT,
            weather: plank_ports::WeatherSnapshot::default(),
            clocks: Vec::new(),
            game_time: if level == LevelId::NETHER {
                5_000
            } else {
                9_000
            },
            difficulty: world.difficulty,
            difficulty_locked: world.difficulty_locked,
        });
    }
    world
}

/// A server state with the overworld and the given other levels, on `MemoryStorage`.
pub(crate) fn state_with_levels(
    world: WorldInfo,
    others: &[LevelId],
) -> (ServerState, Arc<MemoryStorage>, Channel) {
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
        ..ServerSettings::default()
    });
    let other_levels = others
        .iter()
        .map(|level| (*level, Arc::new(TestGenerator) as Arc<dyn ChunkGenerator>))
        .collect();
    let setup = WorldSetup {
        info: world,
        generator: Arc::new(TestGenerator),
        other_levels,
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

/// A stored player in the level with world UUID `uuid`, above the spawn block (inside the
/// nether's height range too).
pub(crate) fn saved_in(uuid: u128) -> PlayerLoadResult {
    let mut stored = stored_player();
    let y = if uuid == 1 { -60.0 } else { 64.0 };
    stored.pos = Some([0.5, y, 0.5]);
    stored.world_uuid = Some(Uuid::from_u128(uuid));
    loaded(stored)
}

/// Ticks `count` times, handing the storage completions to the state after each tick.
pub(crate) fn run(
    state: &mut ServerState,
    storage: &MemoryStorage,
    channel: &Channel,
    count: usize,
) {
    for _ in 0..count {
        state.tick(Instant::now());
        pump(state, storage, channel);
    }
}

/// The entity ids the recorder saw spawned.
fn added_entities(recorder: &Recorder) -> Vec<i32> {
    recorder
        .0
        .lock()
        .unwrap()
        .iter()
        .filter_map(|m| match m {
            Outbound::Packet(bytes) if packet_id(bytes) == Some(cb::ADD_ENTITY) => {
                let mut body: &[u8] = bytes;
                VarInt::decode(&mut body).ok()?;
                plank_protocol::decode_exact::<play::AddEntity>(body)
                    .ok()
                    .map(|p| p.entity_id.0)
            }
            _ => None,
        })
        .collect()
}

fn id(text: &str) -> Identifier {
    Identifier::parse(text).unwrap()
}

/// The levels load in vanilla's order whatever order the setup lists them in, a level the
/// world does not store is ignored, and the login lists every loaded level.
#[test]
fn levels_load_in_vanilla_order_and_the_login_lists_them() {
    let (mut state, storage, rx) =
        state_with_levels(three_levels(), &[LevelId::END, LevelId::NETHER]);
    assert_eq!(
        state.level_ids(),
        [LevelId::OVERWORLD, LevelId::NETHER, LevelId::END]
    );
    let client = join(&mut state, &storage, &rx, 1, "Alex");
    let login: play::Login = first(&client).unwrap();
    assert_eq!(
        login.levels,
        [
            id("minecraft:overworld"),
            id("minecraft:the_nether"),
            id("minecraft:the_end")
        ]
    );
    assert_eq!(login.spawn.dimension, id("minecraft:overworld"));

    // Only the overworld stored: the setup's nether is not loaded.
    let (state, _storage, _rx) = state_with_levels(info(), &[LevelId::NETHER]);
    assert_eq!(state.level_ids(), [LevelId::OVERWORLD]);
}

/// A player saved in the nether joins there: the login names the nether, their chunks load
/// from the nether's storage and reach them, and their save is stamped with the nether.
#[test]
fn a_player_saved_in_the_nether_joins_and_is_saved_there() {
    let (mut state, storage, rx) =
        state_with_levels(three_levels(), &[LevelId::NETHER, LevelId::END]);
    storage.script_player(uuid_of("Alex"), saved_in(NETHER_UUID));
    let client = join(&mut state, &storage, &rx, 1, "Alex");
    assert_eq!(state.player_level(1), Some(LevelId::NETHER));
    let login: play::Login = first(&client).unwrap();
    assert_eq!(login.spawn.dimension, id("minecraft:the_nether"));
    let nether_type = plank_data::registry::synced_registry("minecraft:dimension_type")
        .and_then(|r| r.id_of("minecraft:the_nether"))
        .unwrap();
    assert_eq!(
        login.spawn.dimension_type,
        VarInt(i32::try_from(nether_type).unwrap())
    );
    // The tickets are in the nether, not in the overworld.
    let origin = ChunkPos::new(0, 0);
    assert!(
        state
            .level_world(LevelId::NETHER)
            .unwrap()
            .chunks
            .state(origin)
            .is_some()
    );
    assert!(state.world.chunks.state(origin).is_none());

    run(&mut state, &storage, &rx, 4);
    let loads: Vec<ChunkKey> = storage
        .requests()
        .iter()
        .filter_map(|r| match r {
            Request::LoadChunk(key) => Some(*key),
            _ => None,
        })
        .collect();
    assert_eq!(loads.len(), 81);
    assert!(loads.iter().all(|key| key.level == LevelId::NETHER));
    assert!(client.packet_ids().contains(&cb::LEVEL_CHUNK_WITH_LIGHT));
    assert_eq!(
        state.world.level,
        LevelId::OVERWORLD,
        "back in the overworld"
    );

    state.handle(Inbound::Leave { connection: 1 }, Instant::now());
    storage.complete_all();
    let saved = storage.player(uuid_of("Alex")).unwrap();
    assert_eq!(saved.fields.dimension, LevelId::NETHER);
    assert_eq!(saved.world_uuid, Some(Uuid::from_u128(NETHER_UUID)));
    assert!(!state.has_players_in(LevelId::NETHER));
}

/// Players of different levels at the same position never see each other, while two
/// players of one level do; each receives only their own level's chunks.
#[test]
fn players_of_different_levels_do_not_see_each_other() {
    let (mut state, storage, rx) = state_with_levels(three_levels(), &[LevelId::NETHER]);
    storage.script_player(uuid_of("Alex"), saved_in(1));
    storage.script_player(uuid_of("Bea"), saved_in(NETHER_UUID));
    storage.script_player(uuid_of("Cal"), saved_in(1));
    let alex = join(&mut state, &storage, &rx, 1, "Alex");
    let bea = join(&mut state, &storage, &rx, 2, "Bea");
    let cal = join(&mut state, &storage, &rx, 3, "Cal");
    assert_eq!(state.player_level(2), Some(LevelId::NETHER));
    run(&mut state, &storage, &rx, 12);

    let bea_id = state.players[&2].entity_id();
    let cal_id = state.players[&3].entity_id();
    assert!(added_entities(&alex).contains(&cal_id), "same level: seen");
    assert!(
        !added_entities(&alex).contains(&bea_id),
        "other level: not seen"
    );
    assert!(!added_entities(&cal).contains(&bea_id));
    assert!(added_entities(&bea).is_empty());
    assert!(bea.packet_ids().contains(&cb::LEVEL_CHUNK_WITH_LIGHT));
    // Nobody is left aside once the tick is over.
    assert_eq!(state.players.len(), 3);
    assert!(!state.players_parked());
}

/// Every loaded level is saved, the overworld first with the server's values; each level
/// saves its own game time (the stored counters of `three_levels` differ per level).
#[test]
fn every_level_is_saved_in_order() {
    let (mut state, storage, _rx) =
        state_with_levels(three_levels(), &[LevelId::NETHER, LevelId::END]);
    state.tick(Instant::now());
    storage.clear_requests();
    state.save_level();
    let game_time = state.game_time();
    assert_eq!(
        storage.requests(),
        [
            Request::SaveLevel(game_time),
            Request::SaveLevel(game_time + 5_000),
            Request::SaveLevel(game_time + 9_000)
        ]
    );
    storage.complete_all();
    let last = storage.level().unwrap();
    assert_eq!(last.level, LevelId::END);
    // The end saves its own weather and clocks (Paper's per-level `WeatherData` and clock
    // manager); the game's rules and spawn stay the overworld's documents.
    assert!(last.weather.is_some() && last.game_rules.is_none() && last.spawn.is_none());
    assert!(!last.clocks.is_empty(), "the end saves its own clocks");
    assert!(last.difficulty.is_some());
}

/// A map made in the overworld is shown to a player holding it in the nether: the map store
/// is server-wide, not per level.
#[test]
fn a_map_made_in_the_overworld_is_shown_in_the_nether() {
    use plank_items::{ComponentType, ComponentValue, ItemId, ItemStack};

    let (mut state, storage, rx) = state_with_levels(three_levels(), &[LevelId::NETHER]);
    storage.script_player(uuid_of("Bea"), saved_in(NETHER_UUID));
    let bea = join(&mut state, &storage, &rx, 2, "Bea");
    assert_eq!(state.player_level(2), Some(LevelId::NETHER));
    let dimension = Identifier::parse("minecraft:overworld").unwrap();
    let id = state
        .maps
        .create(&mut state.map_index, 0.0, 0.0, 0, true, false, dimension);
    let mut stack = ItemStack::of(ItemId::from_name("minecraft:filled_map").unwrap(), 1);
    stack.set(ComponentType::MAP_ID, ComponentValue::Int(id));
    state
        .players
        .get_mut(&2)
        .unwrap()
        .inventory_mut()
        .items
        .set_stack(0, stack);
    bea.0.lock().unwrap().clear();
    run(&mut state, &storage, &rx, 3);
    assert!(
        bea.packet_ids().contains(&cb::MAP_ITEM_DATA),
        "the nether holder got no map data: {:?}",
        bea.packet_ids()
    );
}

/// Locking a map copies its live decorations to the locked copy: the banner marker (also in
/// the locked data) and the frame decoration (not in the locked data) both survive.
#[test]
fn locking_a_map_keeps_its_banner_and_frame_decorations() {
    use plank_game::map::{Banner, Frame, MapData, frame_entity_key, frame_key};
    use plank_items::components::scalar::DyeColor;
    use plank_items::{ComponentType, ComponentValue, ItemId, ItemStack};
    use plank_types::BlockPos;

    plank_mojang::testing::install_registries().expect("official server jar");
    let (mut state, storage, rx) = state_with_levels(three_levels(), &[LevelId::NETHER]);
    storage.script_player(uuid_of("Alex"), saved_in(1));
    join(&mut state, &storage, &rx, 1, "Alex");
    let dimension = Identifier::parse("minecraft:overworld").unwrap();
    let mut data = MapData::fresh(0.0, 0.0, 0, true, false, dimension);
    let banner = Banner {
        pos: BlockPos::new(2, -60, 2),
        color: DyeColor::White,
        name: None,
    };
    data.banners.insert(banner.id(), banner);
    let frame = Frame {
        pos: BlockPos::new(8, -60, 4),
        rotation: 90,
        entity_id: 13,
    };
    data.frames.insert(frame_key(frame.pos), frame);
    state.maps.insert(7, data);
    let mut stack = ItemStack::of(ItemId::from_name("minecraft:filled_map").unwrap(), 1);
    stack.set(ComponentType::MAP_ID, ComponentValue::Int(7));
    assert!(state.lock_map(&mut stack));
    let Some(ComponentValue::Int(new_id)) = stack.get(ComponentType::MAP_ID).cloned() else {
        panic!("no locked map id");
    };
    let entry = state.maps.get(new_id).unwrap();
    assert!(entry.data.locked);
    assert!(
        entry.data.banners.contains_key("banner-2,-60,2"),
        "banner data copied"
    );
    assert!(
        entry.data.frames.is_empty(),
        "frame markers are not copied, like vanilla"
    );
    assert!(
        entry.runtime.decoration("banner-2,-60,2").is_some(),
        "the locked copy lost the banner decoration"
    );
    assert!(
        entry.runtime.decoration(&frame_entity_key(13)).is_some(),
        "the locked copy lost the frame decoration (copied with the decorations)"
    );
}

/// A carried explorer map sends its target (destination) decoration to its holder, not only
/// when it sits in a frame: the inventory tick processes the item's static decorations.
#[test]
fn a_carried_explorer_map_sends_its_target_decoration() {
    use plank_game::map::{DecorationType, MapData};
    use plank_items::{ComponentType, ComponentValue, ItemId, ItemStack};
    use plank_types::BlockPos;

    plank_mojang::testing::install_registries().expect("official server jar");
    let (mut state, storage, rx) = state_with_levels(three_levels(), &[LevelId::NETHER]);
    storage.script_player(uuid_of("Alex"), saved_in(1));
    let alex = join(&mut state, &storage, &rx, 1, "Alex");
    let dimension = Identifier::parse("minecraft:overworld").unwrap();
    let id = state
        .maps
        .create(&mut state.map_index, 0.0, 0.0, 0, true, true, dimension);
    let mut stack = ItemStack::of(ItemId::from_name("minecraft:filled_map").unwrap(), 1);
    stack.set(ComponentType::MAP_ID, ComponentValue::Int(id));
    let mansion = DecorationType::from_name("minecraft:mansion").unwrap();
    MapData::add_target_decoration(&mut stack, BlockPos::new(10, 64, 10), "+", mansion);
    state
        .players
        .get_mut(&1)
        .unwrap()
        .inventory_mut()
        .items
        .set_stack(0, stack);
    alex.0.lock().unwrap().clear();
    run(&mut state, &storage, &rx, 3);
    let mut found = false;
    for outbound in alex.0.lock().unwrap().iter() {
        let plank_ports::Outbound::Packet(bytes) = outbound else {
            continue;
        };
        let mut body: &[u8] = bytes;
        let Ok(id) = VarInt::decode(&mut body) else {
            continue;
        };
        if id.0 != cb::MAP_ITEM_DATA {
            continue;
        }
        let Ok(update) = plank_protocol::decode_exact::<play::MapItemData>(body) else {
            continue;
        };
        if let Some(decorations) = &update.decorations
            && decorations
                .iter()
                .any(|d| d.kind == i32::try_from(mansion.id()).unwrap_or(-1))
        {
            found = true;
        }
    }
    assert!(found, "the holder got no mansion target decoration");
}

/// The shutdown saves the chunks of every level: here only the nether has any.
#[test]
fn shutdown_saves_every_levels_chunks() {
    let (mut state, storage, rx) = state_with_levels(three_levels(), &[LevelId::NETHER]);
    storage.script_player(uuid_of("Bea"), saved_in(NETHER_UUID));
    join(&mut state, &storage, &rx, 1, "Bea");
    run(&mut state, &storage, &rx, 4);
    storage.clear_requests();
    state.shutdown();
    let saves: Vec<ChunkKey> = storage
        .requests()
        .iter()
        .filter_map(|r| match r {
            Request::SaveChunk(key, _) => Some(*key),
            _ => None,
        })
        .collect();
    assert_eq!(saves.len(), 81);
    assert!(saves.iter().all(|key| key.level == LevelId::NETHER));
    let player = storage.player(uuid_of("Bea")).unwrap();
    assert_eq!(player.fields.dimension, LevelId::NETHER);
}

/// The `player_info_update` action bytes a recorder received.
fn info_actions(recorder: &Recorder) -> Vec<u8> {
    recorder
        .0
        .lock()
        .unwrap()
        .iter()
        .filter_map(|m| match m {
            Outbound::Packet(bytes) if packet_id(bytes) == Some(cb::PLAYER_INFO_UPDATE) => {
                let mut body: &[u8] = bytes;
                VarInt::decode(&mut body).ok()?;
                let update: play::PlayerInfoUpdate = plank_protocol::decode_exact(body).ok()?;
                Some(update.actions)
            }
            _ => None,
        })
        .collect()
}

#[test]
fn the_hat_and_the_game_mode_reach_the_other_levels() {
    // Tracking review 7: `UPDATE_HAT` (from a client information packet) and
    // `UPDATE_GAME_MODE` (from `/gamemode` run inside a level's parked work) are
    // server-wide tab list updates; players of other levels are set aside while the
    // sender's level is worked on, but they must still receive them.
    let (mut state, storage, rx) = state_with_levels(three_levels(), &[LevelId::NETHER]);
    storage.script_player(uuid_of("Alex"), saved_in(1));
    storage.script_player(uuid_of("Bea"), saved_in(NETHER_UUID));
    let alex = join(&mut state, &storage, &rx, 1, "Alex");
    let bea = join(&mut state, &storage, &rx, 2, "Bea");
    run(&mut state, &storage, &rx, 4);
    assert_eq!(state.player_level(2), Some(LevelId::NETHER));
    for recorder in [&alex, &bea] {
        recorder.0.lock().unwrap().clear();
    }
    state.handle(
        Inbound::Packet {
            connection: 1,
            packet: play::Serverbound::ClientInformation(play::ClientInformationPacket(
                plank_protocol::packets::configuration::ClientInformation {
                    language: plank_protocol::types::BoundedString("en_us".into()),
                    view_distance: 10,
                    chat_visibility: VarInt(0),
                    chat_colors: true,
                    skin_parts: 0x40,
                    main_hand: VarInt(1),
                    text_filtering: false,
                    allows_listing: true,
                    particle_status: VarInt(0),
                },
            )),
        },
        Instant::now(),
    );
    let hat = 1u8 << play::player_info_action::UPDATE_HAT;
    assert!(
        info_actions(&bea).contains(&hat),
        "Bea in the nether sees Alex's hat toggle: {:?}",
        info_actions(&bea)
    );
    for recorder in [&alex, &bea] {
        recorder.0.lock().unwrap().clear();
    }
    let other_mode = if state.players[&1].game_mode() == plank_types::GameMode::Creative {
        plank_types::GameMode::Spectator
    } else {
        plank_types::GameMode::Creative
    };
    state.in_level(LevelId::OVERWORLD, true, |state| {
        assert!(state.set_player_game_mode(1, other_mode));
    });
    let mode = 1u8 << play::player_info_action::UPDATE_GAME_MODE;
    assert!(
        info_actions(&bea).contains(&mode),
        "Bea in the nether sees Alex's game mode change: {:?}",
        info_actions(&bea)
    );
    assert!(info_actions(&alex).contains(&mode));
}

/// `MinecraftServer.randomSequences` is one store: every level draws from it, a sequence goes
/// on where another level left it, and it keeps the world seed.
#[test]
fn every_level_draws_from_one_sequence_store() {
    use plank_game::loot::random::{RandomSequences, RandomSource};

    const ID: &str = "minecraft:blocks/diamond_ore";
    let world = three_levels();
    let seed = world.seed;
    let (mut state, ..) = state_with_levels(world, &[LevelId::NETHER, LevelId::END]);
    let mut expected = RandomSequences::new(seed);
    for level in [
        LevelId::OVERWORLD,
        LevelId::NETHER,
        LevelId::END,
        LevelId::OVERWORLD,
    ] {
        assert!(state.enter_level(level));
        let store = &mut state.block_changes.context.loot_sequences;
        assert_eq!(store.world_seed(), seed, "{level:?}");
        assert_eq!(
            store.get(ID).next_long(),
            expected.get(ID).next_long(),
            "{level:?}"
        );
    }
}

/// Runs `line` at the console.
fn at_console(state: &mut ServerState, line: &str) {
    state.handle(
        Inbound::Console {
            line: line.to_owned(),
        },
        Instant::now(),
    );
}

fn ticks_entities(state: &ServerState, level: LevelId, pos: ChunkPos) -> bool {
    state
        .level_world(level)
        .is_some_and(|world| world.chunks.is_entity_ticking(pos))
}

/// `/forceload` in a level nobody is in loads and ticks the chunk, and once the last forced
/// chunk is removed the level holds nothing again.
#[test]
fn a_forced_chunk_loads_in_a_level_without_a_player() {
    let pos = ChunkPos::new(20, 20);
    for (level, name) in [
        (LevelId::NETHER, "minecraft:the_nether"),
        (LevelId::END, "minecraft:the_end"),
    ] {
        let (mut state, storage, rx) =
            state_with_levels(three_levels(), &[LevelId::NETHER, LevelId::END]);
        run(&mut state, &storage, &rx, 3);
        at_console(
            &mut state,
            &format!("execute in {name} run forceload add 320 320"),
        );
        run(&mut state, &storage, &rx, 20);
        assert!(ticks_entities(&state, level, pos), "{name} ticks it");
        at_console(
            &mut state,
            &format!("execute in {name} run forceload remove 320 320"),
        );
        run(&mut state, &storage, &rx, 400);
        let world = state.level_world(level).unwrap();
        assert!(world.is_idle(false), "{name} is idle again");
    }
}

/// Stored forced chunks load at the start with nobody there, in every level.
#[test]
fn stored_forced_chunks_load_at_the_start() {
    let pos = ChunkPos::new(20, 20);
    let mut world = three_levels();
    world.forced_chunks = vec![pos];
    for level in &mut world.levels {
        level.forced_chunks = vec![pos];
    }
    let (mut state, storage, rx) = state_with_levels(world, &[LevelId::NETHER, LevelId::END]);
    run(&mut state, &storage, &rx, 20);
    for level in [LevelId::OVERWORLD, LevelId::NETHER, LevelId::END] {
        assert!(ticks_entities(&state, level, pos), "{level:?}");
    }
}

/// Runs `command` as RCON and returns the answer.
fn answer_of(state: &mut ServerState, command: &str) -> String {
    let (reply, answer) = flume::bounded(1);
    state.handle(
        Inbound::Rcon {
            id: 1,
            command: command.to_owned(),
            reply,
        },
        Instant::now(),
    );
    answer.try_recv().expect("an RCON answer")
}

/// The conditions of `/execute ... run` read the level of `execute in`, not the overworld.
#[test]
fn execute_conditions_read_the_level_of_the_source() {
    let (mut state, storage, rx) = state_with_levels(three_levels(), &[LevelId::NETHER]);
    let nether = "execute in minecraft:the_nether";
    at_console(&mut state, &format!("{nether} run forceload add 320 320"));
    run(&mut state, &storage, &rx, 20);
    at_console(
        &mut state,
        &format!("{nether} run setblock 320 70 320 minecraft:stone"),
    );
    // The test generator fills every chunk with the registry's first biome.
    let biome = plank_data::registry::synced_registry("minecraft:worldgen/biome")
        .and_then(|registry| registry.entry(0))
        .unwrap();
    for condition in [
        "if loaded 320 70 320".to_owned(),
        "if block 320 70 320 minecraft:stone".to_owned(),
        format!("if biome 320 70 320 {biome}"),
    ] {
        let there = answer_of(&mut state, &format!("{nether} {condition} run seed"));
        assert!(there.contains("seed"), "nether, {condition}: {there:?}");
        let here = answer_of(&mut state, &format!("execute {condition} run seed"));
        assert!(!here.contains("seed"), "overworld, {condition}: {here:?}");
    }
}

/// The other modifiers that read a level: `at` an entity elsewhere, `unless`, `on` and a
/// stored result in a block.
#[test]
fn execute_modifiers_read_and_write_the_level_of_the_source() {
    let (mut state, storage, rx) = state_with_levels(three_levels(), &[LevelId::NETHER]);
    let nether = "execute in minecraft:the_nether";
    at_console(&mut state, &format!("{nether} run forceload add 320 320"));
    run(&mut state, &storage, &rx, 20);
    for command in [
        "setblock 320 70 320 minecraft:stone",
        "summon minecraft:marker 320 70 320",
    ] {
        at_console(&mut state, &format!("{nether} run {command}"));
    }
    for command in [
        "execute at @e[type=minecraft:marker,limit=1] if block ~ ~ ~ minecraft:stone run seed",
        "execute in minecraft:the_nether unless block 320 70 320 minecraft:air run seed",
    ] {
        let answer = answer_of(&mut state, command);
        assert!(answer.contains("seed"), "{command}: {answer:?}");
    }
}

/// `on` reads the relation where the entity is, though the source stays in its own level.
#[test]
fn execute_on_reads_the_relation_where_the_entity_is() {
    let (mut state, storage, rx) = state_with_levels(three_levels(), &[LevelId::NETHER]);
    let nether = "execute in minecraft:the_nether";
    at_console(&mut state, &format!("{nether} run forceload add 320 320"));
    run(&mut state, &storage, &rx, 20);
    at_console(
        &mut state,
        &format!(
            "{nether} run summon minecraft:minecart 322 70 320 {{Passengers:[{{id:\"minecraft:pig\"}}]}}"
        ),
    );
    let answer = answer_of(
        &mut state,
        "execute as @e[type=minecraft:minecart,limit=1] on passengers run seed",
    );
    assert!(answer.contains("seed"), "{answer:?}");
}

/// A result stored in a block goes into the block of the stage's level.
#[test]
fn execute_store_writes_the_block_of_the_source_level() {
    let (mut state, storage, rx) = state_with_levels(three_levels(), &[LevelId::NETHER]);
    let nether = "execute in minecraft:the_nether";
    at_console(&mut state, &format!("{nether} run forceload add 320 320"));
    run(&mut state, &storage, &rx, 20);
    at_console(
        &mut state,
        &format!("{nether} run setblock 321 70 320 minecraft:command_block"),
    );
    answer_of(
        &mut state,
        &format!("{nether} store result block 321 70 320 SuccessCount int 1 run forceload query"),
    );
    let stored = answer_of(
        &mut state,
        &format!("{nether} if data block 321 70 320 {{SuccessCount:1}} run seed"),
    );
    assert!(stored.contains("seed"), "stored in the nether: {stored:?}");
}

/// A dispenser's piece whose player left the level before the application put it on: he is
/// dressed where he is now, or with the slot filled it lies at his feet there. For a player
/// who is gone it lies where he stood.
#[test]
fn a_dispensed_piece_follows_a_player_out_of_the_level() {
    use plank_game::world::PlayerEquipmentUpdate;
    use plank_items::components::equippable::EquipmentSlot;
    use plank_items::{ItemId, ItemSlot, ItemStack};

    plank_mojang::testing::install_registries().expect("official server jar");
    let one = |name: &str| ItemStack::of(ItemId::from_name(name).unwrap(), 1);
    let helmet = one("minecraft:iron_helmet");
    let pumpkin = one("minecraft:carved_pumpkin");
    let lying = |state: &mut ServerState, level: LevelId| {
        state
            .in_level(level, false, |state| {
                state
                    .block_changes
                    .context
                    .entities
                    .values()
                    .filter(|e| matches!(e.kind, plank_game::entity::EntityKind::Item(_)))
                    .count()
            })
            .unwrap()
    };
    for (worn, gone) in [(false, false), (true, false), (false, true)] {
        let (mut state, storage, channel) = state_with_levels(three_levels(), &[LevelId::NETHER]);
        storage.script_player(uuid_of("Alex"), saved_in(NETHER_UUID));
        let _alex = join(&mut state, &storage, &channel, 1, "Alex");
        // The overworld's spawn chunk stays loaded without a player, as the dispenser's does.
        state.handle(
            Inbound::Console {
                line: "forceload add 0 0".to_owned(),
            },
            Instant::now(),
        );
        run(&mut state, &storage, &channel, 8);
        let player = state.players[&1].entity_id();
        if worn {
            state
                .players
                .get_mut(&1)
                .unwrap()
                .inventory_mut()
                .items
                .set(39, ItemSlot::from_stack(pumpkin.clone()));
        }
        state
            .block_changes
            .context
            .player_equipment_updates
            .push(PlayerEquipmentUpdate {
                player: if gone { player + 1000 } else { player },
                slot: EquipmentSlot::Head,
                stack: helmet.clone(),
                pos: plank_types::Vec3::new(0.5, -60.0, 0.5),
            });
        // As the overworld's tick does: the players of the nether are set aside.
        state.in_level(
            LevelId::OVERWORLD,
            true,
            ServerState::drain_player_equipment_updates,
        );
        run(&mut state, &storage, &channel, 2);
        let head = state.players[&1]
            .inventory()
            .items
            .equipment_slot(EquipmentSlot::Head)
            .stack()
            .cloned();
        let expected = match (worn, gone) {
            (true, _) => Some(pumpkin.clone()),
            (false, false) => Some(helmet.clone()),
            (false, true) => None,
        };
        assert_eq!(head, expected, "worn {worn}, gone {gone}");
        assert_eq!(
            (
                lying(&mut state, LevelId::OVERWORLD),
                lying(&mut state, LevelId::NETHER)
            ),
            (usize::from(gone), usize::from(worn)),
            "(overworld, nether): worn {worn}, gone {gone}"
        );
    }
}
