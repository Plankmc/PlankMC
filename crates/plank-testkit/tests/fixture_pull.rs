//! Stages the raw inputs of the golden fixtures in `target/fixture-staging/` (M3 design §7.2,
//! pipeline step 1). Making fixtures is a one-off: every test here is `#[ignore]` and needs
//! Docker.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --ignore-default-filter \
//!     --run-ignored only -E 'test(/^fixture_pull::/)'
//! cargo xtask fixtures extract && cargo xtask fixtures repack && cargo xtask fixtures verify
//! ```
//!
//! | Staging folder | Source |
//! |---|---|
//! | `reference/` | `plank-paper-reference:/data/world` after `save-all flush` (only read) |
//! | `terrain-src/` | `plank-paper-terrain:/data/world` after `save-all flush` (only read) |
//! | `S/` | `terrain-src` settled in throwaway T1 (`world_scan::settle`) |
//! | `compression/<name>/` | fresh flat throwaways with `region-file-compression=<value>` |
//! | `lz4/` | `xtask/fixtures/Lz4Gen.java gen` in a throwaway `eclipse-temurin:25-jdk` |
//! | `lz4-research/`, `probe/` | `reference/m3-research/{anvil-region/lz4test, be-update-tags/out}` |
//! | `m4/` | `reference/m4-research/paper-capture.txt` (two-player packet capture) |
//! | `m6/` | `tests/paper_commands.rs` `stage_m6_command_fixtures` (command packets, M6) |
//!
//! `PLANK_REFERENCE_DIR` points at the gitignored `reference/` folder when it is not in the
//! workspace (for example in a git worktree).

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use plank_testkit::fixtures::{copy_tree, staging_dir, workspace_root};
use plank_testkit::paper::{
    PaperProps, REFERENCE_CONTAINER, RuntimeCache, TERRAIN_CONTAINER, ThrowawayPaper,
    container_running, docker, docker_cp_out, reference_rcon,
};
use plank_testkit::world_scan::{self, SettleOptions};
use plank_types::ChunkPos;

/// The image the LZ4 vectors are made in.
const JDK_IMAGE: &str = "eclipse-temurin:25-jdk";

/// lz4-java inside the Paper runtime cache.
const LZ4_JAR: &str = "libraries/at/yawk/lz4/lz4-java/1.10.1/lz4-java-1.10.1.jar";

/// The gitignored reference folder (Paper clone, decompiled vanilla, research artefacts).
fn reference_dir() -> PathBuf {
    std::env::var_os("PLANK_REFERENCE_DIR")
        .map_or_else(|| workspace_root().join("reference"), PathBuf::from)
}

/// A staging subfolder, emptied first.
fn fresh(name: &str) -> PathBuf {
    let dir = staging_dir().join(name);
    if dir.exists() {
        fs::remove_dir_all(&dir).unwrap();
    }
    fs::create_dir_all(dir.parent().unwrap()).unwrap();
    dir
}

/// Flushes a long-lived container and copies its world out without `session.lock`. Both
/// operations only read the container.
fn copy_long_lived_world(container: &str, dest: &Path) {
    let saved = reference_rcon(container, "save-all flush").unwrap();
    assert!(saved.contains("Saved the game"), "{container}: {saved}");
    docker_cp_out(container, "/data/world", dest).unwrap();
    let lock = dest.join("session.lock");
    if lock.exists() {
        fs::remove_file(lock).unwrap();
    }
}

#[test]
#[ignore = "fixture making: needs Docker and the plank-paper-reference container"]
fn stage_reference_world() {
    assert!(
        container_running(REFERENCE_CONTAINER),
        "start it with `docker compose -f docker/paper/compose.yml up -d --wait`"
    );
    let dest = fresh("reference");
    copy_long_lived_world(REFERENCE_CONTAINER, &dest);
    let region = dest.join("dimensions/minecraft/overworld/region");
    let full = world_scan::full_chunks(&region).unwrap();
    println!("reference: {} FULL overworld chunks", full.len());
    assert!(full.contains(&ChunkPos::new(0, 0)));
}

#[test]
#[ignore = "fixture making: needs Docker; builds snapshot S in a throwaway (several minutes)"]
fn stage_terrain_snapshot() {
    if !container_running(TERRAIN_CONTAINER) {
        // Starting the profile service when it is absent creates it; a running container is
        // never touched beyond `save-all flush` and `docker cp`.
        let compose = workspace_root().join("docker/paper/compose.yml");
        let status = Command::new("docker")
            .args(["compose", "-f"])
            .arg(&compose)
            .args([
                "--profile",
                "terrain",
                "up",
                "-d",
                "--wait",
                "paper-terrain",
            ])
            .status()
            .unwrap();
        assert!(
            status.success(),
            "docker compose up paper-terrain: {status}"
        );
    }
    let src = fresh("terrain-src");
    copy_long_lived_world(TERRAIN_CONTAINER, &src);

    let mut t1 = ThrowawayPaper::start(&src, &PaperProps::normal(6)).unwrap();
    let report = world_scan::settle(&mut t1, &SettleOptions::default()).unwrap();
    println!("settled: {report:?}");
    let s = fresh("S");
    t1.stop_and_copy_world(&s).unwrap();

    let region = s.join("dimensions/minecraft/overworld/region");
    let full = world_scan::full_chunks(&region).unwrap();
    let (lo, hi) = SettleOptions::default().full_area;
    for x in lo.x..=hi.x {
        for z in lo.z..=hi.z {
            assert!(
                full.contains(&ChunkPos::new(x, z)),
                "({x}, {z}) is FULL in S"
            );
        }
    }
    println!("S: {} FULL chunks", full.len());
}

#[test]
#[ignore = "fixture making: needs Docker (four throwaways)"]
fn stage_compression_worlds() {
    for (name, value) in [
        ("gzip", "gzip"),
        ("zlib", "deflate"),
        ("none", "none"),
        ("lz4", "lz4"),
    ] {
        let props = PaperProps::flat(2).with("region-file-compression", value);
        let empty = tempfile::tempdir().unwrap();
        let paper = ThrowawayPaper::start(&empty.path().join("new"), &props).unwrap();
        let out = paper.rcon("forceload add 0 0 0 0").unwrap();
        println!("{name}: {out}");
        // Wait until chunk (0, 0) is FULL on disk.
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            paper.save_all().unwrap();
            let scan = tempfile::tempdir().unwrap();
            let region = scan.path().join("region");
            paper
                .copy_out("/data/world/dimensions/minecraft/overworld/region", &region)
                .unwrap();
            let records = world_scan::chunk_records(&region).unwrap();
            let done = records
                .get(&ChunkPos::new(0, 0))
                .is_some_and(|r| r.is_full() || (name == "lz4" && r.compression == 4));
            if done {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "{name}: chunk (0, 0) never reached disk"
            );
            std::thread::sleep(Duration::from_secs(2));
        }
        let dest = fresh(&format!("compression/{name}"));
        paper.stop_and_copy_world(&dest).unwrap();
        let region = dest.join("dimensions/minecraft/overworld/region/r.0.0.mca");
        let records = world_scan::read_region(&region).unwrap();
        let first = records
            .iter()
            .find(|r| r.pos == ChunkPos::new(0, 0))
            .unwrap();
        let expected = match name {
            "gzip" => 1,
            "zlib" => 2,
            "none" => 3,
            _ => 4,
        };
        assert_eq!(first.compression, expected, "{name}");
    }
}

#[test]
#[ignore = "fixture making: needs Docker and the Paper runtime cache"]
fn stage_lz4_vectors() {
    let cache = RuntimeCache::ensure().unwrap();
    let work = tempfile::tempdir().unwrap();
    let dir = work.path().join("work");
    fs::create_dir_all(&dir).unwrap();
    fs::copy(
        workspace_root().join("xtask/fixtures/Lz4Gen.java"),
        dir.join("Lz4Gen.java"),
    )
    .unwrap();
    fs::copy(cache.file(LZ4_JAR), dir.join("lz4-java-1.10.1.jar")).unwrap();

    let name = format!("plank-lz4gen-{}", std::process::id());
    let id = docker([
        "create",
        "--name",
        name.as_str(),
        "--label",
        "plank.throwaway=1",
        "-w",
        "/work",
        JDK_IMAGE,
        "java",
        "-cp",
        "lz4-java-1.10.1.jar",
        "Lz4Gen.java",
        "gen",
        "/work/out",
    ])
    .unwrap()
    .trim()
    .to_owned();
    let result = (|| -> anyhow::Result<()> {
        // `<dir>/.` copies the contents: `-w` already created /work in the container.
        let source = dir.join(".").to_string_lossy().into_owned();
        docker(["cp".to_owned(), source, format!("{id}:/work")])?;
        let out = docker(["start", "-a", id.as_str()])?;
        println!("{out}");
        let code = docker(["inspect", "--format", "{{.State.ExitCode}}", id.as_str()])?;
        anyhow::ensure!(code.trim() == "0", "Lz4Gen exited with {code}");
        let dest = fresh("lz4");
        docker_cp_out(&id, "/work/out", &dest)?;
        Ok(())
    })();
    docker(["rm", "-f", "-v", id.as_str()]).unwrap();
    result.unwrap();

    // The research vector (made by the original Lz4Gen) is staged too; lz4-java is
    // deterministic, so the regenerated 200000-byte stream must be identical to it.
    let research = reference_dir().join("m3-research/anvil-region/lz4test/out.lz4b");
    let dest = fresh("lz4-research");
    fs::create_dir_all(&dest).unwrap();
    fs::copy(&research, dest.join("out.lz4b")).unwrap();
    assert_eq!(
        fs::read(dest.join("out.lz4b")).unwrap(),
        fs::read(staging_dir().join("lz4/lz4java_200000.lz4b")).unwrap(),
        "lz4-java output is reproducible"
    );
    let raw = fs::read(staging_dir().join("lz4/lz4java_raw.lz4b")).unwrap();
    assert_eq!(&raw[..8], b"LZ4Block");
    assert_eq!(
        raw[8], 0x16,
        "the first block of the raw vector is stored RAW"
    );
}

#[test]
#[ignore = "fixture making: copies the M4 packet capture from reference/m4-research"]
fn stage_m4_capture() {
    let source = reference_dir().join("m4-research/paper-capture.txt");
    assert!(
        source.is_file(),
        "{} is missing (set PLANK_REFERENCE_DIR)",
        source.display()
    );
    let dest = fresh("m4");
    fs::create_dir_all(&dest).unwrap();
    fs::copy(&source, dest.join("paper-capture.txt")).unwrap();
}

#[test]
#[ignore = "fixture making: copies the research artefacts from reference/m3-research"]
fn stage_probe_artefacts() {
    let source = reference_dir().join("m3-research/be-update-tags/out");
    assert!(
        source.is_dir(),
        "{} is missing (set PLANK_REFERENCE_DIR)",
        source.display()
    );
    let dest = fresh("probe");
    copy_tree(&source, &dest).unwrap();
    let records = world_scan::read_region(&dest.join("world/r.0.0.mca")).unwrap();
    let block_entities: usize = records
        .iter()
        .filter(|r| r.pos == ChunkPos::new(0, 0) || r.pos == ChunkPos::new(1, 0))
        .filter_map(|r| r.nbt()?.get("block_entities").cloned())
        .map(|list| match list {
            plank_nbt::Tag::List(items) => items.len(),
            _ => 0,
        })
        .sum();
    // 31 were captured in chunk packets; the last pot, (29, -60, 10), was placed after the last
    // join, so its update tag was captured in a block_entity_data packet (`be_data`).
    assert_eq!(block_entities, 32, "the probe saved 32 block entities");
}
