//! `worldlab entities` against a real Docker daemon (feature `docker`, M10 W5-WL): one small
//! run of each shipped entity scenario on a throwaway Paper and on Plank in-process.
//!
//! ```sh
//! cargo nextest run -p plank-worldlab --features docker --run-ignored all -E 'binary(docker_entities)'
//! ```
//!
//! The frozen scenarios (`drop`, `tnt-field`) are cheap and run at their full length; the living
//! one (`survival-soak`) runs 30 seconds instead of 120 and the projectile `gallery` (M10b)
//! 400 steps instead of 2000. The full runs are the world lab's milestone close. Each report is written under the temporary directory and its summary
//! printed with every category and its first examples.

#![cfg(feature = "docker")]
// The report's summary is the useful output of the run; helpers may fail loudly.
#![allow(clippy::print_stdout, clippy::expect_used)]

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use plank_worldlab::diff::{Category, DiffReport, Verdict};
use plank_worldlab::entities::{self, EntitiesOptions, EntityScenario};
use plank_worldlab::known::KnownDifferences;
use plank_worldlab::report::RunReport;
use plank_worldlab::settings::DiffOptions;
use plank_worldlab::{report, util};

fn out_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    std::env::temp_dir().join(format!(
        "worldlab-entities-{tag}-{}-{nanos}",
        std::process::id()
    ))
}

/// Prints a comparison: its notes, then every category with its first examples.
fn print_diff(name: &str, diff: &DiffReport) {
    println!("== {name}: {} ({})", diff.title, diff.verdict().token());
    for note in &diff.notes {
        println!("note: {note}");
    }
    for category in &diff.categories {
        let known = if category.known.is_some() {
            " known"
        } else {
            ""
        };
        println!(
            "{}: {} ({} chunks){known}",
            category.category.token(),
            category.count,
            category.chunks_affected
        );
        for example in category.examples.iter().take(12) {
            println!(
                "  {:?} {:?}: {} | {} {}",
                example.chunk,
                example.block,
                example.left,
                example.right,
                example.note.as_deref().unwrap_or("")
            );
        }
    }
}

/// Runs the shipped scenario `name` (with `steps` for a frozen one, `seconds` for a living
/// one), writes and prints the report and checks that it ran: no error.
fn run_small(name: &str, steps: Option<u32>, seconds: Option<u32>) -> RunReport {
    let scenario = EntityScenario::load(&entities::scenarios_dir().join(format!("{name}.txt")))
        .expect("the shipped scenario");
    let out = out_dir(name);
    let options = EntitiesOptions {
        scenario,
        view_distance: 6,
        diff: DiffOptions::default(),
        steps,
        seconds,
        out_dir: out.clone(),
    };
    let known = KnownDifferences::load(&util::default_known_differences()).unwrap_or_default();
    let report = entities::run_entities(&options, &known).expect("the entities run");
    let paths = report::write_report(&report, &out).expect("writing the report");
    println!("{}", report::render_summary(&report));
    println!("Report: {}", paths.html.display());
    for stage in &report.stages {
        println!(
            "stage {}: {:.1} s {}",
            stage.name,
            stage.seconds,
            stage.detail.as_deref().unwrap_or("")
        );
    }
    if let Some(disk) = &report.disk {
        print_diff("disk", disk);
    }
    for extra in &report.extra {
        print_diff(&extra.name, &extra.diff);
    }
    assert!(report.errors.is_empty(), "{:#?}", report.errors);
    report
}

/// The named extra comparison of a report.
fn extra<'a>(report: &'a RunReport, name: &str) -> &'a DiffReport {
    &report
        .extra
        .iter()
        .find(|e| e.name == name)
        .expect("the comparison")
        .diff
}

/// Asserts that a comparison shows nothing but known differences.
fn assert_passes(diff: &DiffReport) {
    assert!(
        matches!(diff.verdict(), Verdict::Equal | Verdict::KnownOnly),
        "{}: {:#?}",
        diff.title,
        diff.categories
    );
}

#[test]
fn drop_matches_on_disk_and_by_census() {
    let report = run_small("drop", None, None);
    let disk = report.disk.as_ref().expect("a disk comparison");
    assert_eq!(disk.chunks_compared, 9);
    assert!(disk.compared.contains(&Category::AnvilDamage));
    assert!(disk.compared.contains(&Category::TicksBlock));
    let entities = extra(&report, "entities");
    assert!(entities.compared.contains(&Category::EntityCount));
    assert_passes(disk);
    assert_passes(entities);
}

#[test]
fn tnt_field_matches_by_crater_statistics() {
    let report = run_small("tnt-field", None, None);
    let disk = report.disk.as_ref().expect("a disk comparison");
    assert_eq!(disk.chunks_compared, 9);
    assert!(disk.compared.contains(&Category::CraterRing));
    let entities = extra(&report, "entities");
    assert_passes(disk);
    assert_passes(entities);
}

#[test]
fn survival_soak_matches_by_health_and_food() {
    let report = run_small("survival-soak", None, Some(30));
    assert!(report.disk.is_none());
    let living = extra(&report, "living");
    assert_eq!(living.chunks_compared, 4);
    assert_passes(living);
}

/// 400 steps of the gallery: both clocks run, the dispensers still hold ammunition, arrows
/// stand in the targets and the button; the lamps' pulses, the projectiles per zone and the
/// blocks on disk must agree.
#[test]
fn gallery_short_volley_matches_by_lamps_and_zones() {
    let report = run_small("gallery", Some(400), None);
    let disk = report.disk.as_ref().expect("a disk comparison");
    assert_eq!(disk.chunks_compared, 9);
    let entities = extra(&report, "entities");
    assert!(
        entities
            .notes
            .iter()
            .any(|n| n.contains("minecraft:arrow in fast")),
        "{:#?}",
        entities.notes
    );
    let lamps = extra(&report, "lamps");
    assert_eq!(lamps.chunks_compared, 5);
    assert_passes(disk);
    assert_passes(entities);
}
