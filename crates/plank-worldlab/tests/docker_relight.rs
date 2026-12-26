//! M8 light parity against a real Docker daemon (feature `docker`): `relight-disk` on a small
//! Paper noise square, against the light a second Paper server gives the same saved blocks, and
//! the light edits script.
//!
//! ```sh
//! cargo nextest run -p plank-worldlab --features docker --test docker_relight -j 1
//! ```
//!
//! Small sizes keep these quick (throwaway Paper containers: two for the noise square, one for
//! the edits script); the full runs
//! (radius 12, interior 10; view distance 6) are the world lab's milestone close. Each test writes its
//! report under the temporary directory and prints the summary, so a failing comparison can
//! be read there.

#![cfg(feature = "docker")]
// The reports' summaries are the useful output of these runs; helpers may fail loudly.
#![allow(clippy::print_stdout, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use plank_worldlab::diff::{Category, DiffReport, Scope, Verdict, diff_worlds};
use plank_worldlab::edits::{self, EditsOptions};
use plank_worldlab::known::KnownDifferences;
use plank_worldlab::model::ChunkCoord;
use plank_worldlab::relight::{self, RelightOptions, RelightOrder};
use plank_worldlab::report::{self, RunReport};
use plank_worldlab::settings::{
    DEFAULT_SEED, DiffOptions, LevelType, PaperGenOptions, PaperOptions, PregenStrategy, WorldSpec,
};
use plank_worldlab::{disk, paper, util};

fn out_dir(tag: &str) -> PathBuf {
    plank_mojang::testing::install_registries().expect("official server jar");
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    std::env::temp_dir().join(format!(
        "worldlab-light-{tag}-{}-{nanos}",
        std::process::id()
    ))
}

fn known() -> KnownDifferences {
    KnownDifferences::load(&util::default_known_differences()).unwrap_or_default()
}

/// Writes the report next to the run and prints where it is.
fn write(report: &RunReport, dir: &std::path::Path) {
    let paths = report::write_report(report, dir).expect("writing the report");
    println!("{}", report::render_summary(report));
    println!("report: {}", paths.markdown.display());
}

/// Compares the chunks of radius `radius` of two saves of one world.
fn compare_saves(first: &Path, second: &Path, square: &WorldSpec, radius: u32) -> DiffReport {
    let spec = WorldSpec {
        radius,
        ..square.clone()
    };
    let read = |dir: &Path| {
        let mut world = disk::read_world(
            dir,
            plank_worldlab::settings::OVERWORLD,
            Some(square),
            disk::PAPER_LABEL,
        )
        .expect("reading a saved world");
        world.retain_square(&spec);
        world
    };
    diff_worlds(
        &read(first),
        &read(second),
        Scope::Disk,
        "Paper's first save against its own relight",
        &DiffOptions::default(),
        &KnownDifferences::default(),
    )
}

/// The number of differences of `category` in `diff`.
fn count(diff: &DiffReport, category: Category) -> u64 {
    diff.categories
        .iter()
        .filter(|c| c.category == category)
        .map(|c| c.count)
        .sum()
}

/// Paper pregenerates noise terrain of radius 4 and lights the saved blocks once more; Plank
/// relights those blocks and the interior of radius 2 must carry exactly Paper's light.
///
/// The reference is Paper's second light, not the light it saved while generating: that one
/// can miss what Paper's own relight of the same blocks gives.
#[test]
fn relight_noise_interior_matches_paper() {
    let out = out_dir("relight");
    let square = WorldSpec {
        version: "26.3".to_owned(),
        level_type: LevelType::Normal,
        seed: DEFAULT_SEED,
        generator_settings: None,
        structures: false,
        center: ChunkCoord::new(0, 0),
        radius: 4,
    };
    let generated = paper::paper_gen(&PaperGenOptions {
        world: square.clone(),
        dimension: plank_worldlab::settings::OVERWORLD.to_owned(),
        paper: PaperOptions::default(),
        pregen: PregenStrategy::Auto,
        out: out.join("paper"),
    })
    .unwrap();
    assert_eq!(
        relight::paper_square(&generated.world_dir),
        Some(square.clone())
    );
    let reference = paper::relight_by_paper(
        &generated.world_dir,
        &square,
        plank_worldlab::settings::OVERWORLD,
        &PaperOptions::default(),
        &out.join("relit"),
    )
    .unwrap();
    let interior = relight::default_interior(square.radius);
    // The second light counts only if it is of the same blocks.
    let blocks = compare_saves(&generated.world_dir, &reference, &square, square.radius);
    assert_eq!(blocks.chunks_compared, 81);
    assert_eq!(
        count(&blocks, Category::BlockState),
        0,
        "{:#?}",
        blocks.categories
    );
    let light = compare_saves(&generated.world_dir, &reference, &square, interior);
    println!(
        "Paper's second light differs from its first in {} block and {} sky levels",
        count(&light, Category::BlockLightLevel),
        count(&light, Category::SkyLightLevel)
    );
    let mut report = RunReport::new("relight-disk (docker)");
    report.spec = Some(square.clone());
    for order in [RelightOrder::Load, RelightOrder::Fixlight] {
        let diff = relight::relight_disk(
            &RelightOptions {
                paper_world: reference.clone(),
                dimension: plank_worldlab::settings::OVERWORLD.to_owned(),
                square: square.clone(),
                interior,
                order,
                diff: DiffOptions::default(),
            },
            &known(),
        )
        .unwrap();
        let name = match order {
            RelightOrder::Load => "load",
            RelightOrder::Fixlight => "fixlight",
        };
        report.extra.push(plank_worldlab::report::NamedDiff {
            name: name.to_owned(),
            diff,
        });
    }
    write(&report, &out);
    for named in &report.extra {
        assert_eq!(named.diff.chunks_compared, 25, "{}", named.name);
        assert_eq!(
            named.diff.verdict(),
            Verdict::Equal,
            "{}: {:#?}",
            named.name,
            named.diff.categories
        );
    }
    std::fs::remove_dir_all(&out).ok();
}

/// The edits script at view distance 4 (edited chunk (5, 0)): disk, rejoin and border views
/// compare equal or as known, and the `light_update` stream passes its checks and pins.
#[test]
fn edits_script_matches_paper() {
    let out = out_dir("edits");
    let options = EditsOptions {
        paper: PaperOptions {
            view_distance: 4,
            ..PaperOptions::default()
        },
        diff: DiffOptions::default(),
        write_trusted: true,
        compare_radius: 1,
        out_dir: out.clone(),
    };
    let report = edits::run_edits(&options, &known()).unwrap();
    write(&report, &out);
    let disk = report.disk.as_ref().unwrap();
    let rejoin = report.net.as_ref().unwrap();
    let border = &report.extra[0].diff;
    assert_eq!(disk.chunks_compared, 9);
    assert_eq!(rejoin.chunks_compared, 9);
    assert!(border.chunks_compared >= 1);
    assert!(report.errors.is_empty(), "{:#?}", report.errors);
    for diff in [disk, rejoin, border] {
        assert!(
            matches!(diff.verdict(), Verdict::Equal | Verdict::KnownOnly),
            "{}: {:#?}",
            diff.title,
            diff.categories
        );
    }
    std::fs::remove_dir_all(&out).ok();
}
