//! M9 W4-TF: water and lava on a throwaway Paper 26.3 and an in-process Plank, both frozen and
//! driven one game tick at a time with `/tick step 1` (FL §7.2 scenarios F1–F15, M9 design §3
//! W4 and §4).
//!
//! Every test starts both servers through `plank_testkit::tick_cases` (flat, no structures,
//! offline, RCON, `random_tick_speed` 0, clear weather that stays clear, `tick freeze` before
//! anyone joins), builds its scenes with `setblock … strict` / `fill … strict` (static fluids,
//! nothing scheduled), triggers each scene with a single action and then steps. Each step and
//! action becomes a row per player with the rendered block changes, level events, sounds and
//! block events (`tick_cases::render`); Alpha (an operator) also subscribes to
//! `minecraft:neighbor_updates`, and its update trace of each record is compared position by
//! position, apart from the rows. Items spawned in a record (washed-away blocks) are compared as
//! a sorted list of stacks (`<label> drops`), positions left out. At chosen points the game is
//! saved with `save-all flush` and the `block_ticks` / `fluid_ticks` of every chunk the scenes
//! touch are compared exactly, entry by entry in stored order (D23), with one excuse: the delay
//! of a `flowing_lava` tick on a cell that lava turned into cobblestone, stone, obsidian or
//! basalt may be 30 or 120 (the stale tick of SP1, drawn from the level random), so both values
//! are written `t=30|120` there; its type, position, priority and place in the list still count.
//! A chunk holding such a tick is compared only right after the tick was drawn (later the tick
//! is gone or pending with a delay that depends on the draw).
//!
//! * [`fluids_flow`]: a water source on a stone floor across a chunk corner (rings every 5 ticks
//!   to radius 7: F1, F12), a lava source likewise (rings every 30 ticks to radius 3: F2), and a
//!   source 13 blocks up whose falling column crosses a section border, lands and spreads like a
//!   source (once its column stands below it the source also spreads at the top, so five columns
//!   fall), then recedes top-down once the source is removed (F4, F12).
//! * [`fluids_shapes`]: the slope search toward holes, with ties, beyond its reach and around an
//!   obstacle (F3); infinite sources over stone, glass, leaves, carpet, a sign, a pressure plate,
//!   scaffolding, a bottom slab and a water source, then with the game rules flipped (water off,
//!   lava on; F5); waterlogging between two sources (slab, double slab, fence), walls between
//!   waterlogged and dry slabs and stairs whose faces complete each other or not, a waterlogged
//!   top slab draining into a pit while a bottom one does not, and flowing water stopped above a
//!   waterlogged bottom slab (the hole rule: F6); waterlogged stairs in each facing spreading
//!   through their open faces only, and a door, a pressure plate, a sign and a fence gate that
//!   water neither enters nor washes away (F8).
//! * [`fluids_lava_water`]: lava meeting water (obsidian, cobblestone, spike SP1's rising cell
//!   turned to cobblestone with its stale tick and its plain twin, stone from lava falling into
//!   water, lava beside a waterlogged slab and kelp, basalt over soul soil beside blue ice: F9);
//!   blocks washed away with their drops, a rail the flow stops at (rails are waterloggable),
//!   and lava burning torches with a fizz and no drops (F7);
//!   concrete powder hardened by the passing flow (F11).
//! * [`fluids_wash_away_26_4`]: the same wash-away in 26.4, where both fluids destroy the
//!   block (2001, drops, the extra air write) before the fluid write.
//! * [`fluids_columns_sponge`]: bubble columns over soul sand and magma, extended upwards, their
//!   drag switched and their base removed (F10); a sponge in a small pool and in spike SP2's
//!   20×20×5 lake (70 cells, two sounds on Paper, D20), then the lake refilling (F15).
//! * [`fluids_buckets`]: a player's buckets (pour into a pit, pour into a source, fill, waterlog a
//!   slab, the sneaking rule, a replaceable snow layer, lava next to a waterloggable slab), with
//!   Bravo hearing the sounds and Alpha's inventory and acknowledgements compared, and
//!   dispensers emptying and filling water and lava buckets (F14, D21, D29).
//!
//! Deliberate differences are pinned in [`KNOWN_FLUIDS`] (rows) and [`KNOWN_TRACES`] (update
//! traces) with the reason; everything else must be equal.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_fluids::/)'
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
use plank_nbt::Tag;
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_protocol::packets::play::{
    AddEntity, BlockChangedAck, EntityDataValue, InteractionHand, PlayerInput, SetEntityData,
    debug_subscription, input_flags,
};
use plank_protocol::{State, decode_exact};
use plank_testkit::blocks_cases::{canon, step_view};
use plank_testkit::client::Captured;
use plank_testkit::debug_trace;
use plank_testkit::inventory_cases::{
    Known, Report, clip, compare, encoded_text, rows, side_by_side,
};
use plank_testkit::tick_cases::{
    Kind, SAVE_LABEL, StepKind, StepRecord, TickScript, TickServer, TickSetup, tick_list_rows,
};
use plank_types::{BlockPos, ChunkPos};

// =============================================================================================
// Known differences
// =============================================================================================

/// Rows where Plank differs from Paper on purpose, per test (`(test, pin)`); a pin must cover a
/// row of its test.
const KNOWN_FLUIDS: &[(&str, Known)] = &[];

/// Records whose `neighbor_updates` traces may differ, per test: `(test, label, why)`; a label
/// ending in `*` covers every record whose label starts with the rest.
const KNOWN_TRACES: &[(&str, &str, &str)] = &[];

// =============================================================================================
// Running and comparing
// =============================================================================================

const NEIGHBOR_UPDATES: i32 = debug_subscription::NEIGHBOR_UPDATES;

/// How long the chunks of a join or a teleport may pause before their loading counts as done.
const CHUNK_QUIET: Duration = Duration::from_millis(1500);

/// The player whose records are compared beyond the rendered rows (drops, saved ticks, traces).
const ALPHA: &str = "Alpha";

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
    stopped.unwrap_or_else(|e| panic!("stopping {kind:?}: {e:#}"));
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
/// pins of `test` in [`KNOWN_FLUIDS`], pins that changed or cover nothing, traces that differ
/// outside [`KNOWN_TRACES`].
fn check(test: &str, paper: &Outcome, plank: &Outcome) {
    let rows = rows(&paper.report, &plank.report);
    for row in &rows {
        let mark = if row.paper == row.plank { " " } else { "!" };
        println!(
            "{mark} {}\n    Paper: {}\n    Plank: {}",
            row.label,
            clip(&row.paper, 1200),
            clip(&row.plank, 1200)
        );
    }
    let known: Vec<Known> = KNOWN_FLUIDS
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

/// Whether the trace pin `label` covers the record `record`.
fn trace_pin_covers(label: &str, record: &str) -> bool {
    match label.strip_suffix('*') {
        Some(prefix) => record.starts_with(prefix),
        None => label == record,
    }
}

/// The records whose update traces differ, outside the pins of [`KNOWN_TRACES`].
fn trace_failures(test: &str, paper: &Outcome, plank: &Outcome) -> Vec<String> {
    let mut failures = Vec::new();
    let mut used = BTreeSet::new();
    let labels: BTreeSet<&str> = paper
        .traces
        .iter()
        .chain(&plank.traces)
        .map(|(l, _)| l.as_str())
        .collect();
    let trace_of = |outcome: &Outcome, label: &str| -> Vec<BlockPos> {
        outcome
            .traces
            .iter()
            .find(|(l, _)| l == label)
            .map_or_else(Vec::new, |(_, t)| t.clone())
    };
    for label in labels {
        let (ours, theirs) = (trace_of(paper, label), trace_of(plank, label));
        if ours != theirs {
            println!(
                "! trace {label}: Paper {} positions, Plank {}",
                ours.len(),
                theirs.len()
            );
        }
        if let Some((_, pin, _)) = KNOWN_TRACES
            .iter()
            .find(|(t, pin, _)| *t == test && trace_pin_covers(pin, label))
        {
            used.insert(*pin);
            continue;
        }
        if let Err(diff) = debug_trace::compare(&ours, &theirs) {
            failures.push(format!("TRACE DIFFERENT {label} @Alpha\n{diff}"));
        }
    }
    for (t, pin, why) in KNOWN_TRACES {
        if *t == test && !used.contains(pin) {
            failures.push(format!(
                "KNOWN TRACE DIFFERENCE WITHOUT A RECORD {pin} ({why})"
            ));
        }
    }
    failures
}

/// Runs `command` between ticks as a recorded action.
async fn act(s: &mut TickScript<'_>, label: &str, command: &str) -> Result<()> {
    let answer = s.command_step(label, command).await?;
    println!("{:?} `{command}`: {}", s.kind(), answer.trim());
    Ok(())
}

/// Runs each `(label, command)` between ticks as a recorded action, in order.
async fn acts(s: &mut TickScript<'_>, actions: &[(&str, &str)]) -> Result<()> {
    for (label, command) in actions {
        act(s, label, command).await?;
    }
    Ok(())
}

/// Runs `commands` between ticks without recording them (set-up).
async fn build(s: &mut TickScript<'_>, commands: &[String]) -> Result<()> {
    let commands: Vec<&str> = commands.iter().map(String::as_str).collect();
    let answers = s.commands(&commands).await?;
    for (command, answer) in commands.iter().zip(&answers) {
        let lower = answer.to_ascii_lowercase();
        if lower.contains("unknown") || lower.contains("incorrect") || lower.contains("not loaded")
        {
            bail!("{:?} refused `{command}`: {answer}", s.kind());
        }
    }
    Ok(())
}

/// Joins Alpha (and `others`), waits for the chunks and subscribes Alpha to
/// `neighbor_updates`.
async fn start<'a>(server: &'a TickServer, others: &[&str]) -> Result<TickScript<'a>> {
    let mut names = vec![ALPHA];
    names.extend_from_slice(others);
    let mut s = TickScript::start(server, &names).await?;
    s.settle_chunks(CHUNK_QUIET).await?;
    s.subscribe(ALPHA, &[NEIGHBOR_UPDATES]).await?;
    Ok(s)
}

/// Adds the drop rows and returns what `s` observed; every player quits.
async fn finish(mut s: TickScript<'_>) -> Result<Outcome> {
    put_drops(&mut s);
    let outcome = Outcome {
        report: s.report_with(debug_trace::without_updates),
        traces: debug_trace::per_record(s.records(), ALPHA),
    };
    s.finish().await?;
    Ok(outcome)
}

/// The packets `player` received in `s`.
fn packets_of<'s>(s: &'s TickScript<'_>, player: &str) -> &'s [Captured] {
    s.players()
        .iter()
        .find(|p| p.name == player)
        .map_or(&[], |p| p.session.trace().packets.as_slice())
}

/// The item stacks of the item entities added among `packets`, sorted (`<no stack>` for an
/// item whose data did not arrive with it).
fn spawned_items(packets: &[Captured]) -> Vec<String> {
    let mut items: BTreeMap<i32, String> = BTreeMap::new();
    for packet in packets {
        if packet.state != State::Play {
            continue;
        }
        match packet.id {
            cb::ADD_ENTITY => {
                if let Ok(add) = decode_exact::<AddEntity>(&packet.body) {
                    let item = u32::try_from(add.entity_type.0).ok().and_then(|id| {
                        plank_items::registry::entry_of("minecraft:entity_type", id)
                    }) == Some("minecraft:item");
                    if item {
                        items.insert(add.entity_id.0, "<no stack>".to_owned());
                    }
                }
            }
            cb::SET_ENTITY_DATA => {
                if let Ok(data) = decode_exact::<SetEntityData>(&packet.body)
                    && let Some(slot) = items.get_mut(&data.entity_id.0)
                {
                    for item in &data.items {
                        if let EntityDataValue::ItemStack(stack) = &item.value {
                            *slot = encoded_text(stack);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    let mut stacks: Vec<String> = items.into_values().collect();
    stacks.sort();
    stacks
}

/// Adds a `<label> drops @Alpha` row for every record in which Alpha saw item entities appear
/// (types and counts; positions and velocities are random).
fn put_drops(s: &mut TickScript<'_>) {
    let packets = packets_of(s, ALPHA);
    let mut found = Vec::new();
    for record in s.records() {
        let Some(step) = record.player(ALPHA) else {
            continue;
        };
        let from = step.delimiter.map_or(step.start, |d| d + 1);
        let items = spawned_items(packets.get(from..step.end).unwrap_or_default());
        if !items.is_empty() {
            found.push((format!("{} drops @{ALPHA}", record.label), items.join(", ")));
        }
    }
    for (label, value) in found {
        s.put(label, value);
    }
}

/// The block changes of one rendered line (`block_update` or `section_update`).
fn block_changes(line: &str) -> Vec<(BlockPos, String)> {
    fn one(text: &str) -> Option<(BlockPos, String)> {
        let end = text.find(')')?;
        let pos = debug_trace::parse_pos(&text[..=end])?;
        Some((pos, text[end + 1..].trim().to_owned()))
    }
    if let Some(rest) = line.strip_prefix("block_update ") {
        one(rest).into_iter().collect()
    } else if let Some(rest) = line
        .strip_prefix("section_update [")
        .and_then(|r| r.strip_suffix(']'))
    {
        rest.split("; ").filter_map(one).collect()
    } else {
        Vec::new()
    }
}

/// A position as an ordered key.
type Cell = (i32, i32, i32);

fn cell(pos: BlockPos) -> Cell {
    (pos.x, pos.y, pos.z)
}

/// The last state Alpha saw at each position changed in `records`.
fn last_states(records: &[StepRecord]) -> BTreeMap<Cell, String> {
    let mut states = BTreeMap::new();
    for record in records {
        for line in record.lines(ALPHA) {
            for (pos, state) in block_changes(line) {
                states.insert(cell(pos), state);
            }
        }
    }
    states
}

/// The positions Alpha last saw as a block that lava turns into when it meets water or blue ice.
fn converted_cells(records: &[StepRecord]) -> BTreeSet<Cell> {
    last_states(records)
        .into_iter()
        .filter(|(_, state)| {
            matches!(state.as_str(), "cobblestone" | "stone" | "obsidian")
                || state.starts_with("basalt")
        })
        .map(|(pos, _)| pos)
        .collect()
}

/// A saved `fluid_ticks` row with D23's excuse applied: the delay of a `flowing_lava` entry on a
/// converted cell, 30 or 120, is written `t=30|120`.
fn excuse_stale_lava(value: &str, converted: &BTreeSet<Cell>) -> String {
    let entries: Vec<String> = value
        .split(" | ")
        .map(|entry| {
            let Some(rest) = entry.strip_prefix("flowing_lava ") else {
                return entry.to_owned();
            };
            let Some(end) = rest.find(')') else {
                return entry.to_owned();
            };
            let Some(pos) = debug_trace::parse_pos(&rest[..=end]) else {
                return entry.to_owned();
            };
            let tail = &rest[end + 1..];
            for delay in [" t=30 ", " t=120 "] {
                if converted.contains(&cell(pos)) && tail.starts_with(delay) {
                    return format!(
                        "flowing_lava {} t=30|120 {}",
                        &rest[..=end],
                        &tail[delay.len()..]
                    );
                }
            }
            entry.to_owned()
        })
        .collect();
    entries.join(" | ")
}

/// Saves the game (`save-all flush`) and adds the stored tick lists of `chunks` as rows
/// `<prefix> <chunk> block_ticks` / `fluid_ticks` (D23 excuse applied).
async fn save(s: &mut TickScript<'_>, prefix: &str, chunks: &[(&str, ChunkPos)]) -> Result<()> {
    let answer = s.command("save-all flush").await?;
    if !answer.to_ascii_lowercase().contains("saved") {
        bail!("save-all flush answered {answer:?}");
    }
    let positions: Vec<ChunkPos> = chunks.iter().map(|(_, c)| *c).collect();
    let records = s.server().chunk_records(&positions)?;
    let converted = converted_cells(s.records());
    for (label, value) in tick_list_rows(&records, prefix, chunks) {
        let value = if label.ends_with("fluid_ticks") {
            excuse_stale_lava(&value, &converted)
        } else {
            value
        };
        s.put(label, value);
    }
    Ok(())
}

/// `n` steps labelled `<label> i/n`, saving after the steps listed in `saves`.
async fn steps_saving(
    s: &mut TickScript<'_>,
    label: &str,
    n: u32,
    saves: &[u32],
    chunks: &[(&str, ChunkPos)],
) -> Result<()> {
    steps_range(s, label, 1, n, saves, chunks).await
}

/// Steps `from..=n` of `n`, labelled `<label> i/n`, saving after the steps listed in `saves`.
async fn steps_range(
    s: &mut TickScript<'_>,
    label: &str,
    from: u32,
    n: u32,
    saves: &[u32],
    chunks: &[(&str, ChunkPos)],
) -> Result<()> {
    for i in from..=n {
        s.step(&format!("{label} {i}/{n}")).await?;
        if saves.contains(&i) {
            save(s, &format!("saved after {label} {i}:"), chunks).await?;
        }
    }
    Ok(())
}

/// `x y z` of a position.
fn at(pos: BlockPos) -> String {
    format!("{} {} {}", pos.x, pos.y, pos.z)
}

/// `setblock` of `block` at `pos`, strictly (no updates, nothing scheduled) or not.
fn set(pos: BlockPos, block: &str, strict: bool) -> String {
    format!(
        "setblock {} minecraft:{block}{}",
        at(pos),
        if strict { " strict" } else { "" }
    )
}

/// `fill` of the box `from`..=`to` with `block`, strictly.
fn fill(from: BlockPos, to: BlockPos, block: &str) -> String {
    format!("fill {} {} minecraft:{block} strict", at(from), at(to))
}

/// The chunk holding `pos`.
fn chunk_of(pos: BlockPos) -> ChunkPos {
    ChunkPos::new(pos.x >> 4, pos.z >> 4)
}

// =============================================================================================
// fluids_flow
// =============================================================================================

/// F1: the water source, at the corner of chunks (0, 0), (1, 0), (0, 1) and (1, 1).
const FLOW_WATER: BlockPos = p(15, -60, 15);
/// F2: the lava source, at the corner of chunks (-2, 0), (-1, 0), (-2, 1) and (-1, 1).
const FLOW_LAVA: BlockPos = p(-17, -60, 15);
/// F4: the high source, in section -3; its column falls through the border with section -4
/// (y -48 | -49) and lands at y -60.
const FLOW_HIGH: BlockPos = p(-8, -47, -16);

/// The chunks of `fluids_flow` whose tick lists are compared.
const FLOW_CHUNKS: [(&str, ChunkPos); 10] = [
    ("F1 (0, 0)", ChunkPos::new(0, 0)),
    ("F1 (1, 0)", ChunkPos::new(1, 0)),
    ("F1 (0, 1)", ChunkPos::new(0, 1)),
    ("F1 (1, 1)", ChunkPos::new(1, 1)),
    ("F2 (-2, 0)", ChunkPos::new(-2, 0)),
    ("F2 (-1, 0)", ChunkPos::new(-1, 0)),
    ("F2 (-2, 1)", ChunkPos::new(-2, 1)),
    ("F2 (-1, 1)", ChunkPos::new(-1, 1)),
    ("F4 (-1, -1)", ChunkPos::new(-1, -1)),
    ("F4 (-1, -2)", ChunkPos::new(-1, -2)),
];

fn flow(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Outcome>> + '_>> {
    Box::pin(flow_script(server))
}

async fn flow_script(server: &TickServer) -> Result<Outcome> {
    let mut s = start(server, &[]).await?;
    // Stone floors under the three flows (radius 7, 3 and 7).
    build(
        &mut s,
        &[
            fill(p(6, -61, 6), p(24, -61, 24), "stone"),
            fill(p(-22, -61, 10), p(-12, -61, 20), "stone"),
            fill(p(-17, -61, -25), p(1, -61, -7), "stone"),
        ],
    )
    .await?;
    acts(
        &mut s,
        &[
            ("F1: water source placed", &set(FLOW_WATER, "water", false)),
            ("F2: lava source placed", &set(FLOW_LAVA, "lava", false)),
            ("F4: high source placed", &set(FLOW_HIGH, "water", false)),
        ],
    )
    .await?;
    // Water rings at 5, 10, … 35; lava rings at 30, 60, 90; the column lands at 65 and its
    // rings end at 100. Saved mid-flow (12: water ring 2 ticking; 47: lava ring 1 ticking).
    steps_saving(&mut s, "flow", 110, &[12, 47, 110], &FLOW_CHUNKS).await?;
    act(
        &mut s,
        "F4: high source removed",
        &set(FLOW_HIGH, "air", false),
    )
    .await?;
    // The column empties top-down, one cell per 5 ticks, then the landing spread dries up.
    steps_saving(&mut s, "recede", 120, &[23, 120], &FLOW_CHUNKS).await?;
    finish(s).await
}

/// F1, F2, F4 and F12 (see the module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn fluids_flow() {
    let setup = TickSetup::default().with_distances(4, 4);
    let (paper, plank) = both(&setup, flow);
    check("fluids_flow", &paper, &plank);
}

// =============================================================================================
// fluids_shapes
// =============================================================================================

/// F3 A: a source with a hole 3 east and another 3 north (a tie at distance 2).
const SLOPE_A: BlockPos = p(16, -60, -16);
/// F3 B: a source with a hole 6 east, beyond the slope search.
const SLOPE_B: BlockPos = p(16, -60, 16);
/// F3 C: a source with a hole 2 east behind a stone (around the obstacle: north and south tie).
const SLOPE_C: BlockPos = p(-16, -60, -16);

/// F5: the west cell of the first row; each row is `W X E` along x (W a static source, X the gap
/// with the tested block below it, E the source placed as the trigger), rows 2 apart in z
/// inside a stone box.
const F5_ORIGIN: BlockPos = p(-24, -60, 4);
/// F5 rows: (label, fluid, block below the gap). The last two run after the game rules are
/// flipped (water conversion off, lava conversion on).
const F5_ROWS: [(&str, &str, &str); 12] = [
    ("stone", "water", "stone"),
    ("glass", "water", "glass"),
    ("leaves", "water", "oak_leaves[distance=7,persistent=true]"),
    ("carpet", "water", "white_carpet"),
    ("sign", "water", "oak_sign[rotation=0]"),
    ("pressure plate", "water", "stone_pressure_plate"),
    (
        "scaffolding",
        "water",
        "scaffolding[distance=0,bottom=false]",
    ),
    ("bottom slab", "water", "stone_slab[type=bottom]"),
    ("water source", "water", "water"),
    ("lava, rule off", "lava", "stone"),
    ("water, rule off", "water", "stone"),
    ("lava, rule on", "lava", "stone"),
];
/// How many of [`F5_ROWS`] run before the rules are flipped.
const F5_FIRST: usize = 10;

/// F6: the west cell of the first waterlogging row (`W X E` as in F5, 2 apart in z).
const F6_ORIGIN: BlockPos = p(-12, -60, 5);
/// F6 rows: (label, west and east block, gap block). The east block is placed last, without
/// `strict`, as the trigger.
const F6_ROWS: [(&str, &str, &str); 7] = [
    ("slab between sources", "water", "stone_slab[type=bottom]"),
    (
        "double slab between sources",
        "water",
        "stone_slab[type=double]",
    ),
    (
        "fence between sources",
        "water",
        "oak_fence[north=true,south=true]",
    ),
    (
        "bottom slab between waterlogged bottom slabs",
        "stone_slab[type=bottom,waterlogged=true]",
        "stone_slab[type=bottom]",
    ),
    (
        "bottom slab between waterlogged top slabs",
        "stone_slab[type=top,waterlogged=true]",
        "stone_slab[type=bottom]",
    ),
    (
        "north stairs between waterlogged upside-down south stairs",
        "stone_stairs[facing=south,half=top,shape=straight,waterlogged=true]",
        "stone_stairs[facing=north,half=bottom,shape=straight]",
    ),
    (
        "north stairs between waterlogged north stairs",
        "stone_stairs[facing=north,half=bottom,shape=straight,waterlogged=true]",
        "stone_stairs[facing=north,half=bottom,shape=straight]",
    ),
];

/// F6: waterlogged slabs over a pit, in a ring of stone: the top slab drains, the bottom one
/// does not.
const DRAIN_TOP: BlockPos = p(-4, -60, 8);
const DRAIN_BOTTOM: BlockPos = p(-4, -60, 12);

/// F6: channels at y -59 on a stone platform: the source at the west end flows east; in the
/// first, the platform cell east of the source is a waterlogged bottom slab (the hole rule stops
/// the flow above it), in the second it is stone.
const HOLE_SLAB: BlockPos = p(-12, -59, 21);
const HOLE_STONE: BlockPos = p(-12, -59, 25);

/// F8: plus-shaped pockets (a centre and four arm cells in a 5×5 of stone): waterlogged stairs
/// in each facing at the centre, then a water source among a door, a pressure plate, a sign
/// and a fence gate.
const PLUS_STAIRS: [(&str, i32); 4] = [("north", -24), ("east", -18), ("south", -12), ("west", -6)];
const PLUS_Z: i32 = -4;
const PLUS_BLOCKERS: BlockPos = p(6, -60, -4);

/// The chunks of `fluids_shapes` whose tick lists are compared.
const SHAPES_CHUNKS: [(&str, ChunkPos); 10] = [
    ("F3 A (1, -1)", ChunkPos::new(1, -1)),
    ("F3 A (1, -2)", ChunkPos::new(1, -2)),
    ("F3 B (1, 1)", ChunkPos::new(1, 1)),
    ("F3 C (-1, -1)", ChunkPos::new(-1, -1)),
    ("F5 (-2, 0)", ChunkPos::new(-2, 0)),
    ("F5 (-2, 1)", ChunkPos::new(-2, 1)),
    ("F6 (-1, 0)", ChunkPos::new(-1, 0)),
    ("F6 (-1, 1)", ChunkPos::new(-1, 1)),
    ("F8 (-2, -1)", ChunkPos::new(-2, -1)),
    ("F8 (0, -1)", ChunkPos::new(0, -1)),
];

/// The set-up of every scene of `fluids_shapes`.
fn shapes_build() -> Vec<String> {
    // F3: holes are one-deep pits in the grass layer.
    let mut c = vec![
        set(p(19, -61, -16), "air", true),
        set(p(16, -61, -19), "air", true),
        set(p(22, -61, 16), "air", true),
        set(p(-15, -60, -16), "stone", true),
        set(p(-14, -61, -16), "air", true),
    ];

    // F5: the stone box, then each row.
    let o = F5_ORIGIN;
    let rows = i32::try_from(F5_ROWS.len()).unwrap();
    c.push(fill(
        p(o.x - 1, -61, o.z - 1),
        p(o.x + 3, -60, o.z + 2 * rows - 1),
        "stone",
    ));
    for (i, (_, fluid, below)) in F5_ROWS.iter().enumerate() {
        let z = o.z + 2 * i32::try_from(i).unwrap();
        c.push(set(p(o.x, -60, z), fluid, true));
        c.push(set(p(o.x + 1, -60, z), "air", true));
        c.push(set(p(o.x + 2, -60, z), "air", true));
        c.push(set(p(o.x + 1, -61, z), below, true));
    }

    // F6 rows.
    let o = F6_ORIGIN;
    let rows = i32::try_from(F6_ROWS.len()).unwrap();
    c.push(fill(
        p(o.x - 1, -61, o.z - 1),
        p(o.x + 3, -60, o.z + 2 * rows - 1),
        "stone",
    ));
    for (i, (_, side, gap)) in F6_ROWS.iter().enumerate() {
        let z = o.z + 2 * i32::try_from(i).unwrap();
        c.push(set(p(o.x, -60, z), side, true));
        c.push(set(p(o.x + 1, -60, z), gap, true));
        c.push(set(p(o.x + 2, -60, z), "air", true));
    }

    // F6 drains: a ring of stone with the slab cell in the middle, a pit below it.
    for pos in [DRAIN_TOP, DRAIN_BOTTOM] {
        c.push(fill(
            p(pos.x - 1, -60, pos.z - 1),
            p(pos.x + 1, -60, pos.z + 1),
            "stone",
        ));
        c.push(set(p(pos.x, -61, pos.z), "air", true));
    }

    // F6 hole rule: a stone platform at y -60 under a walled channel at y -59 (x -12..-8).
    for source in [HOLE_SLAB, HOLE_STONE] {
        c.push(fill(
            p(source.x - 1, -60, source.z - 1),
            p(source.x + 5, -59, source.z + 1),
            "stone",
        ));
        c.push(fill(
            p(source.x, -59, source.z),
            p(source.x + 4, -59, source.z),
            "air",
        ));
    }
    c.push(set(
        p(HOLE_SLAB.x + 1, -60, HOLE_SLAB.z),
        "stone_slab[type=bottom,waterlogged=true]",
        true,
    ));

    // F8 pockets.
    let centres = PLUS_STAIRS
        .iter()
        .map(|(_, x)| p(*x, -60, PLUS_Z))
        .chain([PLUS_BLOCKERS]);
    for centre in centres {
        c.push(fill(
            p(centre.x - 2, -60, centre.z - 2),
            p(centre.x + 2, -60, centre.z + 2),
            "stone",
        ));
        for (dx, dz) in [(0, 0), (1, 0), (-1, 0), (0, 1), (0, -1)] {
            c.push(set(p(centre.x + dx, -60, centre.z + dz), "air", true));
        }
    }
    let b = PLUS_BLOCKERS;
    c.push(set(
        p(b.x, -60, b.z - 1),
        "oak_door[facing=north,half=lower,hinge=left,open=false,powered=false]",
        true,
    ));
    c.push(set(
        p(b.x, -59, b.z - 1),
        "oak_door[facing=north,half=upper,hinge=left,open=false,powered=false]",
        true,
    ));
    c.push(set(p(b.x, -60, b.z + 1), "stone_pressure_plate", true));
    c.push(set(p(b.x - 1, -60, b.z), "oak_sign[rotation=4]", true));
    c.push(set(
        p(b.x + 1, -60, b.z),
        "oak_fence_gate[facing=north,open=false,in_wall=false,powered=false]",
        true,
    ));
    c
}

fn shapes(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Outcome>> + '_>> {
    Box::pin(shapes_script(server))
}

async fn shapes_script(server: &TickServer) -> Result<Outcome> {
    let mut s = start(server, &[]).await?;
    build(&mut s, &shapes_build()).await?;

    // F3.
    acts(
        &mut s,
        &[
            (
                "F3 A: source between two holes",
                &set(SLOPE_A, "water", false),
            ),
            (
                "F3 B: source with a far hole",
                &set(SLOPE_B, "water", false),
            ),
            (
                "F3 C: source behind an obstacle",
                &set(SLOPE_C, "water", false),
            ),
        ],
    )
    .await?;
    // F5 (rules as by default: water conversion on, lava off).
    for (i, (label, fluid, _)) in F5_ROWS.iter().enumerate().take(F5_FIRST) {
        let z = F5_ORIGIN.z + 2 * i32::try_from(i).unwrap();
        let trigger = set(p(F5_ORIGIN.x + 2, -60, z), fluid, false);
        act(
            &mut s,
            &format!("F5 {label}: source beside the gap"),
            &trigger,
        )
        .await?;
    }
    // F6.
    for (i, (label, side, _)) in F6_ROWS.iter().enumerate() {
        let z = F6_ORIGIN.z + 2 * i32::try_from(i).unwrap();
        let trigger = set(p(F6_ORIGIN.x + 2, -60, z), side, false);
        act(&mut s, &format!("F6 {label}: east block placed"), &trigger).await?;
    }
    acts(
        &mut s,
        &[
            (
                "F6 waterlogged top slab over a pit",
                &set(DRAIN_TOP, "stone_slab[type=top,waterlogged=true]", false),
            ),
            (
                "F6 waterlogged bottom slab over a pit",
                &set(
                    DRAIN_BOTTOM,
                    "stone_slab[type=bottom,waterlogged=true]",
                    false,
                ),
            ),
            (
                "F6 channel over a waterlogged bottom slab",
                &set(HOLE_SLAB, "water", false),
            ),
            ("F6 channel over stone", &set(HOLE_STONE, "water", false)),
        ],
    )
    .await?;
    // F8.
    for (facing, x) in PLUS_STAIRS {
        act(
            &mut s,
            &format!("F8 waterlogged stairs facing {facing}"),
            &set(
                p(x, -60, PLUS_Z),
                &format!(
                    "stone_stairs[facing={facing},half=bottom,shape=straight,waterlogged=true]"
                ),
                false,
            ),
        )
        .await?;
    }
    act(
        &mut s,
        "F8 source among a door, a plate, a sign and a gate",
        &set(PLUS_BLOCKERS, "water", false),
    )
    .await?;
    steps_saving(&mut s, "shapes", 45, &[7, 12, 45], &SHAPES_CHUNKS).await?;

    // F5 with the rules flipped.
    build(
        &mut s,
        &[
            "gamerule water_source_conversion false".to_owned(),
            "gamerule lava_source_conversion true".to_owned(),
        ],
    )
    .await?;
    for (i, (label, fluid, _)) in F5_ROWS.iter().enumerate().skip(F5_FIRST) {
        let z = F5_ORIGIN.z + 2 * i32::try_from(i).unwrap();
        let trigger = set(p(F5_ORIGIN.x + 2, -60, z), fluid, false);
        act(
            &mut s,
            &format!("F5 {label}: source beside the gap"),
            &trigger,
        )
        .await?;
    }
    steps_saving(&mut s, "rules", 35, &[35], &SHAPES_CHUNKS).await?;
    finish(s).await
}

/// F3, F5, F6 and F8 (see the module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn fluids_shapes() {
    let setup = TickSetup::default().with_distances(4, 4);
    let (paper, plank) = both(&setup, shapes);
    check("fluids_shapes", &paper, &plank);
}

// =============================================================================================
// fluids_lava_water
// =============================================================================================

/// The chunks of `fluids_lava_water` whose tick lists are compared; the first holds SP1's
/// stale tick and is compared only right after it was drawn.
const LAVA_CHUNKS: [(&str, ChunkPos); 7] = [
    ("F9 SP1 (0, -2)", ChunkPos::new(0, -2)),
    ("F9 (0, -1)", ChunkPos::new(0, -1)),
    ("F9 (1, -1)", ChunkPos::new(1, -1)),
    ("F7 (-2, -1)", ChunkPos::new(-2, -1)),
    ("F7 (-1, -1)", ChunkPos::new(-1, -1)),
    ("F7 (-2, -2)", ChunkPos::new(-2, -2)),
    ("F7 (-1, -2)", ChunkPos::new(-1, -2)),
];

/// A one-wide channel along x at y -60: stone from `x0 - 1` to `x1 + 1` on rows `z - 1..=z + 1`
/// (`layers` high), the cells `x0..=x1` of row `z` cleared.
fn channel(x0: i32, x1: i32, z: i32, layers: i32) -> [String; 2] {
    [
        fill(
            p(x0 - 1, -60, z - 1),
            p(x1 + 1, -61 + layers, z + 1),
            "stone",
        ),
        fill(p(x0, -60, z), p(x1, -60, z), "air"),
    ]
}

/// The blocks of the first F7 channel (x -19 to -13), in flow order: washed away, except the
/// rail at the end, which is waterloggable (flowing water never enters it, although rails are
/// in `#washed_away_by_fluids`).
const WASH_ONE: [&str; 7] = [
    "torch",
    "redstone_wire[east=side,north=side,power=0,south=side,west=side]",
    "wheat[age=0]",
    "flower_pot",
    "white_carpet",
    "snow[layers=1]",
    "rail[shape=east_west]",
];
/// The second F7 channel (x -19 to -16).
const WASH_TWO: [&str; 4] = [
    "skeleton_skull[rotation=0]",
    "lever[face=floor,facing=north,powered=false]",
    "oak_sapling[stage=0]",
    "dandelion",
];

fn lava_water_build() -> Vec<String> {
    let mut c = Vec::new();
    // Obsidian: a static lava source two cells west of the water source that will be placed.
    c.extend(channel(10, 12, -10, 1));
    c.push(set(p(10, -60, -10), "lava", true));
    // Cobblestone: a static water source two cells east of the lava source that will be placed.
    c.extend(channel(10, 12, -14, 1));
    c.push(set(p(12, -60, -14), "water", true));
    // SP1 (stale lane): flowing lava of amount 4 east of the lava source that will be placed;
    // the water above it is written strictly after the trigger. A roof of stone keeps the water.
    c.extend(channel(10, 12, -18, 2));
    c.push(set(p(11, -60, -18), "lava[level=4]", true));
    // SP1 (rising lane): the same without water.
    c.extend(channel(10, 12, -22, 1));
    c.push(set(p(11, -60, -22), "lava[level=4]", true));
    // Stone: a shaft with water at the bottom; lava will fall from y -58.
    c.push(fill(p(15, -60, -11), p(17, -58, -9), "stone"));
    c.push(fill(p(16, -60, -10), p(16, -58, -10), "air"));
    c.push(set(p(16, -60, -10), "water", true));
    // A waterlogged slab and kelp, each walled on three sides.
    c.push(fill(p(19, -60, -11), p(21, -60, -9), "stone"));
    c.push(set(
        p(20, -60, -10),
        "stone_slab[type=bottom,waterlogged=true]",
        true,
    ));
    c.push(set(p(21, -60, -10), "air", true));
    c.push(fill(p(19, -60, -15), p(21, -60, -13), "stone"));
    c.push(set(p(20, -60, -14), "kelp[age=0]", true));
    c.push(set(p(21, -60, -14), "air", true));
    // Basalt: soul soil with blue ice east of it; lava flows onto it (row -10) or is placed on
    // it (row -14).
    c.extend(channel(24, 25, -10, 1));
    c.push(set(p(25, -61, -10), "soul_soil", true));
    c.push(set(p(26, -60, -10), "blue_ice", true));
    c.push(fill(p(23, -60, -15), p(27, -60, -13), "stone"));
    c.push(set(p(25, -60, -14), "air", true));
    c.push(set(p(25, -61, -14), "soul_soil", true));
    c.push(set(p(26, -60, -14), "blue_ice", true));

    // F7: the first channel with a source cell at x -20, a farmland under the wheat and concrete
    // powder in the north wall beside the flower pot (F11).
    c.extend(channel(-20, -13, -10, 1));
    c.push(set(p(-17, -61, -10), "farmland[moisture=0]", true));
    for (i, block) in WASH_ONE.iter().enumerate() {
        c.push(set(
            p(-19 + i32::try_from(i).unwrap(), -60, -10),
            block,
            true,
        ));
    }
    c.push(set(p(-16, -60, -11), "white_concrete_powder", true));
    c.extend(channel(-20, -16, -14, 1));
    for (i, block) in WASH_TWO.iter().enumerate() {
        c.push(set(
            p(-19 + i32::try_from(i).unwrap(), -60, -14),
            block,
            true,
        ));
    }
    // Lava and torches.
    c.extend(channel(-20, -17, -18, 1));
    for x in -19..=-17 {
        c.push(set(p(x, -60, -18), "torch", true));
    }
    c
}

fn lava_water(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Outcome>> + '_>> {
    Box::pin(lava_water_script(server))
}

async fn lava_water_script(server: &TickServer) -> Result<Outcome> {
    let mut s = start(server, &[]).await?;
    build(&mut s, &lava_water_build()).await?;
    acts(
        &mut s,
        &[
            (
                "F9 obsidian: water source two cells from a lava source",
                &set(p(12, -60, -10), "water", false),
            ),
            (
                "F9 cobblestone: lava source two cells from a water source",
                &set(p(10, -60, -14), "lava", false),
            ),
            (
                "F9 SP1 stale: lava source beside flowing lava",
                &set(p(10, -60, -18), "lava", false),
            ),
        ],
    )
    .await?;
    // SP1: the water above the flowing lava, written without updates after the trigger.
    build(&mut s, &[set(p(11, -59, -18), "water", true)]).await?;
    acts(
        &mut s,
        &[
            (
                "F9 SP1 rising: lava source beside flowing lava",
                &set(p(10, -60, -22), "lava", false),
            ),
            (
                "F9 stone: lava source above a water shaft",
                &set(p(16, -58, -10), "lava", false),
            ),
            (
                "F9 lava source beside a waterlogged slab",
                &set(p(21, -60, -10), "lava", false),
            ),
            (
                "F9 lava source beside kelp",
                &set(p(21, -60, -14), "lava", false),
            ),
            (
                "F9 basalt: lava source flowing onto soul soil",
                &set(p(24, -60, -10), "lava", false),
            ),
            (
                "F9 basalt: lava source on soul soil beside blue ice",
                &set(p(25, -60, -14), "lava", false),
            ),
            (
                "F7 water source before the washed-away blocks",
                &set(p(-20, -60, -10), "water", false),
            ),
            (
                "F7 water source before the second row",
                &set(p(-20, -60, -14), "water", false),
            ),
            (
                "F7 lava source before the torches",
                &set(p(-20, -60, -18), "lava", false),
            ),
        ],
    )
    .await?;
    // Lava rings at 30, 60 and 90. SP1's stale tick is saved right after step 30, the only
    // time its chunk is compared: later it is either gone (it drew 30 and ran on the
    // cobblestone at step 60) or pending with 120 minus the time since (D23 excuses only the
    // drawn delay).
    steps_range(&mut s, "lava", 1, 30, &[30], &LAVA_CHUNKS).await?;
    steps_range(&mut s, "lava", 31, 100, &[60, 100], &LAVA_CHUNKS[1..]).await?;
    finish(s).await
}

/// F7, F9 and F11 (see the module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn fluids_lava_water() {
    let setup = TickSetup::default().with_distances(4, 4);
    let (paper, plank) = both(&setup, lava_water);
    check("fluids_lava_water", &paper, &plank);
}

// =============================================================================================
// fluids_columns_sponge
// =============================================================================================

/// Where Alpha stands for the whole test: on the north wall of the lake, within sound range
/// (16 blocks) of both sponges.
const RIM: [f64; 3] = [-30.5, -55.0, 19.5];
/// The two bubble-column shafts (four water sources high, y -60 to -57; the base at y -61).
const SHAFT_SOUL: BlockPos = p(-38, -60, 10);
const SHAFT_MAGMA: BlockPos = p(-44, -60, 10);
/// The small pool: 5×5 water sources at y -60 around its centre, in a ring of stone.
const POOL: BlockPos = p(-30, -60, 12);
/// Spike SP2's lake: water sources x -40..-21, y -60..-56, z 20..39 in a stone box; the sponge
/// in the middle layer.
const LAKE_SPONGE: BlockPos = p(-31, -58, 29);

/// The chunks of `fluids_columns_sponge` whose tick lists are compared.
const COLUMN_CHUNKS: [(&str, ChunkPos); 6] = [
    ("shafts and pool (-3, 0)", ChunkPos::new(-3, 0)),
    ("pool (-2, 0)", ChunkPos::new(-2, 0)),
    ("lake (-3, 1)", ChunkPos::new(-3, 1)),
    ("lake (-2, 1)", ChunkPos::new(-2, 1)),
    ("lake (-3, 2)", ChunkPos::new(-3, 2)),
    ("lake (-2, 2)", ChunkPos::new(-2, 2)),
];

fn columns_build() -> Vec<String> {
    let mut c = Vec::new();
    for shaft in [SHAFT_SOUL, SHAFT_MAGMA] {
        c.push(fill(
            p(shaft.x - 1, -60, shaft.z - 1),
            p(shaft.x + 1, -56, shaft.z + 1),
            "stone",
        ));
        c.push(fill(
            p(shaft.x, -60, shaft.z),
            p(shaft.x, -57, shaft.z),
            "water",
        ));
    }
    c.push(fill(
        p(POOL.x - 3, -60, POOL.z - 3),
        p(POOL.x + 3, -60, POOL.z + 3),
        "stone",
    ));
    c.push(fill(
        p(POOL.x - 2, -60, POOL.z - 2),
        p(POOL.x + 2, -60, POOL.z + 2),
        "water",
    ));
    c.push(fill(p(-41, -61, 19), p(-20, -56, 40), "stone"));
    c.push(fill(p(-40, -60, 20), p(-21, -56, 39), "water"));
    c
}

/// A summary of a sponge's action: the cells that became air, the absorb sounds and the
/// sponge's state, as Alpha saw them.
fn sponge_summary(record: &StepRecord, sponge: BlockPos) -> String {
    let mut drained = BTreeSet::new();
    let mut sponge_states = Vec::new();
    let mut sounds = 0;
    for line in record.lines(ALPHA) {
        if line.contains("block.sponge.absorb") {
            sounds += 1;
        }
        for (pos, state) in block_changes(line) {
            if state == "air" {
                drained.insert(cell(pos));
            }
            if pos == sponge {
                sponge_states.push(state);
            }
        }
    }
    let farthest = drained
        .iter()
        .map(|&(x, y, z)| (x - sponge.x).abs() + (y - sponge.y).abs() + (z - sponge.z).abs())
        .max()
        .unwrap_or(0);
    format!(
        "{} cells to air (farthest at Manhattan distance {farthest}), {sounds} absorb sounds, \
         sponge cell {sponge_states:?}",
        drained.len()
    )
}

fn columns(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Outcome>> + '_>> {
    Box::pin(columns_script(server))
}

async fn columns_script(server: &TickServer) -> Result<Outcome> {
    let mut s = TickScript::start(server, &[ALPHA]).await?;
    s.settle_chunks(CHUNK_QUIET).await?;
    // The lake's wall must stand before Alpha stands on it (a player in the air is kicked).
    build(&mut s, &columns_build()).await?;
    s.command(&format!("tp {ALPHA} {} {} {}", RIM[0], RIM[1], RIM[2]))
        .await?;
    s.settle_chunks(CHUNK_QUIET).await?;
    s.subscribe(ALPHA, &[NEIGHBOR_UPDATES]).await?;

    // F10: the bases; the columns form 20 ticks later, bottom to top.
    let soul_base = p(SHAFT_SOUL.x, -61, SHAFT_SOUL.z);
    let magma_base = p(SHAFT_MAGMA.x, -61, SHAFT_MAGMA.z);
    acts(
        &mut s,
        &[
            (
                "F10 soul sand under a water shaft",
                &set(soul_base, "soul_sand", false),
            ),
            (
                "F10 magma under a water shaft",
                &set(magma_base, "magma_block", false),
            ),
        ],
    )
    .await?;
    steps_saving(&mut s, "columns", 25, &[3, 25], &COLUMN_CHUNKS).await?;
    // Extended upwards (the stone cap becomes water), then the soul sand becomes magma, then
    // the magma of the other shaft becomes stone.
    act(
        &mut s,
        "F10 water on top of the soul sand column",
        &set(p(SHAFT_SOUL.x, -56, SHAFT_SOUL.z), "water", false),
    )
    .await?;
    s.steps("extended", 7).await?;
    act(
        &mut s,
        "F10 soul sand replaced by magma",
        &set(soul_base, "magma_block", false),
    )
    .await?;
    s.steps("drag switched", 7).await?;
    act(
        &mut s,
        "F10 magma base replaced by stone",
        &set(magma_base, "stone", false),
    )
    .await?;
    steps_saving(&mut s, "base removed", 7, &[2], &COLUMN_CHUNKS).await?;

    // F15: the small pool, then SP2's lake.
    act(
        &mut s,
        "F15 sponge in a small pool",
        &set(POOL, "sponge", false),
    )
    .await?;
    let summary = sponge_summary(s.records().last().unwrap(), POOL);
    s.put("F15 small pool summary", summary);
    s.steps("pool", 3).await?;
    // The lake's cells go out as section updates, which a server can send after a pause
    // longer than a settle's quiet window: the action waits for them.
    let answer = s
        .command_step_awaiting(
            "F15 sponge in the lake",
            &set(LAKE_SPONGE, "sponge", false),
            ALPHA,
            cb::SECTION_BLOCKS_UPDATE,
        )
        .await?;
    println!("{:?} sponge in the lake: {}", s.kind(), answer.trim());
    let summary = sponge_summary(s.records().last().unwrap(), LAKE_SPONGE);
    s.put("F15 lake summary", summary);
    steps_saving(&mut s, "lake refills", 25, &[1, 6, 25], &COLUMN_CHUNKS).await?;
    finish(s).await
}

/// F10 and F15 (see the module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn fluids_columns_sponge() {
    let setup = TickSetup::default().with_distances(4, 4);
    let (paper, plank) = both(&setup, columns);
    check("fluids_columns_sponge", &paper, &plank);
}

// =============================================================================================
// fluids_buckets
// =============================================================================================

/// Eye heights of a standing and of a crouching player.
const STANDING_EYES: f64 = 1.62;
const CROUCHING_EYES: f64 = 1.27;

/// A bucket station: where Alpha stands (feet) and the point its look aims at.
#[derive(Clone, Copy)]
struct Station {
    feet: [f64; 3],
    target: [f64; 3],
}

/// The yaw and pitch (degrees, the game's convention: yaw 0 looks south, pitch 90 down) of a
/// look from `eyes` at `target`.
#[allow(
    clippy::cast_possible_truncation,
    reason = "angles in degrees fit an f32"
)]
fn aim(eyes: [f64; 3], target: [f64; 3]) -> (f32, f32) {
    let (dx, dy, dz) = (
        target[0] - eyes[0],
        target[1] - eyes[1],
        target[2] - eyes[2],
    );
    let yaw = (-dx).atan2(dz).to_degrees();
    let pitch = (-dy).atan2(dx.hypot(dz)).to_degrees();
    (yaw as f32, pitch as f32)
}

/// A pit (a one-deep hole in the grass layer at (6, -61, 5)); Alpha stands just south of it and
/// aims at the dirt at its bottom (an empty pit) or the water in it.
const PIT: Station = Station {
    feet: [6.5, -60.0, 6.5],
    target: [6.5, -61.0, 5.5],
};
/// A bottom slab in the grass layer at (-7, -61, 5); Alpha aims at its top.
const SLAB: Station = Station {
    feet: [-6.5, -60.0, 6.5],
    target: [-6.5, -60.5, 5.5],
};
/// The same for the sneaking rule, at (-7, -61, -7).
const SNEAK: Station = Station {
    feet: [-6.5, -60.0, -5.5],
    target: [-6.5, -60.5, -6.5],
};
/// A snow layer at (6, -60, -7) south of a stone at (6, -60, -8); Alpha aims at the stone's
/// south face, above the snow, so the bucket pours into the snow's cell.
const SNOW: Station = Station {
    feet: [6.5, -60.0, -5.5],
    target: [6.5, -59.5, -7.0],
};
/// A bottom slab at (10, -61, -1) for the lava bucket.
const LAVA_SLAB: Station = Station {
    feet: [10.5, -60.0, 0.5],
    target: [10.5, -60.5, -0.5],
};

/// The dispensers (facing west, a walled cell in front, triggered by a redstone block on top).
const DISPENSE_WATER: BlockPos = p(-10, -60, 0);
const DISPENSE_LAVA: BlockPos = p(-10, -60, -4);

/// The chunks of `fluids_buckets` whose tick lists are compared.
const BUCKET_CHUNKS: [(&str, ChunkPos); 4] = [
    ("(0, 0)", ChunkPos::new(0, 0)),
    ("(-1, 0)", ChunkPos::new(-1, 0)),
    ("(-1, -1)", ChunkPos::new(-1, -1)),
    ("(0, -1)", ChunkPos::new(0, -1)),
];

fn buckets_build() -> Vec<String> {
    let mut c = vec![
        set(p(6, -61, 5), "air", true),
        set(p(-7, -61, 5), "stone_slab[type=bottom]", true),
        set(p(-7, -61, -7), "stone_slab[type=bottom]", true),
        set(p(6, -60, -8), "stone", true),
        set(p(6, -60, -7), "snow[layers=1]", true),
        set(p(10, -61, -1), "stone_slab[type=bottom]", true),
    ];
    for (pos, item) in [
        (DISPENSE_WATER, "water_bucket"),
        (DISPENSE_LAVA, "lava_bucket"),
    ] {
        let front = p(pos.x - 1, pos.y, pos.z);
        for wall in [
            p(front.x - 1, front.y, front.z),
            p(front.x, front.y, front.z - 1),
            p(front.x, front.y, front.z + 1),
        ] {
            c.push(set(wall, "stone", true));
        }
        c.push(format!(
            "setblock {} minecraft:dispenser[facing=west,triggered=false]{{Items:[{{Slot:0b,id:\
             \"minecraft:{item}\",count:1}}]}} strict",
            at(pos)
        ));
    }
    c
}

/// Alpha stands at `station` (teleported between ticks).
async fn stand(s: &mut TickScript<'_>, station: Station) -> Result<()> {
    let [x, y, z] = station.feet;
    s.command(&format!("tp {ALPHA} {x} {y} {z}")).await?;
    Ok(())
}

/// Alpha holds one `item` in its main hand (an emptied inventory, then `give`).
async fn hold(s: &mut TickScript<'_>, item: &str) -> Result<()> {
    build(
        s,
        &[
            format!("clear {ALPHA}"),
            format!("give {ALPHA} minecraft:{item} 1"),
        ],
    )
    .await
}

/// Alpha uses its main-hand item looking at `station`'s target (`use_item`), recorded as an
/// action.
async fn use_bucket(
    s: &mut TickScript<'_>,
    label: &str,
    station: Station,
    crouching: bool,
) -> Result<()> {
    let [x, y, z] = station.feet;
    let eyes = if crouching {
        CROUCHING_EYES
    } else {
        STANDING_EYES
    };
    let (yaw, pitch) = aim([x, y + eyes, z], station.target);
    let marks = s.begin();
    let sequence = s
        .session(ALPHA)?
        .use_item(InteractionHand::MainHand, yaw, pitch)
        .await?;
    // The server handles the use on its next tick and acknowledges its sequence: wait for the
    // acknowledgement (the observed condition) so a loaded server, whose tick can take longer
    // than the quiet window, is not cut off before it answers.
    s.session(ALPHA)?
        .pump_until(Duration::from_secs(30), &mut |t| {
            t.packets.iter().any(|p| {
                p.id == cb::BLOCK_CHANGED_ACK
                    && matches!(decode_exact::<BlockChangedAck>(&p.body), Ok(ack) if ack.sequence.0 == sequence)
            })
        })
        .await?;
    s.end(label, &marks).await?;
    Ok(())
}

/// Sends Alpha's movement keys (`flags`), waits until the server has handled them and then
/// for one more server tick, in which the pose follows. Nothing of it is compared.
async fn input(s: &mut TickScript<'_>, flags: u8) -> Result<()> {
    s.session(ALPHA)?.send(&PlayerInput { flags }).await?;
    s.handled(ALPHA).await?;
    let marks = s.begin();
    s.end_unreported(&marks).await
}

/// Adds `<label> client @<player>` rows for every action: the acknowledgements and the menu
/// and inventory packets each player received (`blocks_cases::step_view`).
fn put_client_rows(s: &mut TickScript<'_>) {
    let names: BTreeMap<i32, String> = s
        .players()
        .iter()
        .filter_map(|p| Some((p.session.trace().own_entity_id()?, p.name.clone())))
        .collect();
    let mut found = Vec::new();
    for record in s
        .records()
        .iter()
        .filter(|r| r.kind == StepKind::Action && r.label != SAVE_LABEL)
    {
        for step in &record.players {
            let packets = packets_of(s, &step.name);
            let view = step_view(
                packets.get(..step.end).unwrap_or_default(),
                step.start,
                &names,
            );
            let lines: Vec<String> = view
                .blocks
                .iter()
                .filter(|l| l.starts_with("ack "))
                .chain(&view.menus)
                .cloned()
                .collect();
            let value = if lines.is_empty() {
                "-".to_owned()
            } else {
                lines.join(" | ")
            };
            found.push((format!("{} client @{}", record.label, step.name), value));
        }
    }
    for (label, value) in found {
        s.put(label, value);
    }
}

/// Adds `<label> items` rows with the saved `Items` of the block entities at `positions` (after
/// `save-all flush`).
async fn put_saved_items(s: &mut TickScript<'_>, positions: &[(&str, BlockPos)]) -> Result<()> {
    let answer = s.command("save-all flush").await?;
    if !answer.to_ascii_lowercase().contains("saved") {
        bail!("save-all flush answered {answer:?}");
    }
    let chunks: Vec<ChunkPos> = positions.iter().map(|(_, pos)| chunk_of(*pos)).collect();
    let records = s.server().chunk_records(&chunks)?;
    for (label, pos) in positions {
        let root = records.get(&chunk_of(*pos)).and_then(|r| r.nbt());
        let items = root
            .and_then(|root| match root.get("block_entities") {
                Some(Tag::List(list)) => list.iter().find_map(|entry| {
                    let Tag::Compound(entity) = entry else {
                        return None;
                    };
                    let int = |k: &str| match entity.get(k) {
                        Some(Tag::Int(v)) => Some(*v),
                        _ => None,
                    };
                    (int("x") == Some(pos.x) && int("y") == Some(pos.y) && int("z") == Some(pos.z))
                        .then(|| entity.get("Items").map_or_else(|| "-".to_owned(), canon))
                }),
                _ => None,
            })
            .unwrap_or_else(|| "<no block entity>".to_owned());
        s.put(format!("{label} saved items"), items);
    }
    Ok(())
}

fn buckets(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Outcome>> + '_>> {
    Box::pin(buckets_script(server))
}

async fn buckets_script(server: &TickServer) -> Result<Outcome> {
    let mut s = start(server, &["Bravo"]).await?;
    build(&mut s, &buckets_build()).await?;

    // A water bucket into the pit (its tick is saved before it runs), poured again into the
    // source (success without a change), then the pit emptied with a bucket.
    stand(&mut s, PIT).await?;
    hold(&mut s, "water_bucket").await?;
    use_bucket(&mut s, "pit: water bucket emptied", PIT, false).await?;
    save(&mut s, "saved after the pit:", &BUCKET_CHUNKS).await?;
    s.steps("pit", 6).await?;
    hold(&mut s, "water_bucket").await?;
    use_bucket(
        &mut s,
        "pit: water bucket poured into the source",
        PIT,
        false,
    )
    .await?;
    hold(&mut s, "bucket").await?;
    use_bucket(&mut s, "pit: bucket filled", PIT, false).await?;
    s.steps("pit emptied", 6).await?;

    // A slab waterlogged by the bucket, then drained by a bucket.
    stand(&mut s, SLAB).await?;
    hold(&mut s, "water_bucket").await?;
    use_bucket(&mut s, "slab: water bucket on a bottom slab", SLAB, false).await?;
    s.steps("slab", 6).await?;
    hold(&mut s, "bucket").await?;
    use_bucket(&mut s, "slab: bucket filled from the slab", SLAB, false).await?;
    s.steps("slab drained", 2).await?;

    // Sneaking: the slab is not waterlogged; the water goes above it. Taken back at once,
    // standing, before it could flow under the player.
    stand(&mut s, SNEAK).await?;
    input(&mut s, input_flags::SHIFT).await?;
    hold(&mut s, "water_bucket").await?;
    use_bucket(
        &mut s,
        "sneak: water bucket on a slab while sneaking",
        SNEAK,
        true,
    )
    .await?;
    input(&mut s, 0).await?;
    hold(&mut s, "bucket").await?;
    use_bucket(&mut s, "sneak: bucket filled standing", SNEAK, false).await?;
    s.steps("sneak", 6).await?;

    // A snow layer replaced by the poured water (destroyed without drops), taken back at once.
    stand(&mut s, SNOW).await?;
    hold(&mut s, "water_bucket").await?;
    use_bucket(
        &mut s,
        "snow: water bucket replaces a snow layer",
        SNOW,
        false,
    )
    .await?;
    hold(&mut s, "bucket").await?;
    use_bucket(&mut s, "snow: bucket filled", SNOW, false).await?;
    s.steps("snow", 6).await?;

    // Lava: a slab holds only water, so the lava goes above it; taken back before it flows.
    stand(&mut s, LAVA_SLAB).await?;
    hold(&mut s, "lava_bucket").await?;
    use_bucket(
        &mut s,
        "lava: lava bucket on a bottom slab",
        LAVA_SLAB,
        false,
    )
    .await?;
    save(&mut s, "saved after the lava:", &BUCKET_CHUNKS).await?;
    s.steps("lava", 3).await?;
    hold(&mut s, "bucket").await?;
    use_bucket(&mut s, "lava: bucket filled", LAVA_SLAB, false).await?;
    s.steps("lava taken", 3).await?;

    // Dispensers: powered (dispense after 4 ticks: the bucket is emptied in front), unpowered,
    // powered again (the empty bucket takes the source back).
    for (name, pos) in [("water", DISPENSE_WATER), ("lava", DISPENSE_LAVA)] {
        let power = p(pos.x, pos.y + 1, pos.z);
        act(
            &mut s,
            &format!("dispenser {name}: powered"),
            &set(power, "redstone_block", false),
        )
        .await?;
        s.steps(&format!("dispenser {name} emptying"), 5).await?;
        act(
            &mut s,
            &format!("dispenser {name}: unpowered"),
            &set(power, "air", false),
        )
        .await?;
        s.step(&format!("dispenser {name} unpowered")).await?;
        act(
            &mut s,
            &format!("dispenser {name}: powered again"),
            &set(power, "redstone_block", false),
        )
        .await?;
        s.steps(&format!("dispenser {name} filling"), 5).await?;
    }
    save(&mut s, "saved at the end:", &BUCKET_CHUNKS).await?;
    put_saved_items(
        &mut s,
        &[
            ("water dispenser", DISPENSE_WATER),
            ("lava dispenser", DISPENSE_LAVA),
        ],
    )
    .await?;
    put_client_rows(&mut s);
    finish(s).await
}

/// F14 and the bucket dispensers (see the module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn fluids_buckets() {
    let setup = TickSetup::default().with_distances(4, 4);
    let (paper, plank) = both(&setup, buckets);
    check("fluids_buckets", &paper, &plank);
}

// =============================================================================================
// fluids_wash_away_26_4
// =============================================================================================

/// A 26.4 channel along x at y -60, rows -20 (water) and -24 (lava): the flow source will be
/// placed at x 28, a torch at x 29 and a dandelion at x 30.
fn wash_away_build() -> Vec<String> {
    let mut c = Vec::new();
    for z in [-20, -24] {
        c.extend(channel(28, 32, z, 1));
        c.push(set(p(29, -60, z), "torch", true));
        c.push(set(p(30, -60, z), "dandelion", true));
    }
    c
}

fn wash_away(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Outcome>> + '_>> {
    Box::pin(wash_away_script(server))
}

async fn wash_away_script(server: &TickServer) -> Result<Outcome> {
    let mut s = start(server, &[]).await?;
    build(&mut s, &wash_away_build()).await?;
    // Water washes the torch (tick 5) and the flower (tick 10) away.
    act(
        &mut s,
        "26.4 water source before the torch and the flower",
        &set(p(28, -60, -20), "water", false),
    )
    .await?;
    s.steps("26.4 water wash", 12).await?;
    // Lava fizzes over the torch (tick 30) and the flower (tick 60); in 26.4 both burns
    // destroy the block and drop it, as the water wash does.
    act(
        &mut s,
        "26.4 lava source before the torch and the flower",
        &set(p(28, -60, -24), "lava", false),
    )
    .await?;
    s.steps("26.4 lava wash", 65).await?;
    finish(s).await
}

/// 26.4 `FlowingFluid.spreadTo`: water and lava both destroy a washed-away block (the 2001
/// level event, the drops and the extra air write) before the fluid write; the 26.3 twin is
/// `fluids_lava_water`'s F7 rows.
#[test]
#[ignore = "differential: needs Docker (throwaway Paper 26.4)"]
fn fluids_wash_away_26_4() {
    let mut setup = TickSetup::default().with_distances(4, 4);
    setup.version = plank_data::GameVersion::V26_4;
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    let (paper, plank) = both(&setup, wash_away);
    check("fluids_wash_away_26_4", &paper, &plank);
}

// =============================================================================================
// Helpers' own tests
// =============================================================================================

#[test]
fn m9_fluids_block_changes_and_d23_excuse() {
    let changes =
        block_changes("section_update [(1, -60, 2) cobblestone; (3, -60, 2) lava[level=2]]");
    assert_eq!(
        changes,
        [
            (p(1, -60, 2), "cobblestone".to_owned()),
            (p(3, -60, 2), "lava[level=2]".to_owned())
        ]
    );
    assert_eq!(
        block_changes("block_update (5, -61, 9) water[level=0]"),
        [(p(5, -61, 9), "water[level=0]".to_owned())]
    );
    assert!(block_changes("level_event 1501 (1, -60, 2) 0").is_empty());

    let converted = BTreeSet::from([(31, -60, 30)]);
    assert_eq!(
        excuse_stale_lava(
            "lava (30, -60, 30) t=30 p=0 | flowing_lava (31, -60, 30) t=120 p=0 | flowing_lava \
             (31, -60, 29) t=30 p=0",
            &converted
        ),
        "lava (30, -60, 30) t=30 p=0 | flowing_lava (31, -60, 30) t=30|120 p=0 | flowing_lava \
         (31, -60, 29) t=30 p=0"
    );
    assert_eq!(excuse_stale_lava("-", &converted), "-");
}

#[test]
fn m9_fluids_aim_follows_the_game_convention() {
    let close = |a: f32, b: f32| (a - b).abs() < 1e-3;
    // Straight north, level: yaw 180 (or -180), pitch 0.
    let (yaw, pitch) = aim([0.5, 0.0, 0.5], [0.5, 0.0, -3.5]);
    assert!(
        close(yaw.abs(), 180.0) && close(pitch, 0.0),
        "{yaw} {pitch}"
    );
    // East and 45 degrees down.
    let (yaw, pitch) = aim([0.0, 0.0, 0.0], [2.0, -2.0, 0.0]);
    assert!(close(yaw, -90.0) && close(pitch, 45.0), "{yaw} {pitch}");
    // South-west, up.
    let (yaw, pitch) = aim([0.0, 0.0, 0.0], [-1.0, 1.0, 1.0]);
    assert!(close(yaw, 45.0) && pitch < 0.0, "{yaw} {pitch}");
}
