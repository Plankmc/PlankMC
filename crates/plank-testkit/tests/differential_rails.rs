//! M9b W4-TX: rails and the daylight detector on a throwaway Paper 26.3 and an in-process Plank,
//! both frozen and driven with `/tick step` (M9b design §3 W4 row TX, §4, D31, D32; spikes S8
//! and S9 in `reference/m9-research/spikes-m9b.md`).
//!
//! Both are deterministic, so everything is compared **exactly**: Alpha, an operator, subscribes
//! to `minecraft:neighbor_updates`; each record's packets are compared row by row
//! (`tick_cases::render`) and its update trace position by position, apart from the rows.
//!
//! * [`rails_exact`]: every S8 scene at its spike position, built with `/setblock` (not strict,
//!   as the spike did), triggered by one action and stepped once: a curve placed by command and
//!   by Alpha, a T switched by a lever, a slope and its removal, a powered slope powered and
//!   unpowered, a line of ten powered rails fed from one end (the ninth is the last powered), an
//!   activator rail beside powered rails, slopes losing their support (plain and powered), the
//!   two cases Paper's "Fix some rails connecting improperly" changes (G: the rail removed during
//!   its own write; H: the stale power of the own step), the design's example (I) and a detector
//!   rail as a neighbour (J). At the end the saved states of every rail.
//! * [`rails_daylight`]: four detectors (normal and inverted, under open sky and under a block,
//!   sky light 14) and one Alpha toggles (S9's layout): the first update at noon, two toggles
//!   (flags 2, then the recompute), the clock swept over the day under clear weather, full rain
//!   and full thunder (`time set t`, then 20 ticks: exactly one update), and a rain ramp from
//!   clear in 20-tick windows aligned on the game time (each window holds one update at its last
//!   tick). Each sweep row lists the four powers derived from the packets.
//!
//! Real differences are pinned in [`KNOWN_RAILS`] (rows) and [`KNOWN_RAIL_TRACES`] (traces)
//! with the reason; everything else must be equal.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_rails::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// The scripts are linear sequences of steps.
#![allow(clippy::too_many_lines)]

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use anyhow::{Result, bail};
use plank_protocol::packets::play::{InteractionHand, debug_subscription};
use plank_protocol::types::direction;
use plank_testkit::debug_trace;
use plank_testkit::interaction::face_centre;
use plank_testkit::inventory_cases::{Known, Report, clip, compare, rows, side_by_side};
use plank_testkit::tick_cases::{Kind, StepRecord, TickScript, TickServer, TickSetup};
use plank_types::BlockPos;

// =============================================================================================
// Known differences
// =============================================================================================

/// Rows where Plank differs from Paper, per test (`(test, pin)`); a pin must cover a row of its
/// test.
const KNOWN_RAILS: &[(&str, Known)] = &[];

/// A record whose `neighbor_updates` trace may differ, and why.
struct KnownTrace {
    /// The test.
    test: &'static str,
    /// The record label (or a prefix followed by `*`).
    label: &'static str,
    /// Why the traces may differ.
    why: &'static str,
}

impl KnownTrace {
    fn covers(&self, test: &str, label: &str) -> bool {
        self.test == test
            && match self.label.strip_suffix('*') {
                Some(prefix) => label.starts_with(prefix),
                None => self.label == label,
            }
    }
}

/// Update traces that may differ, per test.
const KNOWN_RAIL_TRACES: &[KnownTrace] = &[];

// =============================================================================================
// Running and comparing
// =============================================================================================

const NEIGHBOR_UPDATES: i32 = debug_subscription::NEIGHBOR_UPDATES;

/// How long the join's chunks may pause before their loading counts as done.
const CHUNK_QUIET: Duration = Duration::from_millis(1500);

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

const fn p(x: i32, y: i32, z: i32) -> BlockPos {
    BlockPos::new(x, y, z)
}

/// What a script observed on one server.
#[derive(Debug, Default)]
struct Outcome {
    /// The packet rows (update traces left out) and the script's own rows.
    report: Report,
    /// Alpha's `neighbor_updates` trace per record label.
    traces: Vec<(String, Vec<BlockPos>)>,
}

impl Outcome {
    /// The outcome of `script` so far.
    fn of(script: &TickScript<'_>) -> Self {
        Self {
            report: script.report_with(debug_trace::without_updates),
            traces: debug_trace::per_record(script.records(), "Alpha"),
        }
    }
}

/// A script: runs on a started server and returns what it saw.
type Script = for<'a> fn(&'a TickServer) -> Pin<Box<dyn Future<Output = Result<Outcome>> + 'a>>;

/// Starts a server of `kind` with `setup`, runs `script` on it and stops it.
fn run(kind: Kind, setup: &TickSetup, script: Script, started: Option<&dyn Fn()>) -> Outcome {
    let server =
        TickServer::start(kind, setup).unwrap_or_else(|e| panic!("starting {kind:?}: {e:#}"));
    if let Some(started) = started {
        started();
    }
    let outcome = runtime().block_on(script(&server));
    let stopped = server.stop();
    let outcome = outcome.unwrap_or_else(|e| panic!("{kind:?} script failed: {e:#}"));
    drop(stopped.unwrap_or_else(|e| panic!("stopping {kind:?}: {e:#}")));
    outcome
}

/// Runs `script` on Paper and, at the same time, on Plank (once Paper is up).
fn both(setup: &TickSetup, script: Script) -> (Outcome, Outcome) {
    side_by_side(
        |started| run(Kind::Paper, setup, script, Some(&|| started.now())),
        || run(Kind::Plank, setup, script, None),
    )
}

/// Prints every row and trace and panics with every problem: rows that differ outside the
/// pins, pins that changed or cover nothing, traces that differ outside [`KNOWN_RAIL_TRACES`].
fn check(test: &str, paper: &Outcome, plank: &Outcome) {
    let rows = rows(&paper.report, &plank.report);
    for row in &rows {
        let mark = if row.paper == row.plank { " " } else { "!" };
        println!(
            "{mark} {}\n    Paper: {}\n    Plank: {}",
            row.label,
            clip(&row.paper, 1500),
            clip(&row.plank, 1500)
        );
    }
    let known: Vec<Known> = KNOWN_RAILS
        .iter()
        .filter(|(t, _)| *t == test)
        .map(|(_, k)| *k)
        .collect();
    let mut failures = compare(&rows, &known);
    failures.extend(trace_failures(test, paper, plank));
    println!(
        "{test}: {} rows and {} traces compared, {} problems",
        rows.len(),
        paper.traces.len(),
        failures.len()
    );
    assert!(
        failures.is_empty(),
        "{test}: {} problems\n\n{}",
        failures.len(),
        failures.join("\n\n")
    );
}

/// The records whose update traces differ, outside the pins of [`KNOWN_RAIL_TRACES`]; every
/// non-empty trace is printed annotated.
fn trace_failures(test: &str, paper: &Outcome, plank: &Outcome) -> Vec<String> {
    let mut failures = Vec::new();
    let mut used = BTreeSet::new();
    let mut labels: Vec<&str> = Vec::new();
    for (label, _) in paper.traces.iter().chain(&plank.traces) {
        if !labels.contains(&label.as_str()) {
            labels.push(label);
        }
    }
    let trace_of = |outcome: &Outcome, label: &str| -> Vec<BlockPos> {
        outcome
            .traces
            .iter()
            .find(|(l, _)| l == label)
            .map_or_else(Vec::new, |(_, t)| t.clone())
    };
    for label in labels {
        let (ours, theirs) = (trace_of(paper, label), trace_of(plank, label));
        let mark = if ours == theirs { " " } else { "!" };
        println!(
            "{mark} trace {label}: Paper {} positions, Plank {}",
            ours.len(),
            theirs.len()
        );
        if !ours.is_empty() {
            println!("    Paper: {}", debug_trace::render(&ours));
        }
        if ours != theirs && !theirs.is_empty() {
            println!("    Plank: {}", debug_trace::render(&theirs));
        }
        if let Some(k) = KNOWN_RAIL_TRACES.iter().find(|k| k.covers(test, label)) {
            used.insert(k.label);
            continue;
        }
        if let Err(diff) = debug_trace::compare(&ours, &theirs) {
            failures.push(format!("TRACE DIFFERENT {label} @Alpha\n{diff}"));
        }
    }
    for k in KNOWN_RAIL_TRACES.iter().filter(|k| k.test == test) {
        if !used.contains(k.label) {
            failures.push(format!(
                "KNOWN TRACE DIFFERENCE WITHOUT A RECORD {} ({})",
                k.label, k.why
            ));
        }
    }
    failures
}

/// Joins Alpha frozen, waits for its chunks and subscribes it to `neighbor_updates`.
async fn start(server: &TickServer) -> Result<TickScript<'_>> {
    let mut s = TickScript::start(server, &["Alpha"]).await?;
    s.settle_chunks(CHUNK_QUIET).await?;
    s.subscribe("Alpha", &[NEIGHBOR_UPDATES]).await?;
    Ok(s)
}

/// Whether an RCON answer refused the command.
fn refused(answer: &str) -> bool {
    let lower = answer.to_ascii_lowercase();
    ["unknown", "incorrect", "expected", "invalid", "not loaded"]
        .iter()
        .any(|word| lower.contains(word))
}

/// Runs the set-up `commands` between ticks without recording them; fails when one was refused.
async fn build(s: &mut TickScript<'_>, commands: &[String]) -> Result<()> {
    let commands: Vec<&str> = commands.iter().map(String::as_str).collect();
    let answers = s.commands(&commands).await?;
    for (command, answer) in commands.iter().zip(&answers) {
        if refused(answer) {
            bail!("{:?} refused `{command}`: {answer}", s.kind());
        }
    }
    Ok(())
}

/// Runs `command` between ticks as a recorded action.
async fn act(s: &mut TickScript<'_>, label: &str, command: &str) -> Result<()> {
    let answer = s.command_step(label, command).await?;
    println!("{:?} `{command}`: {}", s.kind(), answer.trim());
    Ok(())
}

/// Alpha uses its main hand on the top face of `pos` (a click or a placement), recorded.
async fn use_top(s: &mut TickScript<'_>, label: &str, pos: BlockPos) -> Result<()> {
    let marks = s.begin();
    s.session("Alpha")?
        .use_item_on(
            InteractionHand::MainHand,
            pos,
            direction::UP,
            face_centre(direction::UP),
        )
        .await?;
    s.end(label, &marks).await?;
    Ok(())
}

/// `/setblock` of `state` (without `minecraft:`) at `pos`.
fn sb(pos: BlockPos, state: &str) -> String {
    format!("setblock {} {} {} minecraft:{state}", pos.x, pos.y, pos.z)
}

// =============================================================================================
// rails_exact
// =============================================================================================

/// Every rail position of the scenes, for the saved states at the end.
const RAILS: &[(&str, BlockPos)] = &[
    ("A west", p(-21, -60, -20)),
    ("A south", p(-20, -60, -19)),
    ("A centre", p(-20, -60, -20)),
    ("A2 west", p(-4, -60, -2)),
    ("A2 south", p(-3, -60, -1)),
    ("A2 centre", p(-3, -60, -2)),
    ("T centre", p(3, -60, -2)),
    ("T north", p(3, -60, -3)),
    ("T south", p(3, -60, -1)),
    ("T east", p(4, -60, -2)),
    ("T lever", p(2, -60, -2)),
    ("B upper", p(-20, -59, -11)),
    ("B lower", p(-20, -60, -10)),
    ("B powered upper", p(-24, -59, -11)),
    ("B powered lower", p(-24, -60, -10)),
    ("D powered 0", p(10, -60, -12)),
    ("D powered 1", p(11, -60, -12)),
    ("D activator 0", p(12, -60, -12)),
    ("D activator 1", p(13, -60, -12)),
    ("D beside", p(10, -60, -11)),
    ("E plain upper", p(20, -59, -1)),
    ("E plain lower", p(20, -60, 0)),
    ("E powered upper", p(24, -59, -1)),
    ("E powered lower", p(24, -60, 0)),
    ("G north", p(-20, -59, 9)),
    ("G centre", p(-20, -59, 10)),
    ("G south", p(-20, -59, 11)),
    ("H north", p(10, -60, 9)),
    ("H centre", p(10, -60, 10)),
    ("I upper", p(20, -59, 9)),
    ("I lower", p(20, -60, 10)),
    ("J detector", p(-21, -60, 20)),
    ("J south", p(-20, -60, 21)),
    ("J centre", p(-20, -60, 20)),
];

fn rails(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Outcome>> + '_>> {
    Box::pin(rails_script(server))
}

async fn rails_script(server: &TickServer) -> Result<Outcome> {
    let mut s = start(server).await?;

    // A: a plain rail between a rail to its west and one to its south becomes a curve.
    build(
        &mut s,
        &[
            sb(p(-21, -60, -20), "rail[shape=east_west]"),
            sb(p(-20, -60, -19), "rail[shape=north_south]"),
        ],
    )
    .await?;
    act(&mut s, "A curve: placed", &sb(p(-20, -60, -20), "rail")).await?;
    s.steps("A curve", 1).await?;

    // A2: the same curve placed by Alpha with a rail item (flags 11).
    build(
        &mut s,
        &[
            sb(p(-4, -60, -2), "rail[shape=east_west]"),
            sb(p(-3, -60, -1), "rail[shape=north_south]"),
            "clear Alpha".to_owned(),
            "give Alpha minecraft:rail 1".to_owned(),
        ],
    )
    .await?;
    use_top(&mut s, "A2 curve: Alpha places a rail", p(-3, -61, -2)).await?;
    s.steps("A2 curve", 1).await?;

    // T: a rail with rails north, south and east, switched by a lever to its west.
    build(
        &mut s,
        &[
            sb(p(3, -60, -3), "rail[shape=north_south]"),
            sb(p(3, -60, -1), "rail[shape=north_south]"),
            sb(p(4, -60, -2), "rail[shape=east_west]"),
            "clear Alpha".to_owned(),
        ],
    )
    .await?;
    act(&mut s, "T: centre placed", &sb(p(3, -60, -2), "rail")).await?;
    act(
        &mut s,
        "T: lever placed",
        &sb(
            p(2, -60, -2),
            "lever[face=floor,facing=north,powered=false]",
        ),
    )
    .await?;
    use_top(&mut s, "T: lever on", p(2, -60, -2)).await?;
    s.steps("T: lever on", 1).await?;
    use_top(&mut s, "T: lever off", p(2, -60, -2)).await?;
    s.steps("T: lever off", 1).await?;

    // B: a rail south of a block carrying a rail ascends north; its removal updates above. Then
    // powered rails on the same layout, powered from the side and unpowered.
    build(
        &mut s,
        &[
            sb(p(-20, -60, -11), "stone"),
            sb(p(-20, -59, -11), "rail[shape=north_south]"),
        ],
    )
    .await?;
    act(&mut s, "B slope: placed", &sb(p(-20, -60, -10), "rail")).await?;
    s.steps("B slope: placed", 1).await?;
    act(&mut s, "B slope: removed", &sb(p(-20, -60, -10), "air")).await?;
    s.steps("B slope: removed", 1).await?;
    build(
        &mut s,
        &[
            sb(p(-24, -60, -11), "stone"),
            sb(p(-24, -59, -11), "powered_rail[shape=north_south]"),
        ],
    )
    .await?;
    act(
        &mut s,
        "B powered slope: placed",
        &sb(p(-24, -60, -10), "powered_rail"),
    )
    .await?;
    act(
        &mut s,
        "B powered slope: power on",
        &sb(p(-25, -60, -10), "redstone_block"),
    )
    .await?;
    s.steps("B powered slope: on", 1).await?;
    act(
        &mut s,
        "B powered slope: power off",
        &sb(p(-25, -60, -10), "air"),
    )
    .await?;
    s.steps("B powered slope: off", 1).await?;

    // C: ten powered rails fed from the west end.
    let line: Vec<String> = (10..20)
        .map(|x| sb(p(x, -60, -20), "powered_rail[shape=east_west]"))
        .collect();
    build(&mut s, &line).await?;
    act(&mut s, "C line: fed", &sb(p(9, -60, -20), "redstone_block")).await?;
    s.steps("C line: fed", 1).await?;
    act(&mut s, "C line: unfed", &sb(p(9, -60, -20), "air")).await?;
    s.steps("C line: unfed", 1).await?;

    // D: powered rails, then activator rails on one line, an activator beside; fed from the
    // west, then from the east.
    build(
        &mut s,
        &[
            sb(p(10, -60, -12), "powered_rail[shape=east_west]"),
            sb(p(11, -60, -12), "powered_rail[shape=east_west]"),
            sb(p(12, -60, -12), "activator_rail[shape=east_west]"),
            sb(p(13, -60, -12), "activator_rail[shape=east_west]"),
            sb(p(10, -60, -11), "activator_rail[shape=east_west]"),
        ],
    )
    .await?;
    act(
        &mut s,
        "D: fed from the west",
        &sb(p(9, -60, -12), "redstone_block"),
    )
    .await?;
    s.steps("D: fed from the west", 1).await?;
    act(
        &mut s,
        "D: fed from the east",
        &sb(p(14, -60, -12), "redstone_block"),
    )
    .await?;
    s.steps("D: fed from the east", 1).await?;

    // E: an ascending rail whose high side loses its block (which also carried the upper rail).
    for (label, x, rail) in [("E plain", 20, "rail"), ("E powered", 24, "powered_rail")] {
        build(
            &mut s,
            &[
                sb(p(x, -60, -1), "stone"),
                sb(p(x, -59, -1), &format!("{rail}[shape=north_south]")),
                sb(p(x, -60, 0), rail),
            ],
        )
        .await?;
        act(
            &mut s,
            &format!("{label}: support removed"),
            &sb(p(x, -60, -1), "air"),
        )
        .await?;
        s.steps(label, 1).await?;
    }

    // G (Paper's fix): a floating powered rail between a powered rail and a plain rail, a
    // redstone block beside it: removed during its own write; the south rail keeps its shape.
    build(
        &mut s,
        &[
            sb(p(-20, -60, 9), "stone"),
            sb(p(-20, -60, 11), "stone"),
            sb(p(-20, -59, 9), "powered_rail[shape=north_south]"),
            sb(p(-20, -59, 11), "rail[shape=east_west]"),
            sb(p(-19, -59, 10), "redstone_block"),
        ],
    )
    .await?;
    act(
        &mut s,
        "G Paper fix: floating rail placed",
        &sb(
            p(-20, -59, 10),
            "powered_rail[shape=east_west,powered=true]",
        ),
    )
    .await?;
    s.steps("G Paper fix", 1).await?;

    // H (Paper's fix): a powered rail placed south of a powered east-west rail: the own step
    // reads the world's state.
    build(
        &mut s,
        &[
            sb(p(10, -60, 8), "redstone_block"),
            sb(p(10, -60, 9), "powered_rail[shape=east_west]"),
        ],
    )
    .await?;
    act(
        &mut s,
        "H Paper fix: rail placed",
        &sb(p(10, -60, 10), "powered_rail"),
    )
    .await?;
    s.steps("H Paper fix", 1).await?;

    // I: a powered rail ascending toward a floating rail removes itself, then the floating one.
    build(&mut s, &[sb(p(20, -59, 9), "rail[shape=north_south]")]).await?;
    act(
        &mut s,
        "I self-removal: placed",
        &sb(p(20, -60, 10), "powered_rail"),
    )
    .await?;
    s.steps("I self-removal", 1).await?;

    // J: a rail between a detector rail to its west and a rail to its south.
    build(
        &mut s,
        &[
            sb(p(-21, -60, 20), "detector_rail[shape=north_south]"),
            sb(p(-20, -60, 21), "rail[shape=north_south]"),
        ],
    )
    .await?;
    act(&mut s, "J detector: placed", &sb(p(-20, -60, 20), "rail")).await?;
    s.steps("J detector", 1).await?;

    let positions: Vec<BlockPos> = RAILS.iter().map(|(_, pos)| *pos).collect();
    let states = s.saved_states(&positions).await?;
    for (name, pos) in RAILS {
        s.put(format!("saved: {name}"), states[pos].clone());
    }
    let outcome = Outcome::of(&s);
    s.finish().await?;
    Ok(outcome)
}

/// Every S8 rail scene (see the module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn rails_exact() {
    let (paper, plank) = both(&TickSetup::default(), rails);
    check("rails_exact", &paper, &plank);
}

// =============================================================================================
// rails_daylight
// =============================================================================================

/// Normal and inverted detectors under open sky, the same under a stone block (sky light 14),
/// and the detector Alpha toggles (S9's layout).
const DN: BlockPos = p(2, -60, 2);
const DI: BlockPos = p(4, -60, 2);
const D14N: BlockPos = p(6, -60, 2);
const D14I: BlockPos = p(8, -60, 2);
const DC: BlockPos = p(1, -60, -2);
const DETECTORS: [(&str, BlockPos); 5] = [
    ("DN", DN),
    ("DI", DI),
    ("D14N", D14N),
    ("D14I", D14I),
    ("DC", DC),
];

/// The clock values of the sweeps: S9's keyframes, the first dark tick (12031) and its
/// neighbour, sunrise, noon, sunset and night samples.
const SWEEP: &[i64] = &[
    0, 133, 1000, 4500, 6000, 9000, 11867, 12000, 12030, 12031, 12500, 13000, 13500, 13670, 18000,
    22330, 22500, 23000, 23500,
];

/// The detectors' powers as tracked from the block changes Alpha received.
struct Powers(BTreeMap<(i32, i32, i32), String>);

impl Powers {
    fn new() -> Self {
        let mut map = BTreeMap::new();
        for (name, pos) in DETECTORS {
            let inverted = name.ends_with('I');
            map.insert(
                (pos.x, pos.y, pos.z),
                format!("daylight_detector[inverted={inverted},power=0]"),
            );
        }
        Self(map)
    }

    /// Applies the changes of `record`.
    fn track(&mut self, s: &TickScript<'_>, record: &StepRecord) {
        for (pos, state) in s.changes(record, "Alpha") {
            if let Some(slot) = self.0.get_mut(&(pos.x, pos.y, pos.z)) {
                *slot = state;
            }
        }
    }

    /// `DN p DI p D14N p D14I p` from the tracked states.
    fn text(&self) -> String {
        DETECTORS[..4]
            .iter()
            .map(|(name, pos)| {
                let state = &self.0[&(pos.x, pos.y, pos.z)];
                let power = state
                    .split_once("power=")
                    .and_then(|(_, rest)| rest.split([',', ']']).next())
                    .unwrap_or("?");
                format!("{name} {power}")
            })
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// `time set t` and 20 ticks for each clock value of [`SWEEP`] under the current weather.
async fn sweep(s: &mut TickScript<'_>, powers: &mut Powers, weather: &str) -> Result<()> {
    for &t in SWEEP {
        build(s, &[format!("time set {t}")]).await?;
        let label = format!("sweep {weather} t {t}");
        let record = s.run_ticks(&label, 20).await?.clone();
        powers.track(s, &record);
        s.put(format!("{label}: powers"), powers.text());
    }
    Ok(())
}

/// Runs ticks until the game time is a multiple of 20 (set-up, recorded but empty).
async fn align(s: &mut TickScript<'_>, label: &str, powers: &mut Powers) -> Result<()> {
    let time = s.game_time()?;
    let left = u32::try_from((20 - time.rem_euclid(20)) % 20)?;
    if left > 0 {
        let record = s
            .run_ticks(&format!("(align) {label}"), left)
            .await?
            .clone();
        powers.track(s, &record);
    }
    Ok(())
}

fn daylight(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Outcome>> + '_>> {
    Box::pin(daylight_script(server))
}

async fn daylight_script(server: &TickServer) -> Result<Outcome> {
    let mut s = start(server).await?;
    build(
        &mut s,
        &[
            "gamerule advance_time false".to_owned(),
            "time set 6000".to_owned(),
            sb(DN, "daylight_detector[inverted=false,power=0]"),
            sb(DI, "daylight_detector[inverted=true,power=0]"),
            sb(D14N, "daylight_detector[inverted=false,power=0]"),
            sb(p(6, -59, 2), "stone"),
            sb(D14I, "daylight_detector[inverted=true,power=0]"),
            sb(p(8, -59, 2), "stone"),
            sb(DC, "daylight_detector[inverted=false,power=0]"),
            "clear Alpha".to_owned(),
        ],
    )
    .await?;
    // The light catches up with the build (design D5).
    s.wait(Duration::from_secs(3)).await?;
    let mut powers = Powers::new();
    let record = s.run_ticks("first update at noon", 20).await?.clone();
    powers.track(&s, &record);
    s.put("first update at noon: powers", powers.text());
    use_top(&mut s, "toggle at noon: inverted", DC).await?;
    use_top(&mut s, "toggle at noon: normal", DC).await?;

    sweep(&mut s, &mut powers, "clear").await?;

    // A rain ramp from clear at noon, in 20-tick windows aligned on the game time.
    build(&mut s, &["time set 6000".to_owned()]).await?;
    // The noon update first (in a window of its own, so the aligning ticks hold none).
    let record = s.run_ticks("noon before the rain", 20).await?.clone();
    powers.track(&s, &record);
    s.put("noon before the rain: powers", powers.text());
    align(&mut s, "before the rain", &mut powers).await?;
    act(&mut s, "rain ramp: weather rain", "weather rain").await?;
    for window in 1..=6 {
        let label = format!("rain ramp window {window}");
        let record = s.run_ticks(&label, 20).await?.clone();
        powers.track(&s, &record);
        s.put(format!("{label}: powers"), powers.text());
    }
    sweep(&mut s, &mut powers, "rain").await?;

    build(
        &mut s,
        &["time set 6000".to_owned(), "weather thunder".to_owned()],
    )
    .await?;
    // Full thunder after its 100-tick ramp.
    let record = s.run_ticks("(raw) thunder ramp", 120).await?.clone();
    powers.track(&s, &record);
    sweep(&mut s, &mut powers, "thunder").await?;

    let mut report = Outcome::of(&s);
    report
        .report
        .rows
        .retain(|(label, _)| !label.starts_with("(raw)") && !label.starts_with("(align)"));
    report
        .traces
        .retain(|(label, _)| !label.starts_with("(raw)") && !label.starts_with("(align)"));
    s.finish().await?;
    Ok(report)
}

/// The daylight detector against the clock and the weather (see the module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn rails_daylight() {
    let (paper, plank) = both(&TickSetup::default(), daylight);
    check("rails_daylight", &paper, &plank);
}
