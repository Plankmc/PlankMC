//! M9b W4-TX: fire on a throwaway Paper 26.3 and an in-process Plank, both frozen and driven
//! with `/tick step` (M9b design §3 W4 row TX, §4, D3, D4, D20–D22; spike S6 in
//! `reference/m9-research/spikes-m9b.md`).
//!
//! Fire draws from unseeded randoms on both servers (design D3), so the suite compares in the
//! design's modes:
//!
//! * **exact** ([`fire_exact`], `fire_spread_radius_around_player` 0): static fires on planks
//!   and netherrack never age, burn or send anything, and each server's saved fire delays fall
//!   in the 30..39 window (1..39 once re-scheduled) — the delay itself is excused; placement and
//!   shape states (side flags beside a plank, on a sturdy block, removal without support), soul
//!   fire on its base only and without a tick; flint and steel and fire charges on stone, a
//!   plank's side, soul soil, TNT, a campfire and a candle (Alpha uses, Bravo watches); nether
//!   portals 2 × 3, 21 × 21, 22 wide and a cross, and a frame block removed; level event 1009
//!   when Alpha breaks a fire. Packets are compared row by row (sound pitches hidden: they come
//!   from the level random).
//! * **statistical, server against server** ([`fire_burn_statistics`], radius −1): five
//!   9 × 9 × 3 boxes of white wool with the whole top lit (81 fires each), two rounds, the
//!   burnt fractions at 100, 200 and 400 steps; the two servers' means must agree within three
//!   pooled standard deviations plus a floor, and each must agree with Paper's S6 reference
//!   (0.214 ± 0.020, 0.463 ± 0.036, 0.838 ± 0.037 over ten runs) the same way (D3 amended).
//! * **statistical, against the analytic rate** ([`fire_lava_ignition`], radius −1): 64 lava
//!   sources in the ground, each under a single wool block two blocks up; lava can only light
//!   the air above itself or the four cells beside the wool, so one random tick lights a pool
//!   with probability 38/243 (see [`LAVA_Q`]); 20 ticks at `random_tick_speed` 1024, four
//!   rounds, the lit pools within 4σ of `1 − (1 − q / 4096)^(20 · 1024)` on each server, and
//!   the fire states compared exactly at the positions (relative to the lava) lit on both.
//!
//! Rows named `check: …` hold a property that must be `true` on both servers; every other row
//! must be equal. Deliberate differences are pinned in [`KNOWN_FIRE`] with the reason.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_fire::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear scripts, and statistics on small counts.
#![allow(
    clippy::too_many_lines,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap
)]

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::future::Future;
use std::pin::Pin;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use plank_protocol::packets::play::InteractionHand;
use plank_protocol::types::direction;
use plank_testkit::blocks_cases::pos_text;
use plank_testkit::interaction::face_centre;
use plank_testkit::inventory_cases::{Known, Report, clip, compare_subset, rows, side_by_side};
use plank_testkit::tick_cases::{
    Kind, RenderOptions, TickScript, TickServer, TickSetup, chunks_of, histogram_text,
    saved_states, saved_tick_entries,
};
use plank_types::BlockPos;

// =============================================================================================
// Known differences
// =============================================================================================

/// Rows where Plank differs from Paper on purpose, per test (`(test, pin)`); a pin must cover a
/// row of its test. None is left: flint and steel primes TNT on both servers since M10 (the
/// spawn and `entity.tnt.primed` before the clicker's resyncs, the block gone).
const KNOWN_FIRE: &[(&str, Known)] = &[];

// =============================================================================================
// Running and comparing
// =============================================================================================

/// Rows starting with this hold a property that must be `true` on both servers.
const CHECK: &str = "check: ";

/// Rows of records left out of the reports (bulk runs whose packets only feed counts).
const RAW: &str = "(raw) ";

/// Rows carrying numbers for the statistics, left out of the comparison.
const STATS: &str = "(stats) ";

/// How long a teleport's or a join's chunks may pause before their loading counts as done.
const CHUNK_QUIET: Duration = Duration::from_millis(1500);

/// Flint and steel and fire charges draw their sound pitch from the level random.
const NO_PITCH: RenderOptions = RenderOptions {
    pitch: false,
    debug_events: false,
};

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

/// A script: runs on a started server and returns its rows.
type Script = for<'a> fn(&'a TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + 'a>>;

/// Starts a server of `kind` with `setup`, runs `script` on it and stops it.
fn run(kind: Kind, setup: &TickSetup, script: Script, started: Option<&dyn Fn()>) -> Report {
    let server =
        TickServer::start(kind, setup).unwrap_or_else(|e| panic!("starting {kind:?}: {e:#}"));
    if let Some(started) = started {
        started();
    }
    let report = runtime().block_on(script(&server));
    let stopped = server.stop();
    let report = report.unwrap_or_else(|e| panic!("{kind:?} script failed: {e:#}"));
    drop(stopped.unwrap_or_else(|e| panic!("stopping {kind:?}: {e:#}")));
    report
}

/// Runs `script` on Paper and, at the same time, on Plank (once Paper is up).
fn both(setup: &TickSetup, script: Script) -> (Report, Report) {
    side_by_side(
        |started| run(Kind::Paper, setup, script, Some(&|| started.now())),
        || run(Kind::Plank, setup, script, None),
    )
}

/// The pins of `test`.
fn known_rows(test: &str) -> Vec<Known> {
    KNOWN_FIRE
        .iter()
        .filter(|(t, _)| *t == test)
        .map(|(_, k)| *k)
        .collect()
}

/// Prints every row and returns every problem: rows that differ outside the pins, pins that
/// changed or cover nothing, and `check:` rows that are not `true` on a side (outside the
/// pins). `(stats)` rows are printed but not compared.
fn problems(test: &str, paper: &Report, plank: &Report) -> Vec<String> {
    let all = rows(paper, plank);
    let empty = all.is_empty();
    let mut compared = Vec::new();
    for row in all {
        let mark = if row.paper == row.plank { " " } else { "!" };
        println!(
            "{mark} {}\n    Paper: {}\n    Plank: {}",
            row.label,
            clip(&row.paper, 1500),
            clip(&row.plank, 1500)
        );
        if !row.label.starts_with(STATS) {
            compared.push(row);
        }
    }
    let known = known_rows(test);
    // A scene of `(stats)` rows only compares none of them.
    let mut failures = compare_subset(&compared, &known);
    if empty {
        failures.push("NO ROWS: the scene recorded nothing".to_owned());
    }
    for row in compared.iter().filter(|r| r.label.starts_with(CHECK)) {
        if known.iter().any(|k| k.label == row.label) {
            continue;
        }
        for (side, value) in [("Paper", &row.paper), ("Plank", &row.plank)] {
            if value != "true" {
                failures.push(format!("CHECK FAILED ON {side} {}: {value}", row.label));
            }
        }
    }
    println!(
        "{test}: {} rows compared, {} problems",
        compared.len(),
        failures.len()
    );
    failures
}

/// Panics with `failures` when there are any.
fn assert_none(test: &str, failures: &[String]) {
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

const fn p(x: i32, y: i32, z: i32) -> BlockPos {
    BlockPos::new(x, y, z)
}

fn at(pos: BlockPos) -> String {
    format!("{} {} {}", pos.x, pos.y, pos.z)
}

fn set(pos: BlockPos, block: &str) -> String {
    format!("setblock {} minecraft:{block}", at(pos))
}

fn strict(pos: BlockPos, block: &str) -> String {
    format!("{} strict", set(pos, block))
}

/// The block name of a state (`fire` of `fire[age=0,...]`).
fn block_of(state: &str) -> &str {
    state.split('[').next().unwrap_or(state)
}

/// A histogram of `states` as `state count, ...` (`-` when empty).
fn histogram<'a>(states: impl IntoIterator<Item = &'a String>) -> String {
    let mut counts: BTreeMap<String, u32> = BTreeMap::new();
    for state in states {
        *counts.entry(state.clone()).or_default() += 1;
    }
    histogram_text(&counts)
}

/// Whether an RCON answer refused the command.
fn refused(answer: &str) -> bool {
    let lower = answer.to_ascii_lowercase();
    [
        "unknown",
        "incorrect",
        "not loaded",
        "expected",
        "invalid",
        "too many",
        "could not",
    ]
    .iter()
    .any(|word| lower.contains(word))
}

/// Runs `commands` between ticks (nothing recorded), failing on a refused one; Alpha's packets
/// are read now and then so nothing piles up, then everyone settles.
async fn build(s: &mut TickScript<'_>, commands: &[String]) -> Result<()> {
    for (i, command) in commands.iter().enumerate() {
        let answer = s.query(command)?;
        if refused(&answer) {
            bail!("{:?}: `{command}` answered {answer:?}", s.kind());
        }
        if i % 32 == 31 {
            s.session("Alpha")?
                .pump_for(Duration::from_millis(5))
                .await?;
        }
    }
    s.settle().await
}

/// One command between ticks, failing when refused.
async fn cmd(s: &mut TickScript<'_>, command: &str) -> Result<()> {
    build(s, &[command.to_owned()]).await
}

/// Runs `command` between ticks as a recorded action.
async fn act(s: &mut TickScript<'_>, label: &str, command: &str) -> Result<()> {
    let answer = s.command_step(label, command).await?;
    println!("{:?} `{command}`: {}", s.kind(), answer.trim());
    Ok(())
}

/// Teleports `name` (set-up, not recorded) and waits for its chunks.
async fn tp(s: &mut TickScript<'_>, name: &str, x: f64, z: f64) -> Result<()> {
    cmd(s, &format!("tp {name} {x} -60 {z}")).await?;
    s.settle_chunks(Duration::from_millis(600)).await
}

/// Alpha uses its main-hand item on `face` of `pos`, recorded as `label`.
async fn use_on(s: &mut TickScript<'_>, label: &str, pos: BlockPos, face: u8) -> Result<()> {
    let marks = s.begin();
    s.session("Alpha")?
        .use_item_on(InteractionHand::MainHand, pos, face, face_centre(face))
        .await?;
    s.handled("Alpha").await?;
    s.end(label, &marks).await?;
    Ok(())
}

/// Joins `players` frozen, waits for their chunks and sets the rules every fire script shares:
/// noon without a clock, normal difficulty (the spread odds use it), the fire radius `radius`.
async fn start<'a>(
    server: &'a TickServer,
    players: &[&str],
    radius: i32,
) -> Result<TickScript<'a>> {
    let mut s = TickScript::start(server, players)
        .await?
        .with_options(NO_PITCH);
    s.settle_chunks(CHUNK_QUIET).await?;
    build(
        &mut s,
        &[
            "gamerule advance_time false".to_owned(),
            "time set 6000".to_owned(),
            "difficulty normal".to_owned(),
            format!("gamerule fire_spread_radius_around_player {radius}"),
        ],
    )
    .await?;
    Ok(s)
}

/// The longest `tick step` of a bulk run (see `differential_growth`'s `BULK_PIECE`).
const BULK_PIECE: u32 = 100;

/// Runs `n` game ticks in pieces of at most [`BULK_PIECE`] as records left out of the report;
/// returns the block changes Alpha saw.
async fn bulk(s: &mut TickScript<'_>, label: &str, n: u32) -> Result<Vec<(BlockPos, String)>> {
    let t0 = Instant::now();
    let mut changes = Vec::new();
    let mut left = n;
    while left > 0 {
        let piece = left.min(BULK_PIECE);
        let record = s.run_ticks(&format!("{RAW}{label}"), piece).await?.clone();
        changes.extend(s.changes(&record, "Alpha"));
        left -= piece;
    }
    println!(
        "{:?} {label}: {n} ticks in {:.1} s",
        s.kind(),
        t0.elapsed().as_secs_f64()
    );
    Ok(changes)
}

/// The script's report without the bulk records; everyone quits.
async fn finish(s: TickScript<'_>) -> Result<Report> {
    let mut report = s.report();
    report.rows.retain(|(label, _)| !label.starts_with(RAW));
    s.finish().await?;
    Ok(report)
}

/// The changes of `changes` at any of `positions` as `(x, y, z) state` joined by ` | `.
fn changes_among(changes: &[(BlockPos, String)], positions: &[BlockPos]) -> String {
    let lines: Vec<String> = changes
        .iter()
        .filter(|(at, _)| positions.contains(at))
        .map(|(at, s)| format!("{} {s}", pos_text(*at)))
        .collect();
    if lines.is_empty() {
        "-".to_owned()
    } else {
        lines.join(" | ")
    }
}

// =============================================================================================
// fire_exact
// =============================================================================================

/// The static fires: eight on oak planks (z 20), eight on netherrack (z 22).
fn static_fires() -> Vec<BlockPos> {
    let mut v: Vec<BlockPos> = (-8..=6).step_by(2).map(|x| p(x, -60, 20)).collect();
    v.extend((-8..=6).step_by(2).map(|x| p(x, -60, 22)));
    v
}

/// Whether every delay is in `lo..=hi` (and there is one per fire), with the delays.
fn delays_in(delays: &HashMap<BlockPos, i32>, fires: &[BlockPos], lo: i32, hi: i32) -> String {
    let mut sorted: Vec<i32> = fires
        .iter()
        .filter_map(|f| delays.get(f).copied())
        .collect();
    let ok = sorted.len() == fires.len() && sorted.iter().all(|t| (lo..=hi).contains(t));
    sorted.sort_unstable();
    println!("delays: {sorted:?}");
    if ok {
        "true".to_owned()
    } else {
        format!("false: {sorted:?} of {} fires", fires.len())
    }
}

/// The saved `block_ticks` delays of fire at `positions` (the first entry of each).
async fn fire_delays(
    s: &mut TickScript<'_>,
    positions: &[BlockPos],
) -> Result<(HashMap<BlockPos, String>, HashMap<BlockPos, i32>)> {
    let records = s.saved(&chunks_of(positions)).await?;
    let mut delays = HashMap::new();
    for tick in saved_tick_entries(&records, "block_ticks") {
        if positions.contains(&tick.pos) && tick.id.ends_with("fire") {
            delays.entry(tick.pos).or_insert(tick.delay);
        }
    }
    Ok((saved_states(&records, positions), delays))
}

/// Radius 0: placed fires are scheduled 30..39 ahead, every tick re-schedules and nothing ages,
/// burns or is sent (S6).
async fn static_phase(s: &mut TickScript<'_>) -> Result<()> {
    let fires = static_fires();
    let mut commands = vec![
        "fill -8 -61 20 7 -61 20 minecraft:oak_planks strict".to_owned(),
        "fill -8 -61 22 7 -61 22 minecraft:netherrack strict".to_owned(),
    ];
    // Not strict: `onPlace` schedules the first tick.
    commands.extend(fires.iter().map(|&f| set(f, "fire")));
    build(s, &commands).await?;
    let (states, delays) = fire_delays(s, &fires).await?;
    s.put(
        "static: placed",
        histogram(fires.iter().map(|f| &states[f])),
    );
    s.put(
        format!("{CHECK}static: placed delays in 30..39"),
        delays_in(&delays, &fires, 30, 39),
    );
    let mut seen = Vec::new();
    for (label, n) in [("after 45 steps", 45), ("after 145 steps", 100)] {
        seen.extend(bulk(s, &format!("static {label}"), n).await?);
        let (states, delays) = fire_delays(s, &fires).await?;
        s.put(
            format!("static: {label}"),
            histogram(fires.iter().map(|f| &states[f])),
        );
        s.put(
            format!("{CHECK}static: {label}, delays in 1..39"),
            delays_in(&delays, &fires, 1, 39),
        );
    }
    let planks: Vec<BlockPos> = fires.iter().map(|f| p(f.x, -61, f.z)).collect();
    let mut watched = fires.clone();
    watched.extend(&planks);
    s.put(
        "static: changes at the fires and their blocks while stepping",
        changes_among(&seen, &watched),
    );
    build(
        s,
        &[
            "fill -8 -60 20 7 -60 22 minecraft:air strict".to_owned(),
            "fill -8 -61 20 7 -61 22 minecraft:grass_block strict".to_owned(),
        ],
    )
    .await
}

/// Placement and shape states (D20): side flags beside a plank, none on a sturdy block, removal
/// without support; soul fire only on its base and without a tick.
async fn shape_phase(s: &mut TickScript<'_>) -> Result<()> {
    let plank = p(4, -59, 26);
    let fire = p(3, -59, 26);
    let under = p(3, -60, 26);
    let soul_base = p(-2, -61, 26);
    let soul = p(-2, -60, 26);
    let rack = p(-6, -61, 26);
    let on_rack = p(-6, -60, 26);
    build(
        s,
        &[
            strict(plank, "oak_planks"),
            strict(soul_base, "soul_soil"),
            strict(rack, "netherrack"),
        ],
    )
    .await?;
    act(
        s,
        "shape: fire set in the air beside a plank",
        &set(fire, "fire"),
    )
    .await?;
    act(s, "shape: stone set under it", &set(under, "stone")).await?;
    act(s, "shape: the stone removed", &set(under, "air")).await?;
    act(s, "shape: the plank removed", &set(plank, "air")).await?;
    s.steps("shape: after the plank", 1).await?;
    act(
        s,
        "shape: soul fire set on soul soil",
        &set(soul, "soul_fire"),
    )
    .await?;
    act(
        s,
        "shape: soul fire set on grass",
        &set(p(-4, -60, 26), "soul_fire"),
    )
    .await?;
    act(s, "shape: fire set on netherrack", &set(on_rack, "fire")).await?;
    let records = s.saved(&chunks_of(&[soul, on_rack])).await?;
    let ticks: Vec<String> = saved_tick_entries(&records, "block_ticks")
        .iter()
        .filter(|t| t.pos == soul || t.pos == on_rack)
        .map(|t| format!("{} {}", t.id, pos_text(t.pos)))
        .collect();
    s.put(
        "shape: saved ticks of the soul fire and the fire on netherrack",
        ticks.join(", "),
    );
    act(
        s,
        "shape: the soul soil replaced by stone",
        &set(soul_base, "stone"),
    )
    .await?;
    act(s, "shape: the netherrack removed", &set(rack, "air")).await?;
    s.steps("shape: after the removals", 1).await?;
    Ok(())
}

/// A fire starter case: what Alpha holds, what it clicks and where it stands.
struct Starter {
    label: &'static str,
    item: &'static str,
    target: BlockPos,
    face: u8,
}

/// The fire starter cases (D22; S6), clicked in order.
const STARTERS: &[Starter] = &[
    Starter {
        label: "flint and steel on stone (top)",
        item: "flint_and_steel",
        target: p(2, -61, -3),
        face: direction::UP,
    },
    Starter {
        label: "flint and steel on a plank's west side, air below",
        item: "flint_and_steel",
        target: p(4, -58, -3),
        face: direction::WEST,
    },
    Starter {
        label: "flint and steel on soul soil (top)",
        item: "flint_and_steel",
        target: p(-2, -61, -3),
        face: direction::UP,
    },
    Starter {
        label: "flint and steel on TNT",
        item: "flint_and_steel",
        target: p(-4, -60, -3),
        face: direction::UP,
    },
    Starter {
        label: "fire charge on stone (top)",
        item: "fire_charge 4",
        target: p(0, -61, -5),
        face: direction::UP,
    },
    Starter {
        label: "flint and steel on an unlit campfire",
        item: "flint_and_steel",
        target: p(6, -60, -3),
        face: direction::UP,
    },
    Starter {
        label: "fire charge on an unlit candle",
        item: "fire_charge",
        target: p(8, -60, -3),
        face: direction::UP,
    },
    Starter {
        label: "flint and steel on a lit campfire",
        item: "flint_and_steel",
        target: p(6, -60, -3),
        face: direction::UP,
    },
];

/// Flint and steel and fire charges (D22): Alpha clicks, Bravo watches.
async fn starters_phase(s: &mut TickScript<'_>) -> Result<()> {
    build(
        s,
        &[
            strict(p(2, -61, -3), "stone"),
            strict(p(4, -58, -3), "oak_planks"),
            strict(p(-2, -61, -3), "soul_soil"),
            strict(p(-4, -60, -3), "tnt"),
            strict(p(0, -61, -5), "stone"),
            strict(p(6, -60, -3), "campfire[lit=false]"),
            strict(p(8, -60, -3), "candle[lit=false]"),
            "gamemode survival Alpha".to_owned(),
        ],
    )
    .await?;
    tp(s, "Bravo", 0.5, 3.5).await?;
    for starter in STARTERS {
        tp(
            s,
            "Alpha",
            f64::from(starter.target.x) + 0.5,
            f64::from(starter.target.z) + 2.5,
        )
        .await?;
        build(
            s,
            &[
                "clear Alpha".to_owned(),
                format!("give Alpha minecraft:{}", starter.item),
            ],
        )
        .await?;
        use_on(s, starter.label, starter.target, starter.face).await?;
        if starter.label.contains("TNT") {
            // Both primed it: the entity would explode in a later step.
            s.query("kill @e[type=minecraft:tnt]")?;
            s.settle().await?;
        }
    }
    let watched = [
        p(2, -60, -3),
        p(3, -58, -3),
        p(-2, -60, -3),
        p(-4, -60, -3),
        p(0, -60, -5),
        p(6, -60, -3),
        p(8, -60, -3),
    ];
    let states = s.saved_states(&watched).await?;
    for (name, pos) in [
        ("fire on stone", watched[0]),
        ("fire beside the plank", watched[1]),
        ("fire on soul soil", watched[2]),
        ("the TNT after the click", watched[3]),
        ("fire from the charge", watched[4]),
        ("the campfire", watched[5]),
        ("the candle", watched[6]),
    ] {
        s.put(format!("starters: {name}"), states[&pos].clone());
    }
    Ok(())
}

/// A portal frame: its obsidian, the block lit (its top) and where Alpha stands.
struct Frame {
    label: &'static str,
    build: &'static [&'static str],
    lit: BlockPos,
    stand: (f64, f64),
}

const FRAMES: &[Frame] = &[
    Frame {
        label: "portal 2 x 3",
        build: &[
            "fill 20 -60 30 21 -60 30 minecraft:obsidian",
            "fill 20 -56 30 21 -56 30 minecraft:obsidian",
            "fill 19 -59 30 19 -57 30 minecraft:obsidian",
            "fill 22 -59 30 22 -57 30 minecraft:obsidian",
        ],
        lit: p(20, -60, 30),
        stand: (20.5, 32.5),
    },
    Frame {
        label: "portal 21 x 21",
        build: &[
            "fill 20 -60 36 40 -60 36 minecraft:obsidian",
            "fill 20 -38 36 40 -38 36 minecraft:obsidian",
            "fill 19 -59 36 19 -39 36 minecraft:obsidian",
            "fill 41 -59 36 41 -39 36 minecraft:obsidian",
        ],
        lit: p(20, -60, 36),
        stand: (20.5, 38.5),
    },
    Frame {
        label: "portal 22 x 3 (too wide)",
        build: &[
            "fill 20 -60 42 41 -60 42 minecraft:obsidian",
            "fill 20 -56 42 41 -56 42 minecraft:obsidian",
            "fill 19 -59 42 19 -57 42 minecraft:obsidian",
            "fill 42 -59 42 42 -57 42 minecraft:obsidian",
        ],
        lit: p(20, -60, 42),
        stand: (20.5, 44.5),
    },
    Frame {
        label: "portal cross (an x frame and a z frame sharing the lit column)",
        build: &[
            "fill 50 -60 30 51 -60 30 minecraft:obsidian",
            "fill 50 -56 30 51 -56 30 minecraft:obsidian",
            "fill 49 -59 30 49 -57 30 minecraft:obsidian",
            "fill 52 -59 30 52 -57 30 minecraft:obsidian",
            "fill 50 -60 31 50 -60 31 minecraft:obsidian",
            "fill 50 -56 31 50 -56 31 minecraft:obsidian",
            "fill 50 -59 29 50 -57 29 minecraft:obsidian",
            "fill 50 -59 32 50 -57 32 minecraft:obsidian",
        ],
        lit: p(50, -60, 30),
        stand: (48.5, 32.5),
    },
];

/// A summary of the portal blocks among `changes`: count, states and bounds, then the other
/// changes.
fn portal_summary(changes: &[(BlockPos, String)]) -> String {
    let portal: Vec<&(BlockPos, String)> = changes
        .iter()
        .filter(|(_, s)| block_of(s) == "nether_portal")
        .collect();
    let unique: BTreeSet<(i32, i32, i32)> = portal.iter().map(|(p, _)| (p.x, p.y, p.z)).collect();
    let states: BTreeSet<&str> = portal.iter().map(|(_, s)| s.as_str()).collect();
    let others: Vec<String> = changes
        .iter()
        .filter(|(_, s)| block_of(s) != "nether_portal")
        .map(|(p, s)| format!("{} {s}", pos_text(*p)))
        .collect();
    let bounds = match (unique.first(), unique.last()) {
        (Some(lo), Some(hi)) => format!(" from {lo:?} to {hi:?}"),
        _ => String::new(),
    };
    format!(
        "{} portal blocks {states:?}{bounds}; other changes: {}",
        unique.len(),
        if others.is_empty() {
            "-".to_owned()
        } else {
            others.join(" | ")
        }
    )
}

/// Nether portals lit by flint and steel (D22; S6), then a frame block removed.
async fn portals_phase(s: &mut TickScript<'_>) -> Result<()> {
    for frame in FRAMES {
        let commands: Vec<String> = frame.build.iter().map(|c| format!("{c} strict")).collect();
        build(s, &commands).await?;
        tp(s, "Alpha", frame.stand.0, frame.stand.1).await?;
        build(
            s,
            &[
                "clear Alpha".to_owned(),
                "give Alpha minecraft:flint_and_steel".to_owned(),
            ],
        )
        .await?;
        let marks = s.begin();
        s.session("Alpha")?
            .use_item_on(
                InteractionHand::MainHand,
                frame.lit,
                direction::UP,
                face_centre(direction::UP),
            )
            .await?;
        s.handled("Alpha").await?;
        let record = s
            .end(&format!("{RAW}{}", frame.label), &marks)
            .await?
            .clone();
        let changes = s.changes(&record, "Alpha");
        s.put(frame.label, portal_summary(&changes));
    }
    tp(s, "Alpha", 20.5, 32.5).await?;
    let marks = s.begin();
    s.query("setblock 22 -58 30 minecraft:air")?;
    let record = s
        .end(&format!("{RAW}portal frame block removed"), &marks)
        .await?
        .clone();
    let changes = s.changes(&record, "Alpha");
    s.put(
        "portal 2 x 3: a frame block removed",
        portal_summary(&changes),
    );
    s.steps("portal: after the removal", 1).await?;
    Ok(())
}

/// Level event 1009 when Alpha breaks a fire (D20; S6): every player in range gets it, the
/// breaker included, and no 2001.
async fn break_phase(s: &mut TickScript<'_>) -> Result<()> {
    build(
        s,
        &[
            strict(p(2, -61, 3), "stone"),
            strict(p(2, -60, 3), "fire"),
            "clear Alpha".to_owned(),
        ],
    )
    .await?;
    tp(s, "Alpha", 1.5, 5.5).await?;
    tp(s, "Bravo", 0.5, 8.5).await?;
    let marks = s.begin();
    s.session("Alpha")?
        .start_dig(p(2, -60, 3), direction::UP)
        .await?;
    s.handled("Alpha").await?;
    s.end("Alpha breaks the fire", &marks).await?;
    s.steps("after the break", 1).await?;
    Ok(())
}

fn exact(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(exact_script(server))
}

async fn exact_script(server: &TickServer) -> Result<Report> {
    let mut s = start(server, &["Alpha", "Bravo"], 0).await?;
    static_phase(&mut s).await?;
    shape_phase(&mut s).await?;
    starters_phase(&mut s).await?;
    portals_phase(&mut s).await?;
    break_phase(&mut s).await?;
    finish(s).await
}

/// Radius 0 fires, placement and shapes, fire starters, portals and 1009 (see the module
/// documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn fire_exact() {
    let setup = TickSetup::default().with_distances(4, 4);
    let (paper, plank) = both(&setup, exact);
    assert_none("fire_exact", &problems("fire_exact", &paper, &plank));
}

// =============================================================================================
// fire_burn_statistics
// =============================================================================================

/// The origins (north-west bottom corner) of the five wool boxes (S6's positions).
const BOXES: [(i32, i32); 5] = [(-48, -48), (-16, -48), (16, -48), (-48, 16), (16, 16)];

/// The rounds per server (five runs each).
const BURN_ROUNDS: u32 = 2;

/// The checkpoints (steps since lighting) and Paper's S6 reference over ten runs: mean and
/// standard deviation of the burnt fraction.
const BURN_CHECKPOINTS: [(u32, f64, f64); 3] = [
    (100, 0.2144, 0.0200),
    (200, 0.4630, 0.0360),
    (400, 0.8383, 0.0366),
];

/// The wool cells of a box.
fn box_wool((x0, z0): (i32, i32)) -> Vec<BlockPos> {
    let mut v = Vec::new();
    for y in -60..=-58 {
        for z in z0..=z0 + 8 {
            for x in x0..=x0 + 8 {
                v.push(p(x, y, z));
            }
        }
    }
    v
}

fn burn(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(burn_script(server))
}

/// Each round rebuilds the boxes, lights their tops, steps to each checkpoint and counts the
/// wool left (saved states): `(stats) round r box b step n` rows hold the burnt counts.
async fn burn_script(server: &TickServer) -> Result<Report> {
    let mut s = start(server, &["Alpha"], -1).await?;
    let wool: Vec<Vec<BlockPos>> = BOXES.iter().map(|&b| box_wool(b)).collect();
    let all: Vec<BlockPos> = wool.iter().flatten().copied().collect();
    let chunks = chunks_of(&all);
    for round in 0..BURN_ROUNDS {
        let mut commands = Vec::new();
        for &(x0, z0) in &BOXES {
            commands.push(format!(
                "fill {} -60 {} {} -50 {} minecraft:air strict",
                x0 - 3,
                z0 - 3,
                x0 + 11,
                z0 + 11
            ));
            commands.push(format!(
                "fill {} -61 {} {} -61 {} minecraft:grass_block strict",
                x0 - 3,
                z0 - 3,
                x0 + 11,
                z0 + 11
            ));
            commands.push(format!(
                "fill {x0} -60 {z0} {} -58 {} minecraft:white_wool strict",
                x0 + 8,
                z0 + 8
            ));
        }
        for &(x0, z0) in &BOXES {
            // Not strict: each fire's `onPlace` schedules its first tick.
            commands.push(format!(
                "fill {x0} -57 {z0} {} -57 {} minecraft:fire",
                x0 + 8,
                z0 + 8
            ));
        }
        build(&mut s, &commands).await?;
        let mut done = 0;
        for (n, _, _) in BURN_CHECKPOINTS {
            bulk(&mut s, &format!("burn round {round} to {n}"), n - done).await?;
            done = n;
            let records = s.saved(&chunks).await?;
            let states = saved_states(&records, &all);
            for (b, cells) in wool.iter().enumerate() {
                let left = cells
                    .iter()
                    .filter(|c| states.get(c).is_some_and(|st| st == "white_wool"))
                    .count();
                s.put(
                    format!("{STATS}round {round} box {b} step {n}"),
                    (cells.len() - left).to_string(),
                );
            }
        }
    }
    finish(s).await
}

/// The burnt fractions of `report` at checkpoint `n`, one per run.
fn burnt_fractions(report: &Report, n: u32) -> Vec<f64> {
    let suffix = format!(" step {n}");
    report
        .rows
        .iter()
        .filter(|(label, _)| label.starts_with(STATS) && label.ends_with(&suffix))
        .filter_map(|(_, value)| value.parse::<f64>().ok())
        .map(|burnt| burnt / 243.0)
        .collect()
}

/// The mean and the sample standard deviation of `values`.
fn mean_sd(values: &[f64]) -> (f64, f64) {
    let n = values.len() as f64;
    let mean = values.iter().sum::<f64>() / n;
    let var = values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / (n - 1.0).max(1.0);
    (mean, var.sqrt())
}

/// The floor added to three pooled standard deviations (a burnt fraction).
const BURN_FLOOR: f64 = 0.02;

/// Whether two means agree within three pooled standard deviations of the mean plus
/// [`BURN_FLOOR`], with a line describing it.
fn means_agree(label: &str, a: (f64, f64, usize), b: (f64, f64, usize)) -> (bool, String) {
    let pooled = (a.1.powi(2) / a.2 as f64 + b.1.powi(2) / b.2 as f64).sqrt();
    let limit = 3.0 * pooled + BURN_FLOOR;
    let diff = (a.0 - b.0).abs();
    (
        diff <= limit,
        format!(
            "{label}: {:.4} ± {:.4} (n {}) vs {:.4} ± {:.4} (n {}): |diff| {diff:.4}, limit {limit:.4}",
            a.0, a.1, a.2, b.0, b.1, b.2
        ),
    )
}

/// Five wool boxes with the whole top lit, two rounds per server, compared server against server
/// and against Paper's S6 reference (see the module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn fire_burn_statistics() {
    let setup = TickSetup::default().with_distances(4, 4);
    let (paper, plank) = both(&setup, burn);
    let mut failures = problems("fire_burn_statistics", &paper, &plank);
    for (n, reference, reference_sd) in BURN_CHECKPOINTS {
        let ours = burnt_fractions(&paper, n);
        let theirs = burnt_fractions(&plank, n);
        let runs = (BURN_ROUNDS as usize) * BOXES.len();
        if ours.len() != runs || theirs.len() != runs {
            failures.push(format!(
                "step {n}: {} Paper runs and {} Plank runs, expected {runs}",
                ours.len(),
                theirs.len()
            ));
            continue;
        }
        let (pm, ps) = mean_sd(&ours);
        let (km, ks) = mean_sd(&theirs);
        println!(
            "burnt fraction at step {n}: Paper {:?}\n    Plank {:?}",
            ours.iter().map(|v| format!("{v:.3}")).collect::<Vec<_>>(),
            theirs.iter().map(|v| format!("{v:.3}")).collect::<Vec<_>>()
        );
        let reference = (reference, reference_sd, 10);
        for (ok, line) in [
            means_agree(
                &format!("step {n}: Paper vs Plank"),
                (pm, ps, runs),
                (km, ks, runs),
            ),
            means_agree(
                &format!("step {n}: Paper vs the S6 reference"),
                (pm, ps, runs),
                reference,
            ),
            means_agree(
                &format!("step {n}: Plank vs the S6 reference"),
                (km, ks, runs),
                reference,
            ),
        ] {
            println!("{} {line}", if ok { " " } else { "!" });
            if !ok {
                failures.push(format!("BURN RATE {line}"));
            }
        }
    }
    assert_none("fire_burn_statistics", &failures);
}

// =============================================================================================
// fire_lava_ignition
// =============================================================================================

/// The chance that one random tick of a pool's lava lights it (`LavaFluid.randomTick`, D21).
/// The lava L sits in the ground (grass around it), the wool W two blocks above it, air
/// elsewhere. `nextInt(3)` = 0 (1/3): the three flat probes test grass and lava, never
/// flammable. 1 (1/3): the first move lands on one of the nine cells above the ground; only the
/// cell under W (1/9) has a flammable neighbour. 2 (1/3): the first move lights the cell under
/// W (1/9); otherwise (8/9) the second move, one up again, stops at W (blocks motion) or lights
/// a cell beside W — 3 of the 9 moves from the four side cells, 2 from the four corners, 20 of
/// 81 in all. q = 1/3 · 1/9 + 1/3 · (1/9 + 20/81) = 38/243.
const LAVA_Q: f64 = 38.0 / 243.0;

/// `random_tick_speed` during a window.
const LAVA_SPEED: u32 = 1024;

/// Ticks per window: below the fire's first tick (30), so no fire spreads or burns.
const LAVA_TICKS: u32 = 20;

/// Windows per server.
const LAVA_ROUNDS: u32 = 4;

/// The lava of each pool (an 8 × 8 grid, 5 blocks apart).
fn lava_pools() -> Vec<BlockPos> {
    let mut v = Vec::new();
    for j in 0..8 {
        for i in 0..8 {
            v.push(p(-20 + 5 * i, -61, -20 + 5 * j));
        }
    }
    v
}

/// The wool above `lava`.
fn wool_of(lava: BlockPos) -> BlockPos {
    p(lava.x, lava.y + 2, lava.z)
}

fn lava(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(lava_script(server))
}

async fn lava_script(server: &TickServer) -> Result<Report> {
    let mut s = start(server, &["Alpha"], -1).await?;
    // Off the grid (a pool's lava is under the spawn).
    tp(&mut s, "Alpha", 30.5, 30.5).await?;
    let pools = lava_pools();
    let mut commands = Vec::new();
    for &lava in &pools {
        commands.push(strict(lava, "lava"));
        commands.push(strict(wool_of(lava), "white_wool"));
    }
    build(&mut s, &commands).await?;
    let mut lit_total = 0;
    let mut by_position: BTreeMap<String, u32> = BTreeMap::new();
    let mut stray = 0;
    for round in 0..LAVA_ROUNDS {
        cmd(&mut s, &format!("gamerule random_tick_speed {LAVA_SPEED}")).await?;
        let record = s
            .run_ticks(&format!("{RAW}lava round {round}"), LAVA_TICKS)
            .await?
            .clone();
        cmd(&mut s, "gamerule random_tick_speed 0").await?;
        let changes = s.changes(&record, "Alpha");
        let mut lit = BTreeSet::new();
        for (pos, state) in changes.iter().filter(|(_, st)| block_of(st) == "fire") {
            let owner = pools
                .iter()
                .find(|l| (pos.x - l.x).abs() <= 2 && (pos.z - l.z).abs() <= 2);
            match owner {
                Some(l) => {
                    lit.insert((l.x, l.z));
                    let rel = (pos.x - l.x, pos.y - l.y, pos.z - l.z);
                    *by_position.entry(format!("{rel:?} {state}")).or_default() += 1;
                }
                None => stray += 1,
            }
        }
        println!("{:?} lava round {round}: {} pools lit", s.kind(), lit.len());
        s.put(
            format!("{STATS}lava round {round}: pools lit"),
            lit.len().to_string(),
        );
        lit_total += lit.len();
        // Every fire goes before it could tick; the wool comes back.
        let mut reset = vec!["fill -22 -60 -22 17 -58 17 minecraft:air strict".to_owned()];
        reset.extend(pools.iter().map(|&l| strict(wool_of(l), "white_wool")));
        build(&mut s, &reset).await?;
    }
    let n = f64::from(LAVA_ROUNDS) * pools.len() as f64;
    let draws = f64::from(LAVA_TICKS * LAVA_SPEED);
    let p_lit = 1.0 - (1.0 - LAVA_Q / 4096.0).powf(draws);
    let mean = n * p_lit;
    let sigma = (n * p_lit * (1.0 - p_lit)).sqrt();
    let z = (lit_total as f64 - mean) / sigma;
    println!(
        "{:?} lava: {lit_total} of {n} pools lit, expected {mean:.1} ± {sigma:.1} (z = {z:+.2})",
        s.kind()
    );
    s.put(
        format!("{CHECK}lava: pools lit within 4σ of the analytic rate"),
        if z.abs() <= 4.0 {
            "true".to_owned()
        } else {
            format!("false: {lit_total} of {n}, expected {mean:.1} ± {sigma:.1} (z = {z:+.2})")
        },
    );
    s.put("lava: fires outside the pools", stray.to_string());
    s.put(
        LAVA_STATES,
        by_position.keys().cloned().collect::<Vec<_>>().join(" | "),
    );
    finish(s).await
}

/// The row of the fire states the lava lit, by position relative to the lava.
const LAVA_STATES: &str = "lava: fire states by position relative to the lava";

/// The relative position of an entry of the [`LAVA_STATES`] row (`(-1, 2, 0) fire[...]`).
fn lava_entry_position(entry: &str) -> &str {
    entry.split_once(") ").map_or(entry, |(pos, _)| pos)
}

/// Which positions get lit is random (W0a gate: Paper once lit the cell above a wool, Plank
/// not), so the [`LAVA_STATES`] row keeps, on both servers, only the positions lit on both,
/// whose states must then be equal; a check row asks for at least one such position. The
/// rate check is untouched.
///
/// The ignition places age 0. A fire that aged within the window (W1b gate, a slow host:
/// Paper showed `(0, 1, 0) fire[age=1,…]` beside the age 0 one, a fire that had already
/// ticked) says nothing about the ignition, so entries with another age are left out first.
fn lava_states_lit_on_both(paper: &mut Report, plank: &mut Report) {
    for (side, report) in [("Paper", &mut *paper), ("Plank", &mut *plank)] {
        for (label, value) in &mut report.rows {
            if label == LAVA_STATES {
                let (ignited, aged): (Vec<&str>, Vec<&str>) = value
                    .split(" | ")
                    .filter(|entry| !entry.is_empty())
                    .partition(|entry| !entry.contains("fire[") || entry.contains("[age=0,"));
                if !aged.is_empty() {
                    println!("lava: {side} fires that aged in the window, left out: {aged:?}");
                }
                *value = ignited.join(" | ");
            }
        }
    }
    let positions = |report: &Report| -> BTreeSet<String> {
        report
            .rows
            .iter()
            .filter(|(label, _)| label == LAVA_STATES)
            .flat_map(|(_, value)| value.split(" | "))
            .filter(|entry| !entry.is_empty())
            .map(|entry| lava_entry_position(entry).to_owned())
            .collect()
    };
    let (on_paper, on_plank) = (positions(paper), positions(plank));
    let common: BTreeSet<String> = on_paper.intersection(&on_plank).cloned().collect();
    println!(
        "lava: positions lit on Paper only {:?}, on Plank only {:?}",
        on_paper.difference(&on_plank).collect::<Vec<_>>(),
        on_plank.difference(&on_paper).collect::<Vec<_>>()
    );
    for report in [paper, plank] {
        for (label, value) in &mut report.rows {
            if label == LAVA_STATES {
                let kept: Vec<&str> = value
                    .split(" | ")
                    .filter(|entry| common.contains(lava_entry_position(entry)))
                    .collect();
                *value = kept.join(" | ");
            }
        }
        report.put(
            format!("{CHECK}lava: a fire position lit on both servers"),
            if common.is_empty() {
                "false: none"
            } else {
                "true"
            },
        );
    }
}

/// Lava ignition against the analytic rate on each server (see the module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn fire_lava_ignition() {
    let setup = TickSetup::default().with_distances(4, 4);
    let (mut paper, mut plank) = both(&setup, lava);
    lava_states_lit_on_both(&mut paper, &mut plank);
    assert_none(
        "fire_lava_ignition",
        &problems("fire_lava_ignition", &paper, &plank),
    );
}

/// The analytic constants and helpers (no server).
#[test]
fn fire_helpers() {
    // Enumerate the lava's walk over the three draws of `nextInt(3)` and the moves.
    let wool = (0, 2, 0);
    let flammable_beside = |c: (i32, i32, i32)| {
        [
            (1, 0, 0),
            (-1, 0, 0),
            (0, 1, 0),
            (0, -1, 0),
            (0, 0, 1),
            (0, 0, -1),
        ]
        .iter()
        .any(|d| (c.0 + d.0, c.1 + d.1, c.2 + d.2) == wool)
    };
    let mut lit = 0.0;
    for passes in 1..=2 {
        let mut paths: Vec<((i32, i32, i32), f64)> = vec![((0, 0, 0), 1.0 / 3.0)];
        for _ in 0..passes {
            let mut next = Vec::new();
            for (cell, weight) in paths {
                for dx in -1..=1 {
                    for dz in -1..=1 {
                        let c = (cell.0 + dx, cell.1 + 1, cell.2 + dz);
                        let w = weight / 9.0;
                        if c == wool {
                            continue;
                        }
                        if flammable_beside(c) {
                            lit += w;
                        } else {
                            next.push((c, w));
                        }
                    }
                }
            }
            paths = next;
        }
    }
    assert!((lit - LAVA_Q).abs() < 1e-12, "{lit} vs {LAVA_Q}");
    let (mean, sd) = mean_sd(&[0.2, 0.4]);
    assert!((mean - 0.3).abs() < 1e-12 && (sd - 0.141_421_356).abs() < 1e-6);
    assert!(means_agree("x", (0.21, 0.02, 10), (0.22, 0.02, 10)).0);
    assert!(!means_agree("x", (0.21, 0.02, 10), (0.30, 0.02, 10)).0);
    assert_eq!(box_wool((0, 0)).len(), 243);
    assert_eq!(lava_pools().len(), 64);
}
