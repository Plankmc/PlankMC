//! Persistence e2e tests (M3 W4-A, design §7.3 e2e 1–12): Plank started in-process on real
//! Anvil worlds (new ones and copies of the Paper golden fixtures), joined by the test client,
//! stopped and restarted, and checked through what clients receive and what lands on disk.
//! No Docker needed.

// Test code: panicking on failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use flate2::Compression;
use flate2::write::ZlibEncoder;
use plank_anvil::nbt_file::{encode_gzip_nbt, read_gzip_nbt, write_atomic};
use plank_app::{ServerSettings, StorageTuning};
use plank_config::PlankConfig;
use plank_nbt::{Compound, Tag};
use plank_net::RconSettings;
use plank_protocol::packets::play::LightData;
use plank_protocol::types::BitSet;
use plank_server::WorldConfig;
use plank_testkit::client::{JoinTrace, Kicked, Session};
use plank_testkit::compare::{self, ChunkView, OVERWORLD_SECTIONS};
use plank_testkit::harness::{
    PlankUnderTest, TempWorld, launch_config_with, reference_settings, reference_world,
    start_plank_in, start_plank_launch,
};
use plank_testkit::rcon::RconTarget;
use plank_testkit::world_scan::{self, ChunkRecord};
use plank_types::{ChunkPos, GameMode, offline_uuid};

const OVERWORLD: &str = "dimensions/minecraft/overworld";
const VIEW_CHUNKS: usize = 473;
const WAIT: Duration = Duration::from_secs(120);
/// Paths a Plank run must never create, change or delete (§7.3 e2e 3). Since M12 the nether
/// and the end are loaded and saved like the overworld: their `data/paper/` documents (the
/// level's world UUID and `level_overrides`) are written as Paper writes them, while a visit
/// that never enters them leaves their chunks and vanilla saved data alone.
const FOREIGN: &[&str] = &[
    "dimensions/minecraft/the_nether/region/**",
    "dimensions/minecraft/the_nether/entities/**",
    "dimensions/minecraft/the_nether/poi/**",
    "dimensions/minecraft/the_nether/data/minecraft/**",
    "dimensions/minecraft/the_end/region/**",
    "dimensions/minecraft/the_end/entities/**",
    "dimensions/minecraft/the_end/poi/**",
    // Paper writes the end's `ender_dragon_fight.dat` on a level's first save (the fight's
    // gateways are shuffled and saved at startup), so Plank does too; the end's other saved
    // data stays untouched.
    "dimensions/minecraft/the_end/data/minecraft/chunk_tickets.dat",
    "dimensions/minecraft/the_end/data/minecraft/game_rules.dat",
    "dimensions/minecraft/the_end/data/minecraft/weather.dat",
    "dimensions/minecraft/the_end/data/minecraft/world_clocks.dat",
];

/// The stored `DiffJoin` player of the flat fixture (49 keys, alive).
const DIFF_JOIN: &str = "DiffJoin";
/// The stored `Bot04` player of the flat fixture (52 keys, dead: `Health 0f`).
const BOT04: &str = "Bot04";

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn config(pregen_radius: u32) -> WorldConfig {
    WorldConfig {
        pregen_radius,
        pregen_threads: 2,
        ..reference_world(Path::new("unused"))
    }
}

fn start(world: TempWorld, settings: ServerSettings, pregen_radius: u32) -> PlankUnderTest {
    start_plank_in(world, settings, config(pregen_radius), None).unwrap()
}

fn region_dir(world: &Path) -> PathBuf {
    world.join(OVERWORLD).join("region")
}

fn records(world: &Path) -> BTreeMap<ChunkPos, ChunkRecord> {
    world_scan::chunk_records(&region_dir(world)).unwrap()
}

fn assert_only_tick_metadata_advanced(before: &ChunkRecord, after: &ChunkRecord, message: &str) {
    let mut before_nbt = before.nbt().expect("before chunk NBT").clone();
    let mut after_nbt = after.nbt().expect("after chunk NBT").clone();
    let before_time = before_nbt
        .remove("InhabitedTime")
        .and_then(|tag| tag.as_i64())
        .expect("before InhabitedTime");
    let after_time = after_nbt
        .remove("InhabitedTime")
        .and_then(|tag| tag.as_i64())
        .expect("after InhabitedTime");
    let before_update = before_nbt
        .remove("LastUpdate")
        .and_then(|tag| tag.as_i64())
        .expect("before LastUpdate");
    let after_update = after_nbt
        .remove("LastUpdate")
        .and_then(|tag| tag.as_i64())
        .expect("after LastUpdate");

    assert!(
        after_time > before_time,
        "{message}: InhabitedTime did not advance ({before_time} -> {after_time})"
    );
    assert!(
        after_update > before_update,
        "{message}: LastUpdate did not advance ({before_update} -> {after_update})"
    );
    assert_eq!(
        after_nbt, before_nbt,
        "{message}: a field other than InhabitedTime or LastUpdate changed"
    );
}

fn player_file(world: &Path, name: &str) -> PathBuf {
    world
        .join("players/data")
        .join(format!("{}.dat", offline_uuid(name)))
}

fn read_nbt(path: &Path) -> Compound {
    read_gzip_nbt(path).unwrap().expect("file exists")
}

/// Joins, waits for the full view and returns the session.
async fn join_full(addr: std::net::SocketAddr, name: &str) -> Session {
    let mut session = Session::join(addr, name).await.unwrap();
    session.wait_chunks(VIEW_CHUNKS, WAIT).await.unwrap();
    session
}

/// Joins, waits for the full view, quits and returns everything received.
fn visit(plank: &PlankUnderTest, name: &str) -> JoinTrace {
    let addr = plank.local_addr();
    runtime().block_on(async { join_full(addr, name).await.disconnect().await.unwrap() })
}

fn chunk(trace: &JoinTrace, x: i32, z: i32) -> ChunkView {
    compare::chunk_views(trace, OVERWORLD_SECTIONS)
        .unwrap()
        .remove(&(x, z))
        .unwrap_or_else(|| panic!("chunk [{x}, {z}] was not received"))
}

fn bits(mask: &BitSet) -> Vec<usize> {
    (0..26).filter(|&i| mask.get(i)).collect()
}

fn light_masks(light: &LightData) -> [Vec<usize>; 4] {
    [
        bits(&light.sky_mask),
        bits(&light.empty_sky_mask),
        bits(&light.block_mask),
        bits(&light.empty_block_mask),
    ]
}

fn kicked(error: &anyhow::Error) -> &Kicked {
    error
        .downcast_ref::<Kicked>()
        .unwrap_or_else(|| panic!("expected a kick, got {error:#}"))
}

/// e2e 1: a new creative world keeps the player's position and mode and its chunks.
#[test]
fn a_new_world_keeps_players_and_chunks_across_a_restart() {
    let settings = ServerSettings {
        game_mode: GameMode::Creative,
        ..reference_settings()
    };
    let plank = start(TempWorld::empty().unwrap(), settings.clone(), 0);
    let addr = plank.local_addr();
    let first = runtime().block_on(async {
        let mut session = join_full(addr, "Walker").await;
        session.walk_to(100.5, -60.0, 100.5).await.unwrap();
        session.pump_for(Duration::from_millis(500)).await.unwrap();
        session.disconnect().await.unwrap()
    });
    let world = plank.shutdown();

    let plank = start(world, settings, 0);
    let second = visit(&plank, "Walker");
    plank.shutdown();

    let login = compare::first_login(&second).unwrap();
    assert_eq!(login.spawn.game_mode.0, 1, "creative");
    let position = compare::first_position(&second).unwrap();
    assert_eq!((position.x, position.y, position.z), (100.5, -60.0, 100.5));
    assert_eq!(chunk(&first, 6, 6), chunk(&second, 6, 6));
}

/// e2e 2: the flat fixture serves the stored player position, Paper's edits and its light.
#[test]
fn the_flat_fixture_serves_its_players_edits_and_light() {
    let plank = start(
        TempWorld::from_fixture("flat").unwrap(),
        reference_settings(),
        0,
    );
    let trace = visit(&plank, DIFF_JOIN);
    plank.shutdown();

    let position = compare::first_position(&trace).unwrap();
    assert_eq!((position.x, position.y, position.z), (7.5, -60.0, -6.5));
    // (0, −2) holds player edits; (5, 5) is freshly generated classic flat terrain.
    assert_ne!(
        chunk(&trace, 0, -2).section_bytes,
        chunk(&trace, 5, 5).section_bytes,
        "the edits in chunk [0, -2] must be visible"
    );
    let origin = chunk(&trace, 0, 0);
    assert_eq!(
        light_masks(&origin.light),
        [vec![1, 2], vec![0], vec![], vec![0, 1, 2]],
        "[sky, empty sky, block, empty block]"
    );
}

/// e2e 3: a visit only advances `InhabitedTime` in Paper's stored spawning chunks.
#[test]
fn a_visit_only_advances_inhabited_time_and_leaves_foreign_files_untouched() {
    let world = TempWorld::from_fixture("flat").unwrap();
    let before = world_scan::snapshot(world.path()).unwrap();
    let full_before: BTreeMap<_, _> = records(world.path())
        .into_iter()
        .filter(|(_, r)| r.is_full())
        .collect();
    assert!(!full_before.is_empty());

    let plank = start(world, reference_settings(), 0);
    visit(&plank, DIFF_JOIN);
    let world = plank.shutdown();

    let after_records = records(world.path());
    let mut advanced = 0;
    for (pos, record) in &full_before {
        let after = &after_records[pos];
        if after.raw == record.raw {
            assert_eq!(after.timestamp, record.timestamp, "{pos} rewritten");
        } else {
            assert_only_tick_metadata_advanced(record, after, &format!("FULL chunk {pos}"));
            advanced += 1;
        }
    }
    assert!(advanced > 0, "no spawning chunk advanced InhabitedTime");
    let after = world_scan::snapshot(world.path()).unwrap();
    let mut kept = FOREIGN.to_vec();
    // `game_rules` and `weather` are owned since M6 (rewritten on save, like the overworld's
    // `world_clocks`), so they are not in the list. The entity chunks are not either since M7
    // (D27): the fixture's item entity (rotten flesh in chunk 0, 0) is simulated during the
    // visit and saved with its chunk, next to the opaque zombie horse.
    kept.extend(["data/minecraft/world_clocks.dat"]);
    world_scan::assert_untouched(&before, &after, &kept).unwrap();
}

/// e2e 4: with a short unload delay, chunks left behind reach disk while the server runs.
#[test]
fn unloaded_chunks_reach_disk_before_shutdown() {
    let settings = ServerSettings {
        storage: StorageTuning {
            chunk_unload_delay_ticks: 5,
            ..StorageTuning::default()
        },
        ..reference_settings()
    };
    let plank = start(TempWorld::empty().unwrap(), settings, 0);
    let addr = plank.local_addr();
    let dir = plank.world_path().to_path_buf();
    let spawn_square: BTreeSet<ChunkPos> = (-3..=3)
        .flat_map(|x| (-3..=3).map(move |z| ChunkPos::new(x, z)))
        .collect();
    runtime().block_on(async {
        let mut session = join_full(addr, "Leaver").await;
        // Far enough that the spawn square leaves the loaded area (view distance 10 + 2
        // chunks), walked in steps the "moved too quickly" check accepts.
        session.walk_to(400.5, -60.0, 0.5).await.unwrap();
        let mut saved = false;
        for _ in 0..300 {
            session.pump_for(Duration::from_millis(100)).await.unwrap();
            let stored = world_scan::chunk_records(&region_dir(&dir)).unwrap_or_default();
            if spawn_square.iter().all(|pos| stored.contains_key(pos)) {
                saved = true;
                break;
            }
        }
        assert!(
            saved,
            "the chunks around spawn were not saved after unloading"
        );
        session.disconnect().await.unwrap();
    });
    plank.shutdown();
}

/// e2e 5: the autosave writes chunks and `level.dat` while the server runs.
#[test]
fn autosave_writes_chunks_and_the_level() {
    let settings = ServerSettings {
        storage: StorageTuning {
            autosave_period_ticks: 40,
            ..StorageTuning::default()
        },
        ..reference_settings()
    };
    let plank = start(TempWorld::empty().unwrap(), settings, 0);
    let addr = plank.local_addr();
    let dir = plank.world_path().to_path_buf();
    let level = dir.join("level.dat");
    let created: SystemTime = std::fs::metadata(&level).unwrap().modified().unwrap();
    runtime().block_on(async {
        let mut session = join_full(addr, "Saver").await;
        let mut written = false;
        for _ in 0..300 {
            session.pump_for(Duration::from_millis(100)).await.unwrap();
            let chunks = world_scan::chunk_records(&region_dir(&dir))
                .unwrap_or_default()
                .len();
            let modified = std::fs::metadata(&level)
                .and_then(|m| m.modified())
                .is_ok_and(|m| m > created);
            if chunks > 0 && modified {
                written = true;
                break;
            }
        }
        assert!(written, "no autosave of chunks and level.dat within 30 s");
        session.disconnect().await.unwrap();
    });
    plank.shutdown();
}

/// A zlib record (`[length][2][payload]`) of `root`.
fn zlib_record(root: &Compound) -> Vec<u8> {
    let nbt = plank_nbt::to_file_bytes("", root).unwrap();
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&nbt).unwrap();
    let payload = encoder.finish().unwrap();
    record(2, &payload)
}

fn record(id: u8, payload: &[u8]) -> Vec<u8> {
    let length = u32::try_from(payload.len() + 1).unwrap();
    let mut out = length.to_be_bytes().to_vec();
    out.push(id);
    out.extend_from_slice(payload);
    out
}

/// The fixture chunk (0, 0) moved to `pos`, with `edit` applied.
fn variant(template: &Compound, pos: ChunkPos, edit: impl FnOnce(&mut Compound)) -> Compound {
    let mut root = template.clone();
    root.insert("xPos", Tag::Int(pos.x));
    root.insert("zPos", Tag::Int(pos.z));
    edit(&mut root);
    root
}

/// e2e 6: unreadable and refused chunks are served but never overwritten; damage after a
/// complete root does not stop a chunk from loading.
#[test]
fn damaged_and_refused_chunks_are_served_and_kept() {
    let world = TempWorld::from_fixture("flat").unwrap();
    let region = region_dir(world.path()).join("r.0.0.mca");
    let existing = world_scan::read_region(&region).unwrap();
    let template = existing
        .iter()
        .find(|r| r.pos == ChunkPos::new(0, 0))
        .and_then(ChunkRecord::nbt)
        .unwrap()
        .clone();

    let newer = ChunkPos::new(3, 3);
    let truncated = ChunkPos::new(4, 3);
    let bogus = ChunkPos::new(5, 3);
    let adler = ChunkPos::new(6, 3);
    let newer_raw = zlib_record(&variant(&template, newer, |root| {
        root.insert("DataVersion", Tag::Int(4903));
    }));
    let truncated_raw = {
        let full = zlib_record(&variant(&template, truncated, |_| {}));
        let payload = &full[5..];
        record(2, &payload[..payload.len() / 2])
    };
    let bogus_raw = zlib_record(&variant(&template, bogus, |root| {
        root.insert("Status", Tag::String("minecraft:bogus".into()));
    }));
    let adler_raw = {
        let mut raw = zlib_record(&variant(&template, adler, |_| {}));
        let last = raw.len() - 1;
        raw[last] ^= 0xFF;
        raw
    };
    let planted = [
        (newer, newer_raw),
        (truncated, truncated_raw),
        (bogus, bogus_raw),
        (adler, adler_raw),
    ];
    let mut layout: Vec<(ChunkPos, u32, &[u8])> = existing
        .iter()
        .map(|r| (r.pos, r.timestamp, r.raw.as_slice()))
        .collect();
    layout.extend(planted.iter().map(|(pos, raw)| (*pos, 1, raw.as_slice())));
    world_scan::write_region(&region, &layout).unwrap();

    let plank = start(world, reference_settings(), 0);
    let trace = visit(&plank, DIFF_JOIN);
    let world = plank.shutdown();

    let received = compare::chunk_views(&trace, OVERWORLD_SECTIONS).unwrap();
    for (pos, _) in &planted {
        assert!(
            received.contains_key(&(pos.x, pos.z)),
            "{pos} was not served"
        );
    }
    // The damaged-trailer chunk loads as stored: same terrain as the template.
    assert_eq!(
        received[&(adler.x, adler.z)].section_bytes,
        received[&(0, 0)].section_bytes
    );
    let after = records(world.path());
    for (pos, raw) in &planted[..3] {
        assert_eq!(&after[pos].raw, raw, "{pos} was overwritten");
    }
}

/// e2e 7: a dead stored player respawns with full health and keeps every key it had.
#[test]
fn a_dead_player_respawns_and_keeps_its_keys() {
    let world = TempWorld::from_fixture("flat").unwrap();
    let before = read_nbt(&player_file(world.path(), BOT04));
    assert_eq!(before.float("Health"), Some(0.0));
    // The fixture's clock is night on a flat bedrock surface: monsters spawn around
    // the world spawn while the visit waits for its chunks, and an idle respawned
    // survival player collects their hits before it disconnects (on a loaded runner
    // the visit stretches enough for a creeper's worth of damage). The respawn being
    // pinned here is the health reset and the kept keys, not night combat, so the
    // visit runs at day with monster spawning off, as a settled test world would.
    let mut launch = launch_config_with(
        &world,
        reference_settings(),
        config(0),
        None,
        PlankConfig::default(),
    )
    .unwrap();
    launch.rcon = Some(RconSettings {
        bind: std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
        password: "persistence-e2e".to_owned(),
    });
    let plank = start_plank_launch(world, launch).unwrap();
    let mut rcon = RconTarget::new(plank.rcon_addr().unwrap(), "persistence-e2e")
        .wait_ready(Duration::from_secs(30))
        .unwrap();
    rcon.command("time set day").unwrap();
    rcon.command("gamerule spawn_monsters false").unwrap();
    drop(rcon);
    visit(&plank, BOT04);
    let world = plank.shutdown();

    let after = read_nbt(&player_file(world.path(), BOT04));
    assert_eq!(after.float("Health"), Some(20.0));
    assert_eq!(after.short("DeathTime"), Some(0));
    for (key, _) in before.iter() {
        assert!(after.contains_key(key), "key {key} was dropped");
    }
}

/// e2e 8: a player file from a newer version is refused: the player starts at spawn and the
/// file is never written.
#[test]
fn a_refused_player_file_joins_at_spawn_and_stays_untouched() {
    let world = TempWorld::from_fixture("flat").unwrap();
    let path = player_file(world.path(), DIFF_JOIN);
    let mut root = read_nbt(&path);
    root.insert("DataVersion", Tag::Int(4903));
    std::fs::write(
        &path,
        plank_anvil::nbt_file::encode_gzip_nbt(&root).unwrap(),
    )
    .unwrap();
    let bytes = std::fs::read(&path).unwrap();

    let plank = start(world, reference_settings(), 0);
    // The fixture keeps its own rules; two new players are compared by their place.
    plank.spawn_new_players_at_the_world_spawn();
    let newcomer = visit(&plank, "Newcomer");
    let refused = visit(&plank, DIFF_JOIN);
    // Keep the folder alive until the file was read back.
    let _world = plank.shutdown();

    let spawn = compare::first_position(&newcomer).unwrap();
    let position = compare::first_position(&refused).unwrap();
    assert_eq!(
        (position.x, position.y, position.z),
        (spawn.x, spawn.y, spawn.z)
    );
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
}

/// e2e 9: a duplicate login kicks the first session, whose save comes before the new load.
#[test]
fn a_duplicate_login_kicks_the_first_session_after_saving_it() {
    let plank = start(TempWorld::empty().unwrap(), reference_settings(), 0);
    let addr = plank.local_addr();
    runtime().block_on(async {
        let mut first = join_full(addr, "Twin").await;
        first.walk_to(30.5, -60.0, 30.5).await.unwrap();
        first.pump_for(Duration::from_millis(500)).await.unwrap();

        let second = Session::join(addr, "Twin").await.unwrap();
        let error = first
            .pump_for(Duration::from_secs(10))
            .await
            .expect_err("the first session must be kicked");
        assert!(
            kicked(&error).reason.contains("duplicate_login"),
            "{:?}",
            kicked(&error)
        );
        let mut second = second;
        second.wait_chunks(1, WAIT).await.unwrap();
        // The new session was placed with the first session's saved position.
        let position = compare::first_position(second.trace()).unwrap();
        assert_eq!((position.x, position.z), (30.5, 30.5));
        second.disconnect().await.unwrap();
    });
    plank.shutdown();
}

/// e2e 10: pregenerated spawning chunks only advance their saved `InhabitedTime`.
#[test]
fn pregenerated_spawning_chunks_only_advance_inhabited_time() {
    let world = start(TempWorld::empty().unwrap(), reference_settings(), 3).shutdown();
    let pregenerated = records(world.path());
    assert_eq!(pregenerated.len(), 49);
    std::thread::sleep(Duration::from_millis(1100));

    let plank = start(world, reference_settings(), 3);
    visit(&plank, "Visitor");
    let world = plank.shutdown();
    let after = records(world.path());
    for (pos, before) in &pregenerated {
        assert!(
            after[pos].timestamp > before.timestamp,
            "{pos} was not rewritten"
        );
        assert_only_tick_metadata_advanced(before, &after[pos], &pos.to_string());
    }
}

/// Stores noise settings Plank cannot generate (a custom id with no definition) for the
/// overworld of `world`; every built-in noise settings id is generated since M12.
fn use_unsupported_noise_settings(world: &Path) {
    let path = world.join("dimensions/minecraft/overworld/data/minecraft/world_gen_settings.dat");
    let mut root = read_gzip_nbt(&path)
        .unwrap()
        .expect("world_gen_settings.dat");
    let dimensions = root
        .compound_mut("data")
        .and_then(|data| data.compound_mut("dimensions"))
        .expect("dimensions");
    let key = if dimensions.compound("minecraft:overworld").is_some() {
        "minecraft:overworld"
    } else {
        "overworld"
    };
    dimensions
        .compound_mut(key)
        .and_then(|stem| stem.compound_mut("generator"))
        .expect("overworld generator")
        .insert("settings", "plank_test:custom_noise");
    write_atomic(&path, &encode_gzip_nbt(&root).unwrap()).unwrap();
}

/// e2e 11: a noise world Plank cannot generate (custom noise settings) is served as empty
/// chunks and nothing of it is written.
#[test]
fn an_unsupported_noise_world_is_served_empty_and_never_written() {
    let world = TempWorld::from_fixture("terrain").unwrap();
    use_unsupported_noise_settings(world.path());
    let before = world_scan::snapshot(world.path()).unwrap();
    let plank = start(world, reference_settings(), 0);
    let trace = visit(&plank, "Explorer");
    let world = plank.shutdown();

    let login = compare::first_login(&trace).unwrap();
    assert!(!login.spawn.is_flat);
    assert_eq!(login.spawn.sea_level.0, 63);
    assert!(
        compare::chunk_views(&trace, OVERWORLD_SECTIONS)
            .unwrap()
            .len()
            >= VIEW_CHUNKS
    );
    let regions = region_dir(world.path());
    let written = std::fs::read_dir(&regions).map_or(0, |entries| {
        entries
            .filter_map(Result::ok)
            .filter(|e| e.path().extension().is_some_and(|x| x == "mca"))
            .count()
    });
    assert_eq!(
        written, 0,
        "no region file may be written for a noise world"
    );
    let after = world_scan::snapshot(world.path()).unwrap();
    world_scan::assert_untouched(&before, &after, FOREIGN).unwrap();
}

/// e2e 12: a player file that cannot be read kicks with R61's literal text and changes
/// nothing in `players/data`.
#[test]
fn an_unreadable_player_file_kicks_and_changes_nothing() {
    let world = TempWorld::from_fixture("flat").unwrap();
    let path = player_file(world.path(), DIFF_JOIN);
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    let data = world.path().join("players/data");
    let before = world_scan::snapshot(&data).unwrap();

    let plank = start(world, reference_settings(), 0);
    let addr = plank.local_addr();
    let error = runtime().block_on(async {
        let mut session = match Session::join(addr, DIFF_JOIN).await {
            Err(error) => return error,
            Ok(session) => session,
        };
        session
            .wait_chunks(1, Duration::from_secs(10))
            .await
            .expect_err("the join must be kicked")
    });
    assert_eq!(
        kicked(&error).reason,
        "Your player data could not be read; please try again later."
    );
    let world = plank.shutdown();
    assert_eq!(
        world_scan::snapshot(&world.path().join("players/data")).unwrap(),
        before
    );
}
