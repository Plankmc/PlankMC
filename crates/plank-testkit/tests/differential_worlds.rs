//! Worlds Paper saved, served by Plank exactly as Paper serves them (M3 W4-B, design §7.4
//! "A-lite" and "A + A2").
//!
//! Run with `cargo nextest run -p plank-testkit --features docker --test docker --profile docker
//! -E 'test(/^differential_worlds::/)'`.
//! Joins go only to throwaways and Plank; the long-lived `plank-paper-terrain` container is only
//! flushed and copied.

#![cfg(feature = "docker")]
// Test code: panicking on failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use plank_anvil::inspect;
use plank_anvil::nbt_file::{encode_gzip_nbt, read_gzip_nbt};
use plank_app::ServerSettings;
use plank_config::PlankConfig;
use plank_data::dimension::dimension_type;
use plank_nbt::{Compound, Tag};
use plank_net::RconSettings;
use plank_testkit::client::{JoinTrace, Session};
use plank_testkit::compare::{self, ChunkView, OVERWORLD_SECTIONS};
use plank_testkit::fixtures::{self, copy_tree, workspace_root};
use plank_testkit::harness::{
    PlankUnderTest, TempWorld, launch_config_with, reference_settings, reference_world,
    start_plank_launch,
};
use plank_testkit::paper::{
    PaperProps, TERRAIN_CONTAINER, ThrowawayPaper, docker, docker_cp_out, reference_rcon,
};
use plank_testkit::rcon::RconTarget;
use plank_testkit::world_scan::{self, SettleOptions};
use plank_types::{ChunkPos, offline_uuid};

use crate::local_services::with_local_services;
use crate::paper_log::assert_no_line_with;

const OVERWORLD: &str = "dimensions/minecraft/overworld";
const WAIT: Duration = Duration::from_secs(180);
/// Paths a Plank run must leave alone. Since M12 the nether's and the end's `data/paper/`
/// documents are written as Paper writes them; their chunks and vanilla data are not.
const FOREIGN: &[&str] = &[
    "dimensions/minecraft/the_nether/region/**",
    "dimensions/minecraft/the_nether/entities/**",
    "dimensions/minecraft/the_nether/poi/**",
    "dimensions/minecraft/the_nether/data/minecraft/**",
    "dimensions/minecraft/the_end/region/**",
    "dimensions/minecraft/the_end/entities/**",
    "dimensions/minecraft/the_end/poi/**",
    "dimensions/minecraft/the_end/data/minecraft/**",
];
/// `level.dat` `Data` keys a Plank level save may change (R54).
const LEVEL_KEYS: &[&str] = &[
    "Time",
    "LastPlayed",
    "LevelName",
    "GameType",
    "DataVersion",
    "version",
    "Version",
    "ServerBrands",
    "WasModded",
    "version_history",
    "paperSpawnDimension",
];
/// Player file keys a Plank save owns (R64; since M7 also the inventory, the ender chest and
/// the recipe book, which vanilla writes on every player save even when they are empty).
const PLAYER_KEYS: &[&str] = &[
    "Inventory",
    "EnderItems",
    "recipeBook",
    "Pos",
    "Rotation",
    "Motion",
    "OnGround",
    "fall_distance",
    "Dimension",
    "playerGameType",
    "previousPlayerGameType",
    "abilities",
    "SelectedItemSlot",
    "DataVersion",
    "UUID",
    "WorldUUIDMost",
    "WorldUUIDLeast",
    "bukkit",
    "Paper",
    "Health",
    "DeathTime",
    "RootVehicle",
    // The warden spawn tracker (M11c2 SC): its tick counter advances with the session length.
    "warden_spawn_tracker",
];
/// Keys every player save writes, as Paper's does: the living keys (M10 D22), the experience
/// (XP W3) and the food (FO W3). A file without them (the hand-written `DiffAnvil`) gains them;
/// a file that has them (Paper-saved) keeps them as they were, which [`PLAYER_KEYS`] does not
/// excuse.
const PLAYER_KEYS_ADDED: &[&str] = &[
    "AbsorptionAmount",
    // Vanilla's LivingEntity always writes it (M10b W1a).
    "current_impulse_context_reset_grace_time",
    "Air",
    "Fire",
    "HurtTime",
    "attributes",
    "Score",
    "XpLevel",
    "XpP",
    "XpSeed",
    "XpTotal",
    "foodExhaustionLevel",
    "foodLevel",
    "foodSaturationLevel",
    "foodTickTimer",
    // Vanilla's Entity and ServerPlayer always write them (M12 Q2, Q3).
    "PortalCooldown",
    "seenCredits",
];
/// The values a player save adds to a file that lacks them: what the official server and
/// Paper write for a spectator that never used any of it. Accepted as additions only, with
/// exactly these values ([`added_as_expected`]).
fn player_values_added() -> Compound {
    let mut brain = Compound::new();
    brain.insert("memories", Compound::new());
    Compound::new()
        .with("Invulnerable", Tag::Byte(0))
        .with("FallFlying", Tag::Byte(0))
        .with("Brain", brain)
        .with("SleepTimer", Tag::Short(0))
        .with("spawn_extra_particles_on_fall", Tag::Byte(0))
        .with("post_effects", Tag::List(Vec::new()))
}

/// `changed` without the keys of `expected` that `before` lacked and `after` holds with the
/// expected value.
fn added_as_expected(
    mut changed: BTreeSet<String>,
    before: &Compound,
    after: &Compound,
    expected: &Compound,
) -> BTreeSet<String> {
    changed.retain(|k| {
        !(before.get(k).is_none() && expected.get(k).is_some() && after.get(k) == expected.get(k))
    });
    changed
}

#[test]
fn only_an_addition_with_the_expected_value_is_accepted() {
    let expected = player_values_added();
    let changed: BTreeSet<String> = ["SleepTimer".to_owned()].into();
    let empty = Compound::new();
    let zero = Compound::new().with("SleepTimer", Tag::Short(0));
    let other = Compound::new().with("SleepTimer", Tag::Short(3));
    let kept = |before: &Compound, after: &Compound| {
        added_as_expected(changed.clone(), before, after, &expected)
    };
    assert!(kept(&empty, &zero).is_empty());
    // Another value, a changed value and a removed key stay reported.
    assert_eq!(kept(&empty, &other), changed);
    assert_eq!(kept(&other, &zero), changed);
    assert_eq!(kept(&zero, &empty), changed);
}

/// Paper log lines that mean a chunk Plank rewrote was not taken as is (A2).
const A2_FORBIDDEN: &[&str] = &[
    "Failed to",
    "Exception",
    "chunk data will be lost",
    "Ignoring heightmap data",
    "wrong location",
    "Recoverable error",
];

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn read_nbt(path: &Path) -> Compound {
    read_gzip_nbt(path).unwrap().expect("file exists")
}

fn copy_of(world: &Path) -> TempWorld {
    let copy = TempWorld::empty().unwrap();
    std::fs::remove_dir(copy.path()).unwrap();
    copy_tree(world, copy.path()).unwrap();
    copy
}

fn plank_settings(view_distance: u8) -> ServerSettings {
    ServerSettings {
        view_distance,
        simulation_distance: view_distance,
        ..reference_settings()
    }
}

/// RCON password of [`start_frozen_plank`].
const FROZEN_RCON_PASSWORD: &str = "worlds-frozen";

/// Plank on `world` with RCON on 127.0.0.1, frozen with `tick freeze` before anyone joins (no
/// chunk ticks before then), like a frozen throwaway Paper: since M9 Plank runs the scheduled
/// ticks a settled world still holds, and chunk packets must be compared before they run.
fn start_frozen_plank(world: TempWorld, settings: ServerSettings) -> PlankUnderTest {
    let config = reference_world(world.path());
    let mut launch =
        launch_config_with(&world, settings, config, None, PlankConfig::default()).unwrap();
    launch.rcon = Some(RconSettings {
        bind: SocketAddr::from(([127, 0, 0, 1], 0)),
        password: FROZEN_RCON_PASSWORD.to_owned(),
    });
    let plank = start_plank_launch(world, launch).unwrap();
    let mut rcon = RconTarget::new(plank.rcon_addr().unwrap(), FROZEN_RCON_PASSWORD)
        .wait_ready(Duration::from_secs(30))
        .unwrap();
    let out = rcon.command("tick freeze").unwrap();
    assert!(
        out.to_ascii_lowercase().contains("frozen"),
        "tick freeze answered {out:?}"
    );
    plank
}

/// Every entity of the overworld's entity regions by chunk: `<id> <UUID> <Pos>`.
fn entity_summary(world: &Path) -> BTreeMap<ChunkPos, BTreeSet<String>> {
    let dir = world.join("dimensions/minecraft/overworld/entities");
    let mut out = BTreeMap::new();
    let Ok(files) = std::fs::read_dir(&dir) else {
        return out;
    };
    for file in files {
        let path = file.unwrap().path();
        if world_scan::region_coords(&path).is_none() {
            continue;
        }
        for record in world_scan::read_region(&path).unwrap() {
            let Some(root) = record.nbt() else {
                continue;
            };
            let Some(entities) = root.list("Entities") else {
                continue;
            };
            let summary: BTreeSet<String> = entities
                .iter()
                .filter_map(|tag| match tag {
                    Tag::Compound(entity) => Some(entity),
                    _ => None,
                })
                .map(|entity| {
                    format!(
                        "{} {:?} {:?}",
                        entity.get("id").and_then(Tag::as_str).unwrap_or("?"),
                        entity.get("UUID"),
                        entity.get("Pos"),
                    )
                })
                .collect();
            if !summary.is_empty() {
                out.insert(record.pos, summary);
            }
        }
    }
    out
}

/// Joins, reads until the chunk count has not grown for 3 s (at least `min`), quits.
async fn capture(addr: SocketAddr, name: &str, min: usize) -> JoinTrace {
    let mut session = Session::join(addr, name).await.unwrap();
    session.wait_chunks(min, WAIT).await.unwrap();
    let mut seen = session.trace().chunks;
    loop {
        session.pump_for(Duration::from_secs(3)).await.unwrap();
        let now = session.trace().chunks;
        if now == seen {
            break;
        }
        seen = now;
    }
    session.disconnect().await.unwrap()
}

fn views(trace: &JoinTrace) -> BTreeMap<(i32, i32), ChunkView> {
    compare::chunk_views(trace, OVERWORLD_SECTIONS).unwrap()
}

/// Compares the chunks of `compared` in both traces; returns how many were compared.
fn assert_same_chunks(
    paper: &JoinTrace,
    plank: &JoinTrace,
    compared: &BTreeSet<ChunkPos>,
) -> usize {
    let paper = views(paper);
    let plank = views(plank);
    let mut count = 0;
    let mut problems = Vec::new();
    for pos in compared {
        let key = (pos.x, pos.z);
        let (Some(a), Some(b)) = (paper.get(&key), plank.get(&key)) else {
            continue;
        };
        count += 1;
        for diff in compare::diff_chunk(a, b) {
            problems.push(format!("{pos}: {diff}"));
        }
    }
    assert!(
        problems.is_empty(),
        "{} differences, first ones:\n{}",
        problems.len(),
        problems[..problems.len().min(20)].join("\n")
    );
    count
}

/// Keys whose values differ between two compounds (added and removed keys included).
fn changed_keys(before: &Compound, after: &Compound) -> BTreeSet<String> {
    let keys: BTreeSet<&str> = before
        .iter()
        .map(|(k, _)| k)
        .chain(after.iter().map(|(k, _)| k))
        .collect();
    keys.into_iter()
        .filter(|k| before.get(k) != after.get(k))
        .map(str::to_owned)
        .collect()
}

/// Whether a stored player value is an empty compound (Paper writes its empty maps).
fn is_empty_compound(tag: &Tag) -> bool {
    tag.as_compound().is_some_and(Compound::is_empty)
}

/// The keys of [`changed_keys`] less those of `added` that `before` lacked.
fn without_added(
    mut changed: BTreeSet<String>,
    before: &Compound,
    added: &[&str],
) -> BTreeSet<String> {
    changed.retain(|k| !(added.contains(&k.as_str()) && before.get(k).is_none()));
    changed
}

fn assert_only(changed: &BTreeSet<String>, allowed: &[&str], what: &str) {
    let extra: Vec<&String> = changed
        .iter()
        .filter(|k| !allowed.contains(&k.as_str()))
        .collect();
    assert!(extra.is_empty(), "{what}: unexpected changes to {extra:?}");
}

/// A-lite: the flat fixture, reloaded by Paper, and the same world served by Plank.
#[test]
fn flat_world_parity() {
    let scratch = tempfile::tempdir().unwrap();
    let w0 = scratch.path().join("w0");
    copy_tree(&fixtures::path("worlds/flat"), &w0).unwrap();

    // Pass 1: Paper generates the surroundings and writes DiffWorld.dat.
    let mut paper = ThrowawayPaper::start(&w0, &PaperProps::flat(10)).unwrap();
    for rule in [
        "gamerule random_tick_speed 0",
        "gamerule mob_griefing false",
    ] {
        paper.rcon(rule).unwrap();
    }
    runtime().block_on(capture(paper.addr(), "DiffWorld", 400));
    // Pass 2 on reloaded chunks (reloaded light differs from freshly generated light).
    paper.restart().unwrap();
    paper.freeze().unwrap();
    let paper_trace = runtime().block_on(capture(paper.addr(), "DiffWorld", 400));
    let captured = scratch.path().join("captured");
    paper.stop_and_copy_world(&captured).unwrap();

    let regions = captured.join(OVERWORLD).join("region");
    let stored = world_scan::chunk_records(&regions).unwrap();
    let compared = world_scan::full_with_full_neighbours(&regions).unwrap();
    let player_path = captured
        .join("players/data")
        .join(format!("{}.dat", offline_uuid("DiffWorld")));
    let player_before = read_nbt(&player_path);
    let before = world_scan::snapshot(&captured).unwrap();

    // Frozen like Paper's second pass: the hostile mobs Paper's first pass spawned around the
    // survival player load as live mobs (M11a) and would otherwise attack it, changing its
    // health and food in the player file.
    let plank = start_frozen_plank(copy_of(&captured), plank_settings(10));
    let plank_trace = runtime().block_on(capture(plank.local_addr(), "DiffWorld", 400));
    let world = plank.shutdown();

    compare::login_eq(&paper_trace, &plank_trace).unwrap();
    compare::first_position_eq(&paper_trace, &plank_trace).unwrap();
    let paper_set: BTreeSet<_> = views(&paper_trace).into_keys().collect();
    let plank_set: BTreeSet<_> = views(&plank_trace).into_keys().collect();
    assert_eq!(paper_set.len(), 473, "Paper's view");
    assert_eq!(paper_set, plank_set, "the same chunks are sent");
    let in_view: BTreeSet<ChunkPos> = compared
        .iter()
        .filter(|p| paper_set.contains(&(p.x, p.z)))
        .copied()
        .collect();
    let count = assert_same_chunks(&paper_trace, &plank_trace, &in_view);
    println!("flat: compared {count} of {} chunks", paper_set.len());
    assert!(
        count * 10 >= paper_set.len() * 9,
        "only {count} chunks compared"
    );

    // On disk: Paper's FULL records unchanged; new records only where Paper had none or a proto.
    let after = world_scan::chunk_records(&world.path().join(OVERWORLD).join("region")).unwrap();
    for (pos, record) in &after {
        match stored.get(pos) {
            Some(old) if old.is_full() => assert_eq!(old.raw, record.raw, "FULL {pos} changed"),
            _ => {}
        }
    }
    let player_after = read_nbt(
        &world
            .path()
            .join("players/data")
            .join(format!("{}.dat", offline_uuid("DiffWorld"))),
    );
    let mut changed = without_added(
        changed_keys(&player_before, &player_after),
        &player_before,
        PLAYER_KEYS_ADDED,
    );
    // The Paper-written file (read before Plank runs) held `equipment: {}` in 2 of 6 runs,
    // while Plank's save never has the key: vanilla stores it only for non-empty equipment
    // (`LivingEntity.saveWithoutId`, and the equipment codec drops empty stacks), so the empty
    // compound is Paper's own save artifact. Tolerated in that one direction only.
    changed.retain(|key| {
        !(key == "equipment"
            && player_before.get(key).is_some_and(is_empty_compound)
            && player_after.get(key).is_none())
    });
    // Name the values of every unexpected key, so a new one says what changed.
    for key in changed
        .iter()
        .filter(|k| !PLAYER_KEYS.contains(&k.as_str()))
    {
        println!(
            "player file {key}: Paper {:?} / Plank {:?}",
            player_before.get(key),
            player_after.get(key)
        );
    }
    assert_only(&changed, PLAYER_KEYS, "player file");
    let snapshot_after = world_scan::snapshot(world.path()).unwrap();
    world_scan::assert_untouched(&before, &snapshot_after, FOREIGN).unwrap();
}

/// Writes `players/data/<DiffAnvil>.dat`: a spectator at (8.5, 120, 8.5) in `world`.
fn inject_diff_anvil(world: &Path) {
    let metadata = read_nbt(&world.join(OVERWORLD).join("data/paper/metadata.dat"));
    let parts = metadata
        .compound("data")
        .unwrap()
        .int_array("uuid")
        .unwrap()
        .to_vec();
    let join = |hi: i32, lo: i32| (i64::from(hi) << 32) | i64::from(lo.cast_unsigned());
    let uuid = offline_uuid("DiffAnvil").as_u128();
    #[allow(clippy::cast_possible_truncation)]
    let player_uuid: Vec<i32> = (0..4)
        .map(|i| ((uuid >> (96 - 32 * i)) as u32).cast_signed())
        .collect();
    let root = Compound::new()
        .with("DataVersion", 5023i32)
        .with(
            "Pos",
            Tag::List(vec![Tag::Double(8.5), Tag::Double(120.0), Tag::Double(8.5)]),
        )
        .with(
            "Rotation",
            Tag::List(vec![Tag::Float(0.0), Tag::Float(0.0)]),
        )
        .with("Dimension", "minecraft:overworld")
        .with("playerGameType", 3i32)
        .with("UUID", Tag::IntArray(player_uuid))
        .with("WorldUUIDMost", join(parts[0], parts[1]))
        .with("WorldUUIDLeast", join(parts[2], parts[3]));
    let dir = world.join("players/data");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(format!("{}.dat", offline_uuid("DiffAnvil"))),
        encode_gzip_nbt(&root).unwrap(),
    )
    .unwrap();
}

/// Copies the long-lived terrain reference world (flushed first) to `dest`.
fn copy_terrain_reference(dest: &Path) {
    let compose = workspace_root().join("docker/paper/compose.yml");
    docker([
        "compose".to_owned(),
        "-f".to_owned(),
        compose.to_string_lossy().into_owned(),
        "--profile".to_owned(),
        "terrain".to_owned(),
        "up".to_owned(),
        "-d".to_owned(),
        "--wait".to_owned(),
        "paper-terrain".to_owned(),
    ])
    .unwrap();
    reference_rcon(TERRAIN_CONTAINER, "save-all flush").unwrap();
    docker_cp_out(TERRAIN_CONTAINER, "/data/world", dest).unwrap();
    let lock = dest.join("session.lock");
    if lock.exists() {
        std::fs::remove_file(lock).unwrap();
    }
}

/// A + A2: Paper's noise terrain, settled; Plank serves the stored chunks exactly as Paper does
/// and leaves them untouched (A); Paper serves Plank-rewritten chunks exactly as its own (A2).
#[test]
#[allow(clippy::too_many_lines)] // one scenario shared by A and A2, as in the design
fn terrain_world_parity() {
    let scratch = tempfile::tempdir().unwrap();
    let src = scratch.path().join("src");
    copy_terrain_reference(&src);

    // S: settled in T1.
    let mut t1 = ThrowawayPaper::start(&src, &PaperProps::normal(6)).unwrap();
    let report = world_scan::settle(&mut t1, &SettleOptions::default()).unwrap();
    println!("settled: {report:?}");
    let s = scratch.path().join("S");
    t1.stop_and_copy_world(&s).unwrap();
    inject_diff_anvil(&s);
    let regions = s.join(OVERWORLD).join("region");
    let compared_area = world_scan::full_with_full_neighbours(&regions).unwrap();

    // T2 and Plank on copies of S.
    let t2_world = copy_of(&s);
    let mut t2 = ThrowawayPaper::start(t2_world.path(), &PaperProps::normal(6)).unwrap();
    t2.freeze().unwrap();
    let paper_trace = runtime().block_on(capture(t2.addr(), "DiffAnvil", 150));
    drop(t2);

    let before = world_scan::snapshot(&s).unwrap();
    let level_before = read_nbt(&s.join("level.dat"));
    let player_name = format!("{}.dat", offline_uuid("DiffAnvil"));
    let player_before = read_nbt(&s.join("players/data").join(&player_name));
    // Frozen like T2, so the ticks left in S do not run before Plank sends the chunks.
    let plank = start_frozen_plank(copy_of(&s), plank_settings(6));
    let plank_trace = runtime().block_on(capture(plank.local_addr(), "DiffAnvil", 150));
    let world = plank.shutdown();

    // A: the join and the chunks.
    compare::login_eq(&paper_trace, &plank_trace).unwrap();
    compare::first_position_eq(&paper_trace, &plank_trace).unwrap();
    let login = compare::first_login(&plank_trace).unwrap();
    assert!(!login.spawn.is_flat);
    assert_eq!(login.spawn.sea_level.0, 63);
    assert_eq!(login.spawn.game_mode.0, 3);
    let paper_set: BTreeSet<_> = views(&paper_trace).into_keys().collect();
    let plank_set: BTreeSet<_> = views(&plank_trace).into_keys().collect();
    let in_both: BTreeSet<ChunkPos> = compared_area
        .iter()
        .filter(|p| paper_set.contains(&(p.x, p.z)) && plank_set.contains(&(p.x, p.z)))
        .copied()
        .collect();
    let count = assert_same_chunks(&paper_trace, &plank_trace, &in_both);
    println!(
        "terrain A: compared {count} chunks (Paper sent {}, Plank {})",
        paper_set.len(),
        plank_set.len()
    );
    assert!(count >= 150, "only {count} chunks compared");

    // A, on disk: a spectator in volatile noise terrain changes no chunk data. The world's
    // mobs load as live records (M11a) and are written back when their chunks unload, as
    // Paper does, so the entity regions are compared by content: the same entities (type,
    // UUID, position: the server is frozen) in the same chunks.
    let after = world_scan::snapshot(world.path()).unwrap();
    let mut kept = FOREIGN.to_vec();
    kept.extend([
        "dimensions/minecraft/overworld/region/**",
        "dimensions/minecraft/overworld/poi/**",
    ]);
    world_scan::assert_untouched(&before, &after, &kept).unwrap();
    assert_eq!(
        entity_summary(&s),
        entity_summary(world.path()),
        "the overworld's entities changed"
    );
    let level_after = read_nbt(&world.path().join("level.dat"));
    assert_only(
        &changed_keys(
            level_before.compound("Data").unwrap(),
            level_after.compound("Data").unwrap(),
        ),
        LEVEL_KEYS,
        "level.dat",
    );
    let player_after = read_nbt(&world.path().join("players/data").join(&player_name));
    let values = player_values_added();
    // The hand-written file holds none of them, and the save must write every one.
    for (key, value) in values.iter() {
        assert_eq!(player_after.get(key), Some(value), "player file {key}");
    }
    assert_only(
        &added_as_expected(
            without_added(
                changed_keys(&player_before, &player_after),
                &player_before,
                PLAYER_KEYS_ADDED,
            ),
            &player_before,
            &player_after,
            &values,
        ),
        PLAYER_KEYS,
        "player file",
    );

    // A2: Plank rewrites every FULL chunk; Paper serves them exactly as its own.
    let rewritten = copy_of(&s);
    let report = inspect::rewrite_full_chunks(
        &rewritten.path().join(OVERWORLD).join("region"),
        dimension_type("minecraft:overworld").unwrap(),
        None,
    )
    .unwrap();
    println!("A2: {report:?}");
    assert!(report.rewritten > 0);
    let (props, _services) = with_local_services(PaperProps::normal(6));
    let mut t3 = ThrowawayPaper::start(rewritten.path(), &props).unwrap();
    t3.freeze().unwrap();
    let rewritten_trace = runtime().block_on(capture(t3.addr(), "DiffAnvil", 150));
    let log = t3.log().unwrap();
    drop(t3);
    assert_no_line_with(&log, A2_FORBIDDEN);
    let rewritten_set: BTreeSet<_> = views(&rewritten_trace).into_keys().collect();
    let in_both: BTreeSet<ChunkPos> = compared_area
        .iter()
        .filter(|p| paper_set.contains(&(p.x, p.z)) && rewritten_set.contains(&(p.x, p.z)))
        .copied()
        .collect();
    let count = assert_same_chunks(&paper_trace, &rewritten_trace, &in_both);
    println!("terrain A2: compared {count} chunks");
    assert!(count >= 150, "only {count} chunks compared");
}

/// The overworld's `initialized` flag and spawn as a stored world's
/// `paper/level_overrides` holds them.
fn initialized_and_spawn(world: &Path) -> (Option<bool>, Option<Vec<i32>>) {
    let path = world.join(OVERWORLD).join("data/paper/level_overrides.dat");
    let root = read_gzip_nbt(&path).unwrap().unwrap();
    let data = root.compound("data").unwrap();
    let pos = data.compound("spawn").and_then(|s| s.int_array("pos"));
    (data.boolean("initialized"), pos.map(<[i32]>::to_vec))
}

/// A world whose first Plank start died before its spawn search, opened by Paper: Paper
/// searches, and stores what it finds for a fresh world of the seed.
#[test]
fn paper_searches_the_spawn_of_a_half_made_plank_world() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let scratch = tempfile::tempdir().unwrap();
    let half_made = scratch.path().join("half-made");
    let props = PaperProps::normal(2);
    let options = plank_anvil::AnvilOptions::new(
        half_made.clone(),
        "world".to_owned(),
        plank_anvil::NewWorldOptions {
            seed: props.seed,
            game_mode: plank_types::GameMode::Survival,
            difficulty: plank_types::Difficulty::Easy,
            hardcore: false,
            preset: plank_anvil::WorldPreset::Normal,
            generate_structures: true,
            spawn_y: 64,
        },
    );
    drop(plank_anvil::open_world(options).unwrap());
    assert_eq!(
        initialized_and_spawn(&half_made),
        (Some(false), Some(vec![0, 64, 0]))
    );

    let resumed = scratch.path().join("resumed");
    ThrowawayPaper::start(&half_made, &props)
        .unwrap()
        .stop_and_copy_world(&resumed)
        .unwrap();
    let fresh = scratch.path().join("fresh");
    ThrowawayPaper::start(&scratch.path().join("none"), &props)
        .unwrap()
        .stop_and_copy_world(&fresh)
        .unwrap();

    // Paper's own height at (0, 0) differs from run to run for this seed (69 or 71, seen on
    // fresh worlds), so the two runs are not compared block for block.
    for world in [&resumed, &fresh] {
        let (initialized, spawn) = initialized_and_spawn(world);
        assert_eq!(initialized, Some(true));
        let spawn = spawn.unwrap();
        assert_eq!([spawn[0], spawn[2]], [0, 0], "{spawn:?}");
        assert!([69, 71].contains(&spawn[1]), "{spawn:?}");
    }
}
