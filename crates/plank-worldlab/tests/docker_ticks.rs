//! `worldlab ticks` against a real Docker daemon (feature `docker`, M9 W4-TL): one small
//! scenario run on a throwaway Paper and on Plank in-process, compared on disk with the saved
//! tick lists.
//!
//! ```sh
//! cargo nextest run -p plank-worldlab --features docker --run-ignored all -E 'binary(docker_ticks)'
//! ```
//!
//! The water and lava sources on flat with 12 steps instead of 100 (view distance 4): water has
//! spread two rings and lava none, so both servers save fluid ticks (the water's next ring and
//! the lava's first, due at step 30). The full scenario runs are the world lab's milestone
//! close. The report is written under the temporary directory and its summary printed.

#![cfg(feature = "docker")]
// The report's summary is the useful output of the run; helpers may fail loudly.
#![allow(clippy::print_stdout, clippy::expect_used)]

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use plank_worldlab::diff::{Category, Verdict};
use plank_worldlab::known::KnownDifferences;
use plank_worldlab::settings::{DiffOptions, OVERWORLD, PaperOptions};
use plank_worldlab::ticks::{self, Scenario, TicksOptions};
use plank_worldlab::{disk, report, util};

fn out_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    std::env::temp_dir().join(format!(
        "worldlab-ticks-{tag}-{}-{nanos}",
        std::process::id()
    ))
}

#[test]
fn water_and_lava_on_flat_match_on_disk() {
    let scenario = Scenario::load(&ticks::scenarios_dir().join("water-lava-flat.txt"))
        .expect("the shipped scenario");
    let out = out_dir("water-lava");
    let options = TicksOptions {
        scenario,
        paper: PaperOptions {
            view_distance: 4,
            ..PaperOptions::default()
        },
        diff: DiffOptions::default(),
        steps: Some(12),
        out_dir: out.clone(),
    };
    let known = KnownDifferences::load(&util::default_known_differences()).unwrap_or_default();
    let report = ticks::run_ticks(&options, &known).expect("the ticks run");
    let paths = report::write_report(&report, &out).expect("writing the report");
    println!("{}", report::render_summary(&report));
    println!("Report: {}", paths.html.display());
    let disk = report.disk.as_ref().expect("a disk comparison");
    for note in &disk.notes {
        println!("note: {note}");
    }
    assert!(report.errors.is_empty(), "{:#?}", report.errors);
    assert_eq!(disk.chunks_compared, 9);
    for category in Category::TICKS {
        assert!(disk.compared.contains(&category), "{category:?}");
    }
    // Both servers saved fluid ticks in the area: the comparison was not trivially empty.
    let square = options.scenario.square();
    for side in ["paper", "plank"] {
        let world = disk::read_world(
            &out.join(side).join("world"),
            OVERWORLD,
            Some(&square),
            side,
        )
        .expect("reading a saved world");
        let fluid: usize = world
            .ticks
            .as_ref()
            .expect("tick lists")
            .values()
            .map(|t| t.fluid.len())
            .sum();
        assert!(fluid > 0, "{side} saved no fluid tick");
    }
    let exact = [
        Category::BlockState,
        Category::BlockEntity,
        Category::TicksBlock,
        Category::TicksFluid,
    ];
    assert_eq!(
        disk.verdict_for(&exact),
        Verdict::Equal,
        "{:#?}",
        disk.categories
    );
    std::fs::remove_dir_all(&out).ok();
}
