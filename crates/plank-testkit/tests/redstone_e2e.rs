//! M9 W4-TR: redstone and pistons end to end on an in-process Plank (M9 design §4): a lever and
//! a sticky piston driven by a scripted operator with `/tick step 1`, and a lever, a repeater and
//! a sticky piston saved and restarted while the repeater's tick is pending, which must continue
//! exactly as if nothing had happened.
//!
//! The first build: a lever on the floor at (3, -60, 2), a sticky piston facing east at
//! (4, -60, 2) (the lever powers it from the west), a stone in front of it. What a client sees,
//! step by step (spike S3's packets; a step's window also holds the broadcast of the frozen tick
//! after it): the event tick sends the piston's sound and `block_event (0, east)`, then the base
//! and the stone's old position as a moving piston (Paper's change, D32); the blocks land two
//! ticks later. Turned off, the piston pulls the stone back: the event tick's broadcast shows the
//! vacated far position, the landing shows the base and the stone.
//!
//! ```text
//! cargo nextest run -p plank-testkit --test inprocess -E 'test(/^redstone_e2e::/)'
//! ```

// Test code: panicking on failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// The restart test is one linear script.
#![allow(clippy::too_many_lines)]

use std::time::Duration;

use anyhow::{Result, ensure};
use plank_protocol::packets::play::{InteractionHand, debug_subscription};
use plank_protocol::types::direction;
use plank_testkit::debug_trace;
use plank_testkit::interaction::face_centre;
use plank_testkit::inventory_cases::Report;
use plank_testkit::tick_cases::{
    Kind, RenderOptions, TickScript, TickServer, TickSetup, tick_list_rows,
};
use plank_types::{BlockPos, ChunkPos};

/// The in-process server answers within milliseconds.
const QUIET: Duration = Duration::from_millis(200);

const LEVER: BlockPos = BlockPos::new(3, -60, 2);

/// Piston sounds draw their pitch from the level random.
const OPTIONS: RenderOptions = RenderOptions {
    pitch: false,
    debug_events: true,
};

const BUILD: &[&str] = &[
    "setblock 3 -60 2 minecraft:lever[face=floor,facing=east,powered=false] strict",
    "setblock 4 -60 2 minecraft:sticky_piston[facing=east,extended=false] strict",
    "setblock 5 -60 2 minecraft:stone strict",
];

const EXTEND: &str = "sound block.piston.extend block at (4.5, -59.5, 2.5) volume 0.5 pitch -";
const CONTRACT: &str = "sound block.piston.contract block at (4.5, -59.5, 2.5) volume 0.5 pitch -";
const EXTENDED: &str = "section_update [(4, -60, 2) sticky_piston[extended=true,facing=east]; \
                        (5, -60, 2) moving_piston[facing=east,type=sticky]]";
const PUSHED: &str = "section_update [(5, -60, 2) \
                      piston_head[facing=east,short=false,type=sticky]; (6, -60, 2) stone]";
const PULLED: &str = "section_update [(4, -60, 2) sticky_piston[extended=false,facing=east]; \
                      (5, -60, 2) stone]";

/// What Alpha sees in each step after the lever goes on and after it goes off (update traces
/// left out).
const ON: [&[&str]; 4] = [
    &[
        EXTEND,
        "block_event (4, -60, 2) sticky_piston 0 5",
        EXTENDED,
    ],
    &[],
    &[PUSHED],
    &[],
];
const OFF: [&[&str]; 4] = [
    &[
        CONTRACT,
        "block_event (4, -60, 2) sticky_piston 1 5",
        "block_update (6, -60, 2) air",
    ],
    &[],
    &[PULLED],
    &[],
];

/// The restart test's build: a lever, a delay-2 repeater (4 ticks) facing the lever, a sticky
/// piston in front of the repeater, a stone in front of the piston.
const SLOW_LEVER: BlockPos = BlockPos::new(2, -60, -2);
const SLOW_BUILD: &[&str] = &[
    "setblock 2 -60 -2 minecraft:lever[face=floor,facing=east,powered=false] strict",
    "setblock 3 -60 -2 minecraft:repeater[facing=west,delay=2,locked=false,powered=false] strict",
    "setblock 4 -60 -2 minecraft:sticky_piston[facing=east,extended=false] strict",
    "setblock 5 -60 -2 minecraft:stone strict",
];
/// Steps after the lever goes on and off; the save comes after `RESTART_AFTER` steps on.
const SLOW_STEPS: u32 = 8;
const RESTART_AFTER: u32 = 2;

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn setup() -> TickSetup {
    TickSetup::default().with_distances(2, 2)
}

/// Joins Alpha frozen, waits for the chunks and subscribes it to `neighbor_updates`.
async fn start(server: &TickServer) -> Result<TickScript<'_>> {
    let mut script = TickScript::start(server, &["Alpha"])
        .await?
        .with_quiet(QUIET)
        .with_options(OPTIONS);
    script.settle_chunks(Duration::from_secs(1)).await?;
    script
        .subscribe("Alpha", &[debug_subscription::NEIGHBOR_UPDATES])
        .await?;
    Ok(script)
}

/// Alpha clicks the lever at `lever`, recorded as `label`.
async fn click(script: &mut TickScript<'_>, label: &str, lever: BlockPos) -> Result<()> {
    let marks = script.begin();
    script
        .session("Alpha")?
        .use_item_on(
            InteractionHand::MainHand,
            lever,
            direction::UP,
            face_centre(direction::UP),
        )
        .await?;
    script.end(label, &marks).await?;
    Ok(())
}

/// Checks the last record's lines (traces left out) against `expected`; a step with changes
/// must have an update trace and a step without none.
fn expect_lines(script: &TickScript<'_>, expected: &[&str]) -> Result<()> {
    let record = script.records().last().unwrap();
    let lines = debug_trace::without_updates(record.lines("Alpha"));
    ensure!(
        lines == expected,
        "{}: expected {expected:#?}\ngot {lines:#?}",
        record.label
    );
    let trace = debug_trace::of_record(record, "Alpha");
    ensure!(
        expected.is_empty() == trace.is_empty(),
        "{}: trace {}",
        record.label,
        debug_trace::render(&trace)
    );
    Ok(())
}

/// The lever and the sticky piston, step by step (see the module documentation).
#[test]
fn lever_and_sticky_piston() {
    let server = TickServer::start(Kind::Plank, &setup()).unwrap();
    runtime()
        .block_on(async {
            let mut script = start(&server).await?;
            script.commands(BUILD).await?;
            click(&mut script, "lever on", LEVER).await?;
            let lines = script.records().last().unwrap().lines("Alpha").to_vec();
            ensure!(
                lines
                    .iter()
                    .any(|l| l.starts_with("sound block.lever.click")),
                "{lines:?}"
            );
            ensure!(
                lines
                    .iter()
                    .any(|l| l.contains("lever[face=floor,facing=east,powered=true]")),
                "{lines:?}"
            );
            for (i, expected) in ON.iter().enumerate() {
                script.step(&format!("on {}/4", i + 1)).await?;
                expect_lines(&script, expected)?;
            }
            click(&mut script, "lever off", LEVER).await?;
            for (i, expected) in OFF.iter().enumerate() {
                script.step(&format!("off {}/4", i + 1)).await?;
                expect_lines(&script, expected)?;
            }
            script.finish().await?;
            Ok(())
        })
        .unwrap();
    server.stop().unwrap();
}

/// The rows of a run: packets (traces left out) and Alpha's trace per record.
fn rows_of(script: &TickScript<'_>) -> (Report, Vec<(String, Vec<BlockPos>)>) {
    (
        script.report_with(debug_trace::without_updates),
        debug_trace::per_record(script.records(), "Alpha"),
    )
}

/// The labels of the records after the restart point.
fn second_half_labels() -> Vec<String> {
    (RESTART_AFTER + 1..=SLOW_STEPS)
        .map(|i| format!("on {i}/{SLOW_STEPS}"))
        .chain(std::iter::once("lever off".to_owned()))
        .chain((1..=SLOW_STEPS).map(|i| format!("off {i}/{SLOW_STEPS}")))
        .collect()
}

/// The records after the restart point: the remaining steps after the lever went on, the lever
/// off and its steps.
async fn second_half(script: &mut TickScript<'_>) -> Result<()> {
    for i in RESTART_AFTER + 1..=SLOW_STEPS {
        script.step(&format!("on {i}/{SLOW_STEPS}")).await?;
    }
    click(script, "lever off", SLOW_LEVER).await?;
    for i in 1..=SLOW_STEPS {
        script.step(&format!("off {i}/{SLOW_STEPS}")).await?;
    }
    Ok(())
}

/// The slow build run without a break, and run again with `save-all flush`, a stop and a new
/// start on the saved world two ticks after the lever went on, while the repeater's tick is
/// pending (saved with delay 2 and priority HIGH, -1): every record after the restart is
/// identical to the first run, packets and update traces alike (the repeater turns on in step 4,
/// the piston pushes in the same tick, the blocks land in step 6).
#[test]
fn restart_with_a_pending_repeater_tick_continues_identically() {
    // The first run, without a break.
    let server = TickServer::start(Kind::Plank, &setup()).unwrap();
    let (straight, straight_traces) = runtime()
        .block_on(async {
            let mut script = start(&server).await?;
            script.commands(SLOW_BUILD).await?;
            click(&mut script, "lever on", SLOW_LEVER).await?;
            for i in 1..=RESTART_AFTER {
                script.step(&format!("on {i}/{SLOW_STEPS}")).await?;
            }
            second_half(&mut script).await?;
            let rows = rows_of(&script);
            script.finish().await?;
            anyhow::Ok(rows)
        })
        .unwrap();
    server.stop().unwrap();

    // The second run: saved and restarted while the repeater's tick is pending.
    let server = TickServer::start(Kind::Plank, &setup()).unwrap();
    let ticks = runtime()
        .block_on(async {
            let mut script = start(&server).await?;
            script.commands(SLOW_BUILD).await?;
            click(&mut script, "lever on", SLOW_LEVER).await?;
            for i in 1..=RESTART_AFTER {
                script.step(&format!("on {i}/{SLOW_STEPS}")).await?;
            }
            let answer = script.command("save-all flush").await?;
            ensure!(
                answer.contains("Saved"),
                "save-all flush answered {answer:?}"
            );
            let chunk = ChunkPos::new(0, -1);
            let records = server.chunk_records(&[chunk])?;
            let ticks = tick_list_rows(&records, "saved", &[("build", chunk)]);
            script.finish().await?;
            Ok(ticks)
        })
        .unwrap();
    let world = server.stop().unwrap();
    assert_eq!(
        ticks,
        [
            (
                "saved build block_ticks".to_owned(),
                "repeater (3, -60, -2) t=2 p=-1".to_owned()
            ),
            ("saved build fluid_ticks".to_owned(), "-".to_owned()),
        ]
    );

    let server = TickServer::start(Kind::Plank, &setup().with_world(world.path())).unwrap();
    let (restarted, restarted_traces) = runtime()
        .block_on(async {
            let mut script = start(&server).await?;
            second_half(&mut script).await?;
            let rows = rows_of(&script);
            script.finish().await?;
            anyhow::Ok(rows)
        })
        .unwrap();
    server.stop().unwrap();
    drop(world);

    for label in second_half_labels() {
        let row = format!("{label} @Alpha");
        println!("{row}: {}", straight.get(&row).unwrap_or("<absent>"));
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
    // The repeater, the push and the landing all happened after the restart point.
    let row = |label: &str| straight.get(&format!("{label} @Alpha")).unwrap().to_owned();
    assert!(row("on 4/8").contains("repeater[delay=2,facing=west,locked=false,powered=true]"));
    assert!(row("on 4/8").contains("block_event (4, -60, -2) sticky_piston 0 5"));
    assert!(row("on 6/8").contains("piston_head[facing=east,short=false,type=sticky]"));
    assert!(row("off 4/8").contains("block_event (4, -60, -2) sticky_piston 1 5"));
}
