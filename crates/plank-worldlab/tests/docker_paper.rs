//! Throwaway Paper containers against a real Docker daemon (feature `docker`):
//!
//! ```sh
//! cargo nextest run -p plank-worldlab --features docker
//! ```
//!
//! Each test starts its own `plank-worldlab-<n>` container (from the cached Paper runtime, or a
//! download when there is none) and removes it.

#![cfg(feature = "docker")]

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use plank_worldlab::anvil;
use plank_worldlab::model::ChunkCoord;
use plank_worldlab::paper::{self, META_FILE, PaperContainer};
use plank_worldlab::settings::{
    DEFAULT_SEED, LevelType, OVERWORLD, PaperGenOptions, PaperOptions, PregenStrategy, WorldSpec,
};

fn spec(center: ChunkCoord, radius: u32) -> WorldSpec {
    WorldSpec {
        version: "26.3".to_owned(),
        level_type: LevelType::Flat,
        seed: DEFAULT_SEED,
        generator_settings: None,
        structures: false,
        center,
        radius,
    }
}

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    std::env::temp_dir().join(format!("worldlab-{tag}-{}-{nanos}", std::process::id()))
}

fn container_exists(name: &str) -> bool {
    let Ok(output) = Command::new("docker")
        .args(["ps", "-a", "--format", "{{.Names}}"])
        .output()
    else {
        panic!("docker ps failed");
    };
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .any(|l| l.trim() == name)
}

#[test]
fn paper_gen_pregenerates_the_square() {
    let out = temp_dir("paper-gen");
    let world = spec(ChunkCoord::new(1, -1), 2);
    let outcome = paper::paper_gen(&PaperGenOptions {
        world: world.clone(),
        dimension: OVERWORLD.to_owned(),
        paper: PaperOptions::default(),
        pregen: PregenStrategy::Auto,
        out: out.clone(),
    })
    .unwrap();
    assert_eq!(outcome.info.chunks_requested, 25);
    assert_eq!(outcome.info.chunks_full, 25);
    assert!(
        outcome
            .info
            .paper_version
            .as_deref()
            .is_some_and(|v| v.contains("Paper"))
    );
    assert!(!container_exists(&outcome.info.container));

    let statuses = anvil::scan_statuses(&anvil::region_dir(&outcome.world_dir, OVERWORLD)).unwrap();
    for chunk in world.chunks() {
        assert_eq!(
            statuses.get(&chunk).map(String::as_str),
            Some("minecraft:full"),
            "{chunk}"
        );
    }
    let meta: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(out.join(META_FILE)).unwrap()).unwrap();
    assert_eq!(meta["spec"]["radius"], 2);
    assert_eq!(meta["paper"]["chunks_full"], 25);
    fs::remove_dir_all(&out).ok();
}

/// A labelled dummy container (the image's shell, no server) owned by process `pid`.
fn dummy_container(name: &str, pid: u32) {
    let status = Command::new("docker")
        .args([
            "run",
            "-d",
            "--name",
            name,
            "--label",
            "plank.worldlab=1",
            "--label",
        ])
        .arg(format!("plank.worldlab.pid={pid}"))
        .args(["--entrypoint", "sleep", paper_image(), "600"])
        .output()
        .unwrap_or_else(|e| panic!("docker run failed: {e}"));
    assert!(status.status.success(), "{status:?}");
}

fn paper_image() -> &'static str {
    plank_worldlab::settings::DEFAULT_IMAGE
}

/// The id of a process that has exited (its handle closed).
fn dead_pid() -> u32 {
    let spawned = if cfg!(windows) {
        Command::new("cmd").args(["/C", "exit 0"]).spawn()
    } else {
        Command::new("true").spawn()
    };
    let mut child = spawned.unwrap_or_else(|e| panic!("spawning a child failed: {e}"));
    let pid = child.id();
    if let Err(e) = child.wait() {
        panic!("waiting for the child failed: {e}");
    }
    pid
}

#[test]
fn container_lifecycle() {
    // Leftovers of a killed run are removed by the next start; live runs' are not.
    let orphan = format!("{}orphan-{}", paper::NAME_PREFIX, std::process::id());
    let live = format!("{}live-{}", paper::NAME_PREFIX, std::process::id());
    dummy_container(&orphan, dead_pid());
    dummy_container(&live, std::process::id());

    let options = PaperOptions {
        view_distance: 3,
        ..PaperOptions::default()
    };
    let container =
        PaperContainer::start_ready(&spec(ChunkCoord::new(0, 0), 0), &options, false).unwrap();
    assert!(!container_exists(&orphan));
    assert!(container_exists(&live));
    Command::new("docker")
        .args(["rm", "-f", "-v", &live])
        .output()
        .unwrap();
    let name = container.name().to_owned();
    assert!(name.starts_with(paper::NAME_PREFIX));
    assert!(container_exists(&name));

    let list = container.command("list").unwrap();
    assert!(list.contains("players online"), "{list}");
    assert!(container.paper_version().unwrap().contains("Paper"));
    // Unknown commands are replies, not errors.
    assert!(
        container
            .command("no_such_command")
            .unwrap()
            .contains("Unknown or incomplete command")
    );
    container.save_all().unwrap();
    let dir = temp_dir("regions");
    let copied = container.copy_region_dir(OVERWORLD, &dir).unwrap();
    assert!(copied.is_dir());
    fs::remove_dir_all(&dir).ok();

    let info = container.info();
    assert_eq!(info.container, name);
    assert_eq!(info.details["view_distance"], "3");
    assert_eq!(info.details["chunky"], "false");

    container.remove().unwrap();
    assert!(!container_exists(&name));
}
