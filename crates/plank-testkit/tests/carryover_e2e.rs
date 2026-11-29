//! M9b W4-TX: the Appendix A carry-overs (M9b design D33–D35, §3 W4 row TX, §4) on a throwaway
//! Paper 26.3 and an in-process Plank, both frozen and driven with `/tick step`, and a restart
//! of an in-process Plank in the middle of their timers.
//!
//! Alpha, an operator, subscribes to `minecraft:neighbor_updates`; each record's packets are
//! compared row by row (`tick_cases::render`, sound pitches hidden) and its update trace
//! position by position, apart from the rows. Rows named `check: …` hold a property that must
//! be `true` on both servers.
//!
//! * [`carryover_exact`] (deterministic paths and random-delay windows, D3's exact mode):
//!   - a pointed dripstone hanging from stone under a water source drips into a cauldron
//!     (stepped at `random_tick_speed` 4096 until level event 1504, then 0): the cauldron's
//!     saved delay (50 + the fall distance) and the fill within a step of it (its packets and
//!     update trace compared);
//!   - a dry coral wall fan's random delay falls in 60..99 and it dies exactly at its saved
//!     delay; a waterlogged coral schedules nothing;
//!   - composters: a first layer from seeds, a pie onto level 6, the ready step 20 ticks
//!     later, emptying, and a composter set at level 7;
//!   - bone meal on the targets whose growth does not draw (cocoa, sweet berries, torchflower
//!     and pitcher crops, short grass, fern, cave vines, rooted dirt, big dripleaf, pink
//!     petals) and on stone; dispensers with bone meal facing cocoa (1505) and stone (1001);
//!   - a jukebox with disc 11 and a comparator: the insert, the song end (level event 1011)
//!     at its exact step, the comparator, the eject;
//!   - a lectern with a three-page book and a comparator: the book put on, the menu, a page
//!     turned by its button (the redstone pulse and its trace), the book taken;
//!   - a shulker box opened and closed: the lid's block events and the ticker's updates;
//!   - an end gateway set at age 2390: the beam block event at age 2400, then the cooldown;
//!   - the saved block entities at the end (the dirty rule of D23 included).
//! * [`carryover_converged`] (D3's converged mode): copper blocks of twelve kinds (one waxed)
//!   and budding amethyst (one face under a water source) at `random_tick_speed` 4096 for 1000
//!   ticks; every copper block fully oxidised (the waxed one unchanged, the copper chest's block
//!   entity kept) and six amethyst clusters (the upper one waterlogged).
//! * [`carryover_restart`] (Plank only, no Docker): an end gateway, a dry coral fan and a
//!   composter at level 7 saved mid-way, the server stopped and started again on the saved
//!   world: the reloaded world holds what was saved, the coral dies and the composter turns
//!   ready exactly at their saved delays, and the beam comes when the saved age reaches 2400.
//!
//! Real differences are pinned in [`KNOWN_CARRYOVERS`] with the reason.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^carryover_e2e::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// The scripts are linear sequences of steps.
#![allow(clippy::too_many_lines)]

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use plank_protocol::packets::play::{ContainerButtonClick, InteractionHand, debug_subscription};
use plank_protocol::types::{VarInt, direction};
use plank_testkit::debug_trace;
use plank_testkit::interaction::face_centre;
use plank_testkit::inventory_cases::{Known, Report, clip, compare, rows, side_by_side};
use plank_testkit::tick_cases::{
    Kind, RenderOptions, TickScript, TickServer, TickSetup, block_entity_rows, chunks_of,
    saved_states, saved_tick_entries,
};
use plank_types::BlockPos;

// =============================================================================================
// Known differences
// =============================================================================================

/// Rows where Plank differs from Paper, per test (`(test, pin)`); a pin must cover a row of its
/// test.
const KNOWN_CARRYOVERS: &[(&str, Known)] = &[];

// =============================================================================================
// Running and comparing
// =============================================================================================

const NEIGHBOR_UPDATES: i32 = debug_subscription::NEIGHBOR_UPDATES;

/// Rows starting with this hold a property that must be `true` on both servers.
const CHECK: &str = "check: ";

/// Records left out of the reports (stretches whose packets only feed searches or counts).
const RAW: &str = "(raw) ";

/// How long the join's chunks may pause before their loading counts as done.
const CHUNK_QUIET: Duration = Duration::from_millis(1500);

/// Composters, dispensers and lecterns play sounds whose pitch may come from the level random.
const NO_PITCH: RenderOptions = RenderOptions {
    pitch: false,
    debug_events: true,
};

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
    /// The outcome of `script`, without the [`RAW`] records.
    fn of(script: &TickScript<'_>) -> Self {
        let mut report = script.report_with(|lines| {
            debug_trace::without_updates(lines)
                .iter()
                .map(|line| without_state_id(line))
                .collect()
        });
        report.rows.retain(|(label, _)| !label.starts_with(RAW));
        let mut traces = debug_trace::per_record(script.records(), "Alpha");
        traces.retain(|(label, _)| !label.starts_with(RAW));
        Self { report, traces }
    }
}

/// A menu line without its state id (`slot w0 s53 #45 -` → `slot w0 s* #45 -`): the player
/// inventory's state id counts every earlier inventory change of the script (`clear`, `give`),
/// which the two servers send differently often; the slots and stacks are still compared.
fn without_state_id(line: &str) -> String {
    let words: Vec<&str> = line.split(' ').collect();
    let mut out = Vec::with_capacity(words.len());
    for (i, word) in words.iter().enumerate() {
        let after_window = i > 0 && words[i - 1].starts_with('w');
        let is_id = word.len() > 1
            && word.starts_with('s')
            && word[1..].bytes().all(|b| b.is_ascii_digit());
        out.push(if after_window && is_id { "s*" } else { word });
    }
    out.join(" ")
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
/// pins, pins that changed or cover nothing, `check:` rows not `true` on a side, traces that
/// differ.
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
    let known: Vec<Known> = KNOWN_CARRYOVERS
        .iter()
        .filter(|(t, _)| *t == test)
        .map(|(_, k)| *k)
        .collect();
    let mut failures = compare(&rows, &known);
    for row in rows.iter().filter(|r| r.label.starts_with(CHECK)) {
        if known.iter().any(|k| k.label == row.label) {
            continue;
        }
        for (side, value) in [("Paper", &row.paper), ("Plank", &row.plank)] {
            if value != "true" {
                failures.push(format!("CHECK FAILED ON {side} {}: {value}", row.label));
            }
        }
    }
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
        if ours.is_empty() && theirs.is_empty() {
            continue;
        }
        let mark = if ours == theirs { " " } else { "!" };
        println!("{mark} trace {label}: Paper {}", debug_trace::render(&ours));
        if ours != theirs {
            println!("    Plank: {}", debug_trace::render(&theirs));
        }
        if let Err(diff) = debug_trace::compare(&ours, &theirs) {
            failures.push(format!("TRACE DIFFERENT {label} @Alpha\n{diff}"));
        }
    }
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

// =============================================================================================
// Script helpers
// =============================================================================================

fn set(pos: BlockPos, block: &str) -> String {
    format!("setblock {} {} {} minecraft:{block}", pos.x, pos.y, pos.z)
}

fn strict(pos: BlockPos, block: &str) -> String {
    format!("{} strict", set(pos, block))
}

/// Whether an RCON answer refused the command.
fn refused(answer: &str) -> bool {
    let lower = answer.to_ascii_lowercase();
    [
        "unknown",
        "incorrect",
        "expected",
        "invalid",
        "not loaded",
        "could not",
    ]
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

/// Teleports Alpha (set-up) and waits for its chunks.
async fn tp(s: &mut TickScript<'_>, x: f64, z: f64) -> Result<()> {
    build(s, &[format!("tp Alpha {x} -60 {z}")]).await?;
    s.settle_chunks(Duration::from_millis(600)).await
}

/// Alpha holds only `item` (`None`: an empty hand).
async fn hold(s: &mut TickScript<'_>, item: Option<&str>) -> Result<()> {
    let mut commands = vec!["clear Alpha".to_owned()];
    if let Some(item) = item {
        commands.push(format!("give Alpha minecraft:{item}"));
    }
    build(s, &commands).await
}

/// Alpha uses its main hand on the top face of `pos`, recorded as `label`.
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

/// The saved `block_ticks` delay at `pos` (the first entry), if any.
async fn saved_delay(s: &mut TickScript<'_>, pos: BlockPos) -> Result<Option<i32>> {
    let records = s.saved(&chunks_of(&[pos])).await?;
    Ok(saved_tick_entries(&records, "block_ticks")
        .iter()
        .find(|t| t.pos == pos)
        .map(|t| t.delay))
}

/// The states `changes` sent at `pos`, joined by `, ` (`-` when none).
fn changes_at(changes: &[(BlockPos, String)], pos: BlockPos) -> String {
    let states: Vec<&str> = changes
        .iter()
        .filter(|(at, _)| *at == pos)
        .map(|(_, s)| s.as_str())
        .collect();
    if states.is_empty() {
        "-".to_owned()
    } else {
        states.join(", ")
    }
}

/// Runs to one tick before `delay` (unrecorded; returns what changed at `pos` meanwhile), then
/// one recorded step labelled `label`.
async fn run_to(s: &mut TickScript<'_>, label: &str, pos: BlockPos, delay: i32) -> Result<String> {
    let mut before = "-".to_owned();
    if delay > 1 {
        let wait = s
            .run_ticks(&format!("{RAW}{label}: wait"), u32::try_from(delay - 1)?)
            .await?
            .clone();
        before = changes_at(&s.changes(&wait, "Alpha"), pos);
    }
    s.step(label).await?;
    Ok(before)
}

// =============================================================================================
// carryover_exact
// =============================================================================================

/// The dripstone scene: the stone root, the tip under it, the cauldron three blocks below.
const DRIP_ROOT: BlockPos = p(-10, -56, 10);
const DRIP_TIP: BlockPos = p(-10, -57, 10);
const DRIP_CAULDRON: BlockPos = p(-10, -60, 10);

/// A dry coral wall fan on stone, and a waterlogged coral walled in with glass.
const CORAL_FAN: BlockPos = p(-14, -60, 11);
const CORAL_WET: BlockPos = p(-16, -60, 10);

/// The composters.
const COMPOSTER_SEEDS: BlockPos = p(10, -60, 10);
const COMPOSTER_PIE: BlockPos = p(12, -60, 10);
const COMPOSTER_SET: BlockPos = p(14, -60, 10);

/// The jukebox, the lectern, the shulker box and the end gateway (row z 16), each with a
/// comparator reading it where it has one.
const JUKEBOX: BlockPos = p(-4, -60, 16);
const LECTERN: BlockPos = p(2, -60, 16);
const SHULKER: BlockPos = p(8, -60, 16);
const GATEWAY: BlockPos = p(14, -60, 16);

/// A drip into a cauldron (D33): random ticks until the drip, then the cauldron's tick.
async fn dripstone_phase(s: &mut TickScript<'_>) -> Result<()> {
    build(
        s,
        &[
            strict(DRIP_ROOT, "stone"),
            strict(p(-10, -55, 10), "water"),
            strict(p(-11, -55, 10), "glass"),
            strict(p(-9, -55, 10), "glass"),
            strict(p(-10, -55, 9), "glass"),
            strict(p(-10, -55, 11), "glass"),
            strict(
                DRIP_TIP,
                "pointed_dripstone[vertical_direction=down,thickness=tip]",
            ),
            strict(DRIP_CAULDRON, "cauldron"),
            "gamerule random_tick_speed 4096".to_owned(),
        ],
    )
    .await?;
    let tip_event = format!(
        "level_event 1504 ({}, {}, {})",
        DRIP_TIP.x, DRIP_TIP.y, DRIP_TIP.z
    );
    let mut dripped = None;
    for i in 0..40 {
        let record = s.step(&format!("{RAW}dripstone step {i}")).await?.clone();
        let lines = record.lines("Alpha");
        if lines.iter().any(|l| l.starts_with("level_event 1504")) {
            dripped = Some(lines.iter().any(|l| l.starts_with(&tip_event)));
            break;
        }
    }
    build(s, &["gamerule random_tick_speed 0".to_owned()]).await?;
    s.put(
        format!("{CHECK}dripstone: a drip within 40 steps, level event 1504 at the tip"),
        match dripped {
            Some(true) => "true".to_owned(),
            Some(false) => "false: 1504 elsewhere".to_owned(),
            None => "false: no drip".to_owned(),
        },
    );
    let delay = saved_delay(s, DRIP_CAULDRON).await?;
    s.put(
        "dripstone: the cauldron's saved delay",
        delay.map_or_else(|| "no tick".to_owned(), |d| d.to_string()),
    );
    if let Some(delay) = delay {
        drip_fill_window(s, delay).await?;
    }
    Ok(())
}

/// The steps around the cauldron's saved delay that are searched for its fill.
const DRIP_WINDOW: [i32; 3] = [-1, 0, 1];

/// The cauldron's fill, searched in the steps `delay − 1 ..= delay + 1` (W0a gate: Paper's
/// fill once came one step after the saved delay while Plank's came at it, and both agreed on
/// a rerun). The window is compared, not the step: nothing at the cauldron before it, the
/// fill's packets and update trace, and a check that exactly one step of the window filled.
/// A late fill is the previous step's packets arriving after its quiet period, so the fill's
/// rows read the whole record, the packets before its delimiter included.
async fn drip_fill_window(s: &mut TickScript<'_>, delay: i32) -> Result<()> {
    let first = delay + DRIP_WINDOW[0];
    let mut before = "-".to_owned();
    if first > 1 {
        let wait = s
            .run_ticks(&format!("{RAW}dripstone: wait"), u32::try_from(first - 1)?)
            .await?
            .clone();
        before = changes_at(&s.changes(&wait, "Alpha"), DRIP_CAULDRON);
    }
    s.put(
        "dripstone: changes at the cauldron before its window",
        before,
    );
    let mut fills = Vec::new();
    for offset in DRIP_WINDOW {
        let record = s
            .step(&format!("{RAW}dripstone: window step {offset:+}"))
            .await?
            .clone();
        if changes_at(&s.changes(&record, "Alpha"), DRIP_CAULDRON) != "-" {
            fills.push((offset, record));
        }
    }
    println!(
        "{:?} dripstone: fill offsets from the saved delay {delay}: {:?}",
        s.kind(),
        fills.iter().map(|(offset, _)| *offset).collect::<Vec<_>>()
    );
    s.put(
        format!("{CHECK}dripstone: one fill within a step of the saved delay"),
        match fills.len() {
            1 => "true".to_owned(),
            n => format!("false: {n} steps changed the cauldron"),
        },
    );
    let (lines, trace) = fills.first().map_or_else(
        || ("-".to_owned(), "-".to_owned()),
        |(_, record)| {
            // Before and after the delimiter: on a loaded machine the fill's packets can reach
            // the client after the step's quiet period, ahead of the next step's delimiter,
            // which is the step `changes_at` found the fill in.
            let received: Vec<String> = record
                .player("Alpha")
                .map_or_default(|p| p.early.iter().chain(&p.lines).cloned().collect());
            let lines = debug_trace::without_updates(&received);
            let trace: Vec<String> = debug_trace::of_lines(&received)
                .iter()
                .map(|pos| format!("({}, {}, {})", pos.x, pos.y, pos.z))
                .collect();
            (lines.join(" | "), trace.join(" "))
        },
    );
    s.put("dripstone: the cauldron's fill", lines);
    s.put("dripstone: the fill's update trace", trace);
    Ok(())
}

/// A dry coral wall fan dies at its random delay (D19, D33); a waterlogged one never ticks.
async fn coral_phase(s: &mut TickScript<'_>) -> Result<()> {
    build(
        s,
        &[
            strict(p(-14, -60, 10), "stone"),
            // Not strict: `onPlace` schedules the death 60..99 ahead while dry.
            set(
                CORAL_FAN,
                "tube_coral_wall_fan[facing=south,waterlogged=false]",
            ),
            // The waterlogged coral's water flows out of it like any source: walled in with
            // glass, or its flowing water would reach the fan's side and keep the fan alive
            // on both servers (a coral is wet when a neighbour holds any water).
            strict(p(-17, -60, 10), "glass"),
            strict(p(-15, -60, 10), "glass"),
            strict(p(-16, -60, 9), "glass"),
            strict(p(-16, -60, 11), "glass"),
            strict(p(-16, -59, 10), "glass"),
            set(CORAL_WET, "brain_coral[waterlogged=true]"),
        ],
    )
    .await?;
    let wet = saved_delay(s, CORAL_WET).await?;
    s.put(
        "coral: the waterlogged coral's saved tick",
        wet.map_or_else(|| "none".to_owned(), |d| d.to_string()),
    );
    let delay = saved_delay(s, CORAL_FAN).await?;
    s.put(
        format!("{CHECK}coral: the dry fan's delay in 60..99"),
        match delay {
            Some(d) if (60..=99).contains(&d) => "true".to_owned(),
            other => format!("false: {other:?}"),
        },
    );
    if let Some(delay) = delay {
        let before = run_to(s, "coral: the fan's tick", CORAL_FAN, delay).await?;
        s.put("coral: changes at the fan before its tick", before);
    }
    let around: Vec<BlockPos> = [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, 0, 1)]
        .iter()
        .map(|&(x, y, z)| p(CORAL_FAN.x + x, CORAL_FAN.y + y, CORAL_FAN.z + z))
        .collect();
    let states = s
        .saved_states(&[&[CORAL_FAN][..], &around].concat())
        .await?;
    s.put("coral: the fan after its tick", states[&CORAL_FAN].clone());
    s.put(
        "coral: the fan's open sides after its tick (no water)",
        around
            .iter()
            .map(|pos| states[pos].clone())
            .collect::<Vec<_>>()
            .join(" | "),
    );
    let left = saved_delay(s, CORAL_FAN).await?;
    s.put(
        "coral: the fan's saved tick after its tick",
        left.map_or_else(|| "none".to_owned(), |d| d.to_string()),
    );
    Ok(())
}

/// Composters (D33's carry-over list via HO): layers by use, the ready step, emptying.
async fn composter_phase(s: &mut TickScript<'_>) -> Result<()> {
    build(
        s,
        &[
            strict(COMPOSTER_SEEDS, "composter"),
            strict(COMPOSTER_PIE, "composter[level=6]"),
        ],
    )
    .await?;
    tp(s, 12.5, 12.5).await?;
    hold(s, Some("wheat_seeds")).await?;
    use_top(s, "composter: seeds onto level 0", COMPOSTER_SEEDS).await?;
    hold(s, Some("pumpkin_pie")).await?;
    use_top(s, "composter: a pie onto level 6", COMPOSTER_PIE).await?;
    s.steps("composter: after the pie", 21).await?;
    hold(s, None).await?;
    use_top(s, "composter: emptied", COMPOSTER_PIE).await?;
    // Not strict: `onPlace` at level 7 schedules the ready step.
    act(
        s,
        "composter: set at level 7",
        &set(COMPOSTER_SET, "composter[level=7]"),
    )
    .await?;
    s.steps("composter: after the set", 21).await?;
    Ok(())
}

/// A bone meal target whose growth does not draw from the random (D34).
struct BoneMealCase {
    label: &'static str,
    build: &'static [&'static str],
    target: BlockPos,
}

const BONE_MEAL: &[BoneMealCase] = &[
    BoneMealCase {
        label: "cocoa age 0",
        build: &[
            "setblock -14 -60 -10 minecraft:jungle_log strict",
            "setblock -14 -60 -9 minecraft:cocoa[age=0,facing=north] strict",
        ],
        target: p(-14, -60, -9),
    },
    BoneMealCase {
        label: "sweet berry bush age 1",
        build: &["setblock -11 -60 -10 minecraft:sweet_berry_bush[age=1] strict"],
        target: p(-11, -60, -10),
    },
    BoneMealCase {
        label: "torchflower crop age 0",
        build: &[
            "setblock -8 -61 -10 minecraft:farmland[moisture=7] strict",
            "setblock -8 -60 -10 minecraft:torchflower_crop[age=0] strict",
        ],
        target: p(-8, -60, -10),
    },
    BoneMealCase {
        label: "short grass",
        build: &["setblock -5 -60 -10 minecraft:short_grass strict"],
        target: p(-5, -60, -10),
    },
    BoneMealCase {
        label: "fern",
        build: &["setblock -2 -60 -10 minecraft:fern strict"],
        target: p(-2, -60, -10),
    },
    BoneMealCase {
        label: "cave vines without berries",
        build: &[
            "setblock 1 -58 -10 minecraft:stone strict",
            "setblock 1 -59 -10 minecraft:cave_vines[age=0,berries=false] strict",
        ],
        target: p(1, -59, -10),
    },
    BoneMealCase {
        label: "rooted dirt",
        build: &["setblock 4 -58 -10 minecraft:rooted_dirt strict"],
        target: p(4, -58, -10),
    },
    BoneMealCase {
        label: "big dripleaf",
        build: &["setblock 7 -60 -10 minecraft:big_dripleaf[facing=north] strict"],
        target: p(7, -60, -10),
    },
    BoneMealCase {
        label: "pitcher crop age 0",
        build: &[
            "setblock 10 -61 -10 minecraft:farmland[moisture=7] strict",
            "setblock 10 -60 -10 minecraft:pitcher_crop[age=0] strict",
        ],
        target: p(10, -60, -10),
    },
    BoneMealCase {
        label: "pink petals, one flower",
        build: &["setblock 13 -60 -10 minecraft:pink_petals[flower_amount=1,facing=north] strict"],
        target: p(13, -60, -10),
    },
    BoneMealCase {
        label: "stone",
        build: &["setblock 1 -61 -14 minecraft:stone strict"],
        target: p(1, -61, -14),
    },
];

/// Bone meal by Alpha on each target, then dispensers with bone meal facing cocoa and stone.
async fn bone_meal_phase(s: &mut TickScript<'_>) -> Result<()> {
    for case in BONE_MEAL {
        let commands: Vec<String> = case.build.iter().map(|c| (*c).to_owned()).collect();
        build(s, &commands).await?;
        tp(
            s,
            f64::from(case.target.x) + 0.5,
            f64::from(case.target.z) - 2.5,
        )
        .await?;
        hold(s, Some("bone_meal")).await?;
        use_top(s, &format!("bone meal: {}", case.label), case.target).await?;
    }
    let mut watched: Vec<BlockPos> = BONE_MEAL.iter().map(|c| c.target).collect();
    watched.extend([
        p(-5, -59, -10),
        p(-2, -59, -10),
        p(4, -59, -10),
        p(7, -59, -10),
    ]);
    watched.extend([p(10, -59, -10)]);
    let states = s.saved_states(&watched).await?;
    let mut rows: Vec<String> = Vec::new();
    for pos in &watched {
        rows.push(format!("({}, {}, {}) {}", pos.x, pos.y, pos.z, states[pos]));
    }
    s.put("bone meal: saved states", rows.join(" | "));

    tp(s, -12.5, -13.5).await?;
    build(
        s,
        &[
            "setblock -13 -60 -17 minecraft:jungle_log strict".to_owned(),
            "setblock -13 -60 -16 minecraft:cocoa[age=0,facing=north] strict".to_owned(),
            "setblock -14 -60 -16 minecraft:dispenser[facing=east]{Items:[{Slot:0b,id:\"minecraft:bone_meal\",count:2}]} strict"
                .to_owned(),
            "setblock -13 -60 -20 minecraft:stone strict".to_owned(),
            "setblock -14 -60 -20 minecraft:dispenser[facing=east]{Items:[{Slot:0b,id:\"minecraft:bone_meal\",count:2}]} strict"
                .to_owned(),
        ],
    )
    .await?;
    act(
        s,
        "dispenser: bone meal at cocoa, powered",
        &set(p(-15, -60, -16), "redstone_block"),
    )
    .await?;
    s.steps("dispenser at cocoa", 5).await?;
    act(
        s,
        "dispenser: bone meal at stone, powered",
        &set(p(-15, -60, -20), "redstone_block"),
    )
    .await?;
    s.steps("dispenser at stone", 5).await?;
    Ok(())
}

/// Disc 11 in a jukebox with a comparator: the song end at its exact step (D35).
async fn jukebox_phase(s: &mut TickScript<'_>) -> Result<()> {
    build(
        s,
        &[
            strict(JUKEBOX, "jukebox"),
            strict(p(-3, -60, 16), "comparator[facing=west]"),
        ],
    )
    .await?;
    tp(s, -3.5, 18.5).await?;
    hold(s, Some("music_disc_11")).await?;
    use_top(s, "jukebox: disc 11 inserted", JUKEBOX).await?;
    s.steps("jukebox: playing", 3).await?;
    // 71 s is 1420 ticks, then 20 of padding: run to 30 before, then step.
    s.run_ticks(&format!("{RAW}jukebox: playing on"), 1407)
        .await?;
    let mut ended = None;
    for i in 1..=60 {
        let record = s
            .step(&format!("{RAW}jukebox: near the end {i}"))
            .await?
            .clone();
        if record
            .lines("Alpha")
            .iter()
            .any(|l| l.starts_with("level_event 1011"))
        {
            ended = Some((i, record.lines("Alpha").join(" | ")));
            break;
        }
    }
    let (step, lines) = ended.unwrap_or((0, "no 1011 within 60 steps".to_owned()));
    s.put(
        "jukebox: the song end (steps after the insert)",
        (u32::try_from(step)? + 3 + 1407).to_string(),
    );
    s.put("jukebox: the song end step", lines);
    s.steps("jukebox: after the end", 3).await?;
    hold(s, None).await?;
    use_top(s, "jukebox: disc ejected", JUKEBOX).await?;
    s.steps("jukebox: after the eject", 3).await?;
    Ok(())
}

/// A book on a lectern with a comparator: the page button's pulse (D35).
async fn lectern_phase(s: &mut TickScript<'_>) -> Result<()> {
    build(
        s,
        &[
            strict(LECTERN, "lectern[facing=north]"),
            strict(p(3, -60, 16), "comparator[facing=west]"),
        ],
    )
    .await?;
    tp(s, 2.5, 18.5).await?;
    hold(
        s,
        Some("writable_book[writable_book_content={pages:[\"one\",\"two\",\"three\"]}]"),
    )
    .await?;
    use_top(s, "lectern: book put on", LECTERN).await?;
    s.steps("lectern: after the book", 3).await?;
    hold(s, None).await?;
    let id = s
        .open_menu("lectern: menu opened", "Alpha", LECTERN)
        .await?;
    for (label, button) in [
        ("next page", 2),
        ("next page again", 2),
        ("previous page", 1),
    ] {
        let marks = s.begin();
        s.session("Alpha")?
            .send(&ContainerButtonClick {
                container_id: VarInt(id),
                button_id: VarInt(button),
            })
            .await?;
        s.end(&format!("lectern: {label}"), &marks).await?;
        s.steps(&format!("lectern: after {label}"), 4).await?;
    }
    let marks = s.begin();
    s.session("Alpha")?
        .send(&ContainerButtonClick {
            container_id: VarInt(id),
            button_id: VarInt(3),
        })
        .await?;
    s.end("lectern: book taken", &marks).await?;
    s.steps("lectern: after taking", 3).await?;
    Ok(())
}

/// A shulker box opened and closed: the lid's block events and ticker updates (D35).
async fn shulker_phase(s: &mut TickScript<'_>) -> Result<()> {
    build(s, &[strict(SHULKER, "shulker_box[facing=up]")]).await?;
    tp(s, 8.5, 18.5).await?;
    hold(s, None).await?;
    let id = s.open_menu("shulker: opened", "Alpha", SHULKER).await?;
    s.steps("shulker: opening", 12).await?;
    s.close_menu("shulker: closed", "Alpha", id).await?;
    s.steps("shulker: closing", 12).await?;
    Ok(())
}

/// An end gateway at age 2390: the beam at 2400 and the cooldown (D35).
async fn gateway_phase(s: &mut TickScript<'_>) -> Result<()> {
    tp(s, 14.5, 18.5).await?;
    act(
        s,
        "gateway: set at age 2390",
        &set(GATEWAY, "end_gateway{Age:2390L}"),
    )
    .await?;
    s.steps("gateway", 14).await?;
    s.run_ticks(&format!("{RAW}gateway: cooldown"), 40).await?;
    s.steps("gateway: after the cooldown", 2).await?;
    Ok(())
}

fn exact(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Outcome>> + '_>> {
    Box::pin(exact_script(server))
}

async fn exact_script(server: &TickServer) -> Result<Outcome> {
    let mut s = TickScript::start(server, &["Alpha"])
        .await?
        .with_options(NO_PITCH);
    s.settle_chunks(CHUNK_QUIET).await?;
    s.subscribe("Alpha", &[NEIGHBOR_UPDATES]).await?;
    build(
        &mut s,
        &[
            "gamerule advance_time false".to_owned(),
            "time set 6000".to_owned(),
            "gamemode survival Alpha".to_owned(),
        ],
    )
    .await?;
    tp(&mut s, -10.5, 13.5).await?;
    dripstone_phase(&mut s).await?;
    coral_phase(&mut s).await?;
    composter_phase(&mut s).await?;
    bone_meal_phase(&mut s).await?;
    jukebox_phase(&mut s).await?;
    lectern_phase(&mut s).await?;
    shulker_phase(&mut s).await?;
    gateway_phase(&mut s).await?;
    let positions = [
        ("jukebox", JUKEBOX),
        ("lectern", LECTERN),
        ("shulker box", SHULKER),
        ("end gateway", GATEWAY),
        ("dispenser at cocoa", p(-14, -60, -16)),
        ("dispenser at stone", p(-14, -60, -20)),
    ];
    let all: Vec<BlockPos> = positions.iter().map(|(_, pos)| *pos).collect();
    let records = s.saved(&chunks_of(&all)).await?;
    for (label, value) in block_entity_rows(&records, "saved block entity:", &positions) {
        s.put(label, value);
    }
    let states = saved_states(&records, &all);
    for (label, pos) in positions {
        s.put(format!("saved state: {label}"), states[&pos].clone());
    }
    let outcome = Outcome::of(&s);
    s.finish().await?;
    Ok(outcome)
}

/// Dripstone, coral, composters, bone meal, jukebox, lectern, shulker box and end gateway (see
/// the module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn carryover_exact() {
    let (paper, plank) = both(&TickSetup::default(), exact);
    check("carryover_exact", &paper, &plank);
}

// =============================================================================================
// carryover_converged
// =============================================================================================

/// The copper blocks, five blocks apart (beyond the weathering scan's Manhattan 4), and what
/// each must become.
const COPPER: &[(&str, &str)] = &[
    ("copper_block", "oxidized_copper"),
    ("cut_copper", "oxidized_cut_copper"),
    (
        "cut_copper_stairs[facing=east]",
        "oxidized_cut_copper_stairs[facing=east,half=bottom,shape=straight,waterlogged=false]",
    ),
    (
        "cut_copper_slab[type=top]",
        "oxidized_cut_copper_slab[type=top,waterlogged=false]",
    ),
    ("chiseled_copper", "oxidized_chiseled_copper"),
    ("copper_grate", "oxidized_copper_grate[waterlogged=false]"),
    (
        "copper_trapdoor[facing=north]",
        "oxidized_copper_trapdoor[facing=north,half=bottom,open=false,powered=false,waterlogged=false]",
    ),
    (
        "copper_bulb",
        "oxidized_copper_bulb[lit=false,powered=false]",
    ),
    (
        "lightning_rod",
        "oxidized_lightning_rod[facing=up,powered=false,waterlogged=false]",
    ),
    (
        "copper_chest[facing=north]",
        "oxidized_copper_chest[facing=north,type=single,waterlogged=false]",
    ),
    (
        "copper_bars",
        "oxidized_copper_bars[east=false,north=false,south=false,waterlogged=false,west=false]",
    ),
    ("waxed_copper_block", "waxed_copper_block"),
];

/// The copper block of index `i`.
fn copper_pos(i: usize) -> BlockPos {
    p(-25 + 5 * i32::try_from(i).unwrap(), -60, -25)
}

/// The budding amethyst: one in the open, one under a water source in a glass cup.
const BUDDING_OPEN: BlockPos = p(-20, -57, 10);
const BUDDING_WET: BlockPos = p(-10, -57, 10);

/// The six neighbours of `pos` with their face names.
fn faces(pos: BlockPos) -> [(&'static str, BlockPos); 6] {
    [
        ("down", p(pos.x, pos.y - 1, pos.z)),
        ("up", p(pos.x, pos.y + 1, pos.z)),
        ("north", p(pos.x, pos.y, pos.z - 1)),
        ("south", p(pos.x, pos.y, pos.z + 1)),
        ("west", p(pos.x - 1, pos.y, pos.z)),
        ("east", p(pos.x + 1, pos.y, pos.z)),
    ]
}

/// Converged ticks at speed 4096: a block weathers with p = 0.0569 · 0.75 per random tick (one
/// per tick), three stages: the chance that one is not fully oxidised after 1000 ticks is below
/// 10⁻²⁰; an amethyst face needs four of 1/30 per random tick: below 10⁻⁹ after 1000.
const CONVERGE_TICKS: u32 = 1000;

fn converged(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Outcome>> + '_>> {
    Box::pin(converged_script(server))
}

async fn converged_script(server: &TickServer) -> Result<Outcome> {
    let mut s = TickScript::start(server, &["Alpha"]).await?;
    s.settle_chunks(CHUNK_QUIET).await?;
    let mut commands = vec![
        "gamerule advance_time false".to_owned(),
        "time set 6000".to_owned(),
    ];
    for (i, (block, _)) in COPPER.iter().enumerate() {
        commands.push(strict(copper_pos(i), block));
    }
    commands.push(strict(BUDDING_OPEN, "budding_amethyst"));
    commands.push(strict(BUDDING_WET, "budding_amethyst"));
    let above = p(BUDDING_WET.x, BUDDING_WET.y + 1, BUDDING_WET.z);
    commands.push(strict(above, "water"));
    for (_, side) in &faces(above)[2..] {
        commands.push(strict(*side, "glass"));
    }
    build(&mut s, &commands).await?;
    build(&mut s, &["gamerule random_tick_speed 4096".to_owned()]).await?;
    let mut left = CONVERGE_TICKS;
    while left > 0 {
        let piece = left.min(100);
        s.run_ticks(&format!("{RAW}converge"), piece).await?;
        left -= piece;
    }
    build(&mut s, &["gamerule random_tick_speed 0".to_owned()]).await?;
    let mut positions: Vec<BlockPos> = (0..COPPER.len()).map(copper_pos).collect();
    positions.extend(faces(BUDDING_OPEN).iter().map(|(_, pos)| *pos));
    positions.extend(faces(BUDDING_WET).iter().map(|(_, pos)| *pos));
    positions.extend([BUDDING_OPEN, BUDDING_WET]);
    let records = s.saved(&chunks_of(&positions)).await?;
    let states = saved_states(&records, &positions);
    let mut wrong = Vec::new();
    for (i, (block, expected)) in COPPER.iter().enumerate() {
        let state = &states[&copper_pos(i)];
        s.put(format!("copper: {block}"), state.clone());
        let name = state.split('[').next().unwrap_or(state);
        if name != expected.split('[').next().unwrap_or(expected) {
            wrong.push(format!("{block} -> {state}"));
        }
    }
    s.put(
        format!("{CHECK}copper: every block fully oxidised, the waxed one kept"),
        if wrong.is_empty() {
            "true".to_owned()
        } else {
            format!("false: {}", wrong.join(", "))
        },
    );
    let chest = copper_pos(9);
    for (label, value) in block_entity_rows(&records, "copper:", &[("chest's block entity", chest)])
    {
        s.put(label, value);
    }
    for (name, budding) in [("open", BUDDING_OPEN), ("under water", BUDDING_WET)] {
        let mut clusters = BTreeMap::new();
        for (face, pos) in faces(budding) {
            clusters.insert(face, states[&pos].clone());
        }
        let ok = clusters.iter().all(|(face, state)| {
            state.starts_with("amethyst_cluster[")
                && state.contains(&format!("facing={face}"))
                && state.contains(if name == "under water" && *face == "up" {
                    "waterlogged=true"
                } else {
                    "waterlogged=false"
                })
        });
        let text: Vec<String> = clusters.iter().map(|(f, s)| format!("{f} {s}")).collect();
        s.put(format!("amethyst {name}: faces"), text.join(" | "));
        s.put(
            format!("{CHECK}amethyst {name}: six clusters, waterlogged only in water"),
            ok.to_string(),
        );
        s.put(
            format!("amethyst {name}: the budding block"),
            states[&budding].clone(),
        );
    }
    let outcome = Outcome::of(&s);
    s.finish().await?;
    Ok(outcome)
}

/// Copper and amethyst after saturation (see the module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn carryover_converged() {
    let (paper, plank) = both(&TickSetup::default(), converged);
    check("carryover_converged", &paper, &plank);
}

// =============================================================================================
// carryover_restart (Plank only)
// =============================================================================================

/// The in-process server answers within milliseconds.
const QUIET: Duration = Duration::from_millis(200);

/// The restart scene: an end gateway (age 2300), a dry coral fan on stone, a composter set at
/// level 7, in chunk (0, 0).
const R_GATEWAY: BlockPos = p(4, -60, 4);
const R_CORAL_BASE: BlockPos = p(8, -60, 4);
const R_CORAL: BlockPos = p(8, -60, 5);
const R_COMPOSTER: BlockPos = p(12, -60, 4);

/// What a save holds.
#[derive(Debug, PartialEq, Eq)]
struct Saved {
    states: HashMap<BlockPos, String>,
    delays: BTreeMap<(i32, i32, i32), i32>,
    gateway: String,
    gateway_age: Option<i64>,
}

async fn restart_saved(s: &mut TickScript<'_>) -> Result<Saved> {
    let positions = [R_GATEWAY, R_CORAL, R_COMPOSTER];
    let records = s.saved(&chunks_of(&positions)).await?;
    let delays = saved_tick_entries(&records, "block_ticks")
        .iter()
        .filter(|t| positions.contains(&t.pos))
        .map(|t| ((t.pos.x, t.pos.y, t.pos.z), t.delay))
        .collect();
    let rows = block_entity_rows(&records, "gateway", &[("", R_GATEWAY)]);
    let gateway_age = plank_testkit::tick_cases::saved_block_entity(&records, R_GATEWAY)
        .and_then(|e| e.get("Age"))
        .and_then(|tag| match tag {
            plank_nbt::Tag::Long(v) => Some(*v),
            plank_nbt::Tag::Int(v) => Some(i64::from(*v)),
            _ => None,
        });
    Ok(Saved {
        states: saved_states(&records, &positions),
        delays,
        gateway: rows.into_iter().map(|(_, v)| v).collect(),
        gateway_age,
    })
}

async fn restart_start(server: &TickServer) -> Result<TickScript<'_>> {
    let mut s = TickScript::start(server, &["Alpha"])
        .await?
        .with_quiet(QUIET);
    s.settle_chunks(Duration::from_secs(1)).await?;
    Ok(s)
}

async fn restart_first(server: &TickServer) -> Result<Saved> {
    let mut s = restart_start(server).await?;
    for command in [
        "gamerule advance_time false".to_owned(),
        strict(R_CORAL_BASE, "stone"),
        set(R_GATEWAY, "end_gateway{Age:2300L}"),
        set(
            R_CORAL,
            "tube_coral_wall_fan[facing=south,waterlogged=false]",
        ),
        set(R_COMPOSTER, "composter[level=7]"),
    ] {
        let answer = s.command(&command).await?;
        if refused(&answer) {
            bail!("`{command}` answered {answer:?}");
        }
    }
    s.run_ticks("before the save", 10).await?;
    let saved = restart_saved(&mut s).await?;
    s.finish().await?;
    Ok(saved)
}

/// What the second run saw: the reloaded save, and for each timer the changes one tick before
/// its saved delay and at it.
struct Continued {
    reloaded: Saved,
    composter: (String, String),
    coral: (String, String),
    beam: (String, String),
}

/// The lines of `record` at `pos` (block changes and block events).
fn lines_at(lines: &[String], pos: BlockPos) -> String {
    let at = format!("({}, {}, {})", pos.x, pos.y, pos.z);
    let kept: Vec<&str> = lines
        .iter()
        .filter(|l| l.contains(&at) && !l.starts_with("neighbor_update"))
        .map(String::as_str)
        .collect();
    if kept.is_empty() {
        "-".to_owned()
    } else {
        kept.join(" | ")
    }
}

async fn restart_second(server: &TickServer) -> Result<Continued> {
    let mut s = restart_start(server).await?;
    let reloaded = restart_saved(&mut s).await?;
    // The timers in the order they come: each runs to one tick before its delay, then steps.
    let mut events: Vec<(i64, &str, BlockPos)> = Vec::new();
    for (name, pos) in [("composter", R_COMPOSTER), ("coral", R_CORAL)] {
        let delay = reloaded
            .delays
            .get(&(pos.x, pos.y, pos.z))
            .with_context(|| format!("no saved tick for the {name}"))?;
        events.push((i64::from(*delay), name, pos));
    }
    let age = reloaded.gateway_age.context("no saved gateway age")?;
    events.push((2400 - age, "beam", R_GATEWAY));
    events.sort_unstable_by_key(|(at, name, _)| (*at, *name));
    let mut seen: BTreeMap<&str, (String, String)> = BTreeMap::new();
    // Ticks run so far, and the lines of the last two steps (a block event queued by a block
    // entity in tick T is sent with tick T + 1, so each timer's tick is stepped with the next).
    let mut now = 0;
    let mut last: Vec<String> = Vec::new();
    for (at, name, pos) in events {
        let mut before = "-".to_owned();
        if at > now {
            if at - 1 > now {
                let wait = s
                    .run_ticks(&format!("{name}: wait"), u32::try_from(at - 1 - now)?)
                    .await?
                    .clone();
                before = lines_at(wait.lines("Alpha"), pos);
            }
            last = s
                .step(&format!("{name}: its tick"))
                .await?
                .lines("Alpha")
                .to_vec();
            now = at;
        }
        if at == now {
            let next = s.step(&format!("{name}: the tick after")).await?;
            last.extend(next.lines("Alpha").iter().cloned());
            now += 1;
        }
        seen.insert(name, (before, lines_at(&last, pos)));
    }
    s.finish().await?;
    let mut take = |name: &str| seen.remove(name).unwrap_or_default();
    Ok(Continued {
        composter: take("composter"),
        coral: take("coral"),
        beam: take("beam"),
        reloaded,
    })
}

/// Timers saved mid-way, a stop and a new start on the saved world (see the module
/// documentation). In-process: no Docker.
#[test]
fn carryover_restart() {
    let setup = TickSetup::default().with_distances(2, 2);
    let server = TickServer::start(Kind::Plank, &setup).unwrap();
    let before = runtime().block_on(restart_first(&server)).unwrap();
    let world = server.stop().unwrap();
    println!("saved before the restart: {before:?}");
    let server = TickServer::start(Kind::Plank, &setup.with_world(world.path())).unwrap();
    let after = runtime().block_on(restart_second(&server)).unwrap();
    server.stop().unwrap();
    drop(world);
    assert_eq!(
        after.reloaded, before,
        "the restarted server holds what was saved"
    );
    assert_eq!(
        before.gateway_age,
        Some(2310),
        "the gateway's age is saved: {}",
        before.gateway
    );
    let expected: BTreeSet<&str> = ["-"].into();
    for (name, (early, _)) in [
        ("composter", &after.composter),
        ("coral", &after.coral),
        ("beam", &after.beam),
    ] {
        assert!(
            expected.contains(early.as_str()),
            "nothing at the {name} before its time: {early}"
        );
    }
    assert!(
        after.composter.1.contains("composter[level=8]"),
        "the composter turns ready at its saved delay: {}",
        after.composter.1
    );
    assert!(
        after.coral.1.contains("dead_tube_coral_wall_fan"),
        "the coral dies at its saved delay: {}",
        after.coral.1
    );
    assert!(
        after.beam.1.contains("block_event"),
        "the beam comes when the saved age reaches 2400: {}",
        after.beam.1
    );
}
