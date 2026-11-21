//! M9 W4-TR: redstone and pistons on a throwaway Paper 26.3 and an in-process Plank, both frozen
//! and driven one game tick at a time with `/tick step 1` (RS §7.2 scenarios 1–13 and 15, M9
//! design §3 W4 and §4).
//!
//! Every test starts both servers through `plank_testkit::tick_cases` (flat, no structures,
//! offline, RCON, `random_tick_speed` 0, clear weather that stays clear, `tick freeze` before
//! anyone joins). Alpha, an operator, subscribes to `minecraft:neighbor_updates`; each scene is
//! built with `setblock … strict` / `fill … strict` (wires whose connections matter are placed
//! without `strict`, one by one, and those placements are compared too), triggered by one action
//! (a non-strict `/setblock`, a click, a menu click) and then stepped. Each step and action
//! becomes a row per player with the rendered block changes, block entity data, level events,
//! sounds and block events (`tick_cases::render`); Alpha's `neighbor_updates` trace of each record
//! is compared **exactly**, position by position, apart from the rows. At the end each script
//! runs `save-all flush` and adds rows for the saved block entities and tick lists of the chunks
//! its scenes use.
//!
//! * [`redstone_wires`]: a lever, a 16-wire line and a lamp (scenario 1); a lever on a block with
//!   a torch on top (the torch flip of `plank-game`'s `redstone_traces`); lines with observers
//!   watching the wires at the origin and at negative coordinates (scenario 2: the trace shows
//!   each wire's `HashSet` order); stair steps over stone, glass and top slabs, placed one wire
//!   at a time (scenario 3); a 10-high torch tower and a torch burnt out by eight quick toggles,
//!   level event 1502 and its restart 160 ticks later (scenario 4).
//! * [`redstone_diodes`]: a repeater chain with delays 1 to 4, a 1-tick pulse stretched by a
//!   delay-4 repeater (scenario 5); locking by a side repeater and unlocking while the input
//!   changed (scenario 6); comparators comparing and subtracting with a side wire and a side
//!   repeater, mode clicks heard by Bravo but not by the clicker (scenario 7); a comparator
//!   reading a chest edited through a menu (spike S9's timing), cauldron levels, a composter and
//!   a cake (scenario 8); an observer clock and an observer watching a wire (scenario 9); a
//!   repeater's delay cycled by use.
//! * [`redstone_pistons`]: normal and sticky pistons pushing and pulling one, two, 12 and 13
//!   blocks, obsidian, glazed terracotta, a chest and a flower (scenario 10); slime and honey
//!   structures with branches, non-adhesion and a collision (scenario 11); quasi-connectivity
//!   (scenario 12); short pulses into sticky pistons, event 2 and a spat block (scenario 13).
//!   Spike S3's first lane is at its spike position: its trace is the one `redstone_traces`
//!   pins.
//! * [`redstone_devices`]: doors, a trapdoor with a wire on top (Paper's early pop), a fence
//!   gate, note blocks (power, use, attack, an instrument change, a mob head), a copper bulb and
//!   a bell (scenario 15); droppers into a chest (with a comparator), a barrel and a furnace;
//!   dispensers dropping an item, empty, with arrows and with a carved pumpkin; crafters with a
//!   recipe and without one.
//! * [`redstone_random_ticks`]: not a differential: lit redstone ores at `random_tick_speed` 512
//!   on each server, stepped one tick at a time, each server's count of ores still lit against
//!   the analytic `N · exp(−speed · t / 4096)` within 5 σ.
//!
//! Deliberate differences are pinned in [`KNOWN_REDSTONE`] (rows) and [`KNOWN_TRACES`] (update
//! traces) with the reason; everything else must be equal.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_redstone::/)'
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
use plank_items::ItemStack;
use plank_nbt::{Compound, Tag};
use plank_protocol::packets::play::{InteractionHand, debug_subscription};
use plank_protocol::types::direction;
use plank_testkit::blocks_cases::canon;
use plank_testkit::debug_trace;
use plank_testkit::interaction::{Click, face_centre};
use plank_testkit::inventory_cases::{Expect, Known, Report, clip, compare, rows, side_by_side};
use plank_testkit::stacks;
use plank_testkit::tick_cases::{
    Kind, RenderOptions, TickScript, TickServer, TickSetup, tick_list_rows,
};
use plank_testkit::world_scan::ChunkRecord;
use plank_types::{BlockPos, ChunkPos};

// =============================================================================================
// Known differences
// =============================================================================================

/// Why the dropper facing the furnace differs (M9 design D29, §5 "Dispensers").
const NON_M9_CONTAINER: &str = "droppers treat furnaces (and the other containers M9 does not \
    model) as no container until M9b and drop the item (level events 1000 and 2000); Paper puts \
    the coal into the furnace's fuel slot, so nothing is sent and the furnace saves it (Plank also \
    saves a furnace's timers as shorts until M9b)";

/// Why the dispenser with arrows differs (M9 design D29, §5 "Dispensers").
const INERT_ENTITY_BEHAVIOUR: &str = "dispense behaviours that spawn entities are inert in M9: \
    nothing happens, no item is used and no level event is sent; Paper shoots an arrow (level \
    events 1002 and 2000) and keeps one arrow";

/// Rows where Plank differs from Paper on purpose, per test (`(test, pin)`); a pin must cover a
/// row of its test.
const KNOWN_REDSTONE: &[(&str, Known)] = &[
    (
        "redstone_devices",
        Known {
            label: "dropper into a furnace on 4/6 @Alpha",
            paper: Expect::Is("-"),
            plank: Expect::Is("level_event 1000 (4, -60, 12) 0 | level_event 2000 (4, -60, 12) 5"),
            why: NON_M9_CONTAINER,
        },
    ),
    (
        "redstone_devices",
        Known {
            label: "saved (0, 0) block entity (5, -60, 12)",
            paper: Expect::Has("Items: [{Slot: 1b, count: 1, id: \"minecraft:coal\"}]"),
            plank: Expect::Is(
                "furnace {Items: [], RecipesUsed: {}, cooking_time_spent: 0s, cooking_total_time: \
                 0s, keepPacked: 0b, lit_time_remaining: 0s, lit_total_time: 0s}",
            ),
            why: NON_M9_CONTAINER,
        },
    ),
    (
        "redstone_devices",
        Known {
            label: "dispenser with arrows on 4/6 @Alpha",
            paper: Expect::Is("level_event 1002 (8, -60, 12) 0 | level_event 2000 (8, -60, 12) 5"),
            plank: Expect::Is("-"),
            why: INERT_ENTITY_BEHAVIOUR,
        },
    ),
    (
        "redstone_devices",
        Known {
            label: "saved (0, 0) block entity (8, -60, 12)",
            paper: Expect::Is(
                "dispenser {Items: [{Slot: 0b, count: 1, id: \"minecraft:arrow\"}], keepPacked: 0b}",
            ),
            plank: Expect::Is(
                "dispenser {Items: [{Slot: 0b, count: 2, id: \"minecraft:arrow\"}], keepPacked: 0b}",
            ),
            why: INERT_ENTITY_BEHAVIOUR,
        },
    ),
];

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
const KNOWN_TRACES: &[KnownTrace] = &[];

// =============================================================================================
// Running and comparing
// =============================================================================================

const NEIGHBOR_UPDATES: i32 = debug_subscription::NEIGHBOR_UPDATES;

/// How long the join's chunks may pause before their loading counts as done.
const CHUNK_QUIET: Duration = Duration::from_millis(1500);

/// Pistons, doors, trapdoors, gates and chests draw their sound pitch from the level random.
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

/// The pins of `test`.
fn known_rows(test: &str) -> Vec<Known> {
    KNOWN_REDSTONE
        .iter()
        .filter(|(t, _)| *t == test)
        .map(|(_, k)| *k)
        .collect()
}

/// Prints every row and trace and panics with every problem: rows that differ outside the
/// pins, pins that changed or cover nothing, traces that differ outside [`KNOWN_TRACES`].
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
    let mut failures = compare(&rows, &known_rows(test));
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

/// The records whose update traces differ, outside the pins of [`KNOWN_TRACES`]. Every trace
/// is printed in full (Paper's streams feed `redstone_traces`).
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
            let positions: Vec<String> = ours
                .iter()
                .map(|p| format!("({},{},{})", p.x, p.y, p.z))
                .collect();
            println!("    Paper stream: {}", positions.join(" "));
        }
        if let Some(k) = KNOWN_TRACES.iter().find(|k| k.covers(test, label)) {
            used.insert(k.label);
            continue;
        }
        if let Err(diff) = debug_trace::compare(&ours, &theirs) {
            failures.push(format!("TRACE DIFFERENT {label} @Alpha\n{diff}"));
        }
    }
    for k in KNOWN_TRACES.iter().filter(|k| k.test == test) {
        if !used.contains(k.label) {
            failures.push(format!(
                "KNOWN TRACE DIFFERENCE WITHOUT A RECORD {} ({})",
                k.label, k.why
            ));
        }
    }
    failures
}

/// Joins `players` frozen, waits for the chunks and subscribes Alpha.
async fn start<'a>(server: &'a TickServer, players: &[&str]) -> Result<TickScript<'a>> {
    let mut s = TickScript::start(server, players).await?;
    s.settle_chunks(CHUNK_QUIET).await?;
    s.subscribe("Alpha", &[NEIGHBOR_UPDATES]).await?;
    Ok(s)
}

/// Runs `command` between ticks as a recorded action.
async fn act(s: &mut TickScript<'_>, label: &str, command: &str) -> Result<()> {
    let answer = s.command_step(label, command).await?;
    println!("{:?} `{command}`: {}", s.kind(), answer.trim());
    Ok(())
}

/// Runs the set-up `commands` between ticks without recording them; fails when one was refused.
async fn build(s: &mut TickScript<'_>, commands: &[String]) -> Result<()> {
    let commands: Vec<&str> = commands.iter().map(String::as_str).collect();
    let answers = s.commands(&commands).await?;
    for (command, answer) in commands.iter().zip(&answers) {
        let lower = answer.to_ascii_lowercase();
        let refused = [
            "could not",
            "unknown",
            "error",
            "incorrect",
            "expected",
            "invalid",
        ];
        if refused.iter().any(|word| lower.contains(word)) {
            bail!("{:?} refused `{command}`: {answer}", s.kind());
        }
    }
    Ok(())
}

/// Alpha uses its main hand on `face` of `pos`, recorded as an action.
async fn use_on(s: &mut TickScript<'_>, label: &str, pos: BlockPos, face: u8) -> Result<()> {
    let marks = s.begin();
    s.session("Alpha")?
        .use_item_on(InteractionHand::MainHand, pos, face, face_centre(face))
        .await?;
    s.end(label, &marks).await?;
    Ok(())
}

/// Alpha starts digging `pos` from above and stops at once (an attack), recorded as an action.
async fn attack(s: &mut TickScript<'_>, label: &str, pos: BlockPos) -> Result<()> {
    let marks = s.begin();
    let session = s.session("Alpha")?;
    session.start_dig(pos, direction::UP).await?;
    session.abort(pos, direction::UP).await?;
    s.end(label, &marks).await?;
    Ok(())
}

/// Teleports Alpha (set-up, not recorded).
async fn tp(s: &mut TickScript<'_>, x: f64, z: f64) -> Result<()> {
    s.command(&format!("tp Alpha {x} -60 {z}")).await?;
    Ok(())
}

fn setblock(pos: BlockPos, block: &str) -> String {
    format!("setblock {} {} {} minecraft:{block}", pos.x, pos.y, pos.z)
}

fn strict(pos: BlockPos, block: &str) -> String {
    format!("{} strict", setblock(pos, block))
}

/// A saved block entity as `<id> {fields}` (its id and position left out of the fields). An
/// empty `components` compound is left out too: Paper writes `components: {}` for every block
/// entity, Plank writes no key when there are no components (both load as no components; not an
/// M9 matter, reported to the lead).
fn block_entity_text(entity: &Compound) -> String {
    let id = entity
        .string("id")
        .unwrap_or("?")
        .trim_start_matches("minecraft:")
        .to_owned();
    let mut fields = entity.clone();
    for key in ["id", "x", "y", "z"] {
        fields.remove(key);
    }
    if fields
        .compound("components")
        .is_some_and(Compound::is_empty)
    {
        fields.remove("components");
    }
    format!("{id} {}", canon(&Tag::Compound(fields)))
}

/// `(label, value)` rows of the saved block entities of `chunks`: one row per block entity,
/// `saved <chunk> block entity (x, y, z)`, in position order (a block entity saved by one server
/// only shows as `<absent>` on the other), and `saved <chunk> block entities` with their count
/// (or why the chunk could not be read).
fn block_entity_rows(
    records: &BTreeMap<ChunkPos, ChunkRecord>,
    chunks: &[(&str, ChunkPos)],
) -> Vec<(String, String)> {
    let mut rows = Vec::new();
    for (label, pos) in chunks {
        let root = match records.get(pos).map(ChunkRecord::nbt) {
            None => {
                rows.push((
                    format!("saved {label} block entities"),
                    "<not saved>".to_owned(),
                ));
                continue;
            }
            Some(None) => {
                rows.push((
                    format!("saved {label} block entities"),
                    "<undecodable record>".to_owned(),
                ));
                continue;
            }
            Some(Some(root)) => root,
        };
        let mut entities: Vec<((i32, i32, i32), String)> = root
            .list("block_entities")
            .unwrap_or_default()
            .iter()
            .filter_map(|tag| match tag {
                Tag::Compound(c) => Some((
                    (
                        c.int("x").unwrap_or(0),
                        c.int("y").unwrap_or(0),
                        c.int("z").unwrap_or(0),
                    ),
                    block_entity_text(c),
                )),
                _ => None,
            })
            .collect();
        entities.sort();
        rows.push((
            format!("saved {label} block entities"),
            entities.len().to_string(),
        ));
        for ((x, y, z), text) in entities {
            rows.push((format!("saved {label} block entity ({x}, {y}, {z})"), text));
        }
    }
    rows
}

/// Saves the world (`save-all flush`) and adds the rows of the saved block entities and tick
/// lists of `chunks`.
async fn saved_rows(s: &mut TickScript<'_>, chunks: &[(&str, ChunkPos)]) -> Result<()> {
    let answer = s.command("save-all flush").await?;
    if !answer.to_ascii_lowercase().contains("saved") {
        bail!("save-all flush answered {answer:?}");
    }
    let positions: Vec<ChunkPos> = chunks.iter().map(|(_, c)| *c).collect();
    let records = s.server().chunk_records(&positions)?;
    for (label, value) in block_entity_rows(&records, chunks) {
        s.put(label, value);
    }
    for (label, value) in tick_list_rows(&records, "saved", chunks) {
        s.put(label, value);
    }
    Ok(())
}

/// The chunks around the spawn the scenes use, named by their coordinates.
const SPAWN_CHUNKS: [(&str, ChunkPos); 9] = [
    ("(-1, -2)", ChunkPos::new(-1, -2)),
    ("(0, -2)", ChunkPos::new(0, -2)),
    ("(-1, -1)", ChunkPos::new(-1, -1)),
    ("(0, -1)", ChunkPos::new(0, -1)),
    ("(1, -1)", ChunkPos::new(1, -1)),
    ("(-1, 0)", ChunkPos::new(-1, 0)),
    ("(0, 0)", ChunkPos::new(0, 0)),
    ("(1, 0)", ChunkPos::new(1, 0)),
    ("(0, 1)", ChunkPos::new(0, 1)),
];

// =============================================================================================
// redstone_wires
// =============================================================================================

/// Scenario 1: the lever, the first and last wire of the line, the lamp.
const LINE_LEVER: BlockPos = p(2, -60, 4);
/// The torch flip of `redstone_traces`: a stone block, a lit torch on top, a lever on its east
/// face.
const FLIP_BLOCK: BlockPos = p(-3, -60, 3);
const FLIP_TORCH: BlockPos = p(-3, -59, 3);
const FLIP_LEVER: BlockPos = p(-2, -60, 3);
/// Scenario 4: the torch tower (x -8, z 8) and the burnt-out torch.
const TOWER_X: i32 = -8;
const TOWER_Z: i32 = 8;
const BURN_BLOCK: BlockPos = p(-3, -60, -3);
const BURN_INPUT: BlockPos = p(-3, -61, -3);

fn wires(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Outcome>> + '_>> {
    Box::pin(wires_script(server))
}

async fn wires_script(server: &TickServer) -> Result<Outcome> {
    let mut s = start(server, &["Alpha"]).await?;

    // 1. Lever → 16 wires → lamp: the whole line powers in one cascade and the lamp lights at
    // once; off, the line drops at once and the lamp goes out 4 ticks later.
    build(
        &mut s,
        &[
            strict(LINE_LEVER, "lever[face=floor,facing=east,powered=false]"),
            "fill 3 -60 4 18 -60 4 minecraft:redstone_wire[east=side,west=side] strict".to_owned(),
            strict(p(19, -60, 4), "redstone_lamp[lit=false]"),
        ],
    )
    .await?;
    use_on(&mut s, "line: lever on", LINE_LEVER, direction::UP).await?;
    s.steps("line on", 2).await?;
    use_on(&mut s, "line: lever off", LINE_LEVER, direction::UP).await?;
    s.steps("line off", 5).await?;

    // The torch flip: the lever powers the torch's block, the torch goes out 2 ticks later.
    build(
        &mut s,
        &[
            strict(FLIP_BLOCK, "stone"),
            strict(FLIP_TORCH, "redstone_torch[lit=true]"),
            strict(FLIP_LEVER, "lever[face=wall,facing=east,powered=false]"),
        ],
    )
    .await?;
    use_on(&mut s, "flip: lever on", FLIP_LEVER, direction::EAST).await?;
    s.steps("flip on", 4).await?;
    use_on(&mut s, "flip: lever off", FLIP_LEVER, direction::EAST).await?;
    s.steps("flip off", 4).await?;

    // 2. Lines watched by observers, at the origin and at negative coordinates: each wire's
    // seven updates come in the `HashSet` order of its position; the observers pulse.
    build(
        &mut s,
        &[
            "fill 0 -60 0 3 -60 0 minecraft:redstone_wire[east=side,west=side] strict".to_owned(),
            "fill 0 -60 -1 3 -60 -1 minecraft:observer[facing=south] strict".to_owned(),
            "fill -12 -60 -8 -7 -60 -8 minecraft:redstone_wire[east=side,west=side] strict"
                .to_owned(),
            "fill -12 -60 -7 -7 -60 -7 minecraft:observer[facing=north] strict".to_owned(),
        ],
    )
    .await?;
    act(
        &mut s,
        "origin: source placed",
        &setblock(p(-1, -60, 0), "redstone_block"),
    )
    .await?;
    s.steps("origin on", 5).await?;
    act(
        &mut s,
        "origin: source removed",
        &setblock(p(-1, -60, 0), "air"),
    )
    .await?;
    s.steps("origin off", 5).await?;
    act(
        &mut s,
        "negative: source placed",
        &setblock(p(-6, -60, -8), "redstone_block"),
    )
    .await?;
    s.steps("negative on", 5).await?;
    act(
        &mut s,
        "negative: source removed",
        &setblock(p(-6, -60, -8), "air"),
    )
    .await?;
    s.steps("negative off", 5).await?;

    // 3. Stair steps. Lane A (z -14): up two stone steps, down onto glass, up a glass step
    // (power climbs it), down from the glass (power does not follow), along a top slab. Lane B
    // (z -18): up two top slabs (power climbs), down onto a top slab (it does not). The wires
    // are placed one at a time without `strict`, so each server computes their connections.
    build(
        &mut s,
        &[
            strict(p(2, -60, -14), "stone"),
            strict(p(3, -60, -14), "stone"),
            strict(p(3, -59, -14), "stone"),
            strict(p(4, -60, -14), "glass"),
            strict(p(5, -60, -14), "glass"),
            strict(p(5, -59, -14), "glass"),
            strict(p(6, -60, -14), "stone"),
            strict(p(7, -60, -14), "smooth_stone_slab[type=top]"),
            strict(p(2, -60, -18), "smooth_stone_slab[type=top]"),
            strict(p(3, -59, -18), "smooth_stone_slab[type=top]"),
            strict(p(4, -60, -18), "smooth_stone_slab[type=top]"),
        ],
    )
    .await?;
    for (lane, wires) in [
        (
            "A",
            &[
                p(1, -60, -14),
                p(2, -59, -14),
                p(3, -58, -14),
                p(4, -59, -14),
                p(5, -58, -14),
                p(6, -59, -14),
                p(7, -59, -14),
            ][..],
        ),
        (
            "B",
            &[
                p(1, -60, -18),
                p(2, -59, -18),
                p(3, -58, -18),
                p(4, -59, -18),
            ][..],
        ),
    ] {
        for (i, wire) in wires.iter().enumerate() {
            act(
                &mut s,
                &format!("steps {lane}: wire {} placed", i + 1),
                &setblock(*wire, "redstone_wire"),
            )
            .await?;
        }
    }
    for (lane, source) in [("A", p(0, -60, -14)), ("B", p(0, -60, -18))] {
        act(
            &mut s,
            &format!("steps {lane}: source placed"),
            &setblock(source, "redstone_block"),
        )
        .await?;
        s.step(&format!("steps {lane} on")).await?;
        act(
            &mut s,
            &format!("steps {lane}: source removed"),
            &setblock(source, "air"),
        )
        .await?;
        s.step(&format!("steps {lane} off")).await?;
    }

    // 4. The torch tower: blocks and torches alternating, 10 high, fed through a repeater into
    // the bottom block; each torch flips 2 ticks after the one below it.
    let mut tower = Vec::new();
    for level in 0..5 {
        let y = -60 + 2 * level;
        tower.push(strict(p(TOWER_X, y, TOWER_Z), "stone"));
        let lit = level % 2 == 0;
        tower.push(strict(
            p(TOWER_X, y + 1, TOWER_Z),
            &format!("redstone_torch[lit={lit}]"),
        ));
    }
    tower.push(strict(
        p(TOWER_X + 1, -60, TOWER_Z),
        "repeater[facing=west,delay=1,locked=false,powered=false]",
    ));
    build(&mut s, &tower).await?;
    let tower_input = p(TOWER_X + 2, -60, TOWER_Z);
    act(
        &mut s,
        "tower: input placed",
        &setblock(tower_input, "redstone_block"),
    )
    .await?;
    s.steps("tower on", 13).await?;
    act(
        &mut s,
        "tower: input removed",
        &setblock(tower_input, "air"),
    )
    .await?;
    s.steps("tower off", 13).await?;

    // 4. Burnout: a torch on top of a block powered by a torch below it (in the grass layer),
    // the lower torch placed and removed by `/setblock`: the upper torch turns off 2 ticks
    // after each placement; its eighth turn-off within 60 ticks burns it out (level event 1502,
    // a tick in 160). The lower torch removed, the upper one relights at that tick.
    build(
        &mut s,
        &[
            strict(BURN_BLOCK, "stone"),
            strict(p(-3, -59, -3), "redstone_torch[lit=true]"),
        ],
    )
    .await?;
    for cycle in 1..=8 {
        act(
            &mut s,
            &format!("burnout {cycle}: input placed"),
            &setblock(BURN_INPUT, "redstone_torch"),
        )
        .await?;
        s.steps(&format!("burnout {cycle} on"), 2).await?;
        act(
            &mut s,
            &format!("burnout {cycle}: input removed"),
            &setblock(BURN_INPUT, "air"),
        )
        .await?;
        if cycle < 8 {
            s.steps(&format!("burnout {cycle} off"), 2).await?;
        }
    }
    s.steps("burnt out", 3).await?;
    // 150 more ticks at once (not compared), then one at a time to the restart (160 after the
    // eighth turn-off).
    s.command("tick step 150").await?;
    s.wait(Duration::from_secs(10)).await?;
    s.steps("burnout restart", 9).await?;

    saved_rows(&mut s, &SPAWN_CHUNKS).await?;
    let outcome = Outcome::of(&s);
    s.finish().await?;
    Ok(outcome)
}

/// Scenarios 1–4 (see the module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn redstone_wires() {
    let setup = TickSetup::default().with_distances(4, 4);
    let (paper, plank) = both(&setup, wires);
    check("redstone_wires", &paper, &plank);
}

// =============================================================================================
// redstone_diodes
// =============================================================================================

/// Scenario 7: comparator C1 (side wire) and C2 (side repeater).
const C1: BlockPos = p(10, -60, 4);
const C2: BlockPos = p(6, -60, 12);
/// Scenario 8: the chest, its comparator and lamp (spike S9's build, moved).
const S9_CHEST: BlockPos = p(0, -60, -20);
/// Scenario 5's chain, for the delay cycling.
const CHAIN_LAST: BlockPos = p(8, -60, -6);

fn diodes(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Outcome>> + '_>> {
    Box::pin(diodes_script(server))
}

async fn diodes_script(server: &TickServer) -> Result<Outcome> {
    let mut s = start(server, &["Alpha", "Bravo"]).await?;
    // Bravo keeps an empty hand at the spawn; Alpha selects hotbar slot 1 (empty) for clicks.
    s.session("Alpha")?.set_carried_item(1).await?;

    // 5. A chain of repeaters with delays 1 to 4 into a lamp; a 1-tick pulse into a delay-4
    // repeater (stretched to 8 ticks).
    let mut commands = Vec::new();
    for (i, x) in (5..=8).enumerate() {
        commands.push(strict(
            p(x, -60, -6),
            &format!(
                "repeater[facing=west,delay={},locked=false,powered=false]",
                i + 1
            ),
        ));
    }
    commands.push(strict(p(9, -60, -6), "redstone_lamp[lit=false]"));
    commands.push(strict(
        p(5, -60, -9),
        "repeater[facing=west,delay=4,locked=false,powered=false]",
    ));
    commands.push(strict(p(6, -60, -9), "redstone_lamp[lit=false]"));
    build(&mut s, &commands).await?;
    act(
        &mut s,
        "chain: input placed",
        &setblock(p(4, -60, -6), "redstone_block"),
    )
    .await?;
    s.steps("chain on", 22).await?;
    act(
        &mut s,
        "chain: input removed",
        &setblock(p(4, -60, -6), "air"),
    )
    .await?;
    s.steps("chain off", 26).await?;
    act(
        &mut s,
        "pulse: input placed",
        &setblock(p(4, -60, -9), "redstone_block"),
    )
    .await?;
    s.step("pulse 1").await?;
    act(
        &mut s,
        "pulse: input removed",
        &setblock(p(4, -60, -9), "air"),
    )
    .await?;
    s.steps("pulse", 22).await?;

    // 6. Locking: repeater R (input west) with a lamp, side repeater S north of it facing into
    // its side. S on locks R; R's input changes while locked (nothing); S off unlocks R, which
    // then turns on; S on again locks R powered; R's input goes (nothing); S off: R turns off.
    build(
        &mut s,
        &[
            strict(
                p(5, -60, -12),
                "repeater[facing=west,delay=1,locked=false,powered=false]",
            ),
            strict(p(6, -60, -12), "redstone_lamp[lit=false]"),
            strict(
                p(5, -60, -13),
                "repeater[facing=north,delay=1,locked=false,powered=false]",
            ),
        ],
    )
    .await?;
    let (r_input, s_input) = (p(4, -60, -12), p(5, -60, -14));
    act(
        &mut s,
        "lock: side on",
        &setblock(s_input, "redstone_block"),
    )
    .await?;
    s.steps("lock 1", 3).await?;
    act(
        &mut s,
        "lock: input on while locked",
        &setblock(r_input, "redstone_block"),
    )
    .await?;
    s.steps("lock 2", 3).await?;
    act(&mut s, "lock: side off", &setblock(s_input, "air")).await?;
    s.steps("lock 3", 6).await?;
    act(
        &mut s,
        "lock: side on again",
        &setblock(s_input, "redstone_block"),
    )
    .await?;
    s.steps("lock 4", 3).await?;
    act(
        &mut s,
        "lock: input off while locked",
        &setblock(r_input, "air"),
    )
    .await?;
    s.steps("lock 5", 3).await?;
    act(&mut s, "lock: side off again", &setblock(s_input, "air")).await?;
    s.steps("lock 6", 8).await?;

    // 7. Comparators. C1: rear input 13 through three wires, side input 12 through four
    // wires, output through two wires into a lamp. C2: rear input a redstone block, side input
    // a repeater. Mode clicks: Bravo hears them, Alpha (the clicker) does not; the output
    // changes in the click.
    build(
        &mut s,
        &[
            "fill 7 -60 4 9 -60 4 minecraft:redstone_wire[east=side,west=side] strict".to_owned(),
            strict(C1, "comparator[facing=west,mode=compare,powered=false]"),
            "fill 11 -60 4 12 -60 4 minecraft:redstone_wire[east=side,west=side] strict".to_owned(),
            strict(p(13, -60, 4), "redstone_lamp[lit=false]"),
            "fill 10 -60 5 10 -60 8 minecraft:redstone_wire[north=side,south=side] strict"
                .to_owned(),
            strict(C2, "comparator[facing=west,mode=compare,powered=false]"),
            strict(
                p(6, -60, 13),
                "repeater[facing=south,delay=1,locked=false,powered=false]",
            ),
            strict(p(7, -60, 12), "redstone_wire[east=side,west=side]"),
            strict(p(8, -60, 12), "redstone_lamp[lit=false]"),
        ],
    )
    .await?;
    act(
        &mut s,
        "C1: rear on",
        &setblock(p(6, -60, 4), "redstone_block"),
    )
    .await?;
    s.steps("C1 rear", 4).await?;
    act(
        &mut s,
        "C1: side on",
        &setblock(p(10, -60, 9), "redstone_block"),
    )
    .await?;
    s.steps("C1 side", 3).await?;
    tp(&mut s, 10.5, 1.5).await?;
    use_on(&mut s, "C1: clicked to subtract", C1, direction::UP).await?;
    s.steps("C1 subtract", 3).await?;
    use_on(&mut s, "C1: clicked to compare", C1, direction::UP).await?;
    s.steps("C1 compare", 3).await?;
    act(&mut s, "C1: side off", &setblock(p(10, -60, 9), "air")).await?;
    s.steps("C1 side off", 3).await?;
    act(&mut s, "C1: rear off", &setblock(p(6, -60, 4), "air")).await?;
    s.steps("C1 rear off", 6).await?;
    act(
        &mut s,
        "C2: rear on",
        &setblock(p(5, -60, 12), "redstone_block"),
    )
    .await?;
    s.steps("C2 rear", 3).await?;
    act(
        &mut s,
        "C2: side repeater input on",
        &setblock(p(6, -60, 14), "redstone_block"),
    )
    .await?;
    s.steps("C2 side", 4).await?;
    tp(&mut s, 6.5, 10.5).await?;
    use_on(&mut s, "C2: clicked to subtract", C2, direction::UP).await?;
    s.steps("C2 subtract", 3).await?;
    act(
        &mut s,
        "C2: side repeater input off",
        &setblock(p(6, -60, 14), "air"),
    )
    .await?;
    s.steps("C2 side off", 5).await?;

    // A repeater's delay cycled by use (scenario 5's last repeater: 4 → 1 → 2).
    tp(&mut s, 8.5, -3.5).await?;
    use_on(&mut s, "repeater: delay cycled", CHAIN_LAST, direction::UP).await?;
    use_on(
        &mut s,
        "repeater: delay cycled again",
        CHAIN_LAST,
        direction::UP,
    )
    .await?;
    s.step("repeater cycled").await?;

    // 8. Comparators reading a cauldron, a composter and a cake set by `/setblock` (the output
    // signal step), each with two wires to show the level.
    let mut commands = Vec::new();
    for z in [-24, -27, -30] {
        commands.push(strict(
            p(5, -60, z),
            "comparator[facing=west,mode=compare,powered=false]",
        ));
        commands.push(format!(
            "fill 6 -60 {z} 7 -60 {z} minecraft:redstone_wire[east=side,west=side] strict"
        ));
    }
    commands.push(strict(p(4, -60, -24), "cauldron"));
    commands.push(strict(p(4, -60, -27), "composter[level=0]"));
    commands.push(strict(p(4, -60, -30), "cake[bites=0]"));
    build(&mut s, &commands).await?;
    for (label, z, states) in [
        (
            "cauldron",
            -24,
            &[
                "water_cauldron[level=1]",
                "water_cauldron[level=3]",
                "cauldron",
            ][..],
        ),
        (
            "composter",
            -27,
            &[
                "composter[level=3]",
                "composter[level=8]",
                "composter[level=0]",
            ][..],
        ),
        ("cake", -30, &["cake[bites=6]", "cake[bites=2]"][..]),
    ] {
        for state in states {
            act(
                &mut s,
                &format!("{label}: set to {state}"),
                &setblock(p(4, -60, z), state),
            )
            .await?;
            s.steps(&format!("{label} {state}"), 3).await?;
        }
    }

    // 8. The chest edited through a menu (spike S9): the comparator ticks 2 game ticks after
    // the click that changed the chest. Chest sounds draw their pitch from the level random.
    s.set_options(NO_PITCH);
    build(
        &mut s,
        &[
            strict(S9_CHEST, "chest[facing=north]"),
            strict(
                p(1, -60, -20),
                "comparator[facing=west,mode=compare,powered=false]",
            ),
            strict(p(2, -60, -20), "redstone_lamp[lit=false]"),
            "give Alpha minecraft:stone 64".to_owned(),
        ],
    )
    .await?;
    s.session("Alpha")?.set_carried_item(0).await?;
    tp(&mut s, 0.5, -22.5).await?;
    let marks = s.begin();
    s.session("Alpha")?
        .use_item_on(
            InteractionHand::MainHand,
            S9_CHEST,
            direction::UP,
            face_centre(direction::UP),
        )
        .await?;
    let window = wait_menu(&mut s).await?;
    s.end("S9: chest opened", &marks).await?;
    s.step("S9 opened").await?;
    let stone = stacks::stack("stone", 64)?;
    let marks = s.begin();
    s.session("Alpha")?
        .click(
            &Click::pickup(window, 54, 0)
                .changed(54, ItemStack::EMPTY)
                .carrying(stone.clone()),
        )
        .await?;
    s.end("S9: stone picked up from the hotbar", &marks).await?;
    let marks = s.begin();
    s.session("Alpha")?
        .click(
            &Click::pickup(window, 0, 0)
                .changed(0, stone.clone())
                .carrying(ItemStack::EMPTY),
        )
        .await?;
    s.end("S9: stone put into the chest", &marks).await?;
    s.steps("S9 filled", 3).await?;
    let marks = s.begin();
    s.session("Alpha")?
        .click(
            &Click::pickup(window, 0, 0)
                .changed(0, ItemStack::EMPTY)
                .carrying(stone.clone()),
        )
        .await?;
    s.end("S9: stone taken out of the chest", &marks).await?;
    s.steps("S9 emptied", 6).await?;
    let marks = s.begin();
    s.session("Alpha")?.close(window).await?;
    s.end("S9: menu closed", &marks).await?;
    s.steps("S9 closed", 6).await?;
    s.set_options(RenderOptions::default());

    // 9. An observer clock (two observers facing each other, started by placing the second)
    // stopped after 12 ticks by removing it; an observer watching a wire, its back into a lamp.
    build(
        &mut s,
        &[
            strict(p(14, -60, -8), "observer[facing=east,powered=false]"),
            "fill 19 -60 -12 20 -60 -12 minecraft:redstone_wire[east=side,west=side] strict"
                .to_owned(),
            strict(p(20, -60, -11), "observer[facing=north,powered=false]"),
            strict(p(20, -60, -10), "redstone_lamp[lit=false]"),
        ],
    )
    .await?;
    act(
        &mut s,
        "clock: second observer placed",
        &setblock(p(15, -60, -8), "observer[facing=west]"),
    )
    .await?;
    s.steps("clock", 12).await?;
    act(
        &mut s,
        "clock: second observer removed",
        &setblock(p(15, -60, -8), "air"),
    )
    .await?;
    s.steps("clock stopped", 6).await?;
    act(
        &mut s,
        "watcher: wire powered",
        &setblock(p(18, -60, -12), "redstone_block"),
    )
    .await?;
    s.steps("watcher on", 10).await?;
    act(
        &mut s,
        "watcher: wire unpowered",
        &setblock(p(18, -60, -12), "air"),
    )
    .await?;
    s.steps("watcher off", 10).await?;

    saved_rows(&mut s, &SPAWN_CHUNKS).await?;
    let outcome = Outcome::of(&s);
    s.finish().await?;
    Ok(outcome)
}

/// Reads Alpha until it has a menu open (at most 5 s); returns its container id.
async fn wait_menu(s: &mut TickScript<'_>) -> Result<i32> {
    let session = s.session("Alpha")?;
    for _ in 0..100 {
        if let Some(open) = session.menu_view()?.open {
            return Ok(open);
        }
        session.pump_for(Duration::from_millis(50)).await?;
    }
    bail!("no menu opened within 5 s")
}

/// Scenarios 5–9 (see the module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn redstone_diodes() {
    let setup = TickSetup::default()
        .with_distances(4, 4)
        .with_operators(&["Alpha"]);
    let (paper, plank) = both(&setup, diodes);
    check("redstone_diodes", &paper, &plank);
}

// =============================================================================================
// redstone_pistons
// =============================================================================================

/// The height of the floating piston lanes (spike S3: nothing for slime to stick to).
const LANE_Y: i32 = -57;

/// A piston lane at `z`: the piston at x 0 facing east, the blocks in front from x 1 on, the
/// extra blocks anywhere, and how the piston is powered.
struct Lane {
    name: &'static str,
    z: i32,
    piston: &'static str,
    front: &'static [&'static str],
    /// `(dx, dy, dz, block)` relative to the piston.
    extra: &'static [(i32, i32, i32, &'static str)],
    /// Steps after the power goes on and after it goes off.
    steps: (u32, u32),
}

const LANES: &[Lane] = &[
    // Scenario 10 (lane 0 is spike S3's first lane, at its position).
    Lane {
        name: "push 2",
        z: 0,
        piston: "piston",
        front: &["stone", "oak_planks"],
        extra: &[],
        steps: (4, 4),
    },
    Lane {
        name: "sticky pull 1",
        z: 4,
        piston: "sticky_piston",
        front: &["stone", "oak_planks"],
        extra: &[],
        steps: (4, 4),
    },
    Lane {
        name: "slime pull 2",
        z: 8,
        piston: "sticky_piston",
        front: &["slime_block", "stone"],
        extra: &[],
        steps: (4, 4),
    },
    Lane {
        name: "push 12",
        z: 12,
        piston: "piston",
        front: &["stone"; 12],
        extra: &[],
        steps: (4, 4),
    },
    Lane {
        name: "push 13",
        z: 16,
        piston: "sticky_piston",
        front: &["stone"; 13],
        extra: &[],
        steps: (2, 2),
    },
    Lane {
        name: "obsidian",
        z: 20,
        piston: "sticky_piston",
        front: &["obsidian"],
        extra: &[],
        steps: (2, 2),
    },
    Lane {
        name: "glazed terracotta",
        z: 24,
        piston: "sticky_piston",
        front: &["white_glazed_terracotta"],
        extra: &[],
        steps: (4, 4),
    },
    Lane {
        name: "chest",
        z: 28,
        piston: "piston",
        front: &["chest[facing=north]"],
        extra: &[],
        steps: (2, 2),
    },
    Lane {
        name: "flower",
        z: 32,
        piston: "piston",
        front: &["poppy"],
        extra: &[(1, -1, 0, "dirt")],
        steps: (4, 4),
    },
    // Scenario 11.
    Lane {
        name: "slime branch",
        z: 36,
        piston: "sticky_piston",
        front: &["slime_block"],
        extra: &[
            (1, 0, 1, "stone"),
            (1, 1, 0, "oak_planks"),
            (1, -1, 0, "stone"),
        ],
        steps: (4, 4),
    },
    Lane {
        name: "slime and honey",
        z: 40,
        piston: "sticky_piston",
        front: &["slime_block", "honey_block"],
        extra: &[(2, 1, 0, "stone"), (1, 0, 1, "oak_planks")],
        steps: (4, 4),
    },
    Lane {
        name: "slime collision",
        z: 44,
        piston: "sticky_piston",
        front: &["slime_block", "slime_block"],
        extra: &[
            (1, 1, 0, "slime_block"),
            (2, 1, 0, "stone"),
            (3, 1, 0, "oak_planks"),
        ],
        steps: (4, 4),
    },
];

fn pistons(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Outcome>> + '_>> {
    Box::pin(pistons_script(server))
}

async fn pistons_script(server: &TickServer) -> Result<Outcome> {
    let mut s = start(server, &["Alpha"]).await?.with_options(NO_PITCH);
    let y = LANE_Y;

    // Scenarios 10 and 11: each lane powered by a redstone block west of its piston, stepped,
    // then unpowered and stepped.
    for lane in LANES {
        let piston = p(0, y, lane.z);
        let mut commands = vec![strict(piston, &format!("{}[facing=east]", lane.piston))];
        for (i, block) in lane.front.iter().enumerate() {
            let x = i32::try_from(i).unwrap() + 1;
            commands.push(strict(p(x, y, lane.z), block));
        }
        for (dx, dy, dz, block) in lane.extra {
            commands.push(strict(p(*dx, y + dy, lane.z + dz), block));
        }
        build(&mut s, &commands).await?;
        let power = p(-1, y, lane.z);
        act(
            &mut s,
            &format!("{}: powered", lane.name),
            &setblock(power, "redstone_block"),
        )
        .await?;
        s.steps(&format!("{} on", lane.name), lane.steps.0).await?;
        act(
            &mut s,
            &format!("{}: unpowered", lane.name),
            &setblock(power, "air"),
        )
        .await?;
        s.steps(&format!("{} off", lane.name), lane.steps.1).await?;
    }

    // Scenario 12: quasi-connectivity. A redstone block two above the piston powers the block
    // above it, placed strictly: nothing happens until the piston is updated (a block placed
    // below it). Removing the redstone block does not update the piston either.
    let qc = p(0, y, 48);
    build(
        &mut s,
        &[
            strict(qc, "piston[facing=east]"),
            strict(p(1, y, 48), "stone"),
            strict(p(0, y + 2, 48), "redstone_block"),
        ],
    )
    .await?;
    s.steps("qc powered strictly", 2).await?;
    act(&mut s, "qc: budded", &setblock(p(0, y - 1, 48), "stone")).await?;
    s.steps("qc budded", 4).await?;
    act(
        &mut s,
        "qc: power removed",
        &setblock(p(0, y + 2, 48), "air"),
    )
    .await?;
    s.steps("qc power removed", 2).await?;
    act(
        &mut s,
        "qc: budded again",
        &setblock(p(0, y - 1, 48), "air"),
    )
    .await?;
    s.steps("qc budded again", 4).await?;

    // Scenario 13: short pulses into sticky pistons. A: power for one tick (removed right after
    // the event tick: event 2, the block is spat out). B: power for two ticks (event 1, pulled
    // back). C: an observer's 2-tick pulse.
    for (name, z, on_steps) in [("pulse 1", 52, 1), ("pulse 2", 56, 2)] {
        build(
            &mut s,
            &[
                strict(p(0, y, z), "sticky_piston[facing=east]"),
                strict(p(1, y, z), "stone"),
            ],
        )
        .await?;
        act(
            &mut s,
            &format!("{name}: powered"),
            &setblock(p(-1, y, z), "redstone_block"),
        )
        .await?;
        s.steps(&format!("{name} on"), on_steps).await?;
        act(
            &mut s,
            &format!("{name}: unpowered"),
            &setblock(p(-1, y, z), "air"),
        )
        .await?;
        s.steps(&format!("{name} off"), 4).await?;
    }
    build(
        &mut s,
        &[
            strict(p(0, y, 60), "sticky_piston[facing=east]"),
            strict(p(1, y, 60), "stone"),
            strict(p(-1, y, 60), "observer[facing=west,powered=false]"),
        ],
    )
    .await?;
    act(
        &mut s,
        "observer pulse: block in front of the observer",
        &setblock(p(-2, y, 60), "stone"),
    )
    .await?;
    s.steps("observer pulse", 8).await?;

    // The moving pistons as saved while the blocks move (D32's write-through): after the event
    // tick T and after T+1. Paper writes only chunks with unsaved changes and a moving piston's
    // progress does not mark its chunk, so before the second save a block is set strictly in the
    // same chunk (Plank writes the chunk either way).
    let moving = ChunkPos::new(0, -1);
    build(
        &mut s,
        &[
            strict(p(0, y, -8), "sticky_piston[facing=east]"),
            strict(p(1, y, -8), "stone"),
            strict(p(2, y, -8), "oak_planks"),
        ],
    )
    .await?;
    act(
        &mut s,
        "saved while moving: powered",
        &setblock(p(-1, y, -8), "redstone_block"),
    )
    .await?;
    s.step("saved while moving 1").await?;
    saved_rows(&mut s, &[("(0, -1) after T", moving)]).await?;
    s.step("saved while moving 2").await?;
    build(&mut s, &[strict(p(8, y, -12), "stone")]).await?;
    saved_rows(&mut s, &[("(0, -1) after T+1", moving)]).await?;
    s.steps("saved while moving landing", 2).await?;

    let chunks = [
        ("(-1, 0)", ChunkPos::new(-1, 0)),
        ("(0, 0)", ChunkPos::new(0, 0)),
        ("(0, 1)", ChunkPos::new(0, 1)),
        ("(0, 2)", ChunkPos::new(0, 2)),
        ("(0, 3)", ChunkPos::new(0, 3)),
        ("(-1, 3)", ChunkPos::new(-1, 3)),
    ];
    saved_rows(&mut s, &chunks).await?;
    let outcome = Outcome::of(&s);
    s.finish().await?;
    Ok(outcome)
}

/// Scenarios 10–13 (see the module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn redstone_pistons() {
    let setup = TickSetup::default().with_distances(4, 4);
    let (paper, plank) = both(&setup, pistons);
    check("redstone_pistons", &paper, &plank);
}

// =============================================================================================
// redstone_devices
// =============================================================================================

/// The note block Alpha uses and attacks (spike S7's position).
const NOTE: BlockPos = p(-2, -60, 2);

fn devices(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Outcome>> + '_>> {
    Box::pin(devices_script(server))
}

/// One powered device: a label, the block (powered from the east, or from the north when its
/// front faces east), the steps after each power change.
struct Device {
    name: &'static str,
    pos: BlockPos,
    /// Steps after power on and after power off.
    steps: (u32, u32),
}

const DEVICES: &[Device] = &[
    Device {
        name: "oak door",
        pos: p(4, -60, -4),
        steps: (2, 2),
    },
    Device {
        name: "iron door",
        pos: p(4, -60, -7),
        steps: (2, 2),
    },
    Device {
        name: "trapdoor under a wire",
        pos: p(4, -60, -10),
        steps: (2, 2),
    },
    Device {
        name: "fence gate",
        pos: p(4, -60, -13),
        steps: (2, 2),
    },
    Device {
        name: "note block",
        pos: p(8, -60, -4),
        steps: (2, 2),
    },
    Device {
        name: "bell note block",
        pos: p(8, -60, -7),
        steps: (2, 2),
    },
    Device {
        name: "head note block",
        pos: p(8, -60, -10),
        steps: (2, 2),
    },
    Device {
        name: "copper bulb",
        pos: p(12, -60, -4),
        steps: (2, 2),
    },
    Device {
        name: "bell",
        pos: p(12, -60, -7),
        steps: (2, 2),
    },
    Device {
        name: "dropper into a chest",
        pos: p(4, -60, 4),
        steps: (6, 2),
    },
    Device {
        name: "dropper into a barrel",
        pos: p(4, -60, 8),
        steps: (6, 2),
    },
    Device {
        name: "dropper into a furnace",
        pos: p(4, -60, 12),
        steps: (6, 2),
    },
    Device {
        name: "dispenser with stone",
        pos: p(8, -60, 4),
        steps: (6, 2),
    },
    Device {
        name: "empty dispenser",
        pos: p(8, -60, 8),
        steps: (6, 2),
    },
    Device {
        name: "dispenser with arrows",
        pos: p(8, -60, 12),
        steps: (6, 2),
    },
    Device {
        name: "dispenser with a carved pumpkin",
        pos: p(8, -60, 16),
        steps: (6, 2),
    },
    Device {
        name: "crafter with a recipe",
        pos: p(12, -60, 4),
        steps: (10, 2),
    },
    Device {
        name: "crafter without a recipe",
        pos: p(12, -60, 8),
        steps: (8, 2),
    },
];

/// The strict set-up of [`DEVICES`] (and the note block Alpha uses).
fn devices_build() -> Vec<String> {
    let at = |x: i32, y: i32, z: i32, block: &str| strict(p(x, y, z), block);
    vec![
        at(
            4,
            -60,
            -4,
            "oak_door[half=lower,facing=north,hinge=left,open=false,powered=false]",
        ),
        at(
            4,
            -59,
            -4,
            "oak_door[half=upper,facing=north,hinge=left,open=false,powered=false]",
        ),
        at(
            4,
            -60,
            -7,
            "iron_door[half=lower,facing=north,hinge=left,open=false,powered=false]",
        ),
        at(
            4,
            -59,
            -7,
            "iron_door[half=upper,facing=north,hinge=left,open=false,powered=false]",
        ),
        at(
            4,
            -60,
            -10,
            "oak_trapdoor[half=top,facing=north,open=false,powered=false]",
        ),
        at(4, -59, -10, "redstone_wire"),
        at(
            4,
            -60,
            -13,
            "oak_fence_gate[facing=north,open=false,powered=false]",
        ),
        at(
            8,
            -60,
            -4,
            "note_block[instrument=harp,note=0,powered=false]",
        ),
        at(
            8,
            -60,
            -7,
            "note_block[instrument=harp,note=0,powered=false]",
        ),
        at(
            8,
            -60,
            -10,
            "note_block[instrument=zombie,note=0,powered=false]",
        ),
        at(8, -59, -10, "zombie_head[rotation=0]"),
        at(12, -60, -4, "copper_bulb[lit=false,powered=false]"),
        at(
            12,
            -60,
            -7,
            "bell[attachment=floor,facing=north,powered=false]",
        ),
        at(
            -2,
            -60,
            2,
            "note_block[instrument=harp,note=0,powered=false]",
        ),
        // Droppers facing east into a chest (read by a comparator into a lamp), a barrel and a
        // furnace.
        at(
            4,
            -60,
            4,
            "dropper[facing=east,triggered=false]{Items:[{Slot:0b,id:\"minecraft:stone\",count:3}]}",
        ),
        at(5, -60, 4, "chest[facing=north]"),
        at(
            6,
            -60,
            4,
            "comparator[facing=west,mode=compare,powered=false]",
        ),
        at(7, -60, 4, "redstone_lamp[lit=false]"),
        at(
            4,
            -60,
            8,
            "dropper[facing=east,triggered=false]{Items:[{Slot:0b,id:\"minecraft:stone\",count:3}]}",
        ),
        at(5, -60, 8, "barrel[facing=up,open=false]"),
        at(
            4,
            -60,
            12,
            "dropper[facing=east,triggered=false]{Items:[{Slot:0b,id:\"minecraft:coal\",count:3}]}",
        ),
        at(5, -60, 12, "furnace[facing=north,lit=false]"),
        // Dispensers facing east.
        at(
            8,
            -60,
            4,
            "dispenser[facing=east,triggered=false]{Items:[{Slot:0b,id:\"minecraft:stone\",count:2}]}",
        ),
        at(8, -60, 8, "dispenser[facing=east,triggered=false]"),
        at(
            8,
            -60,
            12,
            "dispenser[facing=east,triggered=false]{Items:[{Slot:0b,id:\"minecraft:arrow\",count:2}]}",
        ),
        at(
            8,
            -60,
            16,
            "dispenser[facing=east,triggered=false]{Items:[{Slot:0b,id:\"minecraft:carved_pumpkin\",count:1}]}",
        ),
        // Crafters facing east: one log (four planks) into a chest; a lone stone (no recipe).
        at(
            12,
            -60,
            4,
            "crafter[orientation=east_up,triggered=false,crafting=false]{Items:[{Slot:0b,id:\"minecraft:oak_log\",count:1}]}",
        ),
        at(13, -60, 4, "chest[facing=north]"),
        at(
            12,
            -60,
            8,
            "crafter[orientation=east_up,triggered=false,crafting=false]{Items:[{Slot:0b,id:\"minecraft:stone\",count:1}]}",
        ),
    ]
}

async fn devices_script(server: &TickServer) -> Result<Outcome> {
    let mut s = start(server, &["Alpha"]).await?.with_options(NO_PITCH);
    build(&mut s, &devices_build()).await?;

    // The bell note block's instrument comes from a gold block placed under it (a shape
    // update from below).
    act(
        &mut s,
        "bell note block: gold block placed below",
        &setblock(p(8, -61, -7), "gold_block"),
    )
    .await?;

    // Each device powered by a redstone block east of it (north of it for the droppers,
    // dispensers and crafters, whose front is east), stepped, unpowered, stepped.
    for device in DEVICES {
        let front_east = device.pos.y == -60 && device.pos.z >= 4;
        let power = if front_east {
            p(device.pos.x, device.pos.y, device.pos.z - 1)
        } else {
            p(device.pos.x + 1, device.pos.y, device.pos.z)
        };
        act(
            &mut s,
            &format!("{}: powered", device.name),
            &setblock(power, "redstone_block"),
        )
        .await?;
        s.steps(&format!("{} on", device.name), device.steps.0)
            .await?;
        act(
            &mut s,
            &format!("{}: unpowered", device.name),
            &setblock(power, "air"),
        )
        .await?;
        s.steps(&format!("{} off", device.name), device.steps.1)
            .await?;
    }
    // The dropper into the chest once more: a second item, the comparator steps up.
    act(
        &mut s,
        "dropper into a chest: powered again",
        &setblock(p(4, -60, 3), "redstone_block"),
    )
    .await?;
    s.steps("dropper into a chest again", 6).await?;

    // The note block Alpha uses (note + 1, plays in the next tick) and attacks (plays).
    use_on(&mut s, "note: used", NOTE, direction::UP).await?;
    s.steps("note used", 2).await?;
    attack(&mut s, "note: attacked", NOTE).await?;
    s.steps("note attacked", 2).await?;

    let chunks = [
        ("(-1, 0)", ChunkPos::new(-1, 0)),
        ("(0, 0)", ChunkPos::new(0, 0)),
        ("(0, 1)", ChunkPos::new(0, 1)),
        ("(0, -1)", ChunkPos::new(0, -1)),
    ];
    saved_rows(&mut s, &chunks).await?;
    let outcome = Outcome::of(&s);
    s.finish().await?;
    Ok(outcome)
}

/// Scenario 15, dispensers, droppers and crafters (see the module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn redstone_devices() {
    let setup = TickSetup::default().with_distances(4, 4);
    let (paper, plank) = both(&setup, devices);
    check("redstone_devices", &paper, &plank);
}

// =============================================================================================
// redstone_random_ticks
// =============================================================================================

/// The random tick speed of the rate test: each lit ore is drawn with probability 1/4096 per
/// draw, `speed` draws per section and tick, so its survival after t ticks is
/// `exp(−speed · t / 4096)` (about e^(−t/8) here).
const ORE_SPEED: u32 = 512;
/// How many ticks the rate test steps.
const ORE_STEPS: u32 = 30;
/// The two 16 × 16 planes of lit ores (y 4: sections with nothing else that ticks).
const ORE_FILLS: [&str; 2] = [
    "fill 0 4 0 15 4 15 minecraft:redstone_ore[lit=true] strict",
    "fill -16 4 0 -1 4 15 minecraft:redstone_ore[lit=true] strict",
];
const ORES: usize = 512;

/// The positions of the `redstone_ore[lit=false]` changes in `lines`.
fn unlit_positions(lines: &[String]) -> Vec<BlockPos> {
    const NEEDLE: &str = " redstone_ore[lit=false]";
    let mut found = Vec::new();
    for line in lines {
        let mut rest = line.as_str();
        while let Some(at) = rest.find(NEEDLE) {
            if let Some(open) = rest[..at].rfind('(')
                && let Some(pos) = debug_trace::parse_pos(&rest[open..at])
            {
                found.push(pos);
            }
            rest = &rest[at + NEEDLE.len()..];
        }
    }
    found
}

/// Steps the ores one tick at a time and returns how many were still lit after each step.
async fn ores_script(server: &TickServer) -> Result<Vec<usize>> {
    let mut s = TickScript::start(server, &["Alpha"])
        .await?
        .with_options(RenderOptions {
            pitch: true,
            debug_events: false,
        });
    s.settle_chunks(CHUNK_QUIET).await?;
    let fills: Vec<String> = ORE_FILLS.iter().map(|&f| f.to_owned()).collect();
    build(&mut s, &fills).await?;
    s.command(&format!("gamerule random_tick_speed {ORE_SPEED}"))
        .await?;
    let mut unlit = BTreeSet::new();
    let mut remaining = Vec::new();
    for t in 1..=ORE_STEPS {
        let record = s.step(&format!("ores {t}")).await?;
        unlit.extend(
            unlit_positions(record.lines("Alpha"))
                .into_iter()
                .map(|p| (p.x, p.y, p.z)),
        );
        remaining.push(ORES - unlit.len());
    }
    s.command("gamerule random_tick_speed 0").await?;
    s.finish().await?;
    Ok(remaining)
}

fn run_ores(kind: Kind, setup: &TickSetup, started: Option<&dyn Fn()>) -> Vec<usize> {
    let server =
        TickServer::start(kind, setup).unwrap_or_else(|e| panic!("starting {kind:?}: {e:#}"));
    if let Some(started) = started {
        started();
    }
    let remaining = runtime().block_on(ores_script(&server));
    let stopped = server.stop();
    let remaining = remaining.unwrap_or_else(|e| panic!("{kind:?} script failed: {e:#}"));
    drop(stopped.unwrap_or_else(|e| panic!("stopping {kind:?}: {e:#}")));
    remaining
}

/// The problems of one server's counts against `N · exp(−speed · t / 4096)`: a count further
/// than 5 σ (binomial) plus one from the expectation.
#[allow(clippy::cast_precision_loss)] // counts of a few hundred
fn rate_problems(kind: Kind, remaining: &[usize]) -> Vec<String> {
    let n = ORES as f64;
    let mut problems = Vec::new();
    for (i, &left) in remaining.iter().enumerate() {
        let t = (i + 1) as f64;
        let survival = (-f64::from(ORE_SPEED) * t / 4096.0).exp();
        let expected = n * survival;
        let sigma = (n * survival * (1.0 - survival)).sqrt();
        let deviation = (left as f64 - expected).abs();
        let mark = if deviation <= 5.0 * sigma + 1.0 {
            " "
        } else {
            "!"
        };
        println!(
            "{mark} {kind:?} t={t:>2}: {left:>3} lit, expected {expected:7.2} ± {sigma:5.2} \
             ({:+.2} σ)",
            (left as f64 - expected) / sigma.max(f64::MIN_POSITIVE)
        );
        if mark == "!" {
            problems.push(format!(
                "{kind:?} t={t}: {left} lit, expected {expected:.2} ± {sigma:.2}"
            ));
        }
    }
    problems
}

/// Lit redstone ores at `random_tick_speed` 512 go out at the analytic rate on each server
/// (statistical; no comparison between the servers).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn redstone_random_ticks() {
    let setup = TickSetup::default().with_distances(4, 4);
    let (paper, plank) = side_by_side(
        |started| run_ores(Kind::Paper, &setup, Some(&|| started.now())),
        || run_ores(Kind::Plank, &setup, None),
    );
    let mut problems = rate_problems(Kind::Paper, &paper);
    problems.extend(rate_problems(Kind::Plank, &plank));
    for (kind, remaining) in [(Kind::Paper, &paper), (Kind::Plank, &plank)] {
        assert_eq!(remaining.len(), ORE_STEPS as usize, "{kind:?}");
        // The ores must actually go out (the random ticks ran) and must not all be gone at once.
        let first = remaining[0];
        assert!(
            first < ORES && first > ORES / 2,
            "{kind:?}: {first} lit after one tick"
        );
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}
