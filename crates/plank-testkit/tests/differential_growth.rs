//! M9b W3-TG: growth, decay, ice and snow on a throwaway Paper 26.3 and an in-process Plank,
//! both frozen and driven with `/tick step` (M9b design §3 W3 row TG, §4; spikes S5 and S7 in
//! `reference/m9-research/spikes-m9b.md`).
//!
//! Growth draws from unseeded randoms on both servers (design D3), so the suite compares in the
//! design's three modes:
//!
//! * **exact** ([`growth_exact`]): what does not depend on a random — survival (crops in the
//!   dark, sugar cane, cactus, bamboo, growing plants, berries, attached stems, wart, cocoa,
//!   chorus, mushrooms, snow) and farmland and paths under a full block, step by step, packets
//!   compared row by row; invisible writes (sapling stages, cane and cactus ages send nothing at
//!   `random_tick_speed` 4096, while every new cane block is sent once); and the random-delay
//!   windows of frosted ice and coral: each server's own saved delay must fall in the window,
//!   and the block must change exactly at that delay, not a step before.
//! * **converged** ([`growth_converged`], [`growth_freeze_windswept`],
//!   [`growth_freeze_frozen_ocean`]): saved states after saturation at `random_tick_speed` 4096,
//!   exact where the end state is deterministic (crops at their last age, cane height 3 with age
//!   0, growing plants up to a ceiling, grass cover, decay under blocks, leaves gone, melting by
//!   block light, farmland moisture, freezing and snow patterns of S7, eyeblossoms by time), by
//!   invariant where it is not (one fruit beside each stem, cactus and bamboo heights, chorus
//!   flowers dead and plants supported, mushrooms stopping at five).
//! * **statistical** ([`growth_statistics`], [`growth_forceload`]): each server against the analytic expectation,
//!   never against the other (D3 amended after S5): 256 wheat on hydrated farmland in isolated
//!   rows (1/3 per random tick) and 256 in a dry field (1/13), `random_tick_speed` 1024, one
//!   `tick step 20` from age 0 and one save, sums within 4σ of `min(7, Binomial)`, twice; 256
//!   sugar cane columns (a block every 16 random ticks of the top, at most 3 high) by
//!   `16 · (height − 1) + top age` against `min(32, Binomial)`, and the share of columns that
//!   grew.
//!
//! Rows named `check: …` hold a property that must be `true` on both servers (statistics,
//! invariants); every other row must be equal. Deliberate differences are pinned in
//! [`KNOWN_GROWTH`] with the reason; a Plank bug found by the suite is pinned there as "plank
//! bug, reported" until the fix batch takes it.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_growth::/)'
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

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use plank_nbt::Tag;
use plank_testkit::blocks_cases::pos_text;
use plank_testkit::harness::ensure_paper_26_4;
use plank_testkit::inventory_cases::{Known, Report, clip, compare, rows, side_by_side};
use plank_testkit::tick_cases::{
    Kind, TickScript, TickServer, TickSetup, chunks_of, histogram_text, saved_states,
    saved_tick_entries,
};
use plank_testkit::world_scan::ChunkRecord;
use plank_types::{BlockPos, ChunkPos};

// =============================================================================================
// Known differences
// =============================================================================================

/// Rows where Plank differs from Paper on purpose, per test (`(test, pin)`); a pin must cover a
/// row of its test.
///
/// None since M11d: a turtle egg hatches like Paper's (the block goes, turtles spawn).
const KNOWN_GROWTH: &[(&str, Known)] = &[];

// =============================================================================================
// Running and comparing
// =============================================================================================

/// Rows starting with this hold a property that must be `true` on both servers.
const CHECK: &str = "check: ";

/// Rows of records left out of the reports (bulk runs whose packets only feed counts).
const RAW: &str = "(raw) ";

/// How long a teleport's or a join's chunks may pause before their loading counts as done.
const CHUNK_QUIET: Duration = Duration::from_millis(1500);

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
    KNOWN_GROWTH
        .iter()
        .filter(|(t, _)| *t == test)
        .map(|(_, k)| *k)
        .collect()
}

/// Runs `script` on both servers, prints every row and panics with every problem: rows that
/// differ outside the pins, pins that changed or cover nothing, and `check:` rows that are not
/// `true` on a side (outside the pins).
fn differential(test: &str, setup: &TickSetup, script: Script) {
    let (paper, plank) = both(setup, script);
    let rows = rows(&paper, &plank);
    for row in &rows {
        let mark = if row.paper == row.plank { " " } else { "!" };
        println!(
            "{mark} {}\n    Paper: {}\n    Plank: {}",
            row.label,
            clip(&row.paper, 1500),
            clip(&row.plank, 1500)
        );
    }
    let known = known_rows(test);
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
    println!(
        "{test}: {} rows compared, {} problems",
        rows.len(),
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

/// The three doubles of a `data get entity ... Pos` answer.
fn parse_pos(answer: &str) -> Option<[f64; 3]> {
    let list = answer.split_once('[')?.1.split_once(']')?.0;
    let mut parts = list.split(',');
    let mut next = || {
        parts
            .next()?
            .trim()
            .trim_end_matches(['d', 'f'])
            .parse()
            .ok()
    };
    Some([next()?, next()?, next()?])
}

const fn p(x: i32, y: i32, z: i32) -> BlockPos {
    BlockPos::new(x, y, z)
}

fn at(pos: BlockPos) -> String {
    format!("{} {} {}", pos.x, pos.y, pos.z)
}

fn set(pos: BlockPos, block: &str) -> String {
    format!("setblock {} minecraft:{block}", at(pos))
}

fn fill(min: BlockPos, max: BlockPos, block: &str) -> String {
    format!("fill {} {} minecraft:{block}", at(min), at(max))
}

/// Every position of the box `min..=max`, x fastest, then z, then y.
fn cuboid(min: BlockPos, max: BlockPos) -> Vec<BlockPos> {
    let mut out = Vec::new();
    for y in min.y..=max.y {
        for z in min.z..=max.z {
            for x in min.x..=max.x {
                out.push(p(x, y, z));
            }
        }
    }
    out
}

/// A histogram of `states` as `state count, ...` (`-` when empty).
fn histogram<'a>(states: impl IntoIterator<Item = &'a String>) -> String {
    let mut counts: BTreeMap<String, u32> = BTreeMap::new();
    for state in states {
        *counts.entry(state.clone()).or_default() += 1;
    }
    histogram_text(&counts)
}

/// The histogram of the box `min..=max` in `states` (positions missing from the map count as
/// `<not read>`).
fn box_histogram(states: &HashMap<BlockPos, String>, min: BlockPos, max: BlockPos) -> String {
    let missing = "<not read>".to_owned();
    let cells: Vec<&String> = cuboid(min, max)
        .iter()
        .map(|pos| states.get(pos).unwrap_or(&missing))
        .collect();
    histogram(cells)
}

/// The block name of a state (`wheat` of `wheat[age=3]`).
fn block_of(state: &str) -> &str {
    state.split('[').next().unwrap_or(state)
}

/// The value of property `name` in a state (`3` for `age` of `wheat[age=3]`).
fn prop<'a>(state: &'a str, name: &str) -> Option<&'a str> {
    let inner = state.split_once('[')?.1.strip_suffix(']')?;
    inner
        .split(',')
        .find_map(|kv| kv.strip_prefix(name)?.strip_prefix('='))
}

/// The state without property `name` (`cave_vines[age=4]` of `cave_vines[age=4,berries=true]`).
fn without_prop(state: &str, name: &str) -> String {
    let Some((block, rest)) = state.split_once('[') else {
        return state.to_owned();
    };
    let inner = rest.strip_suffix(']').unwrap_or(rest);
    let kept: Vec<&str> = inner
        .split(',')
        .filter(|kv| kv.split('=').next() != Some(name))
        .collect();
    if kept.is_empty() {
        block.to_owned()
    } else {
        format!("{block}[{}]", kept.join(","))
    }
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

/// Joins Alpha (frozen), waits for its chunks and sets the time and drop rules every growth
/// script shares: `advance_time false` at noon (6000), no block drops (no item entities).
async fn start(server: &TickServer) -> Result<TickScript<'_>> {
    let mut s = TickScript::start(server, &["Alpha"]).await?;
    s.settle_chunks(CHUNK_QUIET).await?;
    build(
        &mut s,
        &[
            "gamerule advance_time false".to_owned(),
            "time set 6000".to_owned(),
            "gamerule block_drops false".to_owned(),
        ],
    )
    .await?;
    Ok(s)
}

/// Lets the light catch up with a build (design D5: one light pass behind): a second of frozen
/// ticks, then two game ticks, not reported.
async fn settle_light(s: &mut TickScript<'_>) -> Result<()> {
    s.wait(Duration::from_secs(1)).await?;
    s.run_ticks(&format!("{RAW}light"), 2).await?;
    Ok(())
}

/// The longest `tick step` of a bulk run. A piece has no time limit of its own: it fails only
/// when the game time stands still for `tick_cases::RUN_TICKS_STANDSTILL`, so a slow server
/// (Plank's unoptimised test build at speed 4096 under rain runs well below 20 ticks per
/// second) still finishes. Each piece's block changes are collected as it ends.
const BULK_PIECE: u32 = 100;

/// Runs `n` game ticks at `random_tick_speed` `speed` (then back to 0) in pieces of at most
/// [`BULK_PIECE`], as records left out of the report; returns the block changes Alpha saw.
async fn bulk(
    s: &mut TickScript<'_>,
    label: &str,
    speed: u32,
    n: u32,
) -> Result<Vec<(BlockPos, String)>> {
    cmd(s, &format!("gamerule random_tick_speed {speed}")).await?;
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
        "{:?} {label}: {n} ticks at speed {speed} in {:.1} s",
        s.kind(),
        t0.elapsed().as_secs_f64()
    );
    cmd(s, "gamerule random_tick_speed 0").await?;
    Ok(changes)
}

/// The script's report without the bulk records; Alpha quits.
async fn finish(s: TickScript<'_>) -> Result<Report> {
    let mut report = s.report();
    report.rows.retain(|(label, _)| !label.starts_with(RAW));
    s.finish().await?;
    Ok(report)
}

/// The changes of `changes` at `pos`, as their states joined by `, ` (`-` when none).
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

/// The states of the changes of `changes` at `pos`, in order.
fn changes_of(changes: &[(BlockPos, String)], pos: BlockPos) -> Vec<String> {
    changes
        .iter()
        .filter(|(at, _)| *at == pos)
        .map(|(_, s)| s.clone())
        .collect()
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

/// The saved delays of the `block_ticks` entries at `positions` (the first entry of each).
fn tick_delays(
    records: &BTreeMap<ChunkPos, ChunkRecord>,
    positions: &[BlockPos],
) -> HashMap<BlockPos, i32> {
    let mut delays = HashMap::new();
    for tick in saved_tick_entries(records, "block_ticks") {
        if positions.contains(&tick.pos) {
            delays.entry(tick.pos).or_insert(tick.delay);
        }
    }
    delays
}

/// The biome names of the saved sections of `records` (each section's biome palette).
fn saved_biomes(records: &BTreeMap<ChunkPos, ChunkRecord>) -> String {
    let mut names = BTreeSet::new();
    for root in records.values().filter_map(ChunkRecord::nbt) {
        for section in root
            .list("sections")
            .unwrap_or_default()
            .iter()
            .filter_map(Tag::as_compound)
        {
            for entry in section
                .compound("biomes")
                .and_then(|b| b.list("palette"))
                .unwrap_or_default()
            {
                if let Some(name) = entry.as_str() {
                    names.insert(name.trim_start_matches("minecraft:").to_owned());
                }
            }
        }
    }
    names.into_iter().collect::<Vec<_>>().join(", ")
}

// =============================================================================================
// Statistics
// =============================================================================================

/// `P(X = k)` for `k < cap` and `P(X ≥ cap)` last, for `X ~ Binomial(n, q)`.
fn capped_binomial(n: u64, q: f64, cap: usize) -> Vec<f64> {
    let mut probs = Vec::with_capacity(cap + 1);
    let mut pk = ((1.0 - q).ln() * n as f64).exp();
    let mut total = 0.0;
    for k in 0..cap {
        probs.push(pk);
        total += pk;
        pk *= (n as f64 - k as f64) / (k as f64 + 1.0) * q / (1.0 - q);
    }
    probs.push((1.0 - total).max(0.0));
    probs
}

/// The mean and variance of a distribution over 0, 1, 2, …
fn mean_var(probs: &[f64]) -> (f64, f64) {
    let mean: f64 = probs.iter().enumerate().map(|(k, p)| k as f64 * p).sum();
    let var: f64 = probs
        .iter()
        .enumerate()
        .map(|(k, p)| (k as f64 - mean).powi(2) * p)
        .sum();
    (mean, var)
}

/// Whether `observed` lies within `sigmas` standard deviations of `mean` (`var` the variance),
/// with a line describing it.
fn within(label: &str, observed: f64, mean: f64, var: f64, sigmas: f64) -> (bool, String) {
    let sigma = var.sqrt();
    let z = if sigma > 0.0 {
        (observed - mean) / sigma
    } else if (observed - mean).abs() < 1e-9 {
        0.0
    } else {
        f64::INFINITY
    };
    (
        z.abs() <= sigmas,
        format!("{label}: {observed} vs {mean:.1} ± {sigma:.1} (z = {z:+.2}, limit {sigmas}σ)"),
    )
}

/// The sum over `k` blocks of `min(cap, Binomial(n, q))` against its expectation.
fn capped_sum_within(
    label: &str,
    total: u64,
    k: usize,
    n: u64,
    q: f64,
    cap: usize,
) -> (bool, String) {
    let (mean, var) = mean_var(&capped_binomial(n, q, cap));
    within(label, total as f64, k as f64 * mean, k as f64 * var, 4.0)
}

// =============================================================================================
// growth_exact
// =============================================================================================

/// A survival scene: built strictly, then one action, then steps (all rows compared).
struct Scene {
    name: &'static str,
    build: &'static [&'static str],
    action: &'static str,
    steps: u32,
}

/// The survival scenes (`random_tick_speed` 0; every change comes from a shape update or the
/// scheduled tick it asks for).
const SURVIVAL: &[Scene] = &[
    Scene {
        // A crop in the dark pops at a shape update (light is checked at placement and on
        // shape updates only, design D11).
        name: "wheat in the dark",
        build: &[
            "fill -20 -61 -20 -18 -58 -18 minecraft:stone strict",
            "setblock -19 -61 -19 minecraft:farmland strict",
            "setblock -19 -60 -19 minecraft:wheat strict",
            "setblock -19 -59 -19 minecraft:air strict",
        ],
        action: "setblock -18 -60 -19 minecraft:cobblestone",
        steps: 1,
    },
    Scene {
        name: "wheat lit by glowstone",
        build: &[
            "fill -16 -61 -20 -14 -58 -18 minecraft:stone strict",
            "setblock -15 -61 -19 minecraft:farmland strict",
            "setblock -15 -60 -19 minecraft:wheat strict",
            "setblock -15 -59 -19 minecraft:air strict",
            "setblock -16 -60 -19 minecraft:glowstone strict",
        ],
        action: "setblock -14 -60 -19 minecraft:cobblestone",
        steps: 1,
    },
    Scene {
        name: "sugar cane losing its sand",
        build: &[
            "setblock -10 -61 -20 minecraft:sand strict",
            "setblock -9 -61 -20 minecraft:water strict",
            "fill -10 -60 -20 -10 -58 -20 minecraft:sugar_cane strict",
        ],
        action: "setblock -10 -61 -20 minecraft:stone",
        steps: 4,
    },
    Scene {
        name: "cactus beside a block",
        build: &[
            "setblock -6 -61 -20 minecraft:sand strict",
            "setblock -6 -60 -20 minecraft:cactus strict",
        ],
        action: "setblock -5 -60 -20 minecraft:stone",
        steps: 2,
    },
    Scene {
        name: "bamboo losing its ground",
        build: &["fill -2 -60 -20 -2 -58 -20 minecraft:bamboo strict"],
        action: "setblock -2 -61 -20 minecraft:stone",
        steps: 4,
    },
    Scene {
        name: "twisting vines losing their ground",
        build: &[
            "setblock 2 -60 -20 minecraft:twisting_vines_plant strict",
            "setblock 2 -59 -20 minecraft:twisting_vines strict",
        ],
        action: "setblock 2 -61 -20 minecraft:air",
        steps: 3,
    },
    Scene {
        name: "weeping vines losing their ceiling",
        build: &[
            "setblock 6 -57 -20 minecraft:stone strict",
            "setblock 6 -58 -20 minecraft:weeping_vines_plant strict",
            "setblock 6 -59 -20 minecraft:weeping_vines strict",
        ],
        action: "setblock 6 -57 -20 minecraft:air",
        steps: 3,
    },
    Scene {
        name: "cave vines losing their ceiling",
        build: &[
            "setblock 10 -57 -20 minecraft:stone strict",
            "setblock 10 -58 -20 minecraft:cave_vines_plant strict",
            "setblock 10 -59 -20 minecraft:cave_vines strict",
        ],
        action: "setblock 10 -57 -20 minecraft:air",
        steps: 3,
    },
    Scene {
        name: "sweet berry bush on stone",
        build: &["setblock 14 -60 -20 minecraft:sweet_berry_bush strict"],
        action: "setblock 14 -61 -20 minecraft:stone",
        steps: 1,
    },
    Scene {
        name: "attached stem losing its melon",
        build: &[
            "setblock -20 -61 -14 minecraft:farmland strict",
            "setblock -20 -60 -14 minecraft:attached_melon_stem[facing=east] strict",
            "setblock -19 -60 -14 minecraft:melon strict",
        ],
        action: "setblock -19 -60 -14 minecraft:air",
        steps: 1,
    },
    Scene {
        name: "nether wart losing its soul sand",
        build: &[
            "setblock -16 -61 -14 minecraft:soul_sand strict",
            "setblock -16 -60 -14 minecraft:nether_wart strict",
        ],
        action: "setblock -16 -61 -14 minecraft:stone",
        steps: 1,
    },
    Scene {
        name: "cocoa losing its log",
        build: &[
            "setblock -12 -60 -14 minecraft:jungle_log strict",
            "setblock -11 -60 -14 minecraft:cocoa[facing=west] strict",
        ],
        action: "setblock -12 -60 -14 minecraft:air",
        steps: 1,
    },
    Scene {
        name: "chorus losing its end stone",
        build: &[
            "setblock -8 -61 -14 minecraft:end_stone strict",
            "setblock -8 -60 -14 minecraft:chorus_plant[up=true,down=true] strict",
            "setblock -8 -59 -14 minecraft:chorus_flower strict",
        ],
        action: "setblock -8 -61 -14 minecraft:stone",
        steps: 3,
    },
    Scene {
        name: "mushroom in daylight",
        build: &["setblock -4 -60 -14 minecraft:brown_mushroom strict"],
        action: "setblock -3 -60 -14 minecraft:stone",
        steps: 1,
    },
    Scene {
        name: "mushroom on podzol",
        build: &[
            "setblock 4 -61 -14 minecraft:podzol strict",
            "setblock 4 -60 -14 minecraft:brown_mushroom strict",
        ],
        action: "setblock 5 -60 -14 minecraft:stone",
        steps: 1,
    },
    Scene {
        name: "snow layer on ice",
        build: &["setblock 8 -60 -14 minecraft:snow strict"],
        action: "setblock 8 -61 -14 minecraft:ice",
        steps: 1,
    },
    Scene {
        name: "farmland under stone",
        build: &["setblock 12 -61 -14 minecraft:farmland strict"],
        action: "setblock 12 -60 -14 minecraft:stone",
        steps: 2,
    },
    Scene {
        name: "dirt path under stone",
        build: &["setblock 14 -61 -14 minecraft:dirt_path strict"],
        action: "setblock 14 -60 -14 minecraft:stone",
        steps: 2,
    },
];

/// The saplings (under glass, so the tree cannot grow on Paper either), cane bases and cactus
/// bases of the invisible-writes scene.
fn invisible_saplings() -> Vec<BlockPos> {
    (-20..=-13).map(|x| p(x, -60, 10)).collect()
}

fn invisible_canes() -> Vec<BlockPos> {
    (-8..=-1).map(|x| p(x, -60, 10)).collect()
}

fn invisible_cacti() -> Vec<BlockPos> {
    [4, 6, 8, 10].map(|x| p(x, -60, 10)).to_vec()
}

fn invisible_build() -> Vec<String> {
    let mut c = vec![
        "fill -20 -60 10 -13 -60 10 minecraft:oak_sapling strict".to_owned(),
        "fill -20 -59 10 -13 -59 10 minecraft:glass strict".to_owned(),
        "fill -8 -61 10 -1 -61 10 minecraft:sand strict".to_owned(),
        "fill -8 -61 11 -1 -61 11 minecraft:water strict".to_owned(),
        "fill -8 -60 10 -1 -60 10 minecraft:sugar_cane strict".to_owned(),
    ];
    for pos in invisible_cacti() {
        c.push(format!("{} strict", set(p(pos.x, -61, pos.z), "sand")));
        c.push(format!("{} strict", set(pos, "cactus")));
    }
    c
}

/// Whether every cactus column at `bases` is at most 3 high, with nothing but one cactus
/// flower (or air) on top.
fn cactus_ok(states: &HashMap<BlockPos, String>, bases: &[BlockPos]) -> bool {
    bases.iter().all(|base| {
        let column: Vec<&str> = (0..6)
            .map(|dy| {
                states
                    .get(&p(base.x, base.y + dy, base.z))
                    .map_or("?", |s| block_of(s))
            })
            .collect();
        let height = column.iter().take_while(|b| **b == "cactus").count();
        let rest = &column[height..];
        (1..=3).contains(&height)
            && match rest.first() {
                Some(&"cactus_flower") => rest[1..].iter().all(|b| *b == "air"),
                _ => rest.iter().all(|b| *b == "air"),
            }
    })
}

/// A block whose random-delay ticks the windows phase follows.
struct Watch {
    name: &'static str,
    pos: BlockPos,
    /// The allowed delay windows, inclusive.
    windows: &'static [(i32, i32)],
    stage: u32,
    done: bool,
    /// The changes seen at `pos` since its last event (or its placement).
    seen: Vec<String>,
}

/// Which of `windows` holds `delay`.
fn window(windows: &[(i32, i32)], delay: Option<i32>) -> String {
    match delay {
        None => "no tick".to_owned(),
        Some(t) => windows
            .iter()
            .find(|(lo, hi)| (*lo..=*hi).contains(&t))
            .map_or_else(
                || format!("outside the windows: {t}"),
                |(lo, hi)| format!("{lo}..{hi}"),
            ),
    }
}

/// Frosted ice (`onPlace` 60..120; its tick 20..40, design D17 and D2) and dry corals (60..99,
/// D19): each server's saved delays are classified by window, then the script runs to one step
/// before the earliest saved delay, checks nothing changed, steps once and records the change.
async fn windows_phase(s: &mut TickScript<'_>) -> Result<()> {
    const FROSTED: &[(i32, i32)] = &[(60, 120), (20, 40)];
    const CORAL: &[(i32, i32)] = &[(60, 99)];
    build(
        s,
        &[
            set(p(-20, -61, 20), "frosted_ice"),
            set(p(-16, -60, 20), "tube_coral_block"),
            set(p(-15, -60, 20), "stone"),
            set(p(-12, -60, 20), "tube_coral_fan[waterlogged=false]"),
            set(p(-8, -60, 20), "tube_coral[waterlogged=false]"),
        ],
    )
    .await?;
    let mut watches = vec![
        Watch {
            name: "frosted ice",
            pos: p(-20, -61, 20),
            windows: FROSTED,
            stage: 1,
            done: false,
            seen: Vec::new(),
        },
        Watch {
            name: "coral block",
            pos: p(-16, -60, 20),
            windows: CORAL,
            stage: 1,
            done: false,
            seen: Vec::new(),
        },
        Watch {
            name: "coral fan",
            pos: p(-12, -60, 20),
            windows: CORAL,
            stage: 1,
            done: false,
            seen: Vec::new(),
        },
        Watch {
            name: "coral plant",
            pos: p(-8, -60, 20),
            windows: CORAL,
            stage: 1,
            done: false,
            seen: Vec::new(),
        },
    ];
    let positions: Vec<BlockPos> = watches.iter().map(|w| w.pos).collect();
    let chunks = chunks_of(&positions);
    let records = s.saved(&chunks).await?;
    let mut delays = tick_delays(&records, &positions);
    for w in &mut watches {
        let delay = delays.get(&w.pos).copied();
        s.put(
            format!("window: {} delay 1", w.name),
            window(w.windows, delay),
        );
        if delay.is_none() {
            w.done = true;
            let state = saved_states(&records, &[w.pos])[&w.pos].clone();
            s.put(
                format!("window: {}: no tick after placement", w.name),
                state,
            );
        }
    }
    for _ in 0..16 {
        let Some(next) = watches
            .iter()
            .filter(|w| !w.done)
            .filter_map(|w| delays.get(&w.pos).copied())
            .min()
        else {
            break;
        };
        let next = next.max(1);
        let due: Vec<usize> = (0..watches.len())
            .filter(|&i| {
                !watches[i].done
                    && delays
                        .get(&watches[i].pos)
                        .is_some_and(|t| (*t).max(1) == next)
            })
            .collect();
        if next > 1 {
            let wait = s
                .run_ticks(&format!("{RAW}window wait"), u32::try_from(next - 1)?)
                .await?
                .clone();
            let changes = s.changes(&wait, "Alpha");
            for w in watches.iter_mut().filter(|w| !w.done) {
                w.seen.extend(changes_of(&changes, w.pos));
            }
        }
        let step = s.step(&format!("{RAW}window step")).await?.clone();
        let changes = s.changes(&step, "Alpha");
        for (i, w) in watches.iter_mut().enumerate().filter(|(_, w)| !w.done) {
            if due.contains(&i) {
                let before = if w.seen.is_empty() {
                    "-".to_owned()
                } else {
                    w.seen.join(", ")
                };
                s.put(
                    format!(
                        "window: {} stage {}: changes before its delay",
                        w.name, w.stage
                    ),
                    before,
                );
                s.put(
                    format!("window: {} stage {}: changes at its delay", w.name, w.stage),
                    changes_at(&changes, w.pos),
                );
                w.seen.clear();
            } else {
                w.seen.extend(changes_of(&changes, w.pos));
            }
        }
        let records = s.saved(&chunks).await?;
        delays = tick_delays(&records, &positions);
        let states = saved_states(&records, &positions);
        for &i in &due {
            let w = &mut watches[i];
            w.stage += 1;
            if let Some(&t) = delays.get(&w.pos) {
                s.put(
                    format!("window: {} delay {}", w.name, w.stage),
                    window(w.windows, Some(t)),
                );
            } else {
                w.done = true;
                s.put(
                    format!("window: {}: no tick after stage {}", w.name, w.stage - 1),
                    states[&w.pos].clone(),
                );
            }
        }
    }
    for w in watches.iter().filter(|w| !w.done) {
        s.put(
            format!("window: {} still pending", w.name),
            w.stage.to_string(),
        );
    }
    Ok(())
}

/// Sapling stages, cane and cactus ages are written without a packet (design D12, D13): at
/// `random_tick_speed` 4096 for 160 ticks nothing is sent at a sapling, a cane base or a
/// cactus base, every cane column reaches 3 blocks with each new block sent once, and the save
/// holds stage 1 saplings and cane of age 0.
async fn invisible_phase(s: &mut TickScript<'_>) -> Result<()> {
    let saplings = invisible_saplings();
    let canes = invisible_canes();
    let cacti = invisible_cacti();
    let changes = bulk(s, "invisible writes", 4096, 160).await?;
    s.put(
        "invisible: changes sent at the saplings",
        changes_among(&changes, &saplings),
    );
    s.put(
        "invisible: changes sent at the cane bases",
        changes_among(&changes, &canes),
    );
    s.put(
        "invisible: changes sent at the cactus bases",
        changes_among(&changes, &cacti),
    );
    let above: Vec<BlockPos> = canes
        .iter()
        .flat_map(|c| [p(c.x, c.y + 1, c.z), p(c.x, c.y + 2, c.z)])
        .collect();
    let new_cane: Vec<&(BlockPos, String)> = changes
        .iter()
        .filter(|(at, state)| above.contains(at) && block_of(state) == "sugar_cane")
        .collect();
    let distinct: HashSet<BlockPos> = new_cane.iter().map(|(at, _)| *at).collect();
    s.put(
        "invisible: new cane blocks sent (changes, positions)",
        format!("{}, {}", new_cane.len(), distinct.len()),
    );

    let mut positions: Vec<BlockPos> = saplings.clone();
    for base in canes.iter().chain(&cacti) {
        positions.extend((0..6).map(|dy| p(base.x, base.y + dy, base.z)));
    }
    let states = s.saved_states(&positions).await?;
    s.put(
        "invisible: saved saplings",
        histogram(saplings.iter().map(|pos| &states[pos])),
    );
    let cane_column: Vec<BlockPos> = canes
        .iter()
        .flat_map(|c| (0..4).map(move |dy| p(c.x, c.y + dy, c.z)))
        .collect();
    s.put(
        "invisible: saved cane columns",
        histogram(cane_column.iter().map(|pos| &states[pos])),
    );
    s.put(
        format!("{CHECK}invisible: cactus columns at most 3 high, a flower only on top"),
        cactus_ok(&states, &cacti).to_string(),
    );
    Ok(())
}

fn exact(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(exact_script(server))
}

async fn exact_script(server: &TickServer) -> Result<Report> {
    let mut s = start(server).await?;
    let mut commands: Vec<String> = SURVIVAL
        .iter()
        .flat_map(|scene| scene.build.iter().map(|c| (*c).to_owned()))
        .collect();
    commands.extend(invisible_build());
    build(&mut s, &commands).await?;
    settle_light(&mut s).await?;

    for scene in SURVIVAL {
        let answer = s
            .command_step(&format!("{}: action", scene.name), scene.action)
            .await?;
        println!("{:?} `{}`: {}", s.kind(), scene.action, answer.trim());
        s.steps(scene.name, scene.steps).await?;
    }
    invisible_phase(&mut s).await?;
    windows_phase(&mut s).await?;
    finish(s).await
}

/// Survival and farmland, invisible writes and the random-delay windows (see the module
/// documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn growth_exact() {
    let setup = TickSetup::default().with_distances(4, 2);
    differential("growth_exact", &setup, exact);
}

// =============================================================================================
// growth_converged
// =============================================================================================

/// The crop rows of the hydrated field (x -28..-21), with their z.
const CROP_ROWS: [(&str, i32); 6] = [
    ("wheat", -29),
    ("carrots", -28),
    ("potatoes", -27),
    ("beetroots", -26),
    ("torchflower_crop", -24),
    ("pitcher_crop", -23),
];

/// The stems of the stem row (z -14) and their fruits.
const STEMS: [(i32, &str, &str); 4] = [
    (-29, "melon_stem", "melon"),
    (-26, "pumpkin_stem", "pumpkin"),
    (-23, "melon_stem", "melon"),
    (-20, "pumpkin_stem", "pumpkin"),
];

const CACTI: [i32; 4] = [-28, -26, -24, -22];
const BAMBOO: [i32; 3] = [-28, -24, -20];
const VINE_BOX: (BlockPos, BlockPos) = (p(21, -60, -26), p(29, -55, -18));
const CHORUS_BOX: (BlockPos, BlockPos) = (p(17, -61, 17), p(31, -36, 31));
const SAPLING_BOX: (BlockPos, BlockPos) = (p(-13, -60, 35), p(-3, -45, 45));
const EYEBLOSSOMS: [BlockPos; 5] = [
    p(20, -60, 10),
    p(22, -60, 10),
    p(24, -60, 10),
    p(26, -60, 10),
    p(28, -60, 10),
];
const EGGS: [BlockPos; 4] = [p(18, -60, 4), p(20, -60, 4), p(22, -60, 4), p(24, -60, 4)];

/// Single positions of the converged world with their row names.
const SINGLES: &[(&str, BlockPos)] = &[
    ("grass: dirt under a snow layer", p(12, -61, -12)),
    ("grass: the snow layer on it", p(12, -60, -12)),
    ("grass: dirt under water", p(14, -61, -12)),
    ("grass: dirt under stone", p(17, -61, -12)),
    ("decay: grass under stone", p(8, -61, -7)),
    ("decay: grass under water", p(10, -61, -7)),
    ("decay: grass under a bottom slab", p(13, -61, -7)),
    ("decay: grass under a top slab", p(15, -61, -7)),
    ("decay: grass under glass", p(17, -61, -7)),
    ("decay: grass under two snow layers", p(19, -61, -7)),
    ("decay: grass under one snow layer", p(21, -61, -7)),
    ("decay: mycelium under stone", p(23, -61, -7)),
    ("decay: crimson nylium under stone", p(25, -61, -7)),
    ("farmland: dry, alone", p(-13, -61, -12)),
    ("farmland: moist, alone", p(-11, -61, -12)),
    ("farmland: dry, under wheat", p(-9, -61, -12)),
    ("farmland: the wheat on it", p(-9, -60, -12)),
    ("farmland: dry, near water", p(-6, -61, -18)),
    ("melt: ice in the dark", p(-6, -61, 27)),
];

fn converged_build() -> Vec<String> {
    let mut c = Vec::new();
    // Crops on hydrated farmland (water rows at z -30 and -25; z -20 is out of their reach).
    c.push(fill(
        p(-30, -61, -30),
        p(-19, -61, -20),
        "farmland[moisture=7]",
    ));
    c.push(fill(p(-30, -61, -30), p(-19, -61, -30), "water"));
    c.push(fill(p(-30, -61, -25), p(-19, -61, -25), "water"));
    for (crop, z) in CROP_ROWS {
        c.push(fill(p(-28, -60, z), p(-21, -60, z), crop));
    }
    // Stems on a hydrated row with grass on both sides.
    c.push(fill(p(-30, -61, -17), p(-19, -61, -17), "water"));
    c.push(fill(
        p(-30, -61, -14),
        p(-19, -61, -14),
        "farmland[moisture=7]",
    ));
    for (x, stem, _) in STEMS {
        c.push(set(p(x, -60, -14), stem));
    }
    // Nether wart, sweet berries, cocoa.
    c.push(fill(p(-28, -61, -9), p(-21, -61, -9), "soul_sand"));
    c.push(fill(p(-28, -60, -9), p(-21, -60, -9), "nether_wart"));
    c.push(fill(p(-28, -60, -6), p(-21, -60, -6), "sweet_berry_bush"));
    for x in [-27, -23] {
        c.push(set(p(x, -60, -3), "jungle_log"));
        c.push(set(p(x - 1, -60, -3), "cocoa[facing=east]"));
        c.push(set(p(x + 1, -60, -3), "cocoa[facing=west]"));
    }
    // Sugar cane on two sand rows by a water row, cactus, bamboo.
    c.push(fill(p(-28, -61, 6), p(-21, -61, 6), "sand"));
    c.push(fill(p(-28, -61, 7), p(-21, -61, 7), "water"));
    c.push(fill(p(-28, -61, 8), p(-21, -61, 8), "sand"));
    c.push(fill(p(-28, -60, 6), p(-21, -60, 6), "sugar_cane"));
    c.push(fill(p(-28, -60, 8), p(-21, -60, 8), "sugar_cane"));
    for x in CACTI {
        c.push(set(p(x, -61, 11), "sand"));
        c.push(set(p(x, -60, 11), "cactus"));
    }
    for x in BAMBOO {
        c.push(set(p(x, -60, 15), "bamboo_sapling"));
    }
    // Growing plants up to a glass ceiling or down to the ground; kelp in a glass tube.
    for x in [18, 20] {
        c.push(set(p(x, -55, -28), "glass"));
        c.push(set(p(x, -60, -28), "twisting_vines"));
    }
    for (x, block) in [
        (22, "weeping_vines"),
        (24, "weeping_vines"),
        (26, "cave_vines"),
        (28, "cave_vines"),
    ] {
        c.push(set(p(x, -55, -28), "glass"));
        c.push(set(p(x, -56, -28), block));
    }
    c.push(fill(p(17, -60, -23), p(19, -55, -21), "glass"));
    c.push(fill(p(18, -60, -22), p(18, -56, -22), "water"));
    c.push(set(p(18, -60, -22), "kelp"));
    // A vine on a stone pillar.
    c.push(fill(p(25, -60, -22), p(25, -56, -22), "stone"));
    c.push(set(p(25, -57, -21), "vine[north=true]"));
    // Chorus on end stone.
    c.push(set(p(24, -61, 24), "end_stone"));
    c.push(set(p(24, -60, 24), "chorus_flower"));
    // Mushrooms on 5 × 5 podzol patches, three each.
    c.push(fill(p(8, -61, 22), p(12, -61, 26), "podzol"));
    c.push(fill(p(8, -61, 32), p(12, -61, 36), "podzol"));
    for (x, z) in [(9, 23), (11, 23), (10, 25)] {
        c.push(set(p(x, -60, z), "brown_mushroom"));
        c.push(set(p(x, -60, z + 10), "red_mushroom"));
    }
    // Grass cover and decay.
    c.push(fill(p(8, -61, -12), p(10, -61, -10), "dirt"));
    c.push(set(p(12, -61, -12), "dirt"));
    c.push(set(p(12, -60, -12), "snow"));
    c.push(set(p(14, -61, -12), "dirt"));
    c.push(fill(p(13, -60, -13), p(15, -60, -11), "glass"));
    c.push(set(p(14, -60, -12), "water"));
    c.push(set(p(17, -61, -12), "dirt"));
    c.push(set(p(17, -60, -12), "stone"));
    c.push(set(p(8, -60, -7), "stone"));
    c.push(fill(p(9, -60, -8), p(11, -60, -6), "glass"));
    c.push(set(p(10, -60, -7), "water"));
    c.push(set(p(13, -60, -7), "smooth_stone_slab[type=bottom]"));
    c.push(set(p(15, -60, -7), "smooth_stone_slab[type=top]"));
    c.push(set(p(17, -60, -7), "glass"));
    c.push(set(p(19, -60, -7), "snow[layers=2]"));
    c.push(set(p(21, -60, -7), "snow"));
    c.push(set(p(23, -61, -7), "mycelium"));
    c.push(set(p(23, -60, -7), "stone"));
    c.push(set(p(25, -61, -7), "crimson_nylium"));
    c.push(set(p(25, -60, -7), "stone"));
    // Mycelium spreading over dirt inside a stone ring grass cannot reach across.
    c.push(fill(p(18, -61, -5), p(24, -61, 1), "stone"));
    c.push(fill(p(20, -61, -3), p(22, -61, -1), "dirt"));
    c.push(set(p(21, -61, -2), "mycelium"));
    // Leaves: four decaying, two persistent, one beside a log (placed after it).
    for x in [8, 10, 12, 14] {
        c.push(set(p(x, -57, 8), "oak_leaves"));
    }
    c.push(set(p(8, -57, 11), "oak_leaves[persistent=true]"));
    c.push(set(p(10, -57, 11), "oak_leaves[persistent=true]"));
    c.push(set(p(14, -57, 11), "oak_leaves"));
    c.push(set(p(13, -57, 11), "oak_log"));
    // Ice and snow at distances 1..5 from glowstone, and ice in the dark.
    c.push(set(p(-14, -61, 20), "glowstone"));
    c.push(fill(p(-13, -61, 20), p(-9, -61, 20), "ice"));
    c.push(set(p(-14, -60, 24), "glowstone"));
    c.push(fill(p(-13, -60, 24), p(-9, -60, 24), "snow"));
    c.push(set(p(-6, -61, 27), "ice"));
    // Farmland without water, with a crop, and near water.
    c.push(set(p(-13, -61, -12), "farmland[moisture=0]"));
    c.push(set(p(-11, -61, -12), "farmland[moisture=7]"));
    c.push(set(p(-9, -61, -12), "farmland[moisture=0]"));
    c.push(set(p(-9, -60, -12), "wheat"));
    c.push(set(p(-6, -61, -20), "water"));
    c.push(set(p(-6, -61, -18), "farmland[moisture=0]"));
    // An oak sapling in the open (Paper grows the tree).
    c.push(set(p(-8, -60, 40), "oak_sapling"));
    // Closed eyeblossoms and a potted one (closed by day).
    for pos in &EYEBLOSSOMS[..4] {
        c.push(set(*pos, "closed_eyeblossom"));
    }
    c.push(set(EYEBLOSSOMS[4], "potted_closed_eyeblossom"));
    // Sand for the turtle eggs placed at night.
    c.push(fill(p(18, -61, 4), p(24, -61, 4), "sand"));
    c
}

/// Every position the converged rows read.
fn converged_positions() -> Vec<BlockPos> {
    let mut v = Vec::new();
    v.extend(cuboid(p(-30, -61, -30), p(-19, -59, -20)));
    v.extend(cuboid(p(-31, -61, -16), p(-18, -60, -12)));
    v.extend(cuboid(p(-29, -60, -9), p(-21, -60, -3)));
    v.extend(cuboid(p(-28, -60, 6), p(-21, -57, 8)));
    for x in CACTI {
        v.extend((0..6).map(|dy| p(x, -60 + dy, 11)));
    }
    for x in BAMBOO {
        v.extend((0..20).map(|dy| p(x, -60 + dy, 15)));
    }
    v.extend(cuboid(p(18, -60, -28), p(28, -55, -28)));
    v.extend(cuboid(p(18, -60, -22), p(18, -55, -22)));
    v.extend(cuboid(VINE_BOX.0, VINE_BOX.1));
    v.extend(cuboid(CHORUS_BOX.0, CHORUS_BOX.1));
    v.extend(cuboid(p(8, -60, 22), p(12, -60, 26)));
    v.extend(cuboid(p(8, -60, 32), p(12, -60, 36)));
    v.extend(cuboid(p(8, -61, -12), p(10, -61, -10)));
    v.extend(cuboid(p(20, -61, -3), p(22, -61, -1)));
    v.extend(cuboid(p(7, -57, 7), p(15, -57, 12)));
    v.extend(cuboid(p(-13, -61, 20), p(-9, -61, 20)));
    v.extend(cuboid(p(-13, -60, 24), p(-9, -60, 24)));
    v.extend(cuboid(SAPLING_BOX.0, SAPLING_BOX.1));
    v.extend(EYEBLOSSOMS);
    v.extend(EGGS);
    v.extend(SINGLES.iter().map(|(_, pos)| *pos));
    let unique: HashSet<BlockPos> = v.into_iter().collect();
    unique.into_iter().collect()
}

/// Whether every stem is attached to a fruit beside it, facing it.
fn stems_ok(states: &HashMap<BlockPos, String>) -> bool {
    STEMS.iter().all(|(x, stem, fruit)| {
        let pos = p(*x, -60, -14);
        let state = &states[&pos];
        if block_of(state) != format!("attached_{stem}") {
            return false;
        }
        let target = match prop(state, "facing") {
            Some("north") => p(pos.x, pos.y, pos.z - 1),
            Some("south") => p(pos.x, pos.y, pos.z + 1),
            Some("west") => p(pos.x - 1, pos.y, pos.z),
            Some("east") => p(pos.x + 1, pos.y, pos.z),
            _ => return false,
        };
        states.get(&target).is_some_and(|s| s.as_str() == *fruit)
    })
}

/// The bamboo columns: whether each is 12..=16 high with a `stage=1` top, and the distinct
/// top three states (from the top) over the columns.
fn bamboo_rows(states: &HashMap<BlockPos, String>) -> (bool, String) {
    let mut ok = true;
    let mut tops = BTreeSet::new();
    for x in BAMBOO {
        let column: Vec<&String> = (0..20).map(|dy| &states[&p(x, -60 + dy, 15)]).collect();
        let height = column
            .iter()
            .take_while(|s| block_of(s) == "bamboo")
            .count();
        let top_ok = height > 0 && prop(column[height - 1], "stage") == Some("1");
        ok &= (12..=16).contains(&height) && top_ok;
        let top: Vec<&str> = column[..height]
            .iter()
            .rev()
            .take(3)
            .map(|s| s.as_str())
            .collect();
        tops.insert(top.join(" / "));
        println!("bamboo at x {x}: height {height}, top {top:?}");
    }
    (ok, tops.into_iter().collect::<Vec<_>>().join(" ; "))
}

/// Chorus checks over the chorus box: every flower dead (age 5), every plant supported as
/// vanilla's `ChorusPlantBlock.canSurvive` asks, and more than the first two blocks.
fn chorus_rows(states: &HashMap<BlockPos, String>) -> (bool, bool, bool) {
    let block = |pos: BlockPos| states.get(&pos).map_or("air", |s| block_of(s));
    let mut flowers_dead = true;
    let mut plants_ok = true;
    let mut count = 0;
    for pos in cuboid(p(18, -60, 18), p(30, -37, 30)) {
        match block(pos) {
            "chorus_flower" => {
                count += 1;
                flowers_dead &= prop(&states[&pos], "age") == Some("5");
            }
            "chorus_plant" => {
                count += 1;
                let below = block(p(pos.x, pos.y - 1, pos.z));
                let above = block(p(pos.x, pos.y + 1, pos.z));
                let vertical = above != "air" && below != "air";
                let mut supported = below == "chorus_plant" || below == "end_stone";
                for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                    let side = p(pos.x + dx, pos.y, pos.z + dz);
                    if block(side) == "chorus_plant" {
                        if vertical {
                            supported = false;
                            break;
                        }
                        let under = block(p(side.x, side.y - 1, side.z));
                        if under == "chorus_plant" || under == "end_stone" {
                            supported = true;
                        }
                    }
                }
                plants_ok &= supported;
            }
            _ => {}
        }
    }
    println!("chorus: {count} blocks");
    (flowers_dead, plants_ok, count > 2)
}

/// The rows of phase A (after saturation by day).
fn converged_rows(s: &mut TickScript<'_>, states: &HashMap<BlockPos, String>) {
    for (crop, z) in CROP_ROWS {
        s.put(
            format!("crops: {crop}"),
            box_histogram(states, p(-30, -60, z), p(-19, -59, z)),
        );
    }
    s.put(
        "crops: the farmland of the field",
        box_histogram(states, p(-30, -61, -30), p(-19, -61, -20)),
    );
    s.put(
        format!("{CHECK}stems: each attached to a fruit beside it"),
        stems_ok(states).to_string(),
    );
    let fruits: Vec<&String> = cuboid(p(-31, -60, -16), p(-18, -60, -12))
        .iter()
        .map(|pos| &states[pos])
        .filter(|s| s.as_str() == "melon" || s.as_str() == "pumpkin")
        .collect();
    s.put("stems: fruits", histogram(fruits));
    s.put(
        "nether wart",
        box_histogram(states, p(-28, -60, -9), p(-21, -60, -9)),
    );
    s.put(
        "sweet berries",
        box_histogram(states, p(-28, -60, -6), p(-21, -60, -6)),
    );
    s.put(
        "cocoa",
        box_histogram(states, p(-29, -60, -3), p(-21, -60, -3)),
    );
    s.put(
        "sugar cane",
        box_histogram(states, p(-28, -60, 6), p(-21, -57, 8)),
    );
    let bases: Vec<BlockPos> = CACTI.iter().map(|&x| p(x, -60, 11)).collect();
    s.put(
        format!("{CHECK}cactus: columns at most 3 high, a flower only on top"),
        cactus_ok(states, &bases).to_string(),
    );
    let (bamboo_ok, tops) = bamboo_rows(states);
    s.put(
        format!("{CHECK}bamboo: columns 12 to 16 high with a stage 1 top"),
        bamboo_ok.to_string(),
    );
    s.put("bamboo: the top three blocks", tops);
    s.put(
        "twisting vines",
        box_histogram(states, p(18, -60, -28), p(20, -55, -28)),
    );
    s.put(
        "weeping vines",
        box_histogram(states, p(22, -60, -28), p(24, -55, -28)),
    );
    let cave: Vec<String> = cuboid(p(26, -60, -28), p(28, -55, -28))
        .iter()
        .map(|pos| without_prop(&states[pos], "berries"))
        .collect();
    s.put("cave vines (berries left out)", histogram(&cave));
    s.put(
        "kelp",
        box_histogram(states, p(18, -60, -22), p(18, -55, -22)),
    );
    let vines = cuboid(VINE_BOX.0, VINE_BOX.1)
        .iter()
        .filter(|pos| block_of(&states[pos]) == "vine")
        .count();
    println!("vines: {vines} blocks");
    s.put(format!("{CHECK}vines: spread"), (vines > 1).to_string());
    let (dead, supported, grew) = chorus_rows(states);
    s.put(
        format!("{CHECK}chorus: every flower dead"),
        dead.to_string(),
    );
    s.put(
        format!("{CHECK}chorus: every plant supported"),
        supported.to_string(),
    );
    s.put(format!("{CHECK}chorus: grew"), grew.to_string());
    for (name, z0) in [("brown_mushroom", 22), ("red_mushroom", 32)] {
        let count = cuboid(p(8, -60, z0), p(12, -60, z0 + 4))
            .iter()
            .filter(|pos| states[pos] == name)
            .count();
        s.put(format!("mushrooms: {name} on its patch"), count.to_string());
    }
    s.put(
        "grass: a dirt patch",
        box_histogram(states, p(8, -61, -12), p(10, -61, -10)),
    );
    s.put(
        "mycelium: a dirt patch",
        box_histogram(states, p(20, -61, -3), p(22, -61, -1)),
    );
    s.put(
        "leaves",
        box_histogram(states, p(7, -57, 7), p(15, -57, 12)),
    );
    let line = |y: i32, z: i32| -> String {
        (-13..=-9)
            .map(|x| states[&p(x, y, z)].clone())
            .collect::<Vec<_>>()
            .join(", ")
    };
    s.put("melt: ice at distance 1..5 from glowstone", line(-61, 20));
    s.put("melt: snow at distance 1..5 from glowstone", line(-60, 24));
    for (name, pos) in SINGLES {
        s.put(*name, states[pos].clone());
    }
    // The tree's shape is random (oak or fancy oak, unseeded on both servers), so the row
    // checks that a tree grew: a log where the sapling stood, leaves, no sapling left.
    let tree = cuboid(SAPLING_BOX.0, SAPLING_BOX.1);
    let has = |block: &str| {
        tree.iter().any(|pos| {
            states
                .get(pos)
                .is_some_and(|state| block_of(state) == block)
        })
    };
    let trunk = states
        .get(&p(-8, -60, 40))
        .is_some_and(|state| block_of(state) == "oak_log");
    s.put(
        format!("{CHECK}converged: the oak sapling in the open grew into a tree"),
        (trunk && has("oak_leaves") && !has("oak_sapling")).to_string(),
    );
    s.put(
        "day: eyeblossoms",
        histogram(EYEBLOSSOMS.iter().map(|pos| &states[pos])),
    );
}

fn converged(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(converged_script(server))
}

async fn converged_script(server: &TickServer) -> Result<Report> {
    let mut s = start(server).await?;
    build(&mut s, &converged_build()).await?;
    settle_light(&mut s).await?;
    let positions = converged_positions();
    let vine_box = cuboid(VINE_BOX.0, VINE_BOX.1);

    // A0: no vine spreads with `spread_vines` false.
    let before = s.saved_states(&vine_box).await?;
    cmd(&mut s, "gamerule spread_vines false").await?;
    bulk(&mut s, "spread_vines false", 4096, 50).await?;
    cmd(&mut s, "gamerule spread_vines true").await?;
    let after = s.saved_states(&vine_box).await?;
    s.put(
        "vines with spread_vines false",
        histogram(vine_box.iter().map(|pos| &after[pos])),
    );
    s.put(
        format!("{CHECK}vines unchanged with spread_vines false"),
        (before == after).to_string(),
    );

    // A: saturation by day.
    bulk(&mut s, "converge by day", 4096, 400).await?;
    let states = s.saved_states(&positions).await?;
    converged_rows(&mut s, &states);

    // B: night inside the turtle window (21062..21904) and the eyeblossom window: the eggs
    // crack at every random tick; the eyeblossoms open.
    let eggs: Vec<String> = EGGS.iter().map(|pos| set(*pos, "turtle_egg")).collect();
    build(&mut s, &eggs).await?;
    cmd(&mut s, "time set 21500").await?;
    bulk(&mut s, "night", 4096, 100).await?;
    let mut night = EGGS.to_vec();
    night.extend(EYEBLOSSOMS);
    let states = s.saved_states(&night).await?;
    s.put(
        "night: turtle eggs",
        histogram(EGGS.iter().map(|pos| &states[pos])),
    );
    s.put(
        "night: eyeblossoms",
        histogram(EYEBLOSSOMS.iter().map(|pos| &states[pos])),
    );

    // C: past 23401 the eyeblossoms close again.
    cmd(&mut s, "time set 23500").await?;
    bulk(&mut s, "late night", 4096, 100).await?;
    let states = s.saved_states(&EYEBLOSSOMS).await?;
    s.put(
        "late night: eyeblossoms",
        histogram(EYEBLOSSOMS.iter().map(|pos| &states[pos])),
    );
    finish(s).await
}

/// Saturation by day, then night and late night (see the module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn growth_converged() {
    let setup = TickSetup::default().with_distances(4, 2);
    differential("growth_converged", &setup, converged);
}

// =============================================================================================
// growth_statistics
// =============================================================================================

/// The speed and steps of a statistical run (design D3 amended after S5).
const STAT_SPEED: u64 = 1024;
const STAT_STEPS: u64 = 20;
/// The cane run: the top of a column gets `Binomial(80 · 1024, 1/4096)` random ticks (mean
/// 20), so most columns grow once and a few twice.
const CANE_STEPS: u64 = 80;

/// The first water line of the wet field (one every 8 blocks south), as in S5.
const WET_Z0: i32 = -40;

/// The eight wheat rows of the wet field: three per 8-block band between water lines.
fn wet_rows() -> Vec<i32> {
    (0..3)
        .flat_map(|b| [2, 4, 6].map(|k| WET_Z0 + 8 * b + k))
        .take(8)
        .collect()
}

fn wet_wheat() -> Vec<BlockPos> {
    wet_rows()
        .into_iter()
        .flat_map(|z| (-36..=-5).map(move |x| p(x, -60, z)))
        .collect()
}

fn dry_wheat() -> Vec<BlockPos> {
    cuboid(p(8, -60, 8), p(23, -60, 23))
}

/// The cane bases: eight rows of 32 on sand, a water row between each pair.
const CANE_ROWS: [i32; 8] = [30, 32, 34, 36, 38, 40, 42, 44];

fn cane_bases() -> Vec<BlockPos> {
    CANE_ROWS
        .iter()
        .flat_map(|&z| (-16..=15).map(move |x| p(x, -60, z)))
        .collect()
}

fn wheat_build() -> Vec<String> {
    let mut c = vec![fill(
        p(-37, -61, -39),
        p(-4, -61, -17),
        "farmland[moisture=7]",
    )];
    for b in 0..4 {
        let z = WET_Z0 + 8 * b;
        c.push(fill(p(-37, -61, z), p(-4, -61, z), "water"));
    }
    for z in wet_rows() {
        c.push(fill(p(-36, -60, z), p(-5, -60, z), "wheat"));
    }
    c.push(fill(p(7, -61, 7), p(24, -61, 24), "farmland[moisture=0]"));
    c.push(fill(p(7, -60, 7), p(24, -60, 24), "oak_fence_gate"));
    c.push(fill(p(8, -60, 8), p(23, -60, 23), "wheat"));
    c
}

fn cane_build() -> Vec<String> {
    let mut c = Vec::new();
    for pair in CANE_ROWS.chunks(2) {
        c.push(fill(p(-16, -61, pair[0]), p(15, -61, pair[0]), "sand"));
        c.push(fill(
            p(-16, -61, pair[0] + 1),
            p(15, -61, pair[0] + 1),
            "water",
        ));
        c.push(fill(p(-16, -61, pair[1]), p(15, -61, pair[1]), "sand"));
    }
    for z in CANE_ROWS {
        c.push(fill(p(-16, -60, z), p(15, -60, z), "sugar_cane"));
    }
    c
}

/// The ages of `wheat` in `states` (99 for anything else).
fn ages(states: &HashMap<BlockPos, String>, wheat: &[BlockPos]) -> Vec<u64> {
    wheat
        .iter()
        .map(|pos| {
            let state = &states[pos];
            if block_of(state) == "wheat" {
                prop(state, "age")
                    .and_then(|a| a.parse().ok())
                    .unwrap_or(99)
            } else {
                99
            }
        })
        .collect()
}

/// Whether the last change sent for each position of `positions` (or `initial` when none was
/// sent) is its saved state.
fn packets_agree(
    changes: &[(BlockPos, String)],
    states: &HashMap<BlockPos, String>,
    positions: &[BlockPos],
    initial: &str,
) -> bool {
    let mut seen: HashMap<BlockPos, &str> = HashMap::new();
    for (pos, state) in changes {
        seen.insert(*pos, state);
    }
    let mismatches: Vec<String> = positions
        .iter()
        .filter(|pos| seen.get(pos).copied().unwrap_or(initial) != states[pos])
        .map(|pos| {
            format!(
                "{} sent {} saved {}",
                pos_text(*pos),
                seen.get(pos).copied().unwrap_or(initial),
                states[pos]
            )
        })
        .collect();
    if !mismatches.is_empty() {
        println!(
            "packets against the save: {} mismatches, first {:?}",
            mismatches.len(),
            &mismatches[..mismatches.len().min(5)]
        );
    }
    mismatches.is_empty()
}

/// One wheat run: speed 1024 for 20 ticks from age 0, one save, each field's sum against
/// `min(7, Binomial(20 · 1024, p / 4096))` per block.
async fn wheat_run(s: &mut TickScript<'_>, run: u32) -> Result<()> {
    let wet = wet_wheat();
    let dry = dry_wheat();
    let changes = bulk(
        s,
        &format!("wheat run {run}"),
        STAT_SPEED as u32,
        STAT_STEPS as u32,
    )
    .await?;
    let mut positions = wet.clone();
    positions.extend(&dry);
    let states = s.saved_states(&positions).await?;
    let n = STAT_STEPS * STAT_SPEED;
    for (name, field, chance) in [("wet", &wet, 1.0 / 3.0), ("dry", &dry, 1.0 / 13.0)] {
        let field_ages = ages(&states, field);
        let total: u64 = field_ages.iter().sum();
        let (ok, line) = capped_sum_within(
            &format!("{:?} wheat {name} run {run}", s.kind()),
            total,
            field.len(),
            n,
            chance / 4096.0,
            7,
        );
        println!("{line}; ages {}", histogram_of_numbers(&field_ages));
        // Per chunk, so a rate that differs by chunk shows.
        let mut per_chunk: BTreeMap<(i32, i32), (u64, u32)> = BTreeMap::new();
        for (pos, age) in field.iter().zip(&field_ages) {
            let entry = per_chunk.entry((pos.x >> 4, pos.z >> 4)).or_default();
            entry.0 += age;
            entry.1 += 1;
        }
        println!("  per chunk (age sum, wheat): {per_chunk:?}");
        s.put(
            format!("{CHECK}wheat {name} run {run}: the age sum within 4σ of the expectation"),
            ok.to_string(),
        );
    }
    s.put(
        format!("{CHECK}wheat run {run}: the last change sent is the saved state"),
        packets_agree(&changes, &states, &positions, "wheat[age=0]").to_string(),
    );
    Ok(())
}

/// `value×count` pairs of a list of numbers.
fn histogram_of_numbers(values: &[u64]) -> String {
    let mut counts: BTreeMap<u64, u32> = BTreeMap::new();
    for v in values {
        *counts.entry(*v).or_default() += 1;
    }
    counts
        .iter()
        .map(|(v, n)| format!("{v}×{n}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The cane run: speed 1024 for 80 ticks from fresh columns, one save. Per column, the top's
/// random ticks N give `16 · (height − 1) + top age = min(N, 32)`: the sum against its
/// expectation, the columns that grew (N ≥ 16) against theirs, ages 0 below the top, and the
/// new blocks sent against the saved ones (counted, not by state: S5).
async fn cane_run(s: &mut TickScript<'_>) -> Result<()> {
    let bases = cane_bases();
    build(s, &cane_build()).await?;
    let changes = bulk(s, "cane run", STAT_SPEED as u32, CANE_STEPS as u32).await?;
    let positions: Vec<BlockPos> = bases
        .iter()
        .flat_map(|b| (0..4).map(move |dy| p(b.x, b.y + dy, b.z)))
        .collect();
    let states = s.saved_states(&positions).await?;

    let mut progress_total = 0_u64;
    let mut grew = 0_usize;
    let mut new_blocks = 0_usize;
    let mut ages_ok = true;
    let mut heights = Vec::new();
    for base in &bases {
        let column: Vec<&String> = (0..4)
            .map(|dy| &states[&p(base.x, base.y + dy, base.z)])
            .collect();
        let height = column
            .iter()
            .take_while(|s| block_of(s) == "sugar_cane")
            .count();
        let age = |s: &str| -> u64 { prop(s, "age").and_then(|a| a.parse().ok()).unwrap_or(99) };
        let Some(top) = height.checked_sub(1) else {
            // The column is gone: a failure of its own.
            ages_ok = false;
            heights.push(0);
            continue;
        };
        ages_ok &= column[..top].iter().all(|s| age(s) == 0);
        let progress = if height >= 3 {
            32
        } else {
            16 * top as u64 + age(column[top])
        };
        progress_total += progress;
        if height >= 2 {
            grew += 1;
        }
        new_blocks += height.saturating_sub(1);
        heights.push(height as u64);
    }
    let n = CANE_STEPS * STAT_SPEED;
    let q = 1.0 / 4096.0;
    let (ok, line) = capped_sum_within(
        &format!("{:?} cane progress", s.kind()),
        progress_total,
        bases.len(),
        n,
        q,
        32,
    );
    println!("{line}; heights {}", histogram_of_numbers(&heights));
    s.put(
        format!("{CHECK}cane: 16 · (height − 1) + top age within 4σ of the expectation"),
        ok.to_string(),
    );
    let probs = capped_binomial(n, q, 16);
    let p_grow = probs[16];
    let k = bases.len() as f64;
    let (ok, line) = within(
        &format!("{:?} cane columns that grew", s.kind()),
        grew as f64,
        k * p_grow,
        k * p_grow * (1.0 - p_grow),
        4.0,
    );
    println!("{line}");
    s.put(
        format!("{CHECK}cane: the columns that grew within 4σ of the expectation"),
        ok.to_string(),
    );
    s.put(
        format!("{CHECK}cane: every block below a top has age 0"),
        ages_ok.to_string(),
    );
    let above: HashSet<BlockPos> = bases
        .iter()
        .flat_map(|b| [p(b.x, b.y + 1, b.z), p(b.x, b.y + 2, b.z)])
        .collect();
    let sent: HashSet<BlockPos> = changes
        .iter()
        .filter(|(pos, state)| above.contains(pos) && block_of(state) == "sugar_cane")
        .map(|(pos, _)| *pos)
        .collect();
    println!(
        "{:?} cane: {} new blocks sent, {new_blocks} saved",
        s.kind(),
        sent.len()
    );
    s.put(
        format!("{CHECK}cane: the new blocks sent are the saved new blocks"),
        (sent.len() == new_blocks).to_string(),
    );
    s.put(
        format!("{CHECK}cane: nothing sent at a base"),
        (changes_among(&changes, &bases) == "-").to_string(),
    );
    Ok(())
}

fn statistics(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(statistics_script(server))
}

async fn statistics_script(server: &TickServer) -> Result<Report> {
    let mut s = start(server).await?;
    build(&mut s, &wheat_build()).await?;
    settle_light(&mut s).await?;
    wheat_run(&mut s, 1).await?;
    build(
        &mut s,
        &[
            "fill -36 -60 -38 -5 -60 -18 minecraft:wheat[age=0] replace minecraft:wheat".to_owned(),
            "fill 8 -60 8 23 -60 23 minecraft:wheat[age=0] replace minecraft:wheat".to_owned(),
        ],
    )
    .await?;
    wheat_run(&mut s, 2).await?;
    cane_run(&mut s).await?;
    finish(s).await
}

/// Wheat rates wet and dry, twice, and the cane's block every 16 random ticks (see the module
/// documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn growth_statistics() {
    let setup = TickSetup::default().with_distances(4, 4);
    differential("growth_statistics", &setup, statistics);
}

// =============================================================================================
// growth_forceload
// =============================================================================================

/// A `forceload` chunk far from every player random-ticks: its centre is entity ticking on
/// the forced ticket alone (official simulation tracker; Paper's entity-ticking list), so
/// wheat planted there grows with nobody near. One chunk at (20, 0), view and simulation
/// distance 2: moisture-7 farmland with water lines every four blocks (every wheat row
/// within two of water, so the farmland stays wet), continuous wheat rows (a wheat neighbour
/// on every side halves the growth speed: 1/6 per random tick), the nine interior rows
/// counted, one run of 20 ticks at speed 1024 from age 0: the age sum against
/// `min(7, Binomial(20 · 1024, (1/6) / 4096))` per block, on each server against the
/// expectation (growth draws are unseeded on both).
fn forceload_script(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(forceload_run(server))
}

async fn forceload_run(server: &TickServer) -> Result<Report> {
    let mut s = start(server).await?;
    // Chunk (20, 0): blocks x 320..=335, z 0..=15, far beyond Alpha's view and simulation.
    cmd(&mut s, "forceload add 320 0 335 15").await?;
    // Let the forced square load, generate and light before planting.
    s.run_ticks(&format!("{RAW}forceload load"), 60).await?;
    let mut commands = vec![fill(
        p(320, -61, 0),
        p(335, -61, 15),
        "farmland[moisture=7]",
    )];
    for z in [2, 6, 10, 14] {
        commands.push(fill(p(320, -61, z), p(335, -61, z), "water"));
    }
    commands.push(fill(p(320, -60, 0), p(335, -60, 15), "wheat"));
    build(&mut s, &commands).await?;
    settle_light(&mut s).await?;
    bulk(
        &mut s,
        "forceload wheat",
        STAT_SPEED as u32,
        STAT_STEPS as u32,
    )
    .await?;
    // The nine interior rows: every counted block has wheat on all four sides.
    let wheat: Vec<BlockPos> = [3, 4, 5, 7, 8, 9, 11, 12, 13]
        .into_iter()
        .flat_map(|z| (320..=335).map(move |x| p(x, -60, z)))
        .collect();
    let states = s.saved_states(&wheat).await?;
    let field_ages = ages(&states, &wheat);
    let total: u64 = field_ages.iter().sum();
    let n = STAT_STEPS * STAT_SPEED;
    let (ok, line) = capped_sum_within(
        &format!("{:?} forceload wheat", s.kind()),
        total,
        wheat.len(),
        n,
        (1.0 / 6.0) / 4096.0,
        7,
    );
    println!("{line}; ages {}", histogram_of_numbers(&field_ages));
    s.put(
        format!("{CHECK}forceload wheat: the age sum within 4σ of the expectation"),
        ok.to_string(),
    );
    s.put(
        format!("{CHECK}forceload wheat: some wheat grew with no player near"),
        (total > 0).to_string(),
    );
    finish(s).await
}

/// The far forced chunk grows on its ticket alone (see above).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn growth_forceload() {
    let setup = TickSetup::default().with_distances(2, 2);
    differential("growth_forceload", &setup, forceload_script);
}

// =============================================================================================
// growth_freeze_windswept, growth_freeze_frozen_ocean
// =============================================================================================

/// The windswept-hills grid of S7: cell `(i, j)` has its water source at `(9 + 3i, h,
/// -23 + 3j)` with `h = -30 + (7i + 11j) mod 51`, in a 3 × 3 stone pillar topped at `h`, so
/// the height noise decides which cells freeze (-6 - 8 · noise).
fn grid_cells() -> Vec<(usize, usize, BlockPos)> {
    let mut cells = Vec::new();
    for j in 0..16_usize {
        for i in 0..16_usize {
            let h = -30 + ((7 * i + 11 * j) % 51) as i32;
            cells.push((i, j, p(9 + 3 * i as i32, h, -23 + 3 * j as i32)));
        }
    }
    cells
}

/// The eight rim positions above the pillar around a cell's water.
fn rim(water: BlockPos) -> Vec<BlockPos> {
    let mut out = Vec::new();
    for dz in -1..=1 {
        for dx in -1..=1 {
            if dx != 0 || dz != 0 {
                out.push(p(water.x + dx, water.y + 1, water.z + dz));
            }
        }
    }
    out
}

/// Four cauldrons per height: on the ground (warm: rain), on pillars topped at -41 (still
/// warm) and at 14 (cold: snow).
const CAULDRON_HEIGHTS: [i32; 3] = [-60, -40, 15];

fn cauldrons() -> Vec<BlockPos> {
    let mut v = Vec::new();
    for (row, y) in CAULDRON_HEIGHTS.iter().enumerate() {
        for k in 0..4 {
            v.push(p(-20 + 3 * k, *y, 30 + 4 * row as i32));
        }
    }
    v
}

/// Farmland placed when the rain starts (wet by rain, not by water).
fn rain_farmland() -> Vec<BlockPos> {
    (0..4).map(|k| p(-20 + 3 * k, -61, 46)).collect()
}

/// The kinds of liquid in the filled cauldrons of a row (levels drawn at random, so only the
/// kinds compare), `-` when none filled.
fn cauldron_kinds(states: &HashMap<BlockPos, String>, row: &[BlockPos]) -> String {
    let kinds: BTreeSet<&str> = row
        .iter()
        .map(|pos| block_of(&states[pos]))
        .filter(|b| *b != "cauldron")
        .collect();
    if kinds.is_empty() {
        "-".to_owned()
    } else {
        kinds.into_iter().collect::<Vec<_>>().join(", ")
    }
}

/// The freeze map (`I` ice, `W` water, `?` other) and the rim snow counts of each grid row.
fn grid_rows(s: &mut TickScript<'_>, phase: &str, states: &HashMap<BlockPos, String>, snow: bool) {
    let cells = grid_cells();
    for j in 0..16 {
        let mut freeze = String::new();
        let mut rims = String::new();
        for (_, _, water) in cells.iter().filter(|(_, cj, _)| *cj == j) {
            freeze.push(match block_of(&states[water]) {
                "ice" => 'I',
                "water" => 'W',
                _ => '?',
            });
            let count = rim(*water)
                .iter()
                .filter(|pos| block_of(&states[pos]) == "snow")
                .count();
            rims.push(char::from_digit(count as u32, 10).unwrap_or('+'));
        }
        s.put(format!("{phase}: freeze map row {j:02}"), freeze);
        if snow {
            s.put(format!("{phase}: rim snow row {j:02}"), rims);
        }
    }
}

fn windswept(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(windswept_script(server))
}

async fn windswept_script(server: &TickServer) -> Result<Report> {
    let mut s = start(server).await?;
    let cells = grid_cells();
    let mut commands = Vec::new();
    for (_, _, water) in &cells {
        commands.push(fill(
            p(water.x - 1, -60, water.z - 1),
            p(water.x + 1, water.y, water.z + 1),
            "stone",
        ));
        commands.push(set(*water, "water"));
    }
    for pos in cauldrons() {
        if pos.y > -60 {
            commands.push(fill(
                p(pos.x, -60, pos.z),
                p(pos.x, pos.y - 1, pos.z),
                "stone",
            ));
        }
        commands.push(set(pos, "cauldron"));
    }
    build(&mut s, &commands).await?;
    settle_light(&mut s).await?;

    let mut positions: Vec<BlockPos> = Vec::new();
    for (_, _, water) in &cells {
        positions.push(*water);
        positions.extend(rim(*water));
        positions.extend(rim(p(water.x, water.y + 1, water.z)));
    }
    positions.extend(cauldrons());
    positions.extend(rain_farmland());
    let chunks = chunks_of(&positions);
    let cauldron_rows: Vec<Vec<BlockPos>> = cauldrons().chunks(4).map(<[_]>::to_vec).collect();

    // Clear: freezing needs no rain.
    bulk(&mut s, "clear", 4096, 100).await?;
    let records = s.saved(&chunks).await?;
    s.put("windswept: saved biomes", saved_biomes(&records));
    let states = saved_states(&records, &positions);
    grid_rows(&mut s, "clear", &states, false);
    for (row, y) in cauldron_rows.iter().zip(CAULDRON_HEIGHTS) {
        s.put(
            format!("clear: cauldrons at y {y}"),
            cauldron_kinds(&states, row),
        );
    }

    // Rain: let the rain level pass 0.2 without random ticks, then farmland and snow.
    cmd(&mut s, "weather rain 1000000").await?;
    s.run_ticks(&format!("{RAW}rain ramp"), 30).await?;
    let farmland: Vec<String> = rain_farmland()
        .iter()
        .map(|pos| set(*pos, "farmland[moisture=7]"))
        .collect();
    build(&mut s, &farmland).await?;
    bulk(&mut s, "rain", 4096, 200).await?;
    let states = s.saved_states(&positions).await?;
    grid_rows(&mut s, "rain", &states, true);
    for (row, y) in cauldron_rows.iter().zip(CAULDRON_HEIGHTS) {
        s.put(
            format!("rain: cauldrons at y {y}"),
            cauldron_kinds(&states, row),
        );
    }
    s.put(
        "rain: farmland wet by rain",
        histogram(rain_farmland().iter().map(|pos| &states[pos])),
    );

    // Snow piles up to the rule's height.
    cmd(&mut s, "gamerule max_snow_accumulation_height 8").await?;
    bulk(&mut s, "rain, 8 layers", 4096, 120).await?;
    let states = s.saved_states(&positions).await?;
    let rims: Vec<BlockPos> = cells.iter().flat_map(|(_, _, w)| rim(*w)).collect();
    s.put(
        "snow 8: rim states",
        histogram(rims.iter().map(|pos| &states[pos])),
    );
    let above_ok = rims
        .iter()
        .all(|pos| states[&p(pos.x, pos.y + 1, pos.z)] == "air");
    s.put(
        format!("{CHECK}snow 8: nothing on top of the rim snow"),
        above_ok.to_string(),
    );
    finish(s).await
}

/// S7's windswept hills (temperature 0.2): the freeze pattern of the height noise in clear
/// weather, snow on the cold rims and cauldrons under rain, then snow layers up to 8.
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn growth_freeze_windswept() {
    let setup = TickSetup::default()
        .with_distances(4, 3)
        .with_biome("windswept_hills");
    differential("growth_freeze_windswept", &setup, windswept);
}

fn frozen_ocean(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(frozen_ocean_script(server))
}

async fn frozen_ocean_script(server: &TickServer) -> Result<Report> {
    let mut s = start(server).await?;
    let mut commands = vec![fill(p(8, -61, -32), p(71, -61, 31), "stone")];
    for z in (-32..=31).step_by(2) {
        commands.push(fill(p(8, -61, z), p(71, -61, z), "water"));
    }
    build(&mut s, &commands).await?;
    settle_light(&mut s).await?;
    bulk(&mut s, "clear", 4096, 100).await?;
    let positions: Vec<BlockPos> = (-32..=31)
        .step_by(2)
        .flat_map(|z| (8..=71).map(move |x| p(x, -61, z)))
        .collect();
    let records = s.saved(&chunks_of(&positions)).await?;
    s.put("frozen ocean: saved biomes", saved_biomes(&records));
    let states = saved_states(&records, &positions);
    for z in (-32..=31).step_by(2) {
        let row: String = (8..=71)
            .map(|x| match block_of(&states[&p(x, -61, z)]) {
                "ice" => 'I',
                "water" => 'W',
                _ => '?',
            })
            .collect();
        s.put(format!("frozen ocean: freeze map z {z:+03}"), row);
    }
    finish(s).await
}

/// S7's frozen ocean: rows of surface water below sea level + 17, frozen by the frozen
/// modifier's noise alone (warm patches stay water).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn growth_freeze_frozen_ocean() {
    let setup = TickSetup::default()
        .with_distances(4, 4)
        .with_biome("frozen_ocean");
    differential("growth_freeze_frozen_ocean", &setup, frozen_ocean);
}

// =============================================================================================
// Unit tests of the helpers (run with the suite's binary)
// =============================================================================================

#[test]
fn growth_helpers() {
    assert_eq!(prop("wheat[age=3]", "age"), Some("3"));
    assert_eq!(
        prop("cave_vines[age=4,berries=true]", "berries"),
        Some("true")
    );
    assert_eq!(prop("air", "age"), None);
    assert_eq!(
        without_prop("cave_vines[age=4,berries=true]", "berries"),
        "cave_vines[age=4]"
    );
    assert_eq!(
        without_prop("cave_vines_plant[berries=false]", "berries"),
        "cave_vines_plant"
    );
    assert_eq!(block_of("sugar_cane[age=0]"), "sugar_cane");
    // S5's expectations: wet 426.6 ± 20.6, dry 98.5 ± 9.9 at speed 1024 for 20 steps.
    let (mean, var) = mean_var(&capped_binomial(20 * 1024, 1.0 / 3.0 / 4096.0, 7));
    assert!((256.0 * mean - 426.6).abs() < 0.1, "{}", 256.0 * mean);
    assert!(((256.0 * var).sqrt() - 20.6).abs() < 0.1);
    let (mean, var) = mean_var(&capped_binomial(20 * 1024, 1.0 / 13.0 / 4096.0, 7));
    assert!((256.0 * mean - 98.5).abs() < 0.1, "{}", 256.0 * mean);
    assert!(((256.0 * var).sqrt() - 9.9).abs() < 0.1);
    let (ok, _) = within("x", 10.0, 10.0, 0.0, 4.0);
    assert!(ok);
    let (ok, _) = within("x", 11.0, 10.0, 0.0, 4.0);
    assert!(!ok);
    assert_eq!(window(&[(60, 120), (20, 40)], Some(25)), "20..40");
    assert_eq!(window(&[(60, 99)], Some(100)), "outside the windows: 100");
    assert_eq!(window(&[(60, 99)], None), "no tick");
    assert_eq!(wet_wheat().len(), 256);
    assert_eq!(dry_wheat().len(), 256);
    assert_eq!(cane_bases().len(), 256);
    assert_eq!(grid_cells().len(), 256);
    let changes = vec![
        (p(1, 2, 3), "stone".to_owned()),
        (p(1, 2, 3), "air".to_owned()),
    ];
    assert_eq!(changes_at(&changes, p(1, 2, 3)), "stone, air");
    assert_eq!(changes_at(&changes, p(0, 0, 0)), "-");
}

// =============================================================================================
// 26.4 mechanics (MV-B): brittle ice, blue ice, the freezing effect, icicles and the
// zombie/frostbite conversions, compared against Paper 26.4
// =============================================================================================

#[test]
fn ice_mechanics_26_4() {
    let setup = TickSetup {
        version: plank_data::GameVersion::V26_4,
        ..TickSetup::default()
    };
    // The Paper 26.4 runtime comes from its reference container.
    ensure_paper_26_4().expect("Paper 26.4 reference server");
    differential("ice_mechanics_26_4", &setup, |server| {
        Box::pin(async move {
            let mut s = start(server).await?;
            // Midnight: no zombie burns in the open.
            cmd(&mut s, "time set 18000").await?;
            // 1. A zombie standing on brittle ice cracks it, then again after the 24-tick
            // cooldown. The zombie stands ON the ice (feet at 65 over the block at 64; at 64
            // it is inside it) and must have its AI: a NoAI zombie never travels, never
            // lands and never counts as on the ground, so it never steps on the ice. A
            // stone shell around the ice column keeps the walking zombie on it, and Alpha
            // stands beside the shell so the crack updates are in the chunk he receives.
            build(
                &mut s,
                &[
                    set(p(8, 63, 8), "stone"),
                    fill(p(7, 64, 7), p(9, 66, 9), "stone"),
                    set(p(8, 64, 8), "brittle_ice"),
                    set(p(8, 65, 8), "air"),
                    set(p(8, 66, 8), "air"),
                    set(p(8, 64, 11), "stone"),
                    "tp Alpha 8.5 65.0 11.5".to_owned(),
                    "summon minecraft:zombie 8.5 65.0 8.5 {PersistenceRequired:1b}".to_owned(),
                ],
            )
            .await?;
            // 40 ticks: the first crack on landing, the second after the 24-tick cooldown
            // (by about tick 26), and no third before tick 49.
            let record = s.run_ticks(&format!("{RAW}brittle"), 40).await?.clone();
            let changes = s.changes(&record, "Alpha");
            let brittle = changes_at(&changes, p(8, 64, 8));
            s.put("brittle ice changes", &brittle);
            let answer = s.query("execute if block 8 64 8 minecraft:brittle_ice[age=2]")?;
            s.put("brittle ice age after 40 ticks", &answer);
            // The zombie must actually crack the ice on this server, in what Alpha receives
            // and in the block itself, or the rows prove nothing.
            let cracked = changes_of(&changes, p(8, 64, 8))
                .last()
                .is_some_and(|state| {
                    block_of(state) == "brittle_ice"
                        && prop(state, "age").is_some_and(|age| age != "0")
                });
            if !cracked || !answer.contains("passed") {
                bail!(
                    "{:?}: brittle ice: the zombie standing on it did not crack it twice in \
                     40 ticks: changes at the ice are {brittle:?}, age query {answer:?}",
                    s.kind()
                );
            }
            s.put("check: brittle ice cracked", "true");
            cmd(&mut s, "kill @e[type=minecraft:zombie]").await?;
            // Alpha back at the spawn for the steps after this one, as the script had him.
            cmd(&mut s, "tp Alpha 0.5 -60.0 0.5").await?;
            // 2. Water beside blue ice turns into brittle ice.
            build(
                &mut s,
                &[
                    set(p(4, 63, 4), "stone"),
                    set(p(4, 64, 4), "blue_ice"),
                    set(p(4, 64, 5), "water"),
                ],
            )
            .await?;
            s.run_ticks(&format!("{RAW}blue"), 5).await?;
            let answer = s.query("execute if block 4 64 5 minecraft:brittle_ice")?;
            s.put("water beside blue ice", answer);
            // 3. An icicle in block light 5 melts and falls.
            build(
                &mut s,
                &[
                    set(p(0, 68, 0), "packed_ice"),
                    set(
                        p(0, 67, 0),
                        "icicle[vertical_direction=down,thickness=frustum,attached=true]",
                    ),
                    set(
                        p(0, 66, 0),
                        "icicle[vertical_direction=down,thickness=tip,attached=false]",
                    ),
                    set(p(1, 66, 0), "light"),
                ],
            )
            .await?;
            cmd(&mut s, "gamerule random_tick_speed 4096").await?;
            s.run_ticks(&format!("{RAW}icicle"), 60).await?;
            cmd(&mut s, "gamerule random_tick_speed 0").await?;
            let answer = s.query("execute if block 0 66 0 minecraft:air")?;
            s.put("icicle in light 5", answer);
            // 4. The freezing effect fully freezes Alpha and hurts for 1.5 every 40 ticks.
            build(
                &mut s,
                &["effect give Alpha minecraft:freezing 400 0".to_owned()],
            )
            .await?;
            for (ticks, label) in [
                (100, "player health 100"),
                (60, "player health 160"),
                (40, "player health 200"),
            ] {
                s.run_ticks(&format!("{RAW}freezing"), ticks).await?;
                let answer = s.query("data get entity Alpha Health")?;
                s.put(label, answer);
                let frozen = s.query("data get entity Alpha TicksFrozen")?;
                s.put(format!("{label} ticks"), frozen);
            }
            let answer = s.query("data get entity Alpha active_effects")?;
            s.put("player effects", answer);
            // 5. A zombie in powder snow converts to frostbite (which never converts back by freezing).
            build(
                &mut s,
                &[
                    set(p(20, 63, 20), "stone"),
                    set(p(20, 64, 20), "powder_snow"),
                    set(p(20, 65, 20), "powder_snow"),
                    set(p(19, 64, 20), "stone"),
                    set(p(21, 64, 20), "stone"),
                    set(p(20, 64, 19), "stone"),
                    set(p(20, 64, 21), "stone"),
                    set(p(20, 66, 20), "stone"),
                    "summon minecraft:zombie 20.5 64.0 20.5 {PersistenceRequired:1b}".to_owned(),
                ],
            )
            .await?;
            s.run_ticks(&format!("{RAW}convert"), 450).await?;
            let answer = s.query("data get entity @e[type=minecraft:frostbite,limit=1] Health")?;
            s.put(
                "check: a frostbite at 450",
                if answer.contains("entity data") {
                    "true"
                } else {
                    answer.as_str()
                },
            );
            s.put("frostbite after 450 ticks", answer);
            s.run_ticks(&format!("{RAW}convert_back"), 450).await?;
            let answer = s.query("data get entity @e[type=minecraft:frostbite,limit=1] Health")?;
            s.put("frostbite after 900 ticks", answer);
            cmd(&mut s, "kill @e[type=minecraft:zombie]").await?;
            // 6. A dispenser shoots an ice ball.
            build(
                &mut s,
                &[
                    set(p(28, 63, 28), "stone"),
                    set(p(28, 64, 28), "dispenser[facing=up]"),
                    "item replace block 28 64 28 container.0 with minecraft:ice_ball".to_owned(),
                    set(p(28, 63, 28), "redstone_block"),
                ],
            )
            .await?;
            s.run_ticks(&format!("{RAW}dispense"), 5).await?;
            let answer = s.query("data get entity @e[type=minecraft:ice_ball,limit=1] Motion")?;
            s.put(
                "check: an ice ball was dispensed",
                if answer.contains("entity data") {
                    "true"
                } else {
                    answer.as_str()
                },
            );
            cmd(&mut s, "kill @e[type=minecraft:ice_ball]").await?;
            // 7. A frostbite shoots an ice ball at an iron golem twelve blocks away and
            // hurts it before it can close to melee range.
            build(
                &mut s,
                &[
                    set(p(26, 63, 36), "stone"),
                    set(p(38, 63, 36), "stone"),
                    "summon minecraft:iron_golem 38.5 64.0 36.5 {NoAI:1b,NoGravity:1b,PersistenceRequired:1b}".to_owned(),
                    "summon minecraft:frostbite 26.5 64.0 36.5 {Tags:[\"shooter\"],PersistenceRequired:1b,equipment:{mainhand:{id:\"minecraft:ice_ball\",count:1}}}".to_owned(),
                ],
            )
            .await?;
            let full = s.query("data get entity @e[type=minecraft:iron_golem,limit=1] Health")?;
            let mut hurt_from = None;
            // The first hit ends the wait. When it comes is a matter of chance (the target search,
            // strolling, the spread of the shots), on Paper once later than after 200 ticks.
            for _ in 0..120 {
                s.run_ticks(&format!("{RAW}frostbite_attack"), 5).await?;
                // Tagged: the converted zombie of step 5 is a frostbite too and still there.
                let frostbite = s.query(
                    "data get entity @e[type=minecraft:frostbite,tag=shooter,limit=1] Pos",
                )?;
                let health =
                    s.query("data get entity @e[type=minecraft:iron_golem,limit=1] Health")?;
                if health != full {
                    hurt_from = Some(frostbite);
                    break;
                }
            }
            let golem = s.query("data get entity @e[type=minecraft:iron_golem,limit=1] Pos")?;
            let distance = hurt_from
                .as_deref()
                .and_then(parse_pos)
                .zip(parse_pos(&golem))
                .map(|(a, b)| {
                    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
                });
            s.put(
                "check: the ice ball hurt the golem",
                if hurt_from.is_some() { "true" } else { "false" },
            );
            s.put(
                "check: it was hurt from more than 5 blocks",
                match distance {
                    Some(distance) if distance > 5.0 => "true",
                    _ => "false",
                },
            );
            // 8. A shulker attached to the bottom face cracks the brittle ice below it.
            build(
                &mut s,
                &[
                    set(p(12, 64, 12), "stone"),
                    set(p(12, 65, 12), "brittle_ice"),
                    "summon minecraft:shulker 12.5 66.0 12.5 {AttachFace:0b,PersistenceRequired:1b}".to_owned(),
                ],
            )
            .await?;
            s.run_ticks(&format!("{RAW}shulker"), 26).await?;
            let answer = s.query("execute if block 12 65 12 minecraft:brittle_ice[age=2]")?;
            s.put("shulker cracked brittle ice", answer);
            finish(s).await
        })
    });
}
