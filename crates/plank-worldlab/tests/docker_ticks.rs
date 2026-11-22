//! `worldlab ticks` against a real Docker daemon (feature `docker`, M9 W4-TL, M9b W4-TL): small
//! cases of the shipped scenarios run on a throwaway Paper and on Plank in-process, compared on
//! disk with the saved tick lists.
//!
//! ```sh
//! cargo nextest run -p plank-worldlab --features docker --run-ignored all -E 'binary(docker_ticks)'
//! ```
//!
//! M9: the water and lava sources on flat with 12 steps instead of 100 (view distance 4): water
//! has spread two rings and lava none, so both servers save fluid ticks (the water's next ring
//! and the lava's first, due at step 30).
//!
//! M9b: one small case per scenario of the milestone ([`M9B_SMALL_CASES`]), each with fewer
//! steps than the scenario's full run where that still shows its mechanism. The exact
//! scenarios (hoppers, furnaces, rails) must match on blocks, block entities and tick lists;
//! the saturation scenarios (design D3, converged) are only compared at their full length, so
//! their small cases check that the run, the settings and the comparison work and print what
//! differs (a random field that has not converged differs by nature).
//!
//! The full scenario runs are the world lab's milestone close. Each report is written under
//! the temporary directory and its summary printed.

#![cfg(feature = "docker")]
// The report's summary is the useful output of the run; helpers may fail loudly.
#![allow(clippy::print_stdout, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use plank_worldlab::diff::{Category, DiffReport, Verdict};
use plank_worldlab::known::KnownDifferences;
use plank_worldlab::model::{ChunkCoord, NormalizedWorld};
use plank_worldlab::report::RunReport;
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

/// The categories an exact scenario must match (equal, or only known differences).
const EXACT: [Category; 5] = [
    Category::BlockState,
    Category::BlockEntity,
    Category::TicksBlock,
    Category::TicksFluid,
    Category::TicksRandomDelay,
];

/// Runs the shipped scenario `name` for `steps` steps at view distance 4, writes and prints
/// the report, and checks what every run must give: no error, the nine chunks of the area
/// compared, the tick lists compared. Returns the report and its directory.
fn run_small(name: &str, steps: u32) -> (RunReport, PathBuf) {
    let scenario = Scenario::load(&ticks::scenarios_dir().join(format!("{name}.txt")))
        .expect("the shipped scenario");
    let out = out_dir(name);
    let options = TicksOptions {
        scenario,
        paper: PaperOptions {
            view_distance: 4,
            ..PaperOptions::default()
        },
        diff: DiffOptions::default(),
        steps: Some(steps),
        out_dir: out.clone(),
    };
    let known = KnownDifferences::load(&util::default_known_differences()).unwrap_or_default();
    let report = ticks::run_ticks(&options, &known).expect("the ticks run");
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
    let disk = disk_of(&report);
    for note in &disk.notes {
        println!("note: {note}");
    }
    for category in &disk.categories {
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
    assert!(report.errors.is_empty(), "{:#?}", report.errors);
    assert_eq!(disk.chunks_compared, 9);
    for category in Category::TICKS {
        assert!(disk.compared.contains(&category), "{category:?}");
    }
    (report, out)
}

/// The disk comparison of a report.
fn disk_of(report: &RunReport) -> &DiffReport {
    report.disk.as_ref().expect("a disk comparison")
}

/// Asserts that `categories` show nothing but known differences.
fn assert_matches(disk: &DiffReport, categories: &[Category]) {
    assert!(
        matches!(
            disk.verdict_for(categories),
            Verdict::Equal | Verdict::KnownOnly
        ),
        "{:#?}",
        disk.categories
    );
}

#[test]
fn water_and_lava_on_flat_match_on_disk() {
    let (report, out) = run_small("water-lava-flat", 12);
    let disk = disk_of(&report);
    // Both servers saved fluid ticks in the area: the comparison was not trivially empty.
    let square = Scenario::load(&ticks::scenarios_dir().join("water-lava-flat.txt"))
        .expect("the shipped scenario")
        .square();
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

/// The M9b small cases: `(scenario, steps)`. Exact scenarios first.
const M9B_SMALL_CASES: [(&str, u32); 7] = [
    ("rail-network", 6),
    ("hopper-chain", 60),
    ("furnace-array", 230),
    ("leaf-decay", 60),
    ("grass-spread", 150),
    ("crop-farm", 150),
    ("frozen-border", 120),
];

/// The steps of a small case.
fn small_steps(name: &str) -> u32 {
    M9B_SMALL_CASES
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, steps)| *steps)
        .expect("a small case")
}

/// The saved world of one side (`paper` or `plank`) of a run of `name`, over its area.
fn saved_world(out: &Path, side: &str, name: &str) -> NormalizedWorld {
    let square = Scenario::load(&ticks::scenarios_dir().join(format!("{name}.txt")))
        .expect("the shipped scenario")
        .square();
    disk::read_world(
        &out.join(side).join("world"),
        OVERWORLD,
        Some(&square),
        side,
    )
    .expect("reading a saved world")
}

/// The canonical state at `pos` in a saved world (`<none>` outside its chunks).
fn state_at(world: &NormalizedWorld, [x, y, z]: [i32; 3]) -> String {
    world
        .chunks
        .get(&ChunkCoord::of_block(x, z))
        .and_then(|chunk| chunk.block_at([x, y, z]))
        .unwrap_or("<none>")
        .to_owned()
}

/// Checks on both sides that the scenario's mechanism ran: each `(position, text)` names a
/// block whose state contains the text after the small case.
fn assert_states(out: &Path, name: &str, expected: &[([i32; 3], &str)]) {
    for side in ["paper", "plank"] {
        let world = saved_world(out, side, name);
        for (pos, text) in expected {
            let state = state_at(&world, *pos);
            assert!(
                state.contains(text),
                "{side} {pos:?}: {state}, expected {text}"
            );
        }
    }
}

/// An exact scenario's small case: blocks, block entities and tick lists match, and the
/// states of `expected` (see [`assert_states`]) show that it ran.
fn exact_case(name: &str, expected: &[([i32; 3], &str)]) {
    let (report, out) = run_small(name, small_steps(name));
    assert_states(&out, name, expected);
    assert_matches(disk_of(&report), &EXACT);
    std::fs::remove_dir_all(&out).ok();
}

/// A saturation scenario's small case: the run and the comparison work, and the states of
/// `expected` show that the random ticks ran on both servers (other differences are printed,
/// not asserted: the random fields need the full run to converge).
fn saturation_case(name: &str, expected: &[([i32; 3], &str)]) {
    let (_report, out) = run_small(name, small_steps(name));
    assert_states(&out, name, expected);
    std::fs::remove_dir_all(&out).ok();
}

#[test]
fn m9b_rail_network() {
    exact_case(
        "rail-network",
        &[
            ([9, -60, 6], "powered=true"),
            ([10, -60, 6], "powered=false"),
            ([4, -60, 8], "powered=true"),
            ([7, -59, 10], "powered=true"),
            ([0, -60, 5], "minecraft:tube_coral_block"),
        ],
    );
}

#[test]
fn m9b_hopper_chain() {
    let name = "hopper-chain";
    let (report, out) = run_small(name, small_steps(name));
    assert_states(&out, name, &[([2, -60, 4], "enabled=true")]);
    // Items went all the way down the chain into the barrel, on both servers.
    for side in ["paper", "plank"] {
        let world = saved_world(&out, side, name);
        let barrel = world
            .chunks
            .get(&ChunkCoord::new(0, 0))
            .and_then(|chunk| {
                chunk
                    .block_entities
                    .iter()
                    .find(|e| (e.x, e.y, e.z) == (5, -62, 4))
            })
            .and_then(|e| e.nbt.clone())
            .unwrap_or_default();
        println!("{side} barrel: {barrel}");
        assert!(barrel.contains("minecraft:cobblestone"), "{side}: {barrel}");
    }
    assert_matches(disk_of(&report), &EXACT);
    std::fs::remove_dir_all(&out).ok();
}

#[test]
fn m9b_furnace_array() {
    exact_case(
        "furnace-array",
        &[([2, -60, 10], "lit=true"), ([10, -60, 10], "lit=false")],
    );
}

#[test]
fn m9b_leaf_decay() {
    saturation_case(
        "leaf-decay",
        &[
            ([12, -56, 7], "minecraft:air"),
            ([10, -56, 8], "distance=6"),
            ([12, -56, 8], "persistent=true"),
        ],
    );
}

#[test]
fn m9b_grass_spread() {
    saturation_case(
        "grass-spread",
        &[
            ([4, -61, 8], "minecraft:grass_block"),
            ([6, -61, 12], "minecraft:dirt"),
            ([13, -61, 4], "minecraft:mycelium"),
        ],
    );
}

#[test]
fn m9b_crop_farm() {
    saturation_case(
        "crop-farm",
        &[
            ([3, -60, 7], "minecraft:wheat[age=7]"),
            ([6, -58, 1], "minecraft:sugar_cane"),
            ([13, -61, 7], "moisture=0"),
        ],
    );
}

#[test]
fn m9b_frozen_border() {
    let name = "frozen-border";
    let (_report, out) = run_small(name, small_steps(name));
    // The basin froze on the cold side and stayed water on the warm side, on both servers.
    for side in ["paper", "plank"] {
        let world = saved_world(&out, side, name);
        let (mut ice, mut water) = (0, 0);
        for x in -1086..=-1043 {
            for z in 293..=302 {
                let state = state_at(&world, [x, 100, z]);
                ice += usize::from(state.starts_with("minecraft:ice"));
                water += usize::from(state.starts_with("minecraft:water"));
            }
        }
        println!("{side}: {ice} ice and {water} water in the basin");
        assert!(ice > 1 && water > 0, "{side}: {ice} ice, {water} water");
    }
    std::fs::remove_dir_all(&out).ok();
}
