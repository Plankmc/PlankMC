//! Worlds Plank writes open in Paper (M3 W4-C, design §7.4 "B" and "B-vanilla").
//!
//! Run with `cargo nextest run -p plank-testkit --features docker --test docker --profile docker
//! -E 'test(/^differential_save::/)'`.
//! Every Paper process is a throwaway; the long-lived reference containers are never joined.

#![cfg(feature = "docker")]
// Test code: panicking on failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use plank_anvil::SessionLock;
use plank_anvil::nbt_file::read_gzip_nbt;
use plank_app::ServerSettings;
use plank_nbt::Compound;
use plank_server::WorldConfig;
use plank_testkit::client::{JoinTrace, Session};
use plank_testkit::compare::{self, OVERWORLD_SECTIONS};
use plank_testkit::fixtures::copy_tree;
use plank_testkit::harness::{
    PlankUnderTest, TempWorld, reference_settings, reference_world, start_plank_in,
};
use plank_testkit::paper::{PaperProps, ThrowawayPaper};
use plank_testkit::world_scan;
use plank_types::{ChunkPos, GameMode, offline_uuid};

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
        assert!(
            !record
                .nbt()
                .is_some_and(|root| root.contains_key("Plank.CreaturePassPending")),
            "{pos:?} owes its creature pass"
        );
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
