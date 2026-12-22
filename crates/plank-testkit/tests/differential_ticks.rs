//! M9 W3-TT: scheduled ticks, block events and ticking areas on a throwaway Paper 26.3 and an
//! in-process Plank, both frozen and driven one game tick at a time with `/tick step 1` (TK
//! §7.2 scenarios 1–10, M9 design §3 W3 and §4).
//!
//! Every test starts both servers through `plank_testkit::tick_cases` (flat, no structures,
//! offline, RCON, `random_tick_speed` 0, clear weather that stays clear, `tick freeze` before
//! anyone joins), builds its scenes with `setblock … strict` / `fill … strict`, triggers each one
//! with a single action and then steps. Each step and action becomes a row per player with the
//! rendered block changes, level events, sounds and block events (`tick_cases::render`); Alpha
//! (an operator) also subscribes to `minecraft:neighbor_updates`, and its update trace of each
//! record is compared position by position, apart from the rows.
//!
//! * [`ticks_scenes`] (view and simulation distance 4, Alpha and Bravo): a leaves distance wave
//!   across a chunk and a section border, settling inwards and then outwards (scenario 1); tick
//!   order by sub-tick across chunks (two cacti losing their sand in reverse chunk order) and by
//!   priority over sub-tick (a repeater scheduled after a torch fires first, seen through the
//!   note blocks they power: scenario 2); duplicates (a repeater whose delay was shortened keeps
//!   its first, longer tick; a leaf replaced by another leaf type — the old tick is consumed —
//!   strictly and with its own tick: scenario 4); block events (a note block clicked and powered
//!   while frozen plays once, after the block changes of its step: scenarios 5 and 6); chest
//!   lids while frozen (spike S10's delayed close: scenario 8); a farmland tick waiting for its
//!   step (scenario 3); and no random ticks at `random_tick_speed` 0 (a lit redstone ore).
//! * [`ticks_area`] (view distance 6, simulation distance 2): farmland probes per chunk offset
//!   tick in block-ticking chunks only (the square T + 1, spike S5); lit redstone ores at
//!   `random_tick_speed` 4096 go out in entity-ticking chunks only (the square T); an overdue
//!   tick in a loaded chunk fires in the first step after the player walks closer
//!   (scenario 10); a chunk the player walks away from (scenario 7); and whether a far chunk is
//!   still loaded 13 s after a teleport while frozen.
//! * [`ticks_cap`] (`max-block-ticks` 3 on both servers): six due farmland ticks spill into the
//!   next tick and run there before the ticks scheduled for it.
//! * [`border_under_freeze`]: a moving world border stops while the game is frozen and
//!   moves only by the stepped ticks.
//! * [`ticks_saved`] (view distance 6, simulation distance 2): spike S8 as a differential. A
//!   leaves wave and a set of probes in a loaded chunk that does not tick are saved with
//!   `save-all flush` (rows of the stored `block_ticks` / `fluid_ticks`, in order); then each
//!   server is restarted on its own world and the script continues there (the wave goes on;
//!   pending saved ticks do not age and block new ticks of their key; once their chunk ticks, a
//!   saved tick with delay t runs in step max(t, 1)). The same continuation also runs **across**
//!   the servers: Paper on Plank's save and Plank on Paper's save (scenario 9 and TK §7.5).
//!
//! Deliberate differences are pinned in [`KNOWN_TICKS`] (rows) and [`KNOWN_TRACES`] (update
//! traces) with the reason; everything else must be equal.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_ticks::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// The scripts are linear sequences of steps.
#![allow(clippy::too_many_lines)]

use std::collections::BTreeSet;
use std::future::Future;
use std::num::NonZeroU32;
use std::pin::Pin;
use std::time::Duration;

use anyhow::{Result, bail};
use plank_protocol::packets::play::{InteractionHand, debug_subscription};
use plank_protocol::types::direction;
use plank_testkit::blocks_cases::pos_text;
use plank_testkit::debug_trace;
use plank_testkit::harness::TempWorld;
use plank_testkit::interaction::face_centre;
use plank_testkit::inventory_cases::{Expect, Known, Report, clip, compare, rows, side_by_side};
use plank_testkit::tick_cases::{
    Kind, RenderOptions, StepRecord, TickScript, TickServer, TickSetup, tick_list_rows,
};
use plank_types::{BlockPos, ChunkPos};

// =============================================================================================
// Known differences
// =============================================================================================

/// Why a chunk the player walked away from differs (M9 design D5, §5 "Tick ticket release").
const LEFT_CHUNK: &str = "ticking stops at once when a chunk leaves the player's block-ticking \
    square (Plank); Paper kept ticking chunk (43, 40) for at least five frozen steps after Alpha \
    walked one chunk away (it stays loaded), as it kept a left chunk ticking after a teleport \
    until the unload (spike S8)";

/// Why the tied cacti of `ticks_saved` differ (M9 design D4, §5 "Tick ties").
const TIE: &str = "ties of (priority, sub-tick) between chunks, possible only for unpacked saved \
    ticks, are broken by ascending packed chunk position in Plank (X (45, 41) before Y (44, 43)); \
    Paper's order comes from its hash maps and priority queue (Y first in every run so far)";

/// `after the walk 1/3` of `ticks_saved` with the two tied cacti destroyed in the given order.
macro_rules! tied_walk {
    ($first:literal, $second:literal) => {
        concat!(
            "level_event 2001 ",
            $first,
            " cactus[age=0] | level_event 2001 ",
            $second,
            " cactus[age=0] | block_update (712, -60, 696) air | section_update [(723, -60, 643) \
             repeater[delay=1,facing=west,locked=false,powered=true]; (726, -61, 643) dirt; (726, \
             -61, 646) dirt; (726, -61, 649) dirt; (729, -61, 643) dirt; (729, -61, 646) dirt] | \
             block_update (728, -60, 664) air"
        )
    };
}
const TIE_X_FIRST: &str = tied_walk!("(728, -60, 664)", "(712, -60, 696)");
const TIE_Y_FIRST: &str = tied_walk!("(712, -60, 696)", "(728, -60, 664)");
const TIE_EITHER: &[&str] = &[TIE_X_FIRST, TIE_Y_FIRST];

/// Rows where Plank differs from Paper on purpose, per test (`(test, pin)`); a pin must cover a
/// row of its test.
const KNOWN_TICKS: &[(&str, Known)] = &[
    // ticks_area: the walk one chunk west.
    (
        "ticks_area",
        Known {
            label: "area: after the walk 1/3 @Alpha",
            paper: Expect::Is(
                "block_update (584, -61, 600) dirt | block_update (580, -61, 644) dirt | \
                 block_update (676, -61, 644) dirt | block_update (692, -61, 644) dirt",
            ),
            plank: Expect::Is(
                "block_update (584, -61, 600) dirt | block_update (580, -61, 644) dirt | \
                 block_update (676, -61, 644) dirt",
            ),
            why: LEFT_CHUNK,
        },
    ),
    (
        "ticks_area",
        Known {
            label: "area: left chunk, later 1/2 @Alpha",
            paper: Expect::Is("block_update (694, -61, 646) dirt"),
            plank: Expect::Is("-"),
            why: LEFT_CHUNK,
        },
    ),
    (
        "ticks_area",
        Known {
            label: "area: probes after the walk turned to dirt",
            paper: Expect::Is(
                "overdue in (-4, 0): true, left (3, 0) at once: true, left (3, 0) later: true, \
                 kept (2, 0): true",
            ),
            plank: Expect::Is(
                "overdue in (-4, 0): true, left (3, 0) at once: false, left (3, 0) later: false, \
                 kept (2, 0): true",
            ),
            why: LEFT_CHUNK,
        },
    ),
    (
        "ticks_area",
        Known {
            label: "area: the old centre chunk 13 s after a far teleport while frozen",
            paper: Expect::Is("loaded"),
            plank: Expect::Is("not loaded"),
            why: "Plank unloads a chunk nobody needs after its usual delay (200 ticks) while the \
                  game is frozen; Paper unloads nothing while frozen (spike S8)",
        },
    ),
    // ticks_saved: the tied cacti after the walk.
    (
        "ticks_saved restart",
        Known {
            label: "after the walk 1/3 @Alpha",
            paper: Expect::OneOf(TIE_EITHER),
            plank: Expect::Is(TIE_X_FIRST),
            why: TIE,
        },
    ),
    (
        "ticks_saved Paper on Plank's save",
        Known {
            label: "after the walk 1/3 @Alpha",
            paper: Expect::OneOf(TIE_EITHER),
            plank: Expect::OneOf(TIE_EITHER),
            why: "Paper against Paper: its tie order (see the restart pin) may depend on the \
                  order its chunks were loaded",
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
const KNOWN_TRACES: &[KnownTrace] = &[
    KnownTrace {
        test: "ticks_area",
        label: "area: after the walk 1/3",
        why: LEFT_CHUNK,
    },
    KnownTrace {
        test: "ticks_area",
        label: "area: left chunk, later 1/2",
        why: LEFT_CHUNK,
    },
    KnownTrace {
        test: "ticks_saved restart",
        label: "after the walk 1/3",
        why: TIE,
    },
    KnownTrace {
        test: "ticks_saved Paper on Plank's save",
        label: "after the walk 1/3",
        why: TIE,
    },
];

// =============================================================================================
// Running and comparing
// =============================================================================================

const NEIGHBOR_UPDATES: i32 = debug_subscription::NEIGHBOR_UPDATES;

/// How long a teleport's chunks may pause before their loading counts as done.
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

/// Starts a server of `kind` with `setup`, runs `script` and returns what it saw and its world
/// (stopped cleanly: Paper and Plank pack the tick lists again at the frozen game time).
fn run_keep(
    kind: Kind,
    setup: &TickSetup,
    script: Script,
    started: Option<&dyn Fn()>,
) -> (Outcome, TempWorld) {
    let server =
        TickServer::start(kind, setup).unwrap_or_else(|e| panic!("starting {kind:?}: {e:#}"));
    if let Some(started) = started {
        started();
    }
    let outcome = runtime().block_on(script(&server));
    let world = server.stop();
    let outcome = outcome.unwrap_or_else(|e| panic!("{kind:?} script failed: {e:#}"));
    (
        outcome,
        world.unwrap_or_else(|e| panic!("stopping {kind:?}: {e:#}")),
    )
}

/// Starts a server of `kind` with `setup`, runs `script` on it and stops it.
fn run(kind: Kind, setup: &TickSetup, script: Script, started: Option<&dyn Fn()>) -> Outcome {
    run_keep(kind, setup, script, started).0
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
    KNOWN_TICKS
        .iter()
        .filter(|(t, _)| *t == test)
        .map(|(_, k)| *k)
        .collect()
}

/// Prints every row and trace and panics with every problem: rows that differ outside the
/// pins, pins that changed or cover nothing, traces that differ outside [`KNOWN_TRACES`].
/// `expected`/`actual` name the two sides in the messages.
fn check(test: &str, expected: &Outcome, actual: &Outcome, known: &[Known], traces: bool) {
    let rows = rows(&expected.report, &actual.report);
    for row in &rows {
        let mark = if row.paper == row.plank { " " } else { "!" };
        println!(
            "{mark} {}\n    Paper: {}\n    Plank: {}",
            row.label,
            clip(&row.paper, 1200),
            clip(&row.plank, 1200)
        );
    }
    let mut failures = compare(&rows, known);
    if traces {
        failures.extend(trace_failures(test, expected, actual));
    }
    println!(
        "{test}: {} rows and {} traces compared, {} problems",
        rows.len(),
        expected.traces.len(),
        failures.len()
    );
    assert!(
        failures.is_empty(),
        "{test}: {} problems\n\n{}",
        failures.len(),
        failures.join("\n\n")
    );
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
        let mark = if ours == theirs { " " } else { "!" };
        println!(
            "{mark} trace {label}: Paper {} positions, Plank {}",
            ours.len(),
            theirs.len()
        );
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

/// Runs `command` between ticks as a recorded action.
async fn act(script: &mut TickScript<'_>, label: &str, command: &str) -> Result<()> {
    let answer = script.command_step(label, command).await?;
    println!("{:?} `{command}`: {}", script.kind(), answer.trim());
    Ok(())
}

/// Runs each `(label, command)` between ticks as a recorded action, in order.
async fn acts(script: &mut TickScript<'_>, actions: &[(&str, &str)]) -> Result<()> {
    for (label, command) in actions {
        act(script, label, command).await?;
    }
    Ok(())
}

/// Alpha uses its empty main hand on the top face of `pos`.
async fn use_top(script: &mut TickScript<'_>, pos: BlockPos) -> Result<()> {
    script
        .session("Alpha")?
        .use_item_on(
            InteractionHand::MainHand,
            pos,
            direction::UP,
            face_centre(1),
        )
        .await?;
    Ok(())
}

/// Reads Alpha until it has a menu open (at most 5 s); returns its container id.
async fn wait_menu(script: &mut TickScript<'_>) -> Result<i32> {
    let session = script.session("Alpha")?;
    for _ in 0..100 {
        if let Some(open) = session.menu_view()?.open {
            return Ok(open);
        }
        session.pump_for(Duration::from_millis(50)).await?;
    }
    bail!("no menu opened within 5 s")
}

/// Whether some rendered line of `records` shows `pos` changing to a state starting with
/// `state` (a `block_update`, or one change of a `section_update`).
fn changed_to(records: &[StepRecord], pos: BlockPos, state: &str) -> bool {
    let needle = format!("{} {state}", pos_text(pos));
    records
        .iter()
        .flat_map(|r| r.players.iter())
        .flat_map(|p| p.lines.iter())
        .any(|line| line.contains(&needle))
}

/// An RCON answer as `loaded` or `not loaded` (the position argument's refusal).
fn loaded(answer: &str) -> &'static str {
    if answer.to_ascii_lowercase().contains("not loaded") {
        "not loaded"
    } else {
        "loaded"
    }
}

// =============================================================================================
// ticks_scenes
// =============================================================================================

/// The leaves crown of scene 1: 7×7×5 around a log column at x 16, z 24 (y -60 to -50), across
/// the border of chunks x 0 and 1 and of sections -4 and -3 (y -49 | -48).
const LEAVES_FILL: &str = "fill 13 -52 21 19 -48 27 minecraft:oak_leaves strict";
const LOGS_PLACE: &str = "fill 16 -60 24 16 -50 24 minecraft:oak_log";
const LOGS_REMOVE: &str = "fill 16 -60 24 16 -50 24 minecraft:air";

/// The note block of scene 5, within Alpha's reach from the spawn.
const NOTE: BlockPos = p(2, -60, 2);
/// The chests of scene 8.
const CHEST: BlockPos = p(-2, -60, 2);
const CHEST2: BlockPos = p(-2, -60, -2);
/// The lit redstone ore that must never go out at `random_tick_speed` 0.
const ORE: BlockPos = p(-6, -60, -6);

/// The strict set-up of every scene of [`ticks_scenes`].
const SCENES_BUILD: &[&str] = &[
    // 1: the crown (distance 7 everywhere until the logs come).
    LEAVES_FILL,
    // 2: cacti A (chunk -1) and B (chunk 0) on sand; a torch kept off by the redstone block it
    // stands on, with a note block above it; a repeater (input west) with a note block in front.
    "setblock -2 -61 -8 minecraft:sand strict",
    "setblock -2 -60 -8 minecraft:cactus strict",
    "setblock 1 -61 -8 minecraft:sand strict",
    "setblock 1 -60 -8 minecraft:cactus strict",
    "setblock 4 -61 -8 minecraft:redstone_block strict",
    "setblock 4 -60 -8 minecraft:redstone_torch[lit=false] strict",
    "setblock 4 -59 -8 minecraft:note_block[instrument=harp,note=0,powered=false] strict",
    "setblock 8 -60 -8 minecraft:repeater[facing=west,delay=1,locked=false,powered=false] strict",
    "setblock 9 -60 -8 minecraft:note_block[instrument=harp,note=0,powered=false] strict",
    // 4: a delay-4 repeater with a note block in front; two leaves beside a log each.
    "setblock 8 -60 -12 minecraft:repeater[facing=west,delay=4,locked=false,powered=false] strict",
    "setblock 9 -60 -12 minecraft:note_block[instrument=harp,note=0,powered=false] strict",
    "setblock 13 -60 -12 minecraft:oak_log strict",
    "setblock 14 -60 -12 minecraft:oak_leaves[distance=1] strict",
    "setblock 13 -60 -15 minecraft:oak_log strict",
    "setblock 14 -60 -15 minecraft:oak_leaves[distance=1] strict",
    // 5: the note block.
    "setblock 2 -60 2 minecraft:note_block[instrument=harp,note=0,powered=false] strict",
    // 8: two single chests.
    "setblock -2 -60 2 minecraft:chest[facing=north] strict",
    "setblock -2 -60 -2 minecraft:chest[facing=north] strict",
    // 3: farmland waiting for a block on top.
    "setblock 6 -61 6 minecraft:farmland strict",
    // Random ticks: a lit redstone ore.
    "setblock -6 -60 -6 minecraft:redstone_ore[lit=true] strict",
];

fn scenes(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Outcome>> + '_>> {
    Box::pin(scenes_script(server))
}

async fn scenes_script(server: &TickServer) -> Result<Outcome> {
    let mut s = TickScript::start(server, &["Alpha", "Bravo"]).await?;
    s.settle_chunks(CHUNK_QUIET).await?;
    s.subscribe("Alpha", &[NEIGHBOR_UPDATES]).await?;
    s.commands(SCENES_BUILD).await?;

    // 1. Leaves: the logs come (the six shape updates of each log make its leaves tick), the
    // distances settle ring by ring; the logs go, the distances climb to 7 (no decay: no
    // random ticks).
    act(&mut s, "leaves: logs placed", LOGS_PLACE).await?;
    s.steps("leaves settle", 9).await?;
    act(&mut s, "leaves: logs removed", LOGS_REMOVE).await?;
    s.steps("leaves wave", 12).await?;

    // 2. Order. B's sand goes first (chunk 0), then A's (chunk -1): both cacti tick in the
    // next step, B first (sub-tick), whatever the chunk order. Then the torch (NORMAL) is
    // scheduled before the repeater (HIGH), both two ticks ahead: in that step the repeater
    // runs first, so its note block plays first.
    acts(
        &mut s,
        &[
            (
                "order: sand under B removed",
                "setblock 1 -61 -8 minecraft:air",
            ),
            (
                "order: sand under A removed",
                "setblock -2 -61 -8 minecraft:air",
            ),
            (
                "order: torch input removed",
                "setblock 4 -61 -8 minecraft:stone",
            ),
            (
                "order: repeater input placed",
                "setblock 7 -60 -8 minecraft:redstone_block",
            ),
        ],
    )
    .await?;
    s.steps("order", 3).await?;

    // 4. Duplicates. The delay-4 repeater schedules its tick 8 ticks ahead; its delay is set to
    // 1 strictly (the pending tick stays, same block) and a neighbour update asks for a tick 2
    // ahead: dropped, so it turns on in step 8, not 2. Leaf Y loses its log (an oak tick) and
    // becomes a birch leaf strictly: the oak tick finds birch and does nothing. Leaf Z the
    // same, but the birch leaf is fitted to its neighbours and schedules its own tick (another
    // type, so accepted): it goes to distance 7 in step 1.
    acts(
        &mut s,
        &[
            ("dup: repeater input placed", "setblock 7 -60 -12 minecraft:redstone_block"),
            ("dup: repeater delay set to 1 (strict)", "setblock 8 -60 -12 minecraft:repeater[facing=west,delay=1,locked=false,powered=false] strict"),
            ("dup: repeater neighbour placed", "setblock 8 -60 -13 minecraft:stone"),
            ("dup: log beside leaf Y removed", "setblock 13 -60 -12 minecraft:air"),
            ("dup: leaf Y replaced by birch (strict)", "setblock 14 -60 -12 minecraft:birch_leaves[distance=1] strict"),
            ("dup: log beside leaf Z removed", "setblock 13 -60 -15 minecraft:air"),
            ("dup: leaf Z replaced by birch", "setblock 14 -60 -15 minecraft:birch_leaves[distance=1]"),
        ],
    )
    .await?;
    s.steps("dup", 9).await?;

    // 5 and 6. A note block clicked while frozen (note 1, event queued) and then powered while
    // frozen (the same event again: one record): step 1 plays it once, after the block changes.
    let marks = s.begin();
    use_top(&mut s, NOTE).await?;
    s.end("note: clicked while frozen", &marks).await?;
    act(
        &mut s,
        "note: powered while frozen",
        "setblock 3 -60 2 minecraft:redstone_block",
    )
    .await?;
    s.steps("note", 2).await?;

    // 8. Chest lids (spike S10). Opened at G: `1 1` at G+1; closed at G+3: noticed by the
    // recheck at G+5 (close sound, `1 0`). Opened and closed at G': `1 1` at G'+1, close at
    // G'+5. Chest sounds draw their pitch from the level random: pitches hidden.
    s.set_options(RenderOptions {
        pitch: false,
        debug_events: true,
    });
    let marks = s.begin();
    use_top(&mut s, CHEST).await?;
    let window = wait_menu(&mut s).await?;
    s.end("chest: opened", &marks).await?;
    s.steps("chest open", 3).await?;
    let marks = s.begin();
    s.session("Alpha")?.close(window).await?;
    s.end("chest: closed", &marks).await?;
    s.steps("chest closed", 3).await?;
    let marks = s.begin();
    use_top(&mut s, CHEST2).await?;
    let window = wait_menu(&mut s).await?;
    s.session("Alpha")?.close(window).await?;
    s.end("chest2: opened and closed", &marks).await?;
    s.steps("chest2", 6).await?;
    s.set_options(RenderOptions::default());

    // 3. A farmland tick scheduled while frozen waits for its step, however long the wait.
    act(
        &mut s,
        "farmland: stone on top",
        "setblock 6 -60 6 minecraft:stone",
    )
    .await?;
    let marks = s.begin();
    s.wait(Duration::from_secs(2)).await?;
    s.end("farmland: 2 s frozen", &marks).await?;
    s.steps("farmland", 2).await?;

    // No random ticks: the lit ore never changed in any record.
    let ore = changed_to(s.records(), ORE, "redstone_ore");
    s.put(
        "random ticks: the lit redstone ore changed",
        ore.to_string(),
    );

    let outcome = Outcome::of(&s);
    s.finish().await?;
    Ok(outcome)
}

/// Scenarios 1–6 and 8 of TK §7.2 and random ticks off (see the module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn ticks_scenes() {
    let setup = TickSetup::default()
        .with_distances(4, 4)
        .with_operators(&["Alpha"]);
    let (paper, plank) = both(&setup, scenes);
    check(
        "ticks_scenes",
        &paper,
        &plank,
        &known_rows("ticks_scenes"),
        true,
    );
}

// =============================================================================================
// ticks_area
// =============================================================================================

/// The chunk Alpha stands in for the area test (far from the spawn).
const AREA_CENTRE: (i32, i32) = (40, 40);
/// Chunk offsets with a probe: entity ticking (2), block ticking only (3), loaded only (4)
/// with view distance 6 and simulation distance 2.
const AREA_PROBES: [(i32, i32); 10] = [
    (2, 0),
    (3, 0),
    (4, 0),
    (2, 2),
    (3, 3),
    (4, 4),
    (-3, -2),
    (-4, -3),
    (0, -3),
    (0, -4),
];

/// The block at local `(lx, y, lz)` of the chunk at `offset` from `centre`.
fn local((cx, cz): (i32, i32), (dx, dz): (i32, i32), lx: i32, y: i32, lz: i32) -> BlockPos {
    p((cx + dx) * 16 + lx, y, (cz + dz) * 16 + lz)
}

fn at(pos: BlockPos) -> String {
    format!("{} {} {}", pos.x, pos.y, pos.z)
}

/// `tp Alpha` to the centre of the chunk at `offset` from `centre`.
fn tp_chunk(centre: (i32, i32), offset: (i32, i32)) -> String {
    let pos = local(centre, offset, 8, -60, 8);
    format!("tp Alpha {}.5 {} {}.5", pos.x, pos.y, pos.z)
}

/// The commands of a farmland probe at local `(lx, lz)` of a chunk: the farmland strictly, then
/// a stone on top (its shape update schedules the farmland's 1-tick tick).
fn probe(centre: (i32, i32), offset: (i32, i32), lx: i32, lz: i32) -> [String; 2] {
    let farmland = local(centre, offset, lx, -61, lz);
    let stone = local(centre, offset, lx, -60, lz);
    [
        format!("setblock {} minecraft:farmland strict", at(farmland)),
        format!("setblock {} minecraft:stone", at(stone)),
    ]
}

/// The offsets of `probes` whose farmland at local `(lx, lz)` turned to dirt in `records`.
fn dirt_offsets(
    records: &[StepRecord],
    centre: (i32, i32),
    probes: &[(i32, i32)],
    lx: i32,
    lz: i32,
) -> String {
    let hits: Vec<String> = probes
        .iter()
        .filter(|&&o| changed_to(records, local(centre, o, lx, -61, lz), "dirt"))
        .map(|o| format!("{o:?}"))
        .collect();
    if hits.is_empty() {
        "-".to_owned()
    } else {
        hits.join(" ")
    }
}

fn area(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Outcome>> + '_>> {
    Box::pin(area_script(server))
}

async fn area_script(server: &TickServer) -> Result<Outcome> {
    let c = AREA_CENTRE;
    let mut s = TickScript::start(server, &["Alpha"]).await?;
    s.subscribe("Alpha", &[NEIGHBOR_UPDATES]).await?;
    s.command(&tp_chunk(c, (0, 0))).await?;
    s.settle_chunks(CHUNK_QUIET).await?;

    // Block ticking: farmland probes, one step.
    let commands: Vec<String> = AREA_PROBES
        .iter()
        .flat_map(|&o| probe(c, o, 8, 8))
        .collect();
    let commands: Vec<&str> = commands.iter().map(String::as_str).collect();
    let answers = s.commands(&commands).await?;
    let refused: Vec<&String> = answers.iter().filter(|a| loaded(a) != "loaded").collect();
    if !refused.is_empty() {
        bail!("probe set-up refused: {refused:?}");
    }
    s.steps("area", 2).await?;
    let ticked = dirt_offsets(s.records(), c, &AREA_PROBES, 8, 8);
    s.put(
        "area: block-ticking probes (farmland turned to dirt)",
        ticked,
    );

    // Entity ticking: lit redstone ores alone in their section at random_tick_speed 4096; the
    // chance that one in a random-ticking chunk stays lit for 20 ticks is about e^-20.
    let mut commands = vec!["gamerule random_tick_speed 4096".to_owned()];
    for &o in &AREA_PROBES {
        let ore = local(c, o, 12, 0, 12);
        commands.push(format!(
            "setblock {} minecraft:redstone_ore[lit=true] strict",
            at(ore)
        ));
    }
    let commands: Vec<&str> = commands.iter().map(String::as_str).collect();
    s.commands(&commands).await?;
    let marks = s.begin();
    s.command("tick step 20").await?;
    s.wait(Duration::from_secs(2)).await?;
    let from = s.records().len();
    s.end("(raw) area: tick step 20 at random_tick_speed 4096", &marks)
        .await?;
    let random: Vec<String> = AREA_PROBES
        .iter()
        .filter(|&&o| {
            changed_to(
                &s.records()[from..],
                local(c, o, 12, 0, 12),
                "redstone_ore[lit=false]",
            )
        })
        .map(|o| format!("{o:?}"))
        .collect();
    s.put(
        "area: random-ticked probes (ore went out)",
        random.join(" "),
    );
    s.command("gamerule random_tick_speed 0").await?;

    // A tick in a loaded chunk that does not tick waits, overdue; Alpha walks one chunk west:
    // that chunk (-4, 0) becomes block ticking and runs it in the first step, while chunk
    // (3, 0) stops ticking (it is at Chebyshev 4 now) and (2, 0) becomes block ticking only.
    let near = probe(c, (-4, 0), 4, 4);
    s.commands(&[near[0].as_str(), near[1].as_str()]).await?;
    s.steps("area: before the walk", 2).await?;
    s.command(&tp_chunk(c, (-1, 0))).await?;
    s.settle_chunks(CHUNK_QUIET).await?;
    let left = probe(c, (3, 0), 4, 4);
    let kept = probe(c, (2, 0), 4, 4);
    s.commands(&[&left[0], &left[1], &kept[0], &kept[1]].map(String::as_str))
        .await?;
    s.steps("area: after the walk", 3).await?;
    let again = probe(c, (3, 0), 6, 6);
    s.commands(&[again[0].as_str(), again[1].as_str()]).await?;
    s.steps("area: left chunk, later", 2).await?;
    let walk_from = s
        .records()
        .iter()
        .position(|r| r.label.starts_with("area: before the walk"))
        .unwrap_or(0);
    let records = &s.records()[walk_from..];
    let walked = [
        ("overdue in (-4, 0)", (-4, 0), 4),
        ("left (3, 0) at once", (3, 0), 4),
        ("left (3, 0) later", (3, 0), 6),
        ("kept (2, 0)", (2, 0), 4),
    ]
    .map(|(name, o, l)| {
        format!(
            "{name}: {}",
            changed_to(records, local(c, o, l, -61, l), "dirt")
        )
    });
    s.put(
        "area: probes after the walk turned to dirt",
        walked.join(", "),
    );

    // Paper unloads nothing while frozen; does Plank keep a chunk 13 s after a far teleport?
    s.command(&tp_chunk(c, (30, 0))).await?;
    s.settle_chunks(CHUNK_QUIET).await?;
    s.wait(Duration::from_secs(13)).await?;
    let old = local(c, (0, 0), 2, -60, 2);
    let answer = s
        .command(&format!("setblock {} minecraft:stone", at(old)))
        .await?;
    s.put(
        "area: the old centre chunk 13 s after a far teleport while frozen",
        loaded(&answer),
    );

    let mut outcome = Outcome::of(&s);
    // The random steps' packets are only summarised.
    outcome
        .report
        .rows
        .retain(|(l, _)| !l.starts_with("(raw) "));
    outcome.traces.retain(|(l, _)| !l.starts_with("(raw) "));
    s.finish().await?;
    Ok(outcome)
}

/// Scenarios 7 and 10 of TK §7.2 and the S5 squares (see the module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn ticks_area() {
    let setup = TickSetup::default().with_distances(6, 2);
    let (paper, plank) = both(&setup, area);
    check(
        "ticks_area",
        &paper,
        &plank,
        &known_rows("ticks_area"),
        true,
    );
}

// =============================================================================================
// ticks_cap
// =============================================================================================

/// The farmland row of the cap test (z 8, x 13 to 18: chunks 0 and 1) and the order its stones
/// are placed in (alternating chunks).
const CAP_ORDER: [i32; 6] = [15, 16, 14, 17, 13, 18];

fn cap(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Outcome>> + '_>> {
    Box::pin(cap_script(server))
}

async fn cap_script(server: &TickServer) -> Result<Outcome> {
    let mut s = TickScript::start(server, &["Alpha"]).await?;
    s.settle_chunks(CHUNK_QUIET).await?;
    s.subscribe("Alpha", &[NEIGHBOR_UPDATES]).await?;
    s.commands(&[
        "fill 13 -61 8 18 -61 8 minecraft:farmland strict",
        "setblock 13 -61 10 minecraft:farmland strict",
        "setblock 16 -61 10 minecraft:farmland strict",
    ])
    .await?;
    // Six ticks due in the next step, in sub-tick order 15, 16, 14, 17, 13, 18.
    for x in CAP_ORDER {
        act(
            &mut s,
            &format!("cap: stone on x {x}"),
            &format!("setblock {x} -60 8 minecraft:stone"),
        )
        .await?;
    }
    // Step 1 runs three (15, 16, 14); three spill over, overdue.
    s.step("cap 1").await?;
    // Two more ticks, due in step 2: the three leftovers come first (cap 3), these wait.
    acts(
        &mut s,
        &[
            (
                "cap: stone on x 13 z 10",
                "setblock 13 -60 10 minecraft:stone",
            ),
            (
                "cap: stone on x 16 z 10",
                "setblock 16 -60 10 minecraft:stone",
            ),
        ],
    )
    .await?;
    s.step("cap 2").await?;
    s.step("cap 3").await?;
    s.step("cap 4").await?;
    let outcome = Outcome::of(&s);
    s.finish().await?;
    Ok(outcome)
}

/// The per-tick cap (`max-block-ticks` 3 on both servers; M9 design D4).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn ticks_cap() {
    let setup = TickSetup::default()
        .with_distances(4, 4)
        .with_max_block_ticks(NonZeroU32::new(3).unwrap());
    let (paper, plank) = both(&setup, cap);
    check("ticks_cap", &paper, &plank, &known_rows("ticks_cap"), true);
}

// =============================================================================================
// ticks_saved
// =============================================================================================

/// Alpha's chunk during the saved test; after the walk it stands at `SAVED_CENTRE + (2, 0)`.
const SAVED_CENTRE: (i32, i32) = (40, 40);
/// The leaves wave: chunk (41, 40), entity ticking. A 5×3×5 crown around a log column at
/// (664, -60..-54, 648).
const W: ChunkPos = ChunkPos::new(41, 40);
/// The probes of spike S8: chunk (45, 40), loaded and not ticking until the walk.
const F: ChunkPos = ChunkPos::new(45, 40);
/// Two cacti that lose their sand just before the save, in chunks that tick only after the
/// walk; after the restart their saved ticks unpack with the same sub-tick (a tie).
const X: ChunkPos = ChunkPos::new(45, 41);
const Y: ChunkPos = ChunkPos::new(44, 43);

const SAVED_BUILD: &[&str] = &[
    // W: the crown, distance 7 until the logs come.
    "fill 662 -56 646 666 -54 650 minecraft:oak_leaves strict",
    // F (local positions of S8): repeaters R1 (3, 3) and R2 (3, 6) facing west with their input
    // spots west of them; farmland A (9, 3), B (6, 3), C (6, 6), D (9, 6), E (6, 9).
    "setblock 723 -60 643 minecraft:repeater[facing=west,delay=1,locked=false,powered=false] strict",
    "setblock 723 -60 646 minecraft:repeater[facing=west,delay=1,locked=false,powered=false] strict",
    "setblock 729 -61 643 minecraft:farmland strict",
    "setblock 726 -61 643 minecraft:farmland strict",
    "setblock 726 -61 646 minecraft:farmland strict",
    "setblock 729 -61 646 minecraft:farmland strict",
    "setblock 726 -61 649 minecraft:farmland strict",
    // X and Y: a cactus on sand each.
    "setblock 728 -61 664 minecraft:sand strict",
    "setblock 728 -60 664 minecraft:cactus strict",
    "setblock 712 -61 696 minecraft:sand strict",
    "setblock 712 -60 696 minecraft:cactus strict",
];

/// The chunks whose tick lists are compared, with their row names.
const SAVED_CHUNKS: [(&str, ChunkPos); 4] = [("W", W), ("F", F), ("X", X), ("Y", Y)];

/// The tick-list rows of [`SAVED_CHUNKS`] as saved now (after `save-all flush`).
async fn saved_rows(s: &mut TickScript<'_>, prefix: &str) -> Result<()> {
    let answer = s.command("save-all flush").await?;
    if !answer.to_ascii_lowercase().contains("saved") {
        bail!("save-all flush answered {answer:?}");
    }
    let chunks: Vec<ChunkPos> = SAVED_CHUNKS.iter().map(|(_, c)| *c).collect();
    let records = s.server().chunk_records(&chunks)?;
    for (label, value) in tick_list_rows(&records, prefix, &SAVED_CHUNKS) {
        s.put(label, value);
    }
    Ok(())
}

/// Phase 1: the wave and the probes, saved at Gp (spike S8's schedule: R1, A, B at Gp - 3,
/// C at Gp - 1, D and R2 at Gp; the cacti lose their sand at Gp, Y first).
async fn saved_first_half(server: &TickServer) -> Result<Outcome> {
    let mut s = TickScript::start(server, &["Alpha"]).await?;
    s.subscribe("Alpha", &[NEIGHBOR_UPDATES]).await?;
    s.command(&tp_chunk(SAVED_CENTRE, (0, 0))).await?;
    s.settle_chunks(CHUNK_QUIET).await?;
    s.commands(SAVED_BUILD).await?;
    act(
        &mut s,
        "W: logs placed",
        "fill 664 -60 648 664 -54 648 minecraft:oak_log",
    )
    .await?;
    s.steps("W settle", 7).await?;
    // Ga.
    acts(
        &mut s,
        &[
            (
                "F: R1 input",
                "setblock 722 -60 643 minecraft:redstone_block",
            ),
            ("F: stone on A", "setblock 729 -60 643 minecraft:stone"),
            ("F: stone on B", "setblock 726 -60 643 minecraft:stone"),
            (
                "W: logs removed",
                "fill 664 -60 648 664 -54 648 minecraft:air",
            ),
        ],
    )
    .await?;
    s.steps("first half", 2).await?;
    // Gp - 1.
    act(
        &mut s,
        "F: stone on C",
        "setblock 726 -60 646 minecraft:stone",
    )
    .await?;
    s.step("first half 3/3").await?;
    // Gp.
    acts(
        &mut s,
        &[
            ("F: stone on D", "setblock 729 -60 646 minecraft:stone"),
            (
                "F: R2 input",
                "setblock 722 -60 646 minecraft:redstone_block",
            ),
            ("Y: sand removed", "setblock 712 -61 696 minecraft:air"),
            ("X: sand removed", "setblock 728 -61 664 minecraft:air"),
        ],
    )
    .await?;
    saved_rows(&mut s, "saved at Gp:").await?;
    let outcome = Outcome::of(&s);
    s.finish().await?;
    Ok(outcome)
}

/// Phase 2: on a restarted server (its own save or the other server's), the wave goes on; a new
/// tick E in F and a second tick at A (dropped: A's saved tick is pending) are saved after the
/// pending ones; Alpha walks two chunks east so F, X and Y tick: t <= 1 runs in step 1, t = 2 in
/// step 2, the overdue E in step 1; X and Y tie.
async fn saved_second_half(server: &TickServer) -> Result<Outcome> {
    let mut s = TickScript::start(server, &["Alpha"]).await?;
    s.subscribe("Alpha", &[NEIGHBOR_UPDATES]).await?;
    s.command(&tp_chunk(SAVED_CENTRE, (0, 0))).await?;
    s.settle_chunks(CHUNK_QUIET).await?;
    s.steps("after restart", 8).await?;
    acts(
        &mut s,
        &[
            ("F: stone on E", "setblock 726 -60 649 minecraft:stone"),
            (
                "F: stone on A removed",
                "setblock 729 -60 643 minecraft:air",
            ),
            (
                "F: stone on A again",
                "setblock 729 -60 643 minecraft:stone",
            ),
        ],
    )
    .await?;
    s.steps("F pending", 2).await?;
    saved_rows(&mut s, "saved after restart:").await?;
    s.command(&tp_chunk(SAVED_CENTRE, (2, 0))).await?;
    s.settle_chunks(CHUNK_QUIET).await?;
    s.steps("after the walk", 3).await?;
    let outcome = Outcome::of(&s);
    s.finish().await?;
    Ok(outcome)
}

fn first_half(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Outcome>> + '_>> {
    Box::pin(saved_first_half(server))
}

fn second_half(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Outcome>> + '_>> {
    Box::pin(saved_second_half(server))
}

/// Scenario 9 of TK §7.2 and the cross-load of TK §7.5 (see the module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn ticks_saved() {
    let setup = TickSetup::default().with_distances(6, 2);
    // Phase 1 on both servers.
    let ((paper, paper_world), (plank, plank_world)) = side_by_side(
        |started| run_keep(Kind::Paper, &setup, first_half, Some(&|| started.now())),
        || run_keep(Kind::Plank, &setup, first_half, None),
    );
    // Phase 2: each server on its own save.
    let on_paper = setup.clone().with_world(paper_world.path());
    let on_plank = setup.clone().with_world(plank_world.path());
    let (paper_paper, plank_plank) = side_by_side(
        |started| run(Kind::Paper, &on_paper, second_half, Some(&|| started.now())),
        || run(Kind::Plank, &on_plank, second_half, None),
    );
    // Phase 3: across, Paper on Plank's save and Plank on Paper's save.
    let (paper_plank, plank_paper) = side_by_side(
        |started| run(Kind::Paper, &on_plank, second_half, Some(&|| started.now())),
        || run(Kind::Plank, &on_paper, second_half, None),
    );

    let mut problems = Vec::new();
    let checks: [(&str, &Outcome, &Outcome, Vec<Known>, bool); 4] = [
        (
            "ticks_saved",
            &paper,
            &plank,
            known_rows("ticks_saved"),
            true,
        ),
        (
            "ticks_saved restart",
            &paper_paper,
            &plank_plank,
            known_rows("ticks_saved restart"),
            true,
        ),
        (
            "ticks_saved Paper on Plank's save",
            &paper_paper,
            &paper_plank,
            known_rows("ticks_saved Paper on Plank's save"),
            true,
        ),
        (
            "ticks_saved Plank on Paper's save",
            &plank_plank,
            &plank_paper,
            known_rows("ticks_saved Plank on Paper's save"),
            true,
        ),
    ];
    for (name, expected, actual, known, traces) in checks {
        println!("\n===== {name}");
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            check(name, expected, actual, &known, traces);
        }));
        if let Err(panic) = result {
            let text = panic
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| panic.downcast_ref::<&str>().map(|s| (*s).to_owned()))
                .unwrap_or_else(|| "<panic>".to_owned());
            problems.push(text);
        }
    }
    // The world folders were only needed for the restarts.
    drop((paper_world, plank_world));
    assert!(problems.is_empty(), "{}", problems.join("\n\n"));
}

// =============================================================================================
// The world border under /tick freeze
// =============================================================================================

/// A border moving 2000 → 1000 over 1000 ticks (1 block per tick): ten stepped ticks move
/// it to 1990 on both servers, and two real seconds frozen (the game not running) must not
/// move it further — vanilla ticks the border only while the game runs normally.
fn border_script(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Outcome>> + '_>> {
    Box::pin(border_body(server))
}

async fn border_body(server: &TickServer) -> Result<Outcome> {
    let mut s = TickScript::start(server, &["Alpha"]).await?;
    act(&mut s, "border: set 2000", "worldborder set 2000 0").await?;
    act(&mut s, "border: lerp to 1000", "worldborder set 1000 1000").await?;
    let answer = s.command("worldborder get").await?;
    s.put("border: at the start", answer.trim().to_owned());
    s.steps("border steps", 10).await?;
    let answer = s.command("worldborder get").await?;
    s.put("border: after 10 steps", answer.trim().to_owned());
    s.wait(Duration::from_secs(2)).await?;
    let answer = s.command("worldborder get").await?;
    s.put("border: after 2 s frozen", answer.trim().to_owned());
    let outcome = Outcome::of(&s);
    s.finish().await?;
    Ok(outcome)
}

#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn border_under_freeze() {
    let setup = TickSetup::default().with_distances(4, 4);
    let (paper, plank) = both(&setup, border_script);
    check(
        "border_under_freeze",
        &paper,
        &plank,
        &known_rows("border_under_freeze"),
        true,
    );
}
