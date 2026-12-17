//! Worlds Plank writes open in Paper (M3 W4-C, design §7.4 "B" and "B-vanilla").
//!
//! Run with `cargo nextest run -p plank-testkit --features docker --test docker --profile docker
//! -E 'test(/^differential_save::/)'`.
//! Every Paper process is a throwaway; the long-lived reference containers are never joined.

#![cfg(feature = "docker")]
// Test code: panicking on failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use plank_anvil::SessionLock;
use plank_anvil::nbt_file::read_gzip_nbt;
use plank_app::ServerSettings;
use plank_data::version;
use plank_nbt::{Compound, Tag};
use plank_server::WorldConfig;
use plank_testkit::client::{JoinTrace, Session, SystemMessage};
use plank_testkit::compare::{self, OVERWORLD_SECTIONS};
use plank_testkit::fixtures::{copy_tree, target_dir};
use plank_testkit::harness::{
    PlankUnderTest, TempWorld, reference_settings, reference_world, start_plank_in,
};
use plank_testkit::paper::{PaperProps, ThrowawayExtras, ThrowawayPaper};
use plank_testkit::world_scan;
use plank_types::{ChunkPos, GameMode, offline_uuid};
use serde_json::Value;
use sha1::{Digest, Sha1};

use crate::local_services::with_local_services;

const OVERWORLD: &str = "dimensions/minecraft/overworld";
const NETHER: &str = "dimensions/minecraft/the_nether";
const END: &str = "dimensions/minecraft/the_end";
const WAIT: Duration = Duration::from_secs(180);

/// Paper log lines that mean a world Plank wrote was not taken as is.
const FORBIDDEN: &[&str] = &[
    "Regenerating settings",
    "World gen settings file is missing",
    "Starting Vanilla import",
    "Failed to",
    "Exception",
    " ERROR",
    "wrong location",
    "Recoverable error",
    "Unknown respawn dimension",
    "Ignoring heightmap data",
];

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn creative() -> ServerSettings {
    ServerSettings {
        game_mode: GameMode::Creative,
        ..reference_settings()
    }
}

fn config(pregen_radius: u32) -> WorldConfig {
    WorldConfig {
        pregen_radius,
        pregen_threads: 2,
        ..reference_world(Path::new("unused"))
    }
}

fn read_nbt(path: &Path) -> Compound {
    read_gzip_nbt(path).unwrap().expect("file exists")
}

/// A private copy of `world` in a new temporary server folder.
fn copy_of(world: &Path) -> TempWorld {
    let copy = TempWorld::empty().unwrap();
    std::fs::remove_dir(copy.path()).unwrap();
    copy_tree(world, copy.path()).unwrap();
    copy
}

/// A path for a world that does not exist yet, inside `dir`.
fn fresh(dir: &tempfile::TempDir, name: &str) -> PathBuf {
    dir.path().join(name)
}

/// Joins, reads until the chunk count has not grown for 3 s (at least `min` chunks), quits.
async fn visit(addr: SocketAddr, name: &str, min: usize) -> JoinTrace {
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

/// Every file below `world/level`, relative to it, with `/` separators, sorted (none when the
/// folder does not exist).
fn files_under(world: &Path, level: &str) -> Vec<String> {
    let root = world.join(level);
    let mut out = Vec::new();
    if !root.exists() {
        return out;
    }
    let mut stack = vec![root.clone()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                let relative = path.strip_prefix(&root).unwrap();
                let parts: Vec<String> = relative
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect();
                out.push(parts.join("/"));
            }
        }
    }
    out.sort();
    out
}

/// The bytes of every file in the nether's and the end's folders, by path.
fn level_bytes_of(world: &Path) -> Vec<(String, Vec<u8>)> {
    [NETHER, END]
        .iter()
        .flat_map(|level| {
            files_under(world, level).into_iter().map(move |file| {
                let bytes = std::fs::read(world.join(level).join(&file)).unwrap();
                (format!("{level}/{file}"), bytes)
            })
        })
        .collect()
}

fn assert_clean_log(log: &str) {
    for needle in FORBIDDEN {
        let hits: Vec<&str> = log.lines().filter(|l| l.contains(needle)).collect();
        assert!(
            hits.is_empty(),
            "Paper logged {needle:?}:\n{}",
            hits.join("\n")
        );
    }
}

fn chunk_set(trace: &JoinTrace) -> BTreeSet<ChunkPos> {
    compare::chunk_views(trace, OVERWORLD_SECTIONS)
        .unwrap()
        .keys()
        .map(|&(x, z)| ChunkPos::new(x, z))
        .collect()
}

/// B: a world Plank created, pregenerated and saved opens in Paper unchanged, even with
/// adversarial `server.properties`.
#[test]
#[allow(clippy::too_many_lines)] // one scenario, steps 1–9 of the design
fn plank_world_opens_in_paper() {
    // 1–2. Plank creates the world, a creative player walks and quits, Plank stops.
    let plank: PlankUnderTest =
        start_plank_in(TempWorld::empty().unwrap(), creative(), config(8), None).unwrap();
    let addr = plank.local_addr();
    runtime().block_on(async {
        let mut session = Session::join(addr, "DiffSave").await.unwrap();
        session.wait_chunks(473, WAIT).await.unwrap();
        session.walk_to(40.5, -60.0, -23.5).await.unwrap();
        session.pump_for(Duration::from_secs(3)).await.unwrap();
        session.disconnect().await.unwrap();
    });
    let world = plank.shutdown();
    let dir = world.path();

    // 3. Static checks.
    let level_bytes = std::fs::read(dir.join("level.dat")).unwrap();
    assert_eq!(&level_bytes[..2], &[0x1f, 0x8b], "level.dat is gzip");
    let level = read_nbt(&dir.join("level.dat"));
    let data = level.compound("Data").unwrap();
    assert_eq!(data.int("DataVersion"), Some(5023));
    assert_eq!(data.int("version"), Some(19133));
    let player_path = dir
        .join("players/data")
        .join(format!("{}.dat", offline_uuid("DiffSave")));
    let player = read_nbt(&player_path);
    assert_eq!(player.int("playerGameType"), Some(1));
    assert_eq!(player.string("Dimension"), Some("minecraft:overworld"));
    assert_eq!(
        player.numbers("Pos").unwrap(),
        vec![40.5, -60.0, -23.5],
        "saved position"
    );
    let regions = dir.join(OVERWORLD).join("region");
    for entry in std::fs::read_dir(&regions).unwrap() {
        let len = entry.unwrap().metadata().unwrap().len();
        assert_eq!(len % 4096, 0, "region files are padded to whole sectors");
    }
    drop(SessionLock::acquire(dir).expect("the lock can be re-acquired"));
    let plank_full = world_scan::full_chunks(&regions).unwrap();
    for x in -8..=8 {
        for z in -8..=8 {
            assert!(
                plank_full.contains(&ChunkPos::new(x, z)),
                "[{x}, {z}] missing"
            );
        }
    }
    assert!(
        !dir.join("data/minecraft").exists(),
        "no root data/minecraft"
    );
    // The nether and the end are off on both sides (`allow-nether`, `allow-end`), so, like
    // Paper, Plank neither loads nor saves them: nothing is written in their folders.
    assert_eq!(
        files_under(dir, NETHER),
        Vec::<String>::new(),
        "the nether's files"
    );
    assert_eq!(
        files_under(dir, END),
        Vec::<String>::new(),
        "the end's files"
    );
    let other_levels = level_bytes_of(dir);
    let second_copy = copy_of(dir);

    // 4. Paper with adversarial properties.
    let props = PaperProps {
        seed: 999,
        level_type: "minecraft:normal".to_owned(),
        game_mode: GameMode::Survival,
        ..PaperProps::flat(10)
    }
    .with("force-gamemode", "false");
    let (props, _services) = with_local_services(props);
    let mut paper = ThrowawayPaper::start(dir, &props).unwrap();
    paper.freeze().unwrap();

    // 5–6. Paper took Plank's settings as they are.
    assert_clean_log(&paper.log().unwrap());
    let seed = paper.rcon("seed").unwrap();
    assert!(seed.contains("[1234567890]"), "{seed}");

    // 7. The player joins Paper where Plank saved it; Paper generates nothing new around it.
    let paper_trace = runtime().block_on(visit(paper.addr(), "DiffSave", 300));
    let login = compare::first_login(&paper_trace).unwrap();
    assert_eq!(login.spawn.game_mode.0, 1, "creative kept");
    assert!(login.spawn.is_flat);
    assert_eq!(login.spawn.sea_level.0, -63);
    let position = compare::first_position(&paper_trace).unwrap();
    assert_eq!((position.x, position.y, position.z), (40.5, -60.0, -23.5));
    let paper_chunks = chunk_set(&paper_trace);
    let outside: Vec<&ChunkPos> = paper_chunks.difference(&plank_full).collect();
    println!(
        "Paper sent {} chunks, {} of them saved by Plank",
        paper_chunks.len(),
        paper_chunks.len() - outside.len()
    );
    assert!(
        outside.is_empty(),
        "Paper sent chunks Plank did not save: {outside:?}"
    );

    // 8. Plank on the second copy sends the same chunks over the intersection.
    let plank = start_plank_in(second_copy, creative(), config(8), None).unwrap();
    let plank_trace = runtime().block_on(visit(plank.local_addr(), "DiffSave", 300));
    plank.shutdown();
    let plank_login = compare::first_login(&plank_trace).unwrap();
    assert_eq!(login.spawn.hashed_seed, plank_login.spawn.hashed_seed);
    let paper_views = compare::chunk_views(&paper_trace, OVERWORLD_SECTIONS).unwrap();
    let plank_views = compare::chunk_views(&plank_trace, OVERWORLD_SECTIONS).unwrap();
    let mut compared = 0;
    let mut problems = Vec::new();
    for (pos, paper_view) in &paper_views {
        if let Some(plank_view) = plank_views.get(pos) {
            compared += 1;
            for diff in compare::diff_chunk(paper_view, plank_view) {
                problems.push(format!("{pos:?}: {diff}"));
            }
        }
    }
    println!("compared {compared} chunks");
    assert!(compared >= 300, "only {compared} chunks in both views");
    assert!(
        problems.is_empty(),
        "{}",
        problems[..problems.len().min(20)].join("\n")
    );

    // 9. After Paper saves, the world still opens in Plank and keeps the player's mode.
    let out = tempfile::tempdir().unwrap();
    let after = fresh(&out, "after");
    paper.stop_and_copy_world(&after).unwrap();
    // Paper (nether and end off, as in the other suites) keeps the other levels' documents.
    assert_eq!(
        level_bytes_of(&after),
        other_levels,
        "the nether's and the end's documents after Paper saved"
    );
    let player = read_nbt(
        &after
            .join("players/data")
            .join(format!("{}.dat", offline_uuid("DiffSave"))),
    );
    assert_eq!(player.int("playerGameType"), Some(1));
    let level = read_nbt(&after.join("level.dat"));
    assert_eq!(level.compound("Data").unwrap().int("GameType"), Some(0));
    start_plank_in(copy_of(&after), creative(), config(8), None)
        .unwrap()
        .shutdown();
}

/// B-vanilla: a vanilla-layout world (`SavedData` at the root) is imported by Plank without
/// touching the root files, and Paper then opens it without importing or regenerating.
#[test]
fn vanilla_layout_import_opens_in_paper() {
    let world = TempWorld::from_fixture("flat").unwrap();
    let dir = world.path().to_path_buf();
    let dim_data = dir.join(OVERWORLD).join("data");
    let root_data = dir.join("data/minecraft");
    std::fs::create_dir_all(&root_data).unwrap();
    for entry in std::fs::read_dir(dim_data.join("minecraft")).unwrap() {
        let entry = entry.unwrap();
        std::fs::rename(entry.path(), root_data.join(entry.file_name())).unwrap();
    }
    std::fs::remove_dir_all(dim_data.join("paper")).unwrap();
    let root_before = world_scan::snapshot(&root_data).unwrap();

    let plank = start_plank_in(world, reference_settings(), config(0), None).unwrap();
    runtime().block_on(visit(plank.local_addr(), "DiffImport", 300));
    let world = plank.shutdown();
    for file in [
        "minecraft/world_gen_settings.dat",
        "minecraft/world_clocks.dat",
        "minecraft/game_rules.dat",
        "minecraft/weather.dat",
        "paper/metadata.dat",
        "paper/level_overrides.dat",
    ] {
        assert!(dim_data.join(file).is_file(), "{file} was not imported");
    }
    assert_eq!(world_scan::snapshot(&root_data).unwrap(), root_before);

    let props = PaperProps {
        seed: 999,
        ..PaperProps::flat(10)
    };
    let (props, _services) = with_local_services(props);
    let paper = ThrowawayPaper::start(world.path(), &props).unwrap();
    let log = paper.log().unwrap();
    assert!(
        !log.contains("Starting Vanilla import"),
        "Paper imported again"
    );
    assert!(
        !log.contains("Regenerating settings"),
        "Paper regenerated settings"
    );
    let seed = paper.rcon("seed").unwrap();
    assert!(seed.contains("[1234567890]"), "{seed}");
    let out = tempfile::tempdir().unwrap();
    let after = fresh(&out, "after");
    paper.stop_and_copy_world(&after).unwrap();
    // Paper adds its own global SavedData (scoreboard, boss events, ...) at the root; the files
    // that were there stay byte-identical.
    let root_after = world_scan::snapshot(&after.join("data/minecraft")).unwrap();
    for (file, bytes) in &root_before {
        assert!(
            root_after.get(file) == Some(bytes),
            "Paper changed or removed data/minecraft/{}",
            file.display()
        );
    }
}

/// The mobs stored in the entity records of `chunks` in a world's overworld, by type.
fn stored_mobs(
    world: &Path,
    chunks: &BTreeSet<ChunkPos>,
) -> std::collections::BTreeMap<String, usize> {
    let mut out = std::collections::BTreeMap::new();
    let dir = world.join(OVERWORLD).join("entities");
    if !dir.exists() {
        return out;
    }
    for (pos, record) in world_scan::chunk_records(&dir).unwrap() {
        if !chunks.contains(&pos) {
            continue;
        }
        let Some(list) = record.nbt().and_then(|root| root.list("Entities")) else {
            continue;
        };
        for entity in list {
            if let plank_nbt::Tag::Compound(entity) = entity
                && let Some(id) = entity.string("id")
            {
                *out.entry(id.to_owned()).or_insert(0) += 1;
            }
        }
    }
    out
}

/// M11b, R25: Plank pregenerates a noise world as Paper does under Chunky: FULL chunks only,
/// each with its creature pass already run and its mobs in the entity record. Paper opens the
/// world as it is (no chunk regenerated, no pass run again) and has the very same mobs loaded
/// over the pregenerated square.
#[test]
fn plank_pregenerated_creatures_open_in_paper() {
    let config = WorldConfig {
        level_type: "minecraft:normal".to_owned(),
        ..config(4)
    };
    let plank: PlankUnderTest = start_plank_in(
        TempWorld::empty().unwrap(),
        reference_settings(),
        config,
        None,
    )
    .unwrap();
    // Nobody joins: the stored chunks are the pregenerated ones, untouched by the runtime.
    let world = plank.shutdown();
    let dir = world.path();
    let regions = dir.join(OVERWORLD).join("region");
    let records = world_scan::chunk_records(&regions).unwrap();
    assert_eq!(
        records.len(),
        81,
        "the 9 × 9 square, its margin never written"
    );
    for (pos, record) in &records {
        assert!(record.is_full(), "{pos:?} is {:?}", record.status());
    }
    let square: BTreeSet<ChunkPos> = records.keys().copied().collect();
    let plank_mobs = stored_mobs(dir, &square);
    println!("Plank's pregenerated mobs: {plank_mobs:?}");
    assert!(!plank_mobs.is_empty(), "the creature pass placed nothing");

    let min_x = square.iter().map(|p| p.x).min().unwrap() * 16;
    let min_z = square.iter().map(|p| p.z).min().unwrap() * 16;
    let side = 9 * 16 - 1;
    let selector = |kind: &str| {
        format!("@e[type={kind},x={min_x},y=-64,z={min_z},dx={side},dy=400,dz={side}]")
    };
    let props = PaperProps {
        level_type: "minecraft:normal".to_owned(),
        ..PaperProps::flat(10)
    };
    let (props, _services) = with_local_services(props);
    let mut paper = ThrowawayPaper::start(dir, &props).unwrap();
    paper.freeze().unwrap();
    // A visitor loads the square (and generates chunks around it, whose own passes stay in
    // their chunks, outside the square); the mobs are counted while it is still there.
    let rt = runtime();
    let mut session = rt.block_on(Session::join(paper.addr(), "Mobs")).unwrap();
    rt.block_on(session.wait_chunks(300, WAIT)).unwrap();
    rt.block_on(session.pump_for(Duration::from_secs(5)))
        .unwrap();
    let count = |kind: &str| -> usize {
        let answer = paper
            .rcon(&format!("execute if entity {}", selector(kind)))
            .unwrap();
        println!("Paper, {kind}: {answer}");
        answer
            .split("ount: ")
            .nth(1)
            .and_then(|n| n.trim().parse().ok())
            .unwrap_or(0)
    };
    let mut paper_mobs = std::collections::BTreeMap::new();
    for kind in plank_mobs.keys() {
        paper_mobs.insert(kind.clone(), count(kind));
    }
    let total = count("!minecraft:player");
    rt.block_on(session.disconnect()).unwrap();
    assert_clean_log(&paper.log().unwrap());
    assert_eq!(
        paper_mobs, plank_mobs,
        "the mobs Paper loaded over the square"
    );
    assert_eq!(
        total,
        plank_mobs.values().sum::<usize>(),
        "Paper has mobs of other kinds there"
    );
}

// ---------------------------------------------------------------------------------------------
// A whole world through both servers
// ---------------------------------------------------------------------------------------------

const ROUND_TRIP: &str = "RoundTrip";
/// Paper's per-dimension saved-data folder of the overworld.
const OVERWORLD_DATA: &str = "dimensions/minecraft/overworld/data";

/// `ops.json` that makes `name` an operator, for Paper's `/data` and Plank's server folder.
fn ops_json(name: &str) -> String {
    format!(
        r#"[{{"uuid":"{}","name":"{name}","level":4,"bypassesPlayerLimit":false}}]"#,
        offline_uuid(name)
    )
}

/// The commands run by the Paper session: one of every persisted kind.
const PAPER_COMMANDS: &[&str] = &[
    "gamerule keep_inventory true",
    "advancement grant @s only minecraft:story/root",
    "scoreboard objectives add audit dummy \"Audit\"",
    "scoreboard players set RoundTrip audit 7",
    "team add auditors",
    "team join auditors RoundTrip",
    "bossbar add audit:bar \"Audit Bar\"",
    "bossbar set audit:bar max 20",
    "bossbar set audit:bar value 7",
    "bossbar set audit:bar color red",
    "worldborder set 500",
    "worldborder center 10 10",
    "forceload add -16 -16 31 31",
    "setblock 4 -60 4 chest",
    "data merge block 4 -60 4 {Items:[{Slot:0b,id:\"minecraft:diamond\",count:3}]}",
    "summon villager 2 -60 2 {VillagerData:{profession:\"minecraft:farmer\",level:2,type:\"minecraft:plains\"}}",
    "summon item_frame 6 -60 6 {Facing:1b,Item:{id:\"minecraft:filled_map\",count:1,components:{\"minecraft:map_id\":0}}}",
    "give @s minecraft:diamond 5",
    "give @s minecraft:filled_map[minecraft:map_id=0] 1",
];

/// The commands run by the vanilla session, after Paper and Plank: another set of kinds.
const VANILLA_COMMANDS: &[&str] = &[
    "difficulty peaceful",
    "effect give @s minecraft:resistance 999 4 true",
    "scoreboard objectives add vanilla_audit dummy \"Vanilla Audit\"",
    "scoreboard players set RoundTrip vanilla_audit 4",
    "team add vanillans",
    "team join vanillans RoundTrip",
    "bossbar add audit:vanilla \"Vanilla Bar\"",
    "bossbar set audit:vanilla value 6",
    "setblock 9 -60 9 chest",
    "data merge block 9 -60 9 {Items:[{Slot:0b,id:\"minecraft:iron_ingot\",count:2}]}",
    "summon villager 10 -60 10 {VillagerData:{profession:\"minecraft:cleric\",level:1,type:\"minecraft:plains\"}}",
    "summon item_frame 11 -60 11 {Facing:1b,Item:{id:\"minecraft:gold_ingot\",count:1}}",
    "give @s minecraft:lapis_lazuli 3",
    "advancement grant @s only minecraft:story/smelt_iron",
];

/// The commands run by the Plank session: kinds Paper did not touch, so both sets must survive.
const PLANK_COMMANDS: &[&str] = &[
    "gamerule keep_inventory true",
    "advancement grant @s only minecraft:story/mine_stone",
    "scoreboard objectives add plank_audit dummy \"Plank Audit\"",
    "scoreboard players set RoundTrip plank_audit 3",
    "team add plankers",
    "team join plankers RoundTrip",
    "bossbar add audit:plank \"Plank Bar\"",
    "bossbar set audit:plank value 5",
    "setblock 5 -60 5 barrel",
    "data merge block 5 -60 5 {Items:[{Slot:0b,id:\"minecraft:gold_ingot\",count:2}]}",
    "summon villager 3 -60 3 {VillagerData:{profession:\"minecraft:librarian\",level:1,type:\"minecraft:plains\"}}",
    "summon item_frame 7 -60 7 {Facing:1b,Item:{id:\"minecraft:diamond\",count:1}}",
    "give @s minecraft:emerald 4",
];

/// Runs `commands` as an operator on a Java server (Paper, or vanilla when `props` says so) on
/// `world`, saves and copies the result to `dest`.
fn play_on_java(world: &Path, dest: &Path, props: &PaperProps, commands: &[&str]) {
    let extras = ThrowawayExtras::default().file("ops.json", ops_json(ROUND_TRIP));
    // Only when opening an existing world (the first start creates one) and only for Paper:
    // vanilla logs its own startup lines.
    let check_log = world.join("level.dat").exists() && props.vanilla.is_none();
    let (props, _services) = if check_log {
        let (props, services) = with_local_services(props.clone());
        (props, Some(services))
    } else {
        (props.clone(), None)
    };
    let server = ThrowawayPaper::start_with(world, &props, &extras).unwrap();
    let addr = server.addr();
    runtime().block_on(async {
        let mut session = Session::join_op(addr, ROUND_TRIP, 4).await.unwrap();
        session.wait_chunks(100, WAIT).await.unwrap();
        for command in commands {
            let replies: Vec<SystemMessage> = session.run_command(command).await.unwrap();
            println!(
                "{command} -> {:?}",
                replies.iter().map(SystemMessage::plain).collect::<Vec<_>>()
            );
            for reply in &replies {
                let text = reply.plain();
                for bad in ["Unknown", "Incorrect", "Expected", "error", "Failed"] {
                    assert!(!text.contains(bad), "{command}: {text}");
                }
            }
        }
        session.pump_for(Duration::from_secs(2)).await.unwrap();
        session.disconnect().await.unwrap();
    });
    server.rcon("save-all flush").unwrap();
    if check_log {
        assert_clean_log(&server.log().unwrap());
    }
    server.stop_and_copy_world(dest).unwrap();
}

/// Runs `commands` as an operator on Plank, on `world`, and returns the saved world.
fn play_on_plank(world: TempWorld, commands: &[&str]) -> TempWorld {
    std::fs::write(world.server_dir().join("ops.json"), ops_json(ROUND_TRIP)).unwrap();
    let plank = start_plank_in(world, reference_settings(), config(6), None).unwrap();
    let addr = plank.local_addr();
    runtime().block_on(async {
        let mut session = Session::join_op(addr, ROUND_TRIP, 4).await.unwrap();
        session.wait_chunks(100, WAIT).await.unwrap();
        for command in commands {
            let replies: Vec<SystemMessage> = session.run_command(command).await.unwrap();
            for reply in &replies {
                let text = reply.plain();
                for bad in ["Unknown", "Incorrect", "Expected", "error", "Failed"] {
                    assert!(!text.contains(bad), "{command}: {text}");
                }
            }
        }
        session.pump_for(Duration::from_secs(2)).await.unwrap();
        session.disconnect().await.unwrap();
    });
    plank.shutdown()
}

/// What a world holds that a round trip must preserve, read from disk.
struct WorldFacts {
    dir: PathBuf,
}

impl WorldFacts {
    fn read(dir: &Path) -> Self {
        Self {
            dir: dir.to_path_buf(),
        }
    }

    /// A player's file.
    fn player(&self, name: &str) -> Compound {
        read_nbt(
            &self
                .dir
                .join("players/data")
                .join(format!("{}.dat", offline_uuid(name))),
        )
    }

    /// `players/<folder>/<uuid>.json`.
    fn json(&self, folder: &str, name: &str) -> Value {
        let path = self
            .dir
            .join("players")
            .join(folder)
            .join(format!("{}.json", offline_uuid(name)));
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap()
    }

    /// A saved-data document (`scope` empty: the world's root `data/`).
    fn saved(&self, scope: Option<&str>, id: &str) -> Option<Compound> {
        let base = match scope {
            Some(scope) => self.dir.join(scope),
            None => self.dir.join("data"),
        };
        read_gzip_nbt(&base.join(format!("{}.dat", id.replace(':', "/"))))
            .ok()
            .flatten()
    }

    fn saved_text(&self, scope: Option<&str>, id: &str) -> String {
        format!("{:?}", self.saved(scope, id))
    }

    /// The custom boss bars: the root `custom_boss_events` saved data, or the legacy
    /// `level.dat` `CustomBossEvents` copy of an older world.
    fn boss_events(&self) -> String {
        if let Some(document) = self.saved(None, "minecraft:custom_boss_events") {
            return format!("{:?}", document.compound("data"));
        }
        let level = read_nbt(&self.dir.join("level.dat"));
        format!(
            "{:?}",
            level
                .compound("Data")
                .and_then(|data| data.compound("CustomBossEvents"))
        )
    }

    /// The `minecraft:forced` chunk tickets of the overworld.
    fn forced_chunks(&self) -> BTreeSet<(i32, i32)> {
        let Some(document) = self.saved(Some(OVERWORLD_DATA), "minecraft:chunk_tickets") else {
            return BTreeSet::new();
        };
        let Some(data) = document.compound("data") else {
            return BTreeSet::new();
        };
        data.list("tickets")
            .unwrap_or_default()
            .iter()
            .filter_map(|tag| match tag {
                Tag::Compound(entry) if entry.string("type") == Some("minecraft:forced") => {
                    match entry.get("chunk_pos")? {
                        Tag::IntArray(pos) => Some((pos[0], pos[1])),
                        _ => None,
                    }
                }
                _ => None,
            })
            .collect()
    }

    /// The overworld map documents (`maps/<id>.dat`).
    fn map_files(&self) -> usize {
        let dir = self.dir.join(OVERWORLD_DATA).join("minecraft/maps");
        match std::fs::read_dir(dir) {
            Ok(entries) => entries
                .filter_map(Result::ok)
                .filter(|entry| entry.path().extension().is_some_and(|x| x == "dat"))
                .count(),
            Err(_) => 0,
        }
    }

    /// Stored entity ids and their counts in the overworld.
    fn entity_ids(&self) -> BTreeMap<String, usize> {
        let dir = self.dir.join(OVERWORLD).join("entities");
        let mut out = BTreeMap::new();
        if !dir.exists() {
            return out;
        }
        for record in world_scan::chunk_records(&dir).unwrap().values() {
            let Some(list) = record.nbt().and_then(|root| root.list("Entities")) else {
                continue;
            };
            for entity in list {
                if let Tag::Compound(entity) = entity
                    && let Some(id) = entity.string("id")
                {
                    *out.entry(id.to_owned()).or_insert(0) += 1;
                }
            }
        }
        out
    }

    /// The block entities stored for one chunk, as text.
    fn block_entities(&self, pos: ChunkPos) -> String {
        let dir = self.dir.join(OVERWORLD).join("region");
        let records = world_scan::chunk_records(&dir).unwrap();
        let Some(record) = records.get(&pos) else {
            return String::new();
        };
        format!(
            "{:?}",
            record.nbt().and_then(|root| root.list("block_entities"))
        )
    }
}

/// The facts the Paper session must have created, so the round trip compares something real.
fn assert_paper_session(facts: &WorldFacts) {
    assert!(
        !facts.forced_chunks().is_empty(),
        "forceload saved no ticket"
    );
    assert!(
        facts
            .saved_text(None, "minecraft:scoreboard")
            .contains("audit"),
        "scoreboard"
    );
    println!("Paper boss events: {}", facts.boss_events());
    assert!(
        facts.boss_events().contains("audit:bar"),
        "Paper saved no boss bar"
    );
}

/// Everything the sessions wrote is still there after another server opened and saved the
/// world.
fn assert_preserved(before: &WorldFacts, after: &WorldFacts) {
    // Player data: the items Paper and Plank gave are still in the inventory.
    let saved = after.player(ROUND_TRIP);
    let inventory = format!("{:?}", saved.get("Inventory"));
    println!("inventory after {}: {inventory}", after.dir.display());
    println!(
        "player keys after {}: {:?}",
        after.dir.display(),
        saved.iter().map(|(key, _)| key).collect::<Vec<_>>()
    );
    for item in [
        "minecraft:diamond",
        "minecraft:emerald",
        "minecraft:filled_map",
    ] {
        assert!(inventory.contains(item), "{item} lost: {inventory}");
    }

    // Statistics: play time was recorded and never shrank.
    let play_time = |facts: &WorldFacts| {
        facts.json("stats", ROUND_TRIP)["stats"]["minecraft:custom"]["minecraft:play_time"]
            .as_i64()
            .unwrap_or(0)
    };
    assert!(play_time(before) > 0, "play time was not counted");
    assert!(play_time(after) >= play_time(before), "play time shrank");

    // Advancements: both the Paper-granted and the Plank-granted one are done.
    let done = |facts: &WorldFacts, id: &str| {
        facts.json("advancements", ROUND_TRIP)[id]["done"]
            .as_bool()
            .unwrap_or(false)
    };
    for id in ["minecraft:story/root", "minecraft:story/mine_stone"] {
        assert!(done(after, id), "{id} lost");
    }

    // Scoreboard, teams and boss bars.
    let scoreboard = after.saved_text(None, "minecraft:scoreboard");
    for needle in ["audit", "auditors", "plank_audit", "plankers", ROUND_TRIP] {
        assert!(scoreboard.contains(needle), "{needle} lost: {scoreboard}");
    }
    let boss = after.boss_events();
    for needle in ["audit:bar", "audit:plank"] {
        assert!(boss.contains(needle), "{needle} lost: {boss}");
    }

    // World border.
    let border = after
        .saved(Some(OVERWORLD_DATA), "minecraft:world_border")
        .expect("the border document");
    let data = border.compound("data").expect("border data");
    assert_eq!(data.double("size"), Some(500.0));
    // `/worldborder center 10 10` snaps to the block centre.
    assert_eq!(data.double("center_x"), Some(10.5));
    assert_eq!(data.double("center_z"), Some(10.5));

    // Forceload tickets.
    assert_eq!(after.forced_chunks(), before.forced_chunks(), "forceload");

    // Map documents.
    assert!(
        after.map_files() >= before.map_files(),
        "maps: {} then {}",
        before.map_files(),
        after.map_files()
    );

    // Entities and block entities in the chunks the sessions visited.
    let entities = after.entity_ids();
    assert!(
        entities.get("minecraft:villager").copied().unwrap_or(0) >= 2,
        "{entities:?}"
    );
    assert!(
        entities.get("minecraft:item_frame").copied().unwrap_or(0) >= 2,
        "{entities:?}"
    );
    let block_entities = after.block_entities(ChunkPos::new(0, 0));
    for needle in [
        "minecraft:chest",
        "minecraft:diamond",
        "minecraft:barrel",
        "minecraft:gold_ingot",
    ] {
        assert!(
            block_entities.contains(needle),
            "{needle} lost: {block_entities}"
        );
    }
}

/// Mojang's version manifest (every released server and client version).
const VERSION_MANIFEST: &str = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";

/// The folder and jar name of the official vanilla server runtime.
///
/// `PLANK_VANILLA_JAR` wins when set. Otherwise the 26.3 server jar is downloaded from Mojang's
/// version manifest (SHA-1 verified) into `target/plank-vanilla/`, once per host: `target/` is
/// ignored, so it is never committed.
fn vanilla_runtime() -> (PathBuf, String) {
    if let Some(path) = std::env::var_os("PLANK_VANILLA_JAR").filter(|value| !value.is_empty()) {
        let path = PathBuf::from(path);
        let name = path
            .file_name()
            .expect("PLANK_VANILLA_JAR names a file")
            .to_string_lossy()
            .into_owned();
        let dir = path
            .parent()
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
        return (dir, name);
    }
    let dir = target_dir().join("plank-vanilla");
    std::fs::create_dir_all(&dir).unwrap();
    let jar_name = format!("vanilla-{}.jar", version::NAME);
    let jar = dir.join(&jar_name);
    let sha_file = dir.join(format!("{jar_name}.sha1"));
    // The cached copy is only trusted against its recorded digest.
    if jar.is_file()
        && let Ok(expected) = std::fs::read_to_string(&sha_file)
        && sha1_hex(&std::fs::read(&jar).unwrap()) == expected.trim().to_ascii_lowercase()
    {
        return (dir, jar_name);
    }
    let manifest = get_json(VERSION_MANIFEST);
    let entry = manifest["versions"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|candidate| candidate["id"].as_str() == Some(version::NAME))
        .unwrap_or_else(|| panic!("Mojang's manifest lists no version {}", version::NAME));
    let details = get_json(entry["url"].as_str().expect("a version url"));
    let server = &details["downloads"]["server"];
    let url = server["url"].as_str().expect("a server download");
    let expected = server["sha1"]
        .as_str()
        .expect("the server download's SHA-1")
        .to_ascii_lowercase();
    let mut response = ureq::get(url)
        .call()
        .unwrap_or_else(|error| panic!("GET {url}: {error}"));
    // The server jar is tens of megabytes: ureq's default body limit is 10 MiB.
    let bytes = response
        .body_mut()
        .with_config()
        .limit(256 * 1024 * 1024)
        .read_to_vec()
        .expect("the vanilla server body");
    let actual = sha1_hex(&bytes);
    assert_eq!(actual, expected, "the vanilla server jar's SHA-1");
    let temp = dir.join(format!("{jar_name}.tmp"));
    std::fs::write(&temp, &bytes).unwrap();
    std::fs::rename(&temp, &jar).unwrap();
    std::fs::write(&sha_file, &expected).unwrap();
    (dir, jar_name)
}

fn get_json(url: &str) -> Value {
    let mut response = ureq::get(url)
        .call()
        .unwrap_or_else(|error| panic!("GET {url}: {error}"));
    let text = response.body_mut().read_to_string().expect("a JSON body");
    serde_json::from_str(&text).unwrap()
}

fn sha1_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    Sha1::digest(bytes)
        .iter()
        .fold(String::new(), |mut out, byte| {
            let _ = write!(out, "{byte:02x}");
            out
        })
}

/// A world played on Paper, opened and played on Plank, saved back, then opened again on Paper
/// (and on vanilla when its jar is available): nothing the sessions wrote is lost.
#[test]
#[allow(clippy::too_many_lines)] // one round trip, one assertion helper
fn a_played_world_round_trips_between_paper_and_plank() {
    let scratch = tempfile::tempdir().unwrap();
    // No mobs: a slime killing the session would empty its inventory (the drop is vanilla
    // behaviour, not a persistence bug).
    let props = PaperProps::flat(6)
        .with("difficulty", "peaceful")
        .with("spawn-monsters", "false");
    let initial = TempWorld::empty().unwrap();
    let first = scratch.path().join("paper-first");
    play_on_java(initial.path(), &first, &props, PAPER_COMMANDS);
    let before = WorldFacts::read(&first);
    assert_paper_session(&before);
    let data_dir = first.join("players/data");
    for entry in std::fs::read_dir(&data_dir).unwrap() {
        let path = entry.unwrap().path();
        let Some(document) = read_gzip_nbt(&path).ok().flatten() else {
            println!("{}: unreadable", path.display());
            continue;
        };
        println!(
            "{}: Pos={:?} GameType={:?} Inventory={:?}",
            path.file_name().unwrap().to_string_lossy(),
            document.numbers("Pos"),
            document.int("playerGameType"),
            document.get("Inventory")
        );
    }
    let paper_inventory = format!("{:?}", before.player(ROUND_TRIP).get("Inventory"));
    assert!(
        paper_inventory.contains("minecraft:diamond"),
        "the Paper session saved nothing: {paper_inventory}"
    );

    // Plank opens Paper's world, plays and saves it.
    let plank_world = play_on_plank(copy_of(&first), PLANK_COMMANDS);
    let after_plank = WorldFacts::read(plank_world.path());
    assert_preserved(&before, &after_plank);

    // Paper opens Plank's world and saves it again.
    let second = scratch.path().join("paper-second");
    play_on_java(plank_world.path(), &second, &props, &[]);
    let after_paper = WorldFacts::read(&second);
    assert_preserved(&before, &after_paper);
    assert_preserved(&after_plank, &after_paper);

    // Vanilla opens Plank's world and plays it too.
    let (vanilla_dir, vanilla_jar) = vanilla_runtime();
    let third = scratch.path().join("vanilla");
    let vanilla_props = props.with_vanilla(&vanilla_dir, &vanilla_jar);
    play_on_java(plank_world.path(), &third, &vanilla_props, VANILLA_COMMANDS);
    let after_vanilla = WorldFacts::read(&third);
    assert_preserved(&before, &after_vanilla);

    // And Plank opens vanilla's world and saves it back.
    let last = play_on_plank(copy_of(&third), &[]);
    let after_last = WorldFacts::read(last.path());
    assert_preserved(&before, &after_last);
    assert_vanilla_session(&after_last);
}

/// What the vanilla session wrote is still there after Plank opened its world.
fn assert_vanilla_session(facts: &WorldFacts) {
    let scoreboard = facts.saved_text(None, "minecraft:scoreboard");
    for needle in ["vanilla_audit", "vanillans"] {
        assert!(scoreboard.contains(needle), "{needle} lost: {scoreboard}");
    }
    let boss = facts.boss_events();
    assert!(boss.contains("audit:vanilla"), "audit:vanilla lost: {boss}");
    let inventory = format!("{:?}", facts.player(ROUND_TRIP).get("Inventory"));
    assert!(
        inventory.contains("minecraft:lapis_lazuli"),
        "lapis lost: {inventory}"
    );
    let block_entities = facts.block_entities(ChunkPos::new(0, 0));
    assert!(
        block_entities.contains("minecraft:iron_ingot"),
        "the vanilla chest lost: {block_entities}"
    );
}
