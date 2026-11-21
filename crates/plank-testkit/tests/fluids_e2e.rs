//! M9 W4-TF: fluids end to end on an in-process Plank (M9 design §4, FL §1.13 and F13): a
//! water source and a lava source on the flat world's grass, stepped one tick at a time with
//! `/tick step 1` and checked against the rings worked out by hand, and a water flow saved and
//! restarted half-way, which must continue exactly as if nothing had happened.
//!
//! By hand (FL §1.13): a source placed at game time T ticks at T + d (water 5, lava 30) and
//! writes the four cells around it; every new cell ticks d later and writes the next ring. Ring
//! r (the cells at Manhattan distance r) appears at T + r·d with amount 8 − r·drop-off (block
//! level r for water, 2r for lava), all in one broadcast: one `section_blocks_update` when the
//! flow stays inside one section. Water stops at radius 7 (T + 35), lava at radius 3 (T + 90);
//! no other step changes a block (the other ticks find nothing to change).
//!
//! ```text
//! cargo nextest run -p plank-testkit --test inprocess -E 'test(/^fluids_e2e::/)'
//! ```

// Test code: panicking on failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use std::time::Duration;

use anyhow::{Result, ensure};
use plank_protocol::packets::play::debug_subscription;
use plank_testkit::debug_trace::{self, Expected};
use plank_testkit::inventory_cases::Report;
use plank_testkit::tick_cases::{Kind, TickScript, TickServer, TickSetup, tick_list_rows};
use plank_types::{BlockPos, ChunkPos};

/// The in-process server answers within milliseconds.
const QUIET: Duration = Duration::from_millis(200);

/// The source, in the middle of chunk (0, 0) and of section -4, so every ring stays in one
/// section.
const SOURCE: BlockPos = BlockPos::new(8, -60, 8);

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn setup() -> TickSetup {
    TickSetup::default().with_distances(2, 2)
}

/// The cells at Manhattan distance `r` from the source, on its layer.
fn ring(r: i32) -> Vec<BlockPos> {
    let mut cells = Vec::new();
    for dx in -r..=r {
        let dz = r - dx.abs();
        cells.push(BlockPos::new(SOURCE.x + dx, SOURCE.y, SOURCE.z + dz));
        if dz != 0 {
            cells.push(BlockPos::new(SOURCE.x + dx, SOURCE.y, SOURCE.z - dz));
        }
    }
    cells
}

/// Joins Alpha frozen, waits for the chunks and subscribes it to `neighbor_updates`.
async fn start(server: &TickServer) -> Result<TickScript<'_>> {
    let mut script = TickScript::start(server, &["Alpha"])
        .await?
        .with_quiet(QUIET);
    script.settle_chunks(Duration::from_secs(1)).await?;
    script
        .subscribe("Alpha", &[debug_subscription::NEIGHBOR_UPDATES])
        .await?;
    Ok(script)
}

/// Places the source (`fluid`) with a plain `/setblock`, recorded as `source placed`, and
/// checks that Alpha saw it.
async fn place(script: &mut TickScript<'_>, fluid: &str) -> Result<()> {
    let command = format!(
        "setblock {} {} {} minecraft:{fluid}",
        SOURCE.x, SOURCE.y, SOURCE.z
    );
    script.command_step("source placed", &command).await?;
    let lines = debug_trace::without_updates(script.records().last().unwrap().lines("Alpha"));
    let expected = format!(
        "block_update ({}, {}, {}) {fluid}[level=0]",
        SOURCE.x, SOURCE.y, SOURCE.z
    );
    ensure!(
        lines == [expected.clone()],
        "expected {expected}, got {lines:?}"
    );
    Ok(())
}

/// Checks that `lines` (one step of Alpha, update traces left out) are exactly ring `r` turning
/// into `block[level=level]`, in one `section_update`.
fn expect_ring(label: &str, lines: &[String], block: &str, r: i32, level: i32) -> Result<()> {
    ensure!(
        lines.len() == 1 && lines[0].starts_with("section_update ["),
        "{label}: expected one section_update, got {lines:?}"
    );
    let line = &lines[0];
    let cells = ring(r);
    ensure!(
        line.matches("; ").count() + 1 == cells.len(),
        "{label}: expected {} changes, got {line}",
        cells.len()
    );
    for cell in cells {
        let change = format!(
            "({}, {}, {}) {block}[level={level}]",
            cell.x, cell.y, cell.z
        );
        ensure!(
            line.contains(&change),
            "{label}: expected {change}, got {line}"
        );
    }
    Ok(())
}

/// Steps `steps` times after a source of `block` was placed and checks every step by hand:
/// ring r at step r·`delay` with level r·`level_step` for r in 1..=`rings`, nothing otherwise.
async fn check_rings(
    script: &mut TickScript<'_>,
    block: &str,
    delay: u32,
    level_step: i32,
    rings: u32,
    steps: u32,
) -> Result<()> {
    for step in 1..=steps {
        let label = format!("flow {step}/{steps}");
        let record = script.step(&label).await?.clone();
        let lines = debug_trace::without_updates(record.lines("Alpha"));
        let trace = debug_trace::of_record(&record, "Alpha");
        if step % delay == 0 && step / delay <= rings {
            let r = i32::try_from(step / delay).unwrap();
            expect_ring(&label, &lines, block, r, r * level_step)?;
            ensure!(!trace.is_empty(), "{label}: a ring written without updates");
        } else {
            ensure!(lines.is_empty(), "{label}: expected nothing, got {lines:?}");
        }
        if step == delay {
            // The source's own tick: the four sides written in the order N, S, W, E, each a
            // block set with flags 3 (six neighbour updates, then six shape updates).
            let n = BlockPos::new(SOURCE.x, SOURCE.y, SOURCE.z - 1);
            let s = BlockPos::new(SOURCE.x, SOURCE.y, SOURCE.z + 1);
            let w = BlockPos::new(SOURCE.x - 1, SOURCE.y, SOURCE.z);
            let e = BlockPos::new(SOURCE.x + 1, SOURCE.y, SOURCE.z);
            let expected = Expected::new()
                .set_block(n)
                .set_block(s)
                .set_block(w)
                .set_block(e)
                .build();
            debug_trace::compare(&expected, &trace)?;
        }
    }
    Ok(())
}

/// A water source: rings of levels 1 to 7 every 5 ticks, then nothing (FL §1.13, F1).
#[test]
fn water_rings_every_five_ticks() {
    let server = TickServer::start(Kind::Plank, &setup()).unwrap();
    runtime()
        .block_on(async {
            let mut script = start(&server).await?;
            place(&mut script, "water").await?;
            check_rings(&mut script, "water", 5, 1, 7, 45).await?;
            script.finish().await?;
            anyhow::Ok(())
        })
        .unwrap();
    server.stop().unwrap();
}

/// A lava source: rings of levels 2, 4 and 6 every 30 ticks, never 120 (spike SP1), then
/// nothing (F2).
#[test]
fn lava_rings_every_thirty_ticks() {
    let server = TickServer::start(Kind::Plank, &setup()).unwrap();
    runtime()
        .block_on(async {
            let mut script = start(&server).await?;
            place(&mut script, "lava").await?;
            check_rings(&mut script, "lava", 30, 2, 3, 100).await?;
            script.finish().await?;
            anyhow::Ok(())
        })
        .unwrap();
    server.stop().unwrap();
}

/// The rows of a step-by-step run: packets (traces left out) and Alpha's trace per record.
fn rows_of(script: &TickScript<'_>) -> (Report, Vec<(String, Vec<BlockPos>)>) {
    (
        script.report_with(debug_trace::without_updates),
        debug_trace::per_record(script.records(), "Alpha"),
    )
}

/// The steps of the restarted flow and the step after which it is saved.
const STEPS: u32 = 45;
const RESTART_AFTER: u32 = 12;

/// A water flow run without a break, and run again with `save-all flush`, a stop and a new
/// start on the saved world after step 12 (ring 2 written at step 10 and ticking at 15): the
/// saved `fluid_ticks` hold the pending water ticks, and steps 13 to 45 are identical to the
/// first run, packets and update traces alike (F13).
#[test]
fn restart_mid_flow_continues_identically() {
    // The first run, without a break.
    let server = TickServer::start(Kind::Plank, &setup()).unwrap();
    let (straight, straight_traces) = runtime()
        .block_on(async {
            let mut script = start(&server).await?;
            place(&mut script, "water").await?;
            for i in 1..=STEPS {
                script.step(&format!("flow {i}/{STEPS}")).await?;
            }
            let rows = rows_of(&script);
            script.finish().await?;
            anyhow::Ok(rows)
        })
        .unwrap();
    server.stop().unwrap();

    // The second run: saved and restarted after step 12.
    let server = TickServer::start(Kind::Plank, &setup()).unwrap();
    let saved = runtime()
        .block_on(async {
            let mut script = start(&server).await?;
            place(&mut script, "water").await?;
            for i in 1..=RESTART_AFTER {
                script.step(&format!("flow {i}/{STEPS}")).await?;
            }
            let answer = script.command("save-all flush").await?;
            ensure!(
                answer.contains("Saved"),
                "save-all flush answered {answer:?}"
            );
            let chunk = ChunkPos::new(0, 0);
            let records = server.chunk_records(&[chunk])?;
            let rows = tick_list_rows(&records, "saved", &[("flow", chunk)]);
            script.finish().await?;
            Ok(rows)
        })
        .unwrap();
    let world = server.stop().unwrap();
    println!("{saved:#?}");
    assert_eq!(saved.len(), 2);
    assert_eq!(
        saved[0],
        ("saved flow block_ticks".to_owned(), "-".to_owned())
    );
    // Every ring-2 cell (written at step 10) has its tick pending, due at step 15.
    let fluid_ticks = &saved[1].1;
    for cell in ring(2) {
        let entry = format!("flowing_water ({}, {}, {}) t=3 p=0", cell.x, cell.y, cell.z);
        assert!(fluid_ticks.contains(&entry), "{entry} not in {fluid_ticks}");
    }
    for entry in fluid_ticks.split(" | ") {
        assert!(
            entry.starts_with("flowing_water ") || entry.starts_with("water "),
            "{entry}"
        );
        let delay: i32 = entry
            .split(" t=")
            .nth(1)
            .and_then(|rest| rest.split(' ').next())
            .and_then(|t| t.parse().ok())
            .unwrap();
        assert!((1..=5).contains(&delay), "{entry}");
    }

    let server = TickServer::start(Kind::Plank, &setup().with_world(world.path())).unwrap();
    let (restarted, restarted_traces) = runtime()
        .block_on(async {
            let mut script = start(&server).await?;
            for i in RESTART_AFTER + 1..=STEPS {
                script.step(&format!("flow {i}/{STEPS}")).await?;
            }
            let rows = rows_of(&script);
            script.finish().await?;
            anyhow::Ok(rows)
        })
        .unwrap();
    server.stop().unwrap();
    drop(world);

    for i in RESTART_AFTER + 1..=STEPS {
        let label = format!("flow {i}/{STEPS}");
        let row = format!("{label} @Alpha");
        assert_eq!(
            restarted.get(&row),
            straight.get(&row),
            "{row}: the restarted run differs"
        );
        let trace = |traces: &[(String, Vec<BlockPos>)]| {
            traces
                .iter()
                .find(|(l, _)| *l == label)
                .map(|(_, t)| t.clone())
                .unwrap()
        };
        if let Err(diff) = debug_trace::compare(&trace(&straight_traces), &trace(&restarted_traces))
        {
            panic!("{label}: the restarted run's trace differs\n{diff}");
        }
    }
    // The flow was still going at the restart and ended before the last step.
    let changes = |label: &str| straight.get(&format!("{label} @Alpha")).unwrap() != "-";
    assert!(changes(&format!("flow 15/{STEPS}")));
    assert!(changes(&format!("flow 35/{STEPS}")));
    assert!(!changes(&format!("flow {STEPS}/{STEPS}")));
}
