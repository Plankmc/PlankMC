//! `worldlab run` end to end against a real Docker daemon (feature `docker`):
//!
//! ```sh
//! cargo nextest run -p plank-worldlab --features docker
//! ```
//!
//! Small squares keep these quick (each run starts two throwaway Paper containers).

#![cfg(feature = "docker")]

use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use plank_worldlab::diff::{Category, Verdict};
use plank_worldlab::known::KnownDifferences;
use plank_worldlab::model::{ChunkCoord, HeightmapType};
use plank_worldlab::run;
use plank_worldlab::settings::{
    DEFAULT_SEED, DiffOptions, LevelType, PaperOptions, PregenStrategy, RunOptions, WorldSpec,
};
use plank_worldlab::util;

fn options(tag: &str, radius: u32) -> RunOptions {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    let out: PathBuf =
        std::env::temp_dir().join(format!("worldlab-run-{tag}-{}-{nanos}", std::process::id()));
    RunOptions {
        dimension: plank_worldlab::settings::OVERWORLD.to_owned(),
        world: WorldSpec {
            version: "26.3".to_owned(),
            level_type: LevelType::Flat,
            seed: DEFAULT_SEED,
            generator_settings: None,
            structures: false,
            center: ChunkCoord::new(0, 0),
            radius,
        },
        paper: PaperOptions::default(),
        pregen: PregenStrategy::Auto,
        diff: DiffOptions::default(),
        skip_disk: false,
        plank_anvil: false,
        paper_twice: false,
        write_trusted: false,
        skip_net: false,
        positions: Vec::new(),
        out_dir: out,
    }
}

fn known() -> KnownDifferences {
    KnownDifferences::load(&util::default_known_differences()).unwrap_or_default()
}

/// The categories the acceptance check requires to be equal.
const TERRAIN: [Category; 5] = [
    Category::BlockState,
    Category::Biome,
    Category::Heightmap(HeightmapType::WorldSurface),
    Category::Heightmap(HeightmapType::MotionBlocking),
    Category::Heightmap(HeightmapType::MotionBlockingNoLeaves),
];

#[test]
fn network_only_run() {
    plank_mojang::testing::install_registries().unwrap();
    let mut options = options("net", 2);
    options.skip_disk = true;
    let report = run::run(&options, &known()).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let stages: Vec<&str> = report.stages.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(stages, ["paper-start", "paper-ready", "compare-net"]);
    let net = report.net.as_ref().unwrap();
    assert!(net.chunks_compared > 0);
    assert_eq!(net.verdict_for(&TERRAIN), Verdict::Equal);
    assert!(report.disk.is_none() && report.paper.is_none());
    fs::remove_dir_all(&options.out_dir).ok();
}

#[test]
fn full_run_flat_world_matches() {
    plank_mojang::testing::install_registries().unwrap();
    let options = options("full", 2);
    let report = run::run(&options, &known()).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let stages: Vec<&str> = report.stages.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        stages,
        [
            "paper-start",
            "paper-gen",
            "plank-gen",
            "compare-disk",
            "paper-ready",
            "compare-net"
        ]
    );
    let paper = report.paper.as_ref().unwrap();
    assert_eq!((paper.chunks_requested, paper.chunks_full), (25, 25));
    assert!(options.out_dir.join("paper").join("world").is_dir());
    assert!(options.out_dir.join("plank").is_dir());

    let disk = report.disk.as_ref().unwrap();
    assert_eq!(disk.chunks_compared, 25);
    assert_eq!(disk.verdict_for(&TERRAIN), Verdict::Equal);
    let net = report.net.as_ref().unwrap();
    assert_eq!(net.verdict_for(&TERRAIN), Verdict::Equal);
    fs::remove_dir_all(&options.out_dir).ok();
}

/// Plank's side is the Anvil world the real server pregenerates and saves (M3), read with the
/// world lab's independent region reader and compared with Paper's on disk.
#[test]
fn anvil_run_flat_world_matches() {
    plank_mojang::testing::install_registries().unwrap();
    let mut options = options("anvil", 2);
    options.plank_anvil = true;
    options.skip_net = true;
    let report = run::run(&options, &known()).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert!(
        options
            .out_dir
            .join("plank")
            .join("world")
            .join("level.dat")
            .is_file()
    );
    let disk = report.disk.as_ref().unwrap();
    assert_eq!(disk.chunks_compared, 25);
    assert_eq!(disk.verdict_for(&TERRAIN), Verdict::Equal);
    fs::remove_dir_all(&options.out_dir).ok();
}
