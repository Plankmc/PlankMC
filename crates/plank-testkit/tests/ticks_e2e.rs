//! M9 W3-TT: scheduled ticks end to end on an in-process Plank (M9 design §4): a leaves
//! distance wave stepped one tick at a time with `/tick step 1`, and the same wave saved and
//! restarted half-way, which must continue exactly as if nothing had happened.
//!
//! The scene is a line of oak leaves east of a log at (2, -60, 5), with the distances the log
//! gives them (1, 2, 3, …), placed strictly. Removing the log makes the first leaf tick; each
//! leaf that changes makes its neighbours tick in the next step, and each tick recomputes the
//! distance from the neighbours as they are at that moment (vanilla's count to 7). For a line
//! of three the steps are, by hand: x 3 → 3; x 4 → 4; x 3, x 5 → 5; x 4 → 6; x 3, x 5 → 7;
//! x 4 → 7; then nothing.
//!
//! ```text
//! cargo nextest run -p plank-testkit --test inprocess -E 'test(/^ticks_e2e::/)'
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

/// The log the line of leaves grows from.
const LOG: BlockPos = BlockPos::new(2, -60, 5);

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

/// The leaf `n` blocks east of the log (distance `n` while the log stands).
fn leaf(n: i32) -> BlockPos {
    BlockPos::new(LOG.x + n, LOG.y, LOG.z)
}

fn setup() -> TickSetup {
    TickSetup::default().with_distances(2, 2)
}

/// The log and `len` leaves east of it, strictly (nothing scheduled).
fn build(len: i32) -> Vec<String> {
    let mut commands = vec![format!(
        "setblock {} {} {} minecraft:oak_log strict",
        LOG.x, LOG.y, LOG.z
    )];
    for n in 1..=len {
        let pos = leaf(n);
        commands.push(format!(
            "setblock {} {} {} minecraft:oak_leaves[distance={n}] strict",
            pos.x, pos.y, pos.z
        ));
    }
    commands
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

/// Builds a line of `len` leaves and removes its log (recorded as `log removed`).
async fn build_and_break(script: &mut TickScript<'_>, len: i32) -> Result<()> {
    let commands = build(len);
    let commands: Vec<&str> = commands.iter().map(String::as_str).collect();
    script.commands(&commands).await?;
    let remove = format!("setblock {} {} {} minecraft:air", LOG.x, LOG.y, LOG.z);
    script.command_step("log removed", &remove).await?;
    Ok(())
}

/// Checks that `lines` (one step of Alpha, update traces left out) are exactly the distance
/// changes `changes` (`(leaf, distance)`): nothing when empty, one `block_update` for one
/// change, one `section_update` for more.
fn expect_changes(label: &str, lines: &[String], changes: &[(i32, u8)]) -> Result<()> {
    if changes.is_empty() {
        ensure!(lines.is_empty(), "{label}: expected nothing, got {lines:?}");
        return Ok(());
    }
    ensure!(
        lines.len() == 1,
        "{label}: expected one line, got {lines:?}"
    );
    let line = &lines[0];
    let kind = if changes.len() == 1 {
        "block_update "
    } else {
        "section_update ["
    };
    ensure!(
        line.starts_with(kind),
        "{label}: expected {kind}…, got {line}"
    );
    ensure!(
        line.matches("oak_leaves[").count() == changes.len(),
        "{label}: expected {} changes, got {line}",
        changes.len()
    );
    for &(n, distance) in changes {
        let pos = leaf(n);
        let change = format!(
            "({}, {}, {}) oak_leaves[distance={distance},",
            pos.x, pos.y, pos.z
        );
        ensure!(
            line.contains(&change),
            "{label}: expected {change}…, got {line}"
        );
    }
    Ok(())
}

/// The three-leaf line, step by step, by hand (see the module documentation); the first
/// leaf's tick is a block set with flags 3 (its six-neighbour update, then its six shape
/// updates).
#[test]
fn leaves_line_wave() {
    let server = TickServer::start(Kind::Plank, &setup()).unwrap();
    runtime()
        .block_on(async {
            let mut script = start(&server).await?;
            build_and_break(&mut script, 3).await?;
            let removed = script.records().last().unwrap().lines("Alpha").to_vec();
            ensure!(
                debug_trace::without_updates(&removed)
                    .iter()
                    .any(|l| l.starts_with("block_update (2, -60, 5) air")),
                "{removed:?}"
            );
            let expected: [&[(i32, u8)]; 8] = [
                &[(1, 3)],
                &[(2, 4)],
                &[(1, 5), (3, 5)],
                &[(2, 6)],
                &[(1, 7), (3, 7)],
                &[(2, 7)],
                &[],
                &[],
            ];
            for (i, changes) in expected.iter().enumerate() {
                let label = format!("wave {}/8", i + 1);
                let record = script.step(&label).await?.clone();
                let lines = debug_trace::without_updates(record.lines("Alpha"));
                expect_changes(&label, &lines, changes)?;
                let trace = debug_trace::of_record(&record, "Alpha");
                if i == 0 {
                    debug_trace::compare(&Expected::new().set_block(leaf(1)).build(), &trace)?;
                }
                ensure!(
                    changes.is_empty() == trace.is_empty(),
                    "{label}: a step with changes has a trace and one without has none: {}",
                    debug_trace::render(&trace)
                );
            }
            script.finish().await?;
            Ok(())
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

/// The length of the restarted line and its number of steps.
const LINE: i32 = 6;
const STEPS: u32 = 9;
/// The step after which the second run saves and restarts.
const RESTART_AFTER: u32 = 3;

/// A line of six leaves run without a break, and run again with `save-all flush`, a stop and a
/// new start on the saved world after step 3: the saved `block_ticks` hold the two leaves that
/// tick next (delay 1, in sub-tick order), and steps 4 to 9 are identical to the first run,
/// packets and update traces alike.
#[test]
fn restart_mid_wave_continues_identically() {
    // The first run, without a break.
    let server = TickServer::start(Kind::Plank, &setup()).unwrap();
    let (straight, straight_traces) = runtime()
        .block_on(async {
            let mut script = start(&server).await?;
            build_and_break(&mut script, LINE).await?;
            for i in 1..=STEPS {
                script.step(&format!("wave {i}/{STEPS}")).await?;
            }
            let rows = rows_of(&script);
            script.finish().await?;
            anyhow::Ok(rows)
        })
        .unwrap();
    server.stop().unwrap();

    // The second run: saved and restarted after step 3.
    let server = TickServer::start(Kind::Plank, &setup()).unwrap();
    let saved = runtime()
        .block_on(async {
            let mut script = start(&server).await?;
            build_and_break(&mut script, LINE).await?;
            for i in 1..=RESTART_AFTER {
                script.step(&format!("wave {i}/{STEPS}")).await?;
            }
            let answer = script.command("save-all flush").await?;
            ensure!(
                answer.contains("Saved"),
                "save-all flush answered {answer:?}"
            );
            let chunk = ChunkPos::new(0, 0);
            let records = server.chunk_records(&[chunk])?;
            let rows = tick_list_rows(&records, "saved", &[("line", chunk)]);
            script.finish().await?;
            Ok(rows)
        })
        .unwrap();
    let world = server.stop().unwrap();
    // After step 3, leaves 1 and 3 changed and scheduled leaves 2 and 4 (3's update of leaf 2
    // was a duplicate), for the next tick.
    let (l2, l4) = (leaf(2), leaf(4));
    assert_eq!(
        saved,
        [
            (
                "saved line block_ticks".to_owned(),
                format!(
                    "oak_leaves ({}, {}, {}) t=1 p=0 | oak_leaves ({}, {}, {}) t=1 p=0",
                    l2.x, l2.y, l2.z, l4.x, l4.y, l4.z
                )
            ),
            ("saved line fluid_ticks".to_owned(), "-".to_owned()),
        ]
    );

    let server = TickServer::start(Kind::Plank, &setup().with_world(world.path())).unwrap();
    let (restarted, restarted_traces) = runtime()
        .block_on(async {
            let mut script = start(&server).await?;
            for i in RESTART_AFTER + 1..=STEPS {
                script.step(&format!("wave {i}/{STEPS}")).await?;
            }
            let rows = rows_of(&script);
            script.finish().await?;
            anyhow::Ok(rows)
        })
        .unwrap();
    server.stop().unwrap();
    drop(world);

    for i in RESTART_AFTER + 1..=STEPS {
        let label = format!("wave {i}/{STEPS}");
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
    // The wave was still going at the restart and ended before the last step.
    let changes = |label: &str| straight.get(&format!("{label} @Alpha")).unwrap() != "-";
    assert!(changes(&format!("wave {}/{STEPS}", RESTART_AFTER + 1)));
    assert!(!changes(&format!("wave {STEPS}/{STEPS}")));
}
