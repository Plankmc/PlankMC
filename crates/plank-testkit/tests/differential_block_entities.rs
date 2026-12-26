//! M9b W4-TB: the ticking block entities on a throwaway Paper 26.3 and an in-process Plank,
//! both frozen and driven with `/tick step` (M9b design §3 W4 row TB, §4; decisions D23–D30;
//! spikes S1–S4 in `reference/m9-research/spikes-m9b.md`, whose Paper captures are
//! `tests/paper_m9b.rs`).
//!
//! Nothing here draws from a random except a campfire drop's motion (left out: `item_motion`
//! off, design D27 amended after S3), so every scene is compared exactly, packet by packet and
//! row by row:
//!
//! * [`block_entities_furnaces`]: a furnace, a smoker and a blast furnace, each with its menu
//!   open (Alpha, Bravo, Charlie) and filled by shift-clicks from the player's inventory (the
//!   menus' quick move and the slot-0 rule), stepped one tick at a time for the first 220 ticks
//!   (ignition, `container_set_data` every tick, the first results), then checkpoints around the
//!   second results (400), the smoker's and blast furnace's burnout (801) and the furnace's
//!   (1601); a comparator with redstone dust beside the furnace and Alpha's `neighbor_updates`
//!   (the `lit` writes' update order, `setChanged`); furnaces filled by `setblock` NBT: a stick
//!   that runs out mid-cook (cooling by 2), a lava bucket (its remainder), a wet sponge whose
//!   empty fuel slot gets a bucket from a hopper (the water bucket), no cooking total (Paper's
//!   timer-0 recompute); saved NBT after `save-all flush` at placement, t = 5, 25, 220 and the
//!   end, and the dirty rule: a furnace alone in its chunk is not written again for its timer
//!   ticks (t = 25), only after its result's `setChanged` (t = 220), and a control chunk never.
//! * [`block_entities_campfires`]: a campfire and a soul campfire, food by use (survival), the
//!   drops at 600 (item spawn position, the block entity data), putting one out with a shovel
//!   and relighting it with flint and steel (unlit cooling by 2), saved NBT.
//! * [`block_entities_brewing`]: a brewing stand with its menu open, filled by shift-clicks
//!   (three water bottles, nether wart, blaze powder), a comparator with dust and
//!   `neighbor_updates` (the stand calls `setChanged` every brewing tick), the brew at 401
//!   (level event 1035), saved NBT at placement, mid-brew and after.
//! * [`block_entities_hoppers`]: two chest-hopper-hopper-chest chains (the downstream hopper
//!   placed after, then before, the upstream one: push before pull and the 7/8 hand-off), a
//!   comparator beside a receiving chest (Paper marks it changed twice per push) and one reading
//!   a hopper, Paper's `cooldown-when-full` (a target full on that face, a target where nothing
//!   fits, a full hopper under a chest, a failed pull with a comparator beside the source),
//!   hoppers into a furnace from above and the side and out of its bottom (with its menu open),
//!   a side hopper offering cobblestone, buckets out of the fuel slot, a dropper into an empty
//!   hopper, droppers into a furnace and a composter, a hopper filling a composter to 7 and the
//!   hopper below taking the bone meal at 8 (comparator beside it); Bravo watches a chain
//!   hopper's menu; per step for 40 ticks, saved NBT mid-chain (`TransferCooldown`), a
//!   checkpoint around the furnaces' results (200..230) and the saved end state.
//! * [`block_entities_beacon`], [`block_entities_conduit`] and [`block_entities_vault`]: a
//!   level-1 beacon giving Speed to a nearby player, a fully built conduit giving Conduit Power,
//!   and a vault unlocked by a trial key ejecting its reward; each aligned to the block
//!   entity's tick phase first, with the player effect packets, sounds and saved NBT compared.
//! * [`block_entities_jukebox_playlist_26_4`]: a chest of discs above a jukebox (26.4): the
//!   playlist starts on its own, the chest opens the jukebox menu with the playlist
//!   position data slot, the comparator follows the playing disc, and at disc 13's end
//!   (3580 ticks) the playlist swaps in disc 11.
//!
//! Deliberate differences are pinned in [`KNOWN_BLOCK_ENTITIES`] with the reason; a Plank bug
//! found by the suite is pinned there as "plank bug, reported" until the fix batch takes it.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_block_entities::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear scripts.
#![allow(clippy::too_many_lines)]

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use plank_protocol::packets::play::{ClickType, debug_subscription};
use plank_protocol::packets::play::{ContainerSetData, LevelEvent, OpenScreen};
use plank_testkit::harness::ensure_paper_26_4;
use plank_testkit::inventory_cases::{
    Expect, Known, Report, blind, clip, compare, encoded_text, rows, side_by_side,
};
use plank_testkit::tick_cases::{
    Kind, RenderExtras, RenderOptions, TickScript, TickServer, TickSetup, block_entity_rows,
    chunks_of, entity_text, saved_block_entity, saved_block_state, saved_entities,
    saved_last_update, saved_states,
};
use plank_types::{BlockPos, ChunkPos};

// =============================================================================================
// Known differences
// =============================================================================================

/// Rows where Plank differs from Paper on purpose, per test (`(test, pin)`); a pin must cover a
/// row of its test.
const KNOWN_BLOCK_ENTITIES: &[(&str, Known)] = &[
    ("block_entities_vault", VAULT_ORDER),
    ("block_entities_ominous_vault", VAULT_ORDER),
    ("block_entities_vault_luck", VAULT_ORDER),
];

/// The arrival order of one tick's packets while a vault ejects, shown by the `order t=...`
/// rows only ([`split_order`]); what each tick holds is compared exactly by the `t=...` rows.
const VAULT_ORDER: Known = Known {
    label: "order t=*",
    paper: Expect::Has(""),
    plank: Expect::Has(""),
    why: "Plank flushes the world's and the entities' outboxes one after the other, not in push \
          order, so level events, sounds, block updates and item spawns of one tick arrive in \
          another order. known-differences: `Order of a vault's ejection packets`",
};

/// The report with each tick row's lines (`t=<n> ...`) sorted, so what a tick holds is compared
/// as a multiset, and a row `order t=<n> ...` with the lines as they arrived. The rows of the
/// ticks that only aligned the servers (`approach`, `align`) are left out.
fn split_order(report: Report) -> Report {
    let mut out = Report::default();
    let mut orders = Vec::new();
    for (label, value) in report.rows {
        if label.starts_with("approach ") || label.starts_with("align ") {
            continue;
        }
        if !label.starts_with("t=") {
            out.rows.push((label, value));
            continue;
        }
        let mut lines: Vec<&str> = value.split(" | ").collect();
        lines.sort_unstable();
        out.rows.push((label.clone(), lines.join(" | ")));
        orders.push((format!("order {label}"), value));
    }
    out.rows.extend(orders);
    out
}

#[test]
fn split_order_compares_each_tick_as_a_multiset() {
    let report = |rows: &[(&str, &str)]| {
        let mut report = Report::default();
        for (label, value) in rows {
            report.put(*label, *value);
        }
        split_order(report)
    };
    let paper = report(&[("align @A", "-"), ("t=1 @A", "a | b"), ("t=2 @A", "c")]);
    let plank = report(&[("t=1 @A", "b | a"), ("t=2 @A", "c")]);
    let differing = |paper: &Report, plank: &Report| -> Vec<String> {
        rows(paper, plank)
            .into_iter()
            .filter(|r| r.paper != r.plank)
            .map(|r| r.label)
            .collect()
    };
    assert_eq!(differing(&paper, &plank), ["order t=1 @A"]);
    assert!(compare(&rows(&paper, &plank), &[VAULT_ORDER]).is_empty());
    // A missing, doubled or late line is not an order difference.
    for wrong in [
        [("t=1 @A", "a"), ("t=2 @A", "c")],
        [("t=1 @A", "a | b | b"), ("t=2 @A", "c")],
        [("t=1 @A", "a"), ("t=2 @A", "c | b")],
    ] {
        let plank = report(&wrong);
        assert!(
            compare(&rows(&paper, &plank), &[VAULT_ORDER])
                .iter()
                .any(|f| f.starts_with("DIFFERENT t=1 @A")),
            "{wrong:?}"
        );
    }
}

// =============================================================================================
// Running and comparing
// =============================================================================================

/// How long a join's chunks may pause before their loading counts as done.
const CHUNK_QUIET: Duration = Duration::from_millis(1500);

const NEIGHBOR_UPDATES: i32 = debug_subscription::NEIGHBOR_UPDATES;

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
    let t0 = Instant::now();
    let report = runtime().block_on(script(&server));
    println!("{kind:?} script ran in {:.1} s", t0.elapsed().as_secs_f64());
    let stopped = server.stop();
    let report = report.unwrap_or_else(|e| panic!("{kind:?} script failed: {e:#}"));
    drop(stopped.unwrap_or_else(|e| panic!("stopping {kind:?}: {e:#}")));
    report
}

/// The pins of `test`.
fn known_rows(test: &str) -> Vec<Known> {
    KNOWN_BLOCK_ENTITIES
        .iter()
        .filter(|(t, _)| *t == test)
        .map(|(_, k)| *k)
        .collect()
}

/// Where two ` | `-joined row values first differ: the index and both lines there.
fn first_difference(paper: &str, plank: &str) -> String {
    let a: Vec<&str> = paper.split(" | ").collect();
    let b: Vec<&str> = plank.split(" | ").collect();
    let i = a
        .iter()
        .zip(&b)
        .position(|(x, y)| x != y)
        .unwrap_or(a.len().min(b.len()));
    format!(
        "first difference at line {i} (Paper {} lines, Plank {}): Paper {:?} / Plank {:?}",
        a.len(),
        b.len(),
        a.get(i).copied().unwrap_or("<end>"),
        b.get(i).copied().unwrap_or("<end>")
    )
}

/// Runs `script` on Paper and, at the same time, on Plank (once Paper is up), prints every row
/// and panics with every problem: rows that differ outside the pins, pins that changed or cover
/// nothing.
fn differential(test: &str, setup: &TickSetup, script: Script) {
    let t0 = Instant::now();
    let (paper, plank) = side_by_side(
        |started| run(Kind::Paper, setup, script, Some(&|| started.now())),
        || run(Kind::Plank, setup, script, None),
    );
    let rows = rows(&paper, &plank);
    for row in &rows {
        let mark = if row.paper == row.plank { " " } else { "!" };
        println!(
            "{mark} {}\n    Paper: {}\n    Plank: {}",
            row.label,
            clip(&row.paper, 1500),
            clip(&row.plank, 1500)
        );
        if row.paper != row.plank {
            println!("    {}", first_difference(&row.paper, &row.plank));
        }
    }
    let known = known_rows(test);
    let mut failures: Vec<String> = compare(&rows, &known)
        .iter()
        .map(|failure| clip(failure, 2500))
        .collect();
    let pinned = |label: &str| {
        known.iter().any(|k| match k.label.strip_suffix('*') {
            Some(prefix) => label.starts_with(prefix),
            None => k.label == label,
        })
    };
    for row in rows
        .iter()
        .filter(|r| r.paper != r.plank && !pinned(&r.label))
    {
        failures.push(format!(
            "WHERE {}: {}",
            row.label,
            first_difference(&row.paper, &row.plank)
        ));
    }
    println!(
        "{test}: {} rows compared, {} problems, {:.1} s",
        rows.len(),
        failures.len(),
        t0.elapsed().as_secs_f64()
    );
    assert!(
        failures.is_empty(),
        "{test}: {} problems\n\n{}",
        failures.len(),
        failures.join("\n\n")
    );
}

/// Runs `script` on both servers like [`differential`] and compares every row, after rewriting
/// each embedded game time as its offset from the row `anchor: game time` (the two servers do
/// not share absolute game time, but every offset from the anchor must match exactly).
fn relative_differential(test: &str, setup: &TickSetup, script: Script) {
    let (mut paper, mut plank) = side_by_side(
        |started| run(Kind::Paper, setup, script, Some(&|| started.now())),
        || run(Kind::Plank, setup, script, None),
    );
    relativize(&mut paper);
    relativize(&mut plank);
    let rows = rows(&paper, &plank);
    let mut failures: Vec<String> = Vec::new();
    for row in &rows {
        if row.paper != row.plank {
            failures.push(format!(
                "WHERE {}: {}",
                row.label,
                first_difference(&row.paper, &row.plank)
            ));
        }
    }
    println!(
        "{test}: {} rows compared, {} problems",
        rows.len(),
        failures.len()
    );
    let shown: Vec<&String> = failures.iter().take(12).collect();
    assert!(
        failures.is_empty(),
        "{test}: {} problems (first {} shown)\n\n{}",
        failures.len(),
        shown.len(),
        shown
            .iter()
            .map(|failure| failure.as_str())
            .collect::<Vec<_>>()
            .join("\n\n")
    );
}

/// Rewrites `next_mob_spawns_at: N` and `cooldown_ends_at: N` in every row as `N - anchor`
/// and drops the anchor row itself (an absolute game time the servers do not share).
fn relativize(report: &mut Report) {
    let Some(anchor) = report
        .get("anchor: game time")
        .and_then(|value| value.parse::<i64>().ok())
    else {
        return;
    };
    report
        .rows
        .retain(|(label, _)| label != "anchor: game time");
    for (_, value) in &mut report.rows {
        for key in ["next_mob_spawns_at: ", "cooldown_ends_at: "] {
            let mut from = 0;
            while let Some(at) = value[from..].find(key) {
                let start = from + at + key.len();
                let rest = &value[start..];
                let len = rest
                    .find(|c: char| !c.is_ascii_digit() && c != '-')
                    .unwrap_or(rest.len());
                if let Ok(n) = rest[..len].parse::<i64>() {
                    value.replace_range(start..start + len, &(n - anchor).to_string());
                }
                from = start + len;
            }
        }
    }
}

// =============================================================================================
// Script helpers
// =============================================================================================

const fn p(x: i32, y: i32, z: i32) -> BlockPos {
    BlockPos::new(x, y, z)
}

fn xyz(pos: BlockPos) -> String {
    format!("{} {} {}", pos.x, pos.y, pos.z)
}

const fn chunk_of(pos: BlockPos) -> ChunkPos {
    ChunkPos::new(pos.x >> 4, pos.z >> 4)
}

/// `setblock <pos> minecraft:<block>` (`block` may carry its state and NBT).
fn set(pos: BlockPos, block: &str) -> String {
    format!("setblock {} minecraft:{block}", xyz(pos))
}

/// `{Slot:<s>b,id:"minecraft:<id>",count:<n>}` for container NBT.
fn item(slot: u8, id: &str, count: u32) -> String {
    format!("{{Slot:{slot}b,id:\"minecraft:{id}\",count:{count}}}")
}

/// `{Items:[...]}`.
fn items(entries: &[String]) -> String {
    format!("{{Items:[{}]}}", entries.join(","))
}

/// `give <player> minecraft:<item> <count>`.
fn give(player: &str, item: &str, count: u32) -> String {
    format!("give {player} minecraft:{item} {count}")
}

/// A water bottle, as an item argument.
const WATER: &str = "potion[minecraft:potion_contents={potion:\"minecraft:water\"}]";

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

/// Runs `commands` between ticks (nothing recorded), failing on a refused one, then settles.
async fn build(s: &mut TickScript<'_>, commands: &[String]) -> Result<()> {
    for command in commands {
        let answer = s.query(command)?;
        if refused(&answer) {
            bail!("{:?}: `{command}` answered {answer:?}", s.kind());
        }
    }
    s.settle().await
}

/// Joins `players` (frozen), waits for their chunks, hides sound pitches (flint and steel and
/// shovels draw them from the level random) and fixes the time of day.
async fn start<'a>(server: &'a TickServer, players: &[&str]) -> Result<TickScript<'a>> {
    let mut s = TickScript::start(server, players).await?;
    s.settle_chunks(CHUNK_QUIET).await?;
    s.set_options(RenderOptions {
        pitch: false,
        debug_events: true,
    });
    build(
        &mut s,
        &[
            "gamerule advance_time false".to_owned(),
            "time set 6000".to_owned(),
        ],
    )
    .await?;
    Ok(s)
}

/// Steps one tick at a time until `target` steps ran, each labelled `t=<n>`.
async fn steps_to(s: &mut TickScript<'_>, target: u32) -> Result<()> {
    while s.steps_run() < target {
        let label = format!("t={}", s.steps_run() + 1);
        s.step(&label).await?;
    }
    Ok(())
}

/// Runs the ticks up to `target` at once (`tick step n`), recorded as `t=<from>..<target>`.
async fn run_to(s: &mut TickScript<'_>, target: u32) -> Result<()> {
    let from = s.steps_run() + 1;
    if target >= from {
        let n = target + 1 - from;
        s.run_ticks(&format!("t={from}..{target}"), n).await?;
    }
    Ok(())
}

/// Steps `ticks` single ticks labelled `t=1` to `t=<ticks>`, whatever ran before them (so both
/// servers label a tick the same way).
async fn steps_from_one(s: &mut TickScript<'_>, ticks: u32) -> Result<()> {
    for i in 1..=ticks {
        s.step(&format!("t={i}")).await?;
    }
    Ok(())
}

/// A shift-click on `slot` of menu `window` that predicts nothing.
fn quick_move(window: i32, slot: i16) -> plank_testkit::interaction::Click {
    blind(window, slot, 0, ClickType::QuickMove)
}

/// The chunks' last saves (`LastUpdate`), to tell whether a save wrote a chunk again.
type LastSaves = BTreeMap<ChunkPos, i64>;

/// `save-all flush`, then rows of the saved block entities at `entities`
/// (`saved <label> <name>`) and, for each of `chunks`, whether this save wrote it again
/// (`saved <label>: chunk <name> written again`, `first save` the first time).
async fn save_rows(
    s: &mut TickScript<'_>,
    last: &mut LastSaves,
    label: &str,
    chunks: &[(&str, ChunkPos)],
    entities: &[(&str, BlockPos)],
) -> Result<()> {
    let positions: Vec<BlockPos> = entities.iter().map(|(_, pos)| *pos).collect();
    let mut wanted = chunks_of(&positions);
    wanted.extend(chunks.iter().map(|(_, c)| *c));
    wanted.sort_unstable_by_key(|c| (c.x, c.z));
    wanted.dedup();
    let records = s.saved(&wanted).await?;
    for (row, value) in block_entity_rows(&records, &format!("saved {label}"), entities) {
        s.put(row, value);
    }
    for (name, chunk) in chunks {
        let value = match (last.get(chunk), saved_last_update(&records, *chunk)) {
            (_, None) => "<not saved>".to_owned(),
            (None, Some(now)) => {
                last.insert(*chunk, now);
                "first save".to_owned()
            }
            (Some(&before), Some(now)) => {
                last.insert(*chunk, now);
                (before != now).to_string()
            }
        };
        s.put(format!("saved {label}: chunk {name} written again"), value);
    }
    Ok(())
}

/// The script's report; every player quits.
async fn finish(s: TickScript<'_>) -> Result<Report> {
    s.finish().await
}

// =============================================================================================
// block_entities_furnaces
// =============================================================================================

/// The furnace (Alpha's menu), its comparator and the comparator's dust.
const F: BlockPos = p(2, -60, 0);
const CMP_F: BlockPos = p(3, -60, 0);
const DUST_F: BlockPos = p(4, -60, 0);
/// The smoker (Bravo's menu) and the blast furnace (Charlie's menu).
const S: BlockPos = p(2, -60, 2);
const B: BlockPos = p(0, -60, 2);
/// Furnaces filled by `setblock` NBT: a stick on iron ore, a lava bucket, a wet sponge on coal
/// (a hopper beside it holds a bucket for the emptied fuel slot), iron ore and coal without a
/// cooking total.
const F2: BlockPos = p(6, -60, 0);
const F4: BlockPos = p(6, -60, 2);
const F5: BlockPos = p(6, -60, 4);
const H5: BlockPos = p(5, -60, 4);
const F6: BlockPos = p(6, -60, 6);
/// A furnace alone in chunk (-2, -2) (the dirty rule) and a stone alone in chunk (-2, 1).
const F7: BlockPos = p(-24, -60, -24);
const CONTROL: BlockPos = p(-24, -60, 24);

fn furnace_build() -> Vec<String> {
    vec![
        set(F, "furnace[facing=west]"),
        set(S, "smoker[facing=west]"),
        set(B, "blast_furnace[facing=north]"),
        set(CMP_F, "comparator[facing=west,mode=compare,powered=false]"),
        set(DUST_F, "redstone_wire"),
        set(
            F2,
            &format!(
                "furnace[facing=west]{}",
                items(&[item(0, "iron_ore", 1), item(1, "stick", 1)])
            ),
        ),
        set(
            F4,
            &format!(
                "furnace[facing=west]{}",
                items(&[item(0, "iron_ore", 1), item(1, "lava_bucket", 1)])
            ),
        ),
        set(
            F5,
            &format!(
                "furnace[facing=west]{}",
                items(&[item(0, "wet_sponge", 1), item(1, "coal", 1)])
            ),
        ),
        // Placed after F5, so F5 ticks first: the coal is burnt, then the bucket goes in.
        set(
            H5,
            &format!("hopper[facing=east]{}", items(&[item(0, "bucket", 1)])),
        ),
        set(
            F6,
            &format!(
                "furnace[facing=west]{}",
                items(&[item(0, "iron_ore", 1), item(1, "coal", 1)])
            ),
        ),
        set(
            F7,
            &format!(
                "furnace[facing=west]{{cooking_total_time:200,Items:[{},{}]}}",
                item(0, "iron_ore", 2),
                item(1, "coal", 1)
            ),
        ),
        set(CONTROL, "stone"),
    ]
}

const FURNACE_SAVED: &[(&str, BlockPos)] = &[
    ("F", F),
    ("S", S),
    ("B", B),
    ("F2 stick", F2),
    ("F4 lava bucket", F4),
    ("F5 wet sponge", F5),
    ("H5 bucket hopper", H5),
    ("F6 setblock NBT", F6),
    ("F7 alone", F7),
];

fn furnace_chunks() -> [(&'static str, ChunkPos); 3] {
    [
        ("home", chunk_of(F)),
        ("F7", chunk_of(F7)),
        ("control", chunk_of(CONTROL)),
    ]
}

fn furnaces(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(furnaces_script(server))
}

async fn furnaces_script(server: &TickServer) -> Result<Report> {
    let mut s = start(server, &["Alpha", "Bravo", "Charlie"]).await?;
    build(&mut s, &furnace_build()).await?;
    let mut last = LastSaves::new();
    let chunks = furnace_chunks();
    save_rows(&mut s, &mut last, "at placement", &chunks, FURNACE_SAVED).await?;
    s.subscribe("Alpha", &[NEIGHBOR_UPDATES]).await?;

    let wf = s.open_menu("Alpha opens F", "Alpha", F).await?;
    let ws = s.open_menu("Bravo opens S", "Bravo", S).await?;
    let wb = s.open_menu("Charlie opens B", "Charlie", B).await?;
    // Hotbar slots 0 and 1 are menu slots 30 and 31 of a furnace menu.
    build(
        &mut s,
        &[
            give("Alpha", "iron_ore", 2),
            give("Alpha", "coal", 1),
            give("Bravo", "beef", 2),
            give("Bravo", "coal", 1),
            give("Charlie", "raw_iron", 2),
            give("Charlie", "coal", 1),
        ],
    )
    .await?;
    for (label, name, window, slot) in [
        ("F: shift-click iron ore", "Alpha", wf, 30),
        ("F: shift-click coal", "Alpha", wf, 31),
        ("S: shift-click beef", "Bravo", ws, 30),
        ("S: shift-click coal", "Bravo", ws, 31),
        ("B: shift-click raw iron", "Charlie", wb, 30),
        ("B: shift-click coal", "Charlie", wb, 31),
    ] {
        s.click_step_handled(label, name, &quick_move(window, slot))
            .await?;
    }

    steps_to(&mut s, 5).await?;
    save_rows(&mut s, &mut last, "t=5", &chunks, FURNACE_SAVED).await?;
    steps_to(&mut s, 25).await?;
    save_rows(
        &mut s,
        &mut last,
        "t=25 (dirty rule)",
        &chunks,
        &[("F7 alone", F7)],
    )
    .await?;
    steps_to(&mut s, 220).await?;
    save_rows(&mut s, &mut last, "t=220", &chunks, FURNACE_SAVED).await?;
    for (from, to) in [(395, 405), (795, 805), (1595, 1605)] {
        run_to(&mut s, from).await?;
        steps_to(&mut s, to).await?;
    }
    save_rows(&mut s, &mut last, "end", &chunks, FURNACE_SAVED).await?;
    finish(s).await
}

/// Furnaces, smokers and blast furnaces with their menus, comparator and saves (see the module
/// documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn block_entities_furnaces() {
    let setup = TickSetup::default().with_operators(&["Alpha", "Bravo", "Charlie"]);
    differential("block_entities_furnaces", &setup, furnaces);
}

// =============================================================================================
// block_entities_campfires
// =============================================================================================

const CF: BlockPos = p(2, -60, 0);
const SCF: BlockPos = p(2, -60, 2);

/// Alpha holds `count` of `item` in its main hand (an emptied inventory, hotbar slot 0).
fn hand(item: &str, count: u32) -> [String; 2] {
    ["clear Alpha".to_owned(), give("Alpha", item, count)]
}

fn campfires(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(campfires_script(server))
}

async fn campfires_script(server: &TickServer) -> Result<Report> {
    let mut s = start(server, &["Alpha"]).await?;
    s.set_extras(RenderExtras {
        menus: false,
        items: true,
        item_motion: false,
        effects: false,
    });
    build(
        &mut s,
        &[
            set(CF, "campfire[facing=north,lit=true,signal_fire=false]"),
            set(
                SCF,
                "soul_campfire[facing=north,lit=true,signal_fire=false]",
            ),
        ],
    )
    .await?;
    let mut last = LastSaves::new();
    let chunks = [("home", chunk_of(CF))];
    let saved = [("CF", CF), ("SCF", SCF)];
    save_rows(&mut s, &mut last, "at placement", &chunks, &saved).await?;

    build(&mut s, &hand("beef", 4)).await?;
    s.use_on_step_handled("beef on CF (slot 0)", "Alpha", CF, 1)
        .await?;
    build(&mut s, &hand("mutton", 2)).await?;
    s.use_on_step_handled("mutton on SCF (slot 0)", "Alpha", SCF, 1)
        .await?;
    steps_to(&mut s, 10).await?;
    build(&mut s, &hand("beef", 3)).await?;
    s.use_on_step_handled("beef on CF (slot 1, t=10)", "Alpha", CF, 1)
        .await?;
    save_rows(&mut s, &mut last, "t=10", &chunks, &saved).await?;
    run_to(&mut s, 300).await?;
    build(&mut s, &hand("wooden_shovel", 1)).await?;
    s.use_on_step_handled("shovel puts SCF out (t=300)", "Alpha", SCF, 1)
        .await?;
    steps_to(&mut s, 310).await?;
    save_rows(&mut s, &mut last, "t=310 (unlit)", &chunks, &saved).await?;
    build(&mut s, &hand("flint_and_steel", 1)).await?;
    s.use_on_step_handled("flint and steel relights SCF (t=310)", "Alpha", SCF, 1)
        .await?;
    steps_to(&mut s, 315).await?;
    run_to(&mut s, 595).await?;
    steps_to(&mut s, 615).await?;
    run_to(&mut s, 625).await?;
    steps_to(&mut s, 640).await?;
    save_rows(&mut s, &mut last, "end", &chunks, &saved).await?;
    finish(s).await
}

/// Campfires and soul campfires (see the module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn block_entities_campfires() {
    differential("block_entities_campfires", &TickSetup::default(), campfires);
}

// =============================================================================================
// block_entities_brewing
// =============================================================================================

const BS: BlockPos = p(2, -60, 0);
const CMP_BS: BlockPos = p(3, -60, 0);
const DUST_BS: BlockPos = p(4, -60, 0);

fn brewing(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(brewing_script(server))
}

async fn brewing_script(server: &TickServer) -> Result<Report> {
    let mut s = start(server, &["Alpha"]).await?;
    build(
        &mut s,
        &[
            set(BS, "brewing_stand"),
            set(CMP_BS, "comparator[facing=west,mode=compare,powered=false]"),
            set(DUST_BS, "redstone_wire"),
        ],
    )
    .await?;
    let mut last = LastSaves::new();
    let chunks = [("home", chunk_of(BS))];
    let saved = [("BS", BS)];
    save_rows(&mut s, &mut last, "at placement", &chunks, &saved).await?;
    s.subscribe("Alpha", &[NEIGHBOR_UPDATES]).await?;
    let window = s.open_menu("Alpha opens BS", "Alpha", BS).await?;
    // Hotbar slots 0..4 are menu slots 32..36 of a brewing stand menu.
    build(
        &mut s,
        &[
            give("Alpha", WATER, 3),
            give("Alpha", "nether_wart", 1),
            give("Alpha", "blaze_powder", 1),
        ],
    )
    .await?;
    for (label, slot) in [
        ("shift-click water bottle 1", 32),
        ("shift-click water bottle 2", 33),
        ("shift-click water bottle 3", 34),
        ("shift-click nether wart", 35),
        ("shift-click blaze powder", 36),
    ] {
        s.click_step_handled(label, "Alpha", &quick_move(window, slot))
            .await?;
    }
    steps_to(&mut s, 5).await?;
    save_rows(&mut s, &mut last, "mid-brew (t=5)", &chunks, &saved).await?;
    steps_to(&mut s, 10).await?;
    run_to(&mut s, 395).await?;
    steps_to(&mut s, 405).await?;
    save_rows(&mut s, &mut last, "after the brew", &chunks, &saved).await?;
    finish(s).await
}

/// A brewing stand with its menu and comparator (see the module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn block_entities_brewing() {
    differential("block_entities_brewing", &TickSetup::default(), brewing);
}

// =============================================================================================
// block_entities_hoppers
// =============================================================================================

// Chain A (z 3): source chest above H1A; H1A → H2A (Bravo's menu) → DC_A, whose comparator
// powers a dust. Chain B (z 5): the same with H2B placed before H1B; a comparator reads H2B.
const SC_A: BlockPos = p(2, -59, 3);
const H1A: BlockPos = p(2, -60, 3);
const H2A: BlockPos = p(3, -60, 3);
const DC_A: BlockPos = p(4, -60, 3);
const CMP_DC_A: BlockPos = p(5, -60, 3);
const SC_B: BlockPos = p(2, -59, 5);
const H1B: BlockPos = p(2, -60, 5);
const H2B: BlockPos = p(3, -60, 5);
const DC_B: BlockPos = p(4, -60, 5);
const CMP_H2B: BlockPos = p(3, -60, 6);
// H3 (z 9): one cobblestone, facing a chest full of dirt; H3b facing a chest whose 27 slots
// each hold one dirt (not full, nothing fits).
const H3: BlockPos = p(6, -60, 9);
const FULL_CHEST: BlockPos = p(7, -60, 9);
const H3B: BlockPos = p(10, -60, 9);
const SINGLE_CHEST: BlockPos = p(11, -60, 9);
// H4 (z 12): five full stacks under a chest (CMP4 reads the chest); H5: five different single
// items under a chest of cobblestone (a failed pull; CMP5 reads the chest).
const H4: BlockPos = p(2, -60, 12);
const SC4: BlockPos = p(2, -59, 12);
const CMP4: BlockPos = p(3, -59, 12);
const H5F: BlockPos = p(6, -60, 12);
const SC5: BlockPos = p(6, -59, 12);
const CMP5: BlockPos = p(7, -59, 12);
// FUR1 (Charlie's menu) fed from above (iron ore) and the side (coal), emptied from below.
const FUR1: BlockPos = p(-3, -60, 2);
const HF_UP: BlockPos = p(-3, -59, 2);
const CF_UP: BlockPos = p(-3, -58, 2);
const HF_SIDE: BlockPos = p(-4, -60, 2);
const CF_SIDE: BlockPos = p(-4, -59, 2);
const HF_DOWN: BlockPos = p(-3, -61, 2);
// FUR2 (z 16): coal in the fuel slot only, a side hopper offering cobblestone, a bottom hopper
// that must not take the coal; FUR3 an empty bucket as fuel; FUR4 a lava bucket on iron ore.
const FUR2: BlockPos = p(6, -60, 16);
const HF2_SIDE: BlockPos = p(5, -60, 16);
const HF2_DOWN: BlockPos = p(6, -61, 16);
const FUR3: BlockPos = p(10, -60, 16);
const HF3_DOWN: BlockPos = p(10, -61, 16);
const FUR4: BlockPos = p(14, -60, 16);
const HF4_DOWN: BlockPos = p(14, -61, 16);
// A dropper (z 20) facing east into an empty hopper, powered at t = 0.
const DROPPER: BlockPos = p(2, -60, 20);
const HD: BlockPos = p(3, -60, 20);
const POWER_D: BlockPos = p(1, -60, 20);
// A composter (z 24) filled by the hopper above (pumpkin pies, chance 1), emptied at level 8 by
// the hopper below; a comparator with dust beside it.
const CP1: BlockPos = p(2, -60, 24);
const HCP_UP: BlockPos = p(2, -59, 24);
const HCP_DOWN: BlockPos = p(2, -61, 24);
const CMP_CP: BlockPos = p(3, -60, 24);
// A dropper facing down onto a composter (cake, chance 1).
const CP2: BlockPos = p(6, -60, 24);
const DR2: BlockPos = p(6, -59, 24);
const POWER_DR2: BlockPos = p(6, -58, 24);
// Droppers into a furnace: from above (iron ore) and the side (coal); a hopper below.
const FUR5: BlockPos = p(10, -60, 24);
const DR3: BlockPos = p(10, -59, 24);
const DR4: BlockPos = p(9, -60, 24);
const POWER_DR34: BlockPos = p(9, -59, 24);
const HF5_DOWN: BlockPos = p(10, -61, 24);

fn hopper_build() -> Vec<String> {
    let cobble64 = items(&[item(0, "cobblestone", 64)]);
    let cobble1 = items(&[item(0, "cobblestone", 1)]);
    let dirt64: Vec<String> = (0..27).map(|s| item(s, "dirt", 64)).collect();
    let dirt1: Vec<String> = (0..27).map(|s| item(s, "dirt", 1)).collect();
    let full_stacks: Vec<String> = (0..5).map(|s| item(s, "stone", 64)).collect();
    let singles: Vec<String> = ["dirt", "stone", "sand", "gravel", "granite"]
        .iter()
        .zip(0..)
        .map(|(id, s)| item(s, id, 1))
        .collect();
    let comparator =
        |facing: &str| format!("comparator[facing={facing},mode=compare,powered=false]");
    vec![
        // Chain A.
        set(SC_A, &format!("chest[facing=south]{cobble64}")),
        set(DC_A, "chest[facing=south]"),
        set(H1A, "hopper[facing=east]"),
        set(H2A, "hopper[facing=east]"),
        set(CMP_DC_A, &comparator("west")),
        set(p(6, -60, 3), "redstone_wire"),
        // Chain B.
        set(SC_B, &format!("chest[facing=south]{cobble64}")),
        set(DC_B, "chest[facing=south]"),
        set(H2B, "hopper[facing=east]"),
        set(H1B, "hopper[facing=east]"),
        set(CMP_H2B, &comparator("north")),
        set(p(3, -60, 7), "redstone_wire"),
        // Paper's cooldown-when-full.
        set(
            FULL_CHEST,
            &format!("chest[facing=south]{}", items(&dirt64)),
        ),
        set(H3, &format!("hopper[facing=east]{cobble1}")),
        set(
            SINGLE_CHEST,
            &format!("chest[facing=south]{}", items(&dirt1)),
        ),
        set(H3B, &format!("hopper[facing=east]{cobble1}")),
        set(SC4, &format!("chest[facing=south]{cobble64}")),
        set(p(3, -60, 12), "stone"),
        set(CMP4, &comparator("west")),
        set(H4, &format!("hopper[facing=down]{}", items(&full_stacks))),
        set(SC5, &format!("chest[facing=south]{cobble64}")),
        set(p(7, -60, 12), "stone"),
        set(CMP5, &comparator("west")),
        set(H5F, &format!("hopper[facing=down]{}", items(&singles))),
        // FUR1.
        set(FUR1, "furnace[facing=east]"),
        set(
            CF_UP,
            &format!("chest[facing=south]{}", items(&[item(0, "iron_ore", 3)])),
        ),
        set(HF_UP, "hopper[facing=down]"),
        set(
            CF_SIDE,
            &format!("chest[facing=south]{}", items(&[item(0, "coal", 2)])),
        ),
        set(HF_SIDE, "hopper[facing=east]"),
        set(HF_DOWN, "hopper[facing=down]"),
        // FUR2..FUR4.
        set(
            FUR2,
            &format!("furnace[facing=north]{}", items(&[item(1, "coal", 1)])),
        ),
        set(HF2_SIDE, &format!("hopper[facing=east]{cobble1}")),
        set(HF2_DOWN, "hopper[facing=down]"),
        set(
            FUR3,
            &format!("furnace[facing=north]{}", items(&[item(1, "bucket", 1)])),
        ),
        set(HF3_DOWN, "hopper[facing=down]"),
        set(
            FUR4,
            &format!(
                "furnace[facing=north]{}",
                items(&[item(0, "iron_ore", 1), item(1, "lava_bucket", 1)])
            ),
        ),
        set(HF4_DOWN, "hopper[facing=down]"),
        // Dropper into an empty hopper.
        set(
            DROPPER,
            &format!(
                "dropper[facing=east,triggered=false]{}",
                items(&[item(0, "cobblestone", 3)])
            ),
        ),
        set(HD, "hopper[facing=down]"),
        // Composters.
        set(CP1, "composter"),
        set(
            HCP_UP,
            &format!("hopper[facing=down]{}", items(&[item(0, "pumpkin_pie", 8)])),
        ),
        set(HCP_DOWN, "hopper[facing=down]"),
        set(CMP_CP, &comparator("west")),
        set(p(4, -60, 24), "redstone_wire"),
        set(CP2, "composter"),
        set(
            DR2,
            &format!(
                "dropper[facing=down,triggered=false]{}",
                items(&[item(0, "cake", 2)])
            ),
        ),
        // Droppers into a furnace.
        set(FUR5, "furnace[facing=north]"),
        set(
            DR3,
            &format!(
                "dropper[facing=down,triggered=false]{}",
                items(&[item(0, "iron_ore", 2)])
            ),
        ),
        set(
            DR4,
            &format!(
                "dropper[facing=east,triggered=false]{}",
                items(&[item(0, "coal", 1)])
            ),
        ),
        set(HF5_DOWN, "hopper[facing=down]"),
    ]
}

const HOPPER_SAVED: &[(&str, BlockPos)] = &[
    ("SC_A", SC_A),
    ("H1A", H1A),
    ("H2A", H2A),
    ("DC_A", DC_A),
    ("SC_B", SC_B),
    ("H1B", H1B),
    ("H2B", H2B),
    ("DC_B", DC_B),
    ("H3 target full", H3),
    ("H3b nothing fits", H3B),
    ("H4 full", H4),
    ("SC4", SC4),
    ("H5 failed pull", H5F),
    ("SC5", SC5),
    ("FUR1", FUR1),
    ("HF_UP", HF_UP),
    ("HF_SIDE", HF_SIDE),
    ("HF_DOWN", HF_DOWN),
    ("FUR2", FUR2),
    ("HF2_SIDE cobblestone", HF2_SIDE),
    ("HF2_DOWN", HF2_DOWN),
    ("FUR3", FUR3),
    ("HF3_DOWN", HF3_DOWN),
    ("FUR4", FUR4),
    ("HF4_DOWN", HF4_DOWN),
    ("DROPPER", DROPPER),
    ("HD", HD),
    ("HCP_UP", HCP_UP),
    ("HCP_DOWN", HCP_DOWN),
    ("DR2", DR2),
    ("FUR5", FUR5),
    ("DR3", DR3),
    ("DR4", DR4),
    ("HF5_DOWN", HF5_DOWN),
];

fn hopper_chunks() -> [(&'static str, ChunkPos); 3] {
    [
        ("(0, 0)", ChunkPos::new(0, 0)),
        ("(0, 1)", ChunkPos::new(0, 1)),
        ("(-1, 0)", ChunkPos::new(-1, 0)),
    ]
}

fn hoppers(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(hoppers_script(server))
}

async fn hoppers_script(server: &TickServer) -> Result<Report> {
    let mut s = start(server, &["Alpha", "Bravo", "Charlie"]).await?;
    build(&mut s, &hopper_build()).await?;
    let mut last = LastSaves::new();
    let chunks = hopper_chunks();
    save_rows(&mut s, &mut last, "at placement", &chunks, HOPPER_SAVED).await?;
    s.subscribe("Alpha", &[NEIGHBOR_UPDATES]).await?;
    s.open_menu("Bravo opens H2A", "Bravo", H2A).await?;
    s.open_menu("Charlie opens FUR1", "Charlie", FUR1).await?;
    for (label, pos) in [
        ("power the dropper into HD", POWER_D),
        ("power the dropper onto CP2", POWER_DR2),
        ("power the droppers into FUR5", POWER_DR34),
    ] {
        s.command_step(label, &set(pos, "redstone_block")).await?;
    }
    steps_to(&mut s, 40).await?;
    save_rows(&mut s, &mut last, "mid-chain (t=40)", &chunks, HOPPER_SAVED).await?;
    run_to(&mut s, 200).await?;
    steps_to(&mut s, 230).await?;
    save_rows(&mut s, &mut last, "end", &chunks, HOPPER_SAVED).await?;
    let records = s.saved(&[ChunkPos::new(0, 1)]).await?;
    let states = saved_states(&records, &[CP1, CP2]);
    s.put("saved end: CP1", states[&CP1].clone());
    s.put("saved end: CP2", states[&CP2].clone());
    finish(s).await
}

/// Hopper chains, Paper's cooldown, hoppers and droppers into furnaces and composters (see the
/// module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn block_entities_hoppers() {
    let setup = TickSetup::default().with_operators(&["Alpha", "Bravo", "Charlie"]);
    differential("block_entities_hoppers", &setup, hoppers);
}

// =============================================================================================
// block_entities_beacon
// =============================================================================================

/// A beacon on a one-layer iron pyramid.
const BEACON: BlockPos = p(2, -60, 0);

fn beacon(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(beacon_script(server))
}

/// Advances to the next tick whose game time is a multiple of `period`, with fixed labels so
/// the two servers compare even when they start at different game times: an `approach` record
/// is always made, one period longer when the multiple is the very next tick.
async fn step_to_multiple(s: &mut TickScript<'_>, period: i64, label: &str) -> Result<()> {
    let now = s.game_time()?;
    let to_next = period - now.rem_euclid(period);
    let approach = if to_next > 1 { to_next - 1 } else { period };
    s.run_ticks("approach", u32::try_from(approach)?).await?;
    s.step(label).await?;
    Ok(())
}

async fn beacon_script(server: &TickServer) -> Result<Report> {
    let mut s = start(server, &["Alpha"]).await?;
    s.set_extras(RenderExtras {
        effects: true,
        ..RenderExtras::default()
    });
    // Align both servers to the same 80-tick phase before the beacon exists, so the powers
    // are applied at the same labelled ticks.
    step_to_multiple(&mut s, 80, "align").await?;
    let mut commands = vec![
        set(BEACON, "beacon{primary_effect:\"minecraft:speed\"}"),
        "tp Alpha 2.5 -60 4.5 0 0".to_owned(),
    ];
    for x in BEACON.x - 1..=BEACON.x + 1 {
        for z in BEACON.z - 1..=BEACON.z + 1 {
            commands.push(set(p(x, BEACON.y - 1, z), "iron_block"));
        }
    }
    build(&mut s, &commands).await?;
    s.run_ticks("beacon 80 ticks", 80).await?;
    let mut last = LastSaves::new();
    save_rows(
        &mut s,
        &mut last,
        "after the beacon tick",
        &[("home", chunk_of(BEACON))],
        &[("beacon", BEACON)],
    )
    .await?;
    finish(s).await
}

/// A level-1 beacon gives its effect to a nearby player (see the module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn block_entities_beacon() {
    differential("block_entities_beacon", &TickSetup::default(), beacon);
}

// =============================================================================================
// block_entities_conduit
// =============================================================================================

/// A conduit inside a full prismarine frame, in water.
const CONDUIT: BlockPos = p(10, -58, 0);

fn conduit(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(conduit_script(server))
}

async fn conduit_script(server: &TickServer) -> Result<Report> {
    let mut s = start(server, &["Alpha"]).await?;
    s.set_extras(RenderExtras {
        effects: true,
        ..RenderExtras::default()
    });
    // Align both servers to the same 80-tick phase before the frame exists.
    step_to_multiple(&mut s, 80, "align").await?;
    build(
        &mut s,
        &[
            format!(
                "fill {} {} {} {} {} {} minecraft:prismarine",
                CONDUIT.x - 2,
                CONDUIT.y - 2,
                CONDUIT.z - 2,
                CONDUIT.x + 2,
                CONDUIT.y + 2,
                CONDUIT.z + 2
            ),
            format!(
                "fill {} {} {} {} {} {} minecraft:water",
                CONDUIT.x - 1,
                CONDUIT.y - 1,
                CONDUIT.z - 1,
                CONDUIT.x + 1,
                CONDUIT.y + 1,
                CONDUIT.z + 1
            ),
            set(CONDUIT, "conduit[waterlogged=true]"),
            "tp Alpha 10.5 -59 0.5 0 0".to_owned(),
        ],
    )
    .await?;
    s.run_ticks("conduit 80 ticks", 80).await?;
    let mut last = LastSaves::new();
    save_rows(
        &mut s,
        &mut last,
        "after the conduit tick",
        &[("home", chunk_of(CONDUIT))],
        &[("conduit", CONDUIT)],
    )
    .await?;
    finish(s).await
}

/// A fully built conduit activates and gives Conduit Power (see the module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn block_entities_conduit() {
    differential("block_entities_conduit", &TickSetup::default(), conduit);
}

// =============================================================================================
// block_entities_vault
// =============================================================================================

/// An active vault that a player unlocks with a trial key.
const VAULT: BlockPos = p(2, -60, 0);

fn vault(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(vault_script(server))
}

async fn vault_script(server: &TickServer) -> Result<Report> {
    let mut s = start(server, &["Alpha"]).await?;
    s.set_extras(RenderExtras {
        items: true,
        item_motion: false,
        ..RenderExtras::default()
    });
    // The vault checks its players and its display item every 20 ticks of game time: both
    // servers start at the same phase, so each tick holds the same work.
    step_to_multiple(&mut s, 20, "align").await?;
    build(
        &mut s,
        &[
            set(
                VAULT,
                "vault[facing=north,vault_state=active]{config:{loot_table:\"minecraft:chests/trial_chambers/reward_common\",key_item:{id:\"minecraft:trial_key\",count:1}}}",
            ),
            "tp Alpha 2.5 -60 2.5 0 0".to_owned(),
            give("Alpha", "trial_key", 1),
        ],
    )
    .await?;
    s.use_on_step_handled("insert the key", "Alpha", VAULT, 3)
        .await?;
    steps_from_one(&mut s, 120).await?;
    save_vault(&mut s, "after the ejection").await?;
    Ok(split_order(finish(s).await?))
}

/// The saved vault row with the absolute resume time masked: `state_updating_resumes_at` is
/// game time, which the two servers do not share.
async fn save_vault(s: &mut TickScript<'_>, label: &str) -> Result<()> {
    let records = s.saved(&[chunk_of(VAULT)]).await?;
    for (row, value) in block_entity_rows(&records, &format!("saved {label}"), &[("vault", VAULT)])
    {
        s.put(row, mask_resume_time(&value));
    }
    Ok(())
}

fn mask_resume_time(text: &str) -> String {
    const KEY: &str = "state_updating_resumes_at: ";
    let Some(start) = text.find(KEY) else {
        return text.to_owned();
    };
    let rest = &text[start + KEY.len()..];
    let end = rest.find('L').map_or(0, |i| i + 1);
    format!("{}{KEY}<time>{}", &text[..start], &rest[end..])
}

/// A vault ejects its reward for a trial key (see the module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn block_entities_vault() {
    differential("block_entities_vault", &TickSetup::default(), vault);
}

fn vault_luck(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(vault_luck_script(server))
}

/// The same unlock with the player's luck raised: the reward roll reads
/// `Player.getLuck`, so the saved (and ejected) reward follows the attribute.
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn block_entities_vault_luck() {
    differential(
        "block_entities_vault_luck",
        &TickSetup::default(),
        vault_luck,
    );
}

async fn vault_luck_script(server: &TickServer) -> Result<Report> {
    let mut s = start(server, &["Alpha"]).await?;
    s.set_extras(RenderExtras {
        items: true,
        item_motion: false,
        ..RenderExtras::default()
    });
    // The vault checks its players and its display item every 20 ticks of game time: both
    // servers start at the same phase, so each tick holds the same work.
    step_to_multiple(&mut s, 20, "align").await?;
    build(
        &mut s,
        &[
            set(
                VAULT,
                "vault[facing=north,vault_state=active]{config:{loot_table:\"minecraft:chests/trial_chambers/reward_common\",key_item:{id:\"minecraft:trial_key\",count:1}}}",
            ),
            "tp Alpha 2.5 -60 2.5 0 0".to_owned(),
            "attribute Alpha minecraft:luck base set 100".to_owned(),
            give("Alpha", "trial_key", 1),
        ],
    )
    .await?;
    s.use_on_step_handled("insert the key", "Alpha", VAULT, 3)
        .await?;
    steps_from_one(&mut s, 120).await?;
    save_vault(&mut s, "after the ejection").await?;
    Ok(split_order(finish(s).await?))
}

// ---------------------------------------------------------------------------------------------
// Ominous trial spawner: a bad omen player turns it ominous
// ---------------------------------------------------------------------------------------------

const OMEN_SPAWNER: BlockPos = p(2, -60, 0);

fn trial_omen(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(trial_omen_script(server))
}

/// The trial spawner's omen conversion: a player with bad omen II in its sight is detected,
/// the bad omen becomes a trial omen of 36000 ticks and the spawner becomes ominous (the
/// block state, the two 3020 level events, the ominous config's timings).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn block_entities_trial_spawner_omen() {
    relative_differential(
        "block_entities_trial_spawner_omen",
        &TickSetup::default(),
        trial_omen,
    );
}

/// Makes a placed trial spawner work in the tick lab: the lab world stores `spawn_mobs
/// false` and a spawner placed by `setblock` has no peaceful override, so the rule must be
/// on (natural monster spawning stays off, so only the spawner's mobs exist). Detection needs
/// a survival player in range with line of sight.
async fn prepare_trial_spawner(s: &mut TickScript<'_>) -> Result<()> {
    build(
        s,
        &[
            "difficulty normal".to_owned(),
            "gamemode survival Alpha".to_owned(),
            "gamerule spawn_mobs true".to_owned(),
            "gamerule spawn_monsters false".to_owned(),
            "kill @e[type=!minecraft:player]".to_owned(),
        ],
    )
    .await
}

async fn trial_omen_script(server: &TickServer) -> Result<Report> {
    let mut s = start(server, &["Alpha"]).await?;
    s.set_extras(RenderExtras {
        items: true,
        item_motion: false,
        ..RenderExtras::default()
    });
    prepare_trial_spawner(&mut s).await?;
    // Both servers must check on the same game-time boundary (the check is
    // `(pos + gameTime) % 20`): align before the spawner exists, so the approach rows carry
    // no packets of it. Natural mob spawning is off and the ambient mobs are killed.
    step_to_multiple(&mut s, 20, "align").await?;
    let anchor = s.game_time()?;
    s.put("anchor: game time", anchor.to_string());
    // Two mobs, one at a time, twenty ticks apart: the wave spawns while the omen converts.
    // The spawn position is explicit: a throwaway Paper and Plank do not share the level
    // random's state (natural spawning is on), so a drawn position would differ; the
    // position selection is covered by the unit tests instead.
    let config = "spawn_range:1,total_mobs:2.0f,simultaneous_mobs:1.0f,\
                  ticks_between_spawn:20,\
                  spawn_potentials:[{weight:1,data:{entity:{id:\"minecraft:pig\",\
                  \"NoAI\":1b,\"Silent\":1b,Pos:[2.5d,-59.5d,2.5d]}}}],\
                  loot_tables_to_eject:[{weight:1,data:\"minecraft:empty\"}]";
    build(
        &mut s,
        &[
            set(
                OMEN_SPAWNER,
                &format!(
                    "trial_spawner[ominous=false]{{required_player_range:14,\
                     normal_config:{{{config}}},ominous_config:{{{config}}}}}"
                ),
            ),
            "tp Alpha 2.5 -60 3.5 0 0".to_owned(),
            // The spawner only detects players when it may spawn: the lab turns the mob
            // spawn rules off, and a peaceful level skips the check too (the omen case).
            "gamemode survival Alpha".to_owned(),
            "gamerule spawn_mobs true".to_owned(),
            "difficulty normal".to_owned(),
        ],
    )
    .await?;
    s.command("effect give Alpha minecraft:bad_omen 600 1")
        .await?;
    // The detection runs every 20 ticks, and the wave spawns its first mob 20 ticks later.
    for i in 1..=100 {
        s.step(&format!("t={i}")).await?;
    }
    let records = s.saved(&[chunk_of(OMEN_SPAWNER)]).await?;
    let saved = saved_block_entity(&records, OMEN_SPAWNER).expect("the trial spawner is saved");
    let detected = saved
        .list("registered_players")
        .map_or(0, <[plank_nbt::Tag]>::len);
    let tracked = saved
        .list("current_mobs")
        .map_or(0, <[plank_nbt::Tag]>::len);
    s.put("wave: detected players", detected.to_string());
    s.put("wave: tracked mobs", tracked.to_string());
    // The scene must reach the active wave on both servers, or the saved NBT comparison
    // below would pass while nothing happened (the audit's per-server assertions too).
    anyhow::ensure!(detected > 0, "the trial spawner never detected the player");
    anyhow::ensure!(tracked > 0, "the trial spawner never spawned a mob");
    let state = saved_block_state(&records, OMEN_SPAWNER);
    anyhow::ensure!(
        state.contains("ominous=true"),
        "the trial spawner did not turn ominous: {state}"
    );
    s.put("saved trial spawner state", state);
    for (row, value) in block_entity_rows(
        &records,
        "saved trial spawner",
        &[("trial_spawner", OMEN_SPAWNER)],
    ) {
        s.put(row, mask_trial_uuids(&value));
    }
    finish(s).await
}

/// The saved entity UUIDs are per-server values (times are compared as offsets, see
/// [`relative_differential`]).
fn mask_trial_uuids(text: &str) -> String {
    let mut text = text.to_owned();
    // `current_mobs: [IntArray([...])]` holds the tracked mobs' UUIDs.
    if let Some(start) = text.find("current_mobs: ") {
        let after = start + "current_mobs: ".len();
        if let Some(end) = text[after..].find(")]") {
            text.replace_range(after..after + end + 3, "<uuids>");
        }
    }
    text
}

// ---------------------------------------------------------------------------------------------
// Ominous item spawner: an ominous trial spawner dispenses its item, which is shot
// ---------------------------------------------------------------------------------------------

const ITEM_SPAWNER: BlockPos = p(2, -60, 0);

fn ominous_item_spawner(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(ominous_item_spawner_script(server))
}

/// An ominous trial spawner with a detected player draws its dispensing item, places the
/// ominous item spawner above a mob or the player and that spawner drops the item after its
/// delay: the dispensed item data and the trial spawner's game times (as offsets) are
/// compared exactly.
///
/// The scene does not rely on the level random's state (a throwaway Paper and Plank do not
/// share it): the cooldown is set explicitly, after the wave's pig exists, so the dispense
/// tick is fixed and the position search always has an entity to pick; the key table always
/// rolls one trial key. The item spawner's position and its own spawn delay (60 to 120,
/// drawn from the level random) are the masked values.
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn block_entities_ominous_item_spawner() {
    relative_differential(
        "block_entities_ominous_item_spawner",
        &TickSetup::default(),
        ominous_item_spawner,
    );
}

async fn ominous_item_spawner_script(server: &TickServer) -> Result<Report> {
    let mut s = start(server, &["Alpha"]).await?;
    prepare_trial_spawner(&mut s).await?;
    // The detection phase must match before the spawner exists (see the omen script).
    step_to_multiple(&mut s, 20, "align").await?;
    let anchor = s.game_time()?;
    s.put("anchor: game time", anchor.to_string());
    // One pig (at a fixed position), then the item spawner is dispensed at the explicit
    // cooldown: the wave's pig exists by then, so the mob-or-player draw always has an
    // entity, and the key table is one item.
    let config = "spawn_range:1,total_mobs:1.0f,simultaneous_mobs:1.0f,\
                  ticks_between_spawn:20,\
                  spawn_potentials:[{weight:1,data:{entity:{id:\"minecraft:pig\",\
                  \"NoAI\":1b,\"Silent\":1b,Pos:[2.5d,-59.5d,2.5d]}}}],\
                  loot_tables_to_eject:[{weight:1,data:\"minecraft:empty\"}],\
                  items_to_drop_when_ominous:\"minecraft:spawners/trial_chamber/key\"";
    build(
        &mut s,
        &[
            set(
                ITEM_SPAWNER,
                &format!(
                    "trial_spawner[ominous=true]{{required_player_range:14,\
                     normal_config:{{{config}}},ominous_config:{{{config}}},\
                     cooldown_ends_at:{}L}}",
                    anchor + 120
                ),
            ),
            "tp Alpha 2.5 -60 3.5 0 0".to_owned(),
        ],
    )
    .await?;
    // The 3x3 chunks around the spawner hold the item spawner and what it drops.
    let chunks: Vec<ChunkPos> = (-1..=1)
        .flat_map(|x| (-1..=1).map(move |z| ChunkPos::new(x, z)))
        .collect();
    // The dispense at the cooldown; at 150 the item (60 to 120 ticks) has not spawned yet.
    // The ticks are not recorded: the dispense sound's position and the item's delay are
    // drawn from each server's own level random, so only the saved state is compared.
    for _ in 1..=150 {
        s.command("tick step 1").await?;
    }
    let dispensed = saved_entity_named(&mut s, &chunks, "minecraft:ominous_item_spawner")
        .await?
        .expect("the ominous item spawner was not dispensed");
    s.put("dispensed: item", entity_text(&dispensed, &["item"]));
    // 110 more ticks: the item has spawned (and the survival player picked it up) and the
    // item spawner is gone; the next dispense (160 after the first) has not happened.
    for _ in 151..=260 {
        s.command("tick step 1").await?;
    }
    let after = saved_entity_named(&mut s, &chunks, "minecraft:ominous_item_spawner").await?;
    s.put("after the drop: item spawner", after.is_some().to_string());
    anyhow::ensure!(
        after.is_none(),
        "the ominous item spawner never shot its item"
    );
    let records = s.saved(&[chunk_of(ITEM_SPAWNER)]).await?;
    let saved = saved_block_entity(&records, ITEM_SPAWNER).expect("the trial spawner is saved");
    let tracked = saved
        .list("current_mobs")
        .map_or(0, <[plank_nbt::Tag]>::len);
    s.put("wave: tracked mobs", tracked.to_string());
    anyhow::ensure!(tracked > 0, "the trial spawner never spawned a mob");
    s.put(
        "saved trial spawner state",
        saved_block_state(&records, ITEM_SPAWNER),
    );
    for (row, value) in block_entity_rows(
        &records,
        "saved trial spawner",
        &[("trial_spawner", ITEM_SPAWNER)],
    ) {
        s.put(row, mask_trial_uuids(&value));
    }
    finish(s).await
}

/// The saved entity of type `name` in `chunks`, if one was saved.
async fn saved_entity_named(
    s: &mut TickScript<'_>,
    chunks: &[ChunkPos],
    name: &str,
) -> Result<Option<plank_nbt::Compound>> {
    s.saved(chunks).await?;
    let records = s.server().entity_records(chunks)?;
    Ok(records
        .values()
        .flat_map(|record| saved_entities(record))
        .find(|entity| entity.string("id") == Some(name))
        .cloned())
}

// ---------------------------------------------------------------------------------------------
// Ominous vault: an ominous trial key opens it for the ominous reward table
// ---------------------------------------------------------------------------------------------

fn ominous_vault(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(ominous_vault_script(server))
}

/// An ominous vault takes an ominous trial key and ejects from the ominous reward table.
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn block_entities_ominous_vault() {
    differential(
        "block_entities_ominous_vault",
        &TickSetup::default(),
        ominous_vault,
    );
}

async fn ominous_vault_script(server: &TickServer) -> Result<Report> {
    let mut s = start(server, &["Alpha"]).await?;
    s.set_extras(RenderExtras {
        items: true,
        item_motion: false,
        ..RenderExtras::default()
    });
    // The vault checks its players and its display item every 20 ticks of game time: both
    // servers start at the same phase, so each tick holds the same work.
    step_to_multiple(&mut s, 20, "align").await?;
    build(
        &mut s,
        &[
            set(
                VAULT,
                "vault[facing=north,vault_state=active,ominous=true]{config:{\
                 loot_table:\"minecraft:chests/trial_chambers/reward_ominous\",\
                 key_item:{id:\"minecraft:ominous_trial_key\",count:1}}}",
            ),
            "tp Alpha 2.5 -60 2.5 0 0".to_owned(),
            give("Alpha", "ominous_trial_key", 1),
        ],
    )
    .await?;
    s.use_on_step_handled("insert the key", "Alpha", VAULT, 3)
        .await?;
    steps_from_one(&mut s, 120).await?;
    let records = s.saved(&[chunk_of(VAULT)]).await?;
    for (row, value) in block_entity_rows(&records, "saved ominous vault", &[("vault", VAULT)]) {
        s.put(row, mask_resume_time(&value));
    }
    Ok(split_order(finish(s).await?))
}

// =============================================================================================
// block_entities_jukebox_playlist_26_4
// =============================================================================================

/// The jukebox, the single chest above it with discs 13 (slot 0) and 11 (slot 2), and the
/// comparator reading the jukebox from the south.
const PLAYLIST_JUKEBOX: BlockPos = p(2, -60, 0);
const PLAYLIST_CHEST: BlockPos = p(2, -59, 0);
const PLAYLIST_COMPARATOR: BlockPos = p(2, -60, 1);

fn jukebox_playlist(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(jukebox_playlist_script(server))
}

async fn jukebox_playlist_script(server: &TickServer) -> Result<Report> {
    let mut s = start(server, &["Alpha"]).await?;
    build(
        &mut s,
        &[
            set(PLAYLIST_JUKEBOX, "jukebox"),
            set(
                PLAYLIST_CHEST,
                &format!(
                    "chest[facing=north]{}",
                    items(&[item(0, "music_disc_13", 1), item(2, "music_disc_11", 1)])
                ),
            ),
            set(
                PLAYLIST_COMPARATOR,
                "comparator[facing=north,mode=subtract,powered=false]",
            ),
            "tp Alpha 2.5 -60 2.5 0 0".to_owned(),
        ],
    )
    .await?;
    // The playlist ticker starts disc 13 on the first tick; the comparator follows.
    let mark = s.session("Alpha")?.mark();
    s.run_ticks("playlist: starts and settles", 3).await?;
    let events = level_events_at(&mut s, mark, PLAYLIST_JUKEBOX)?;
    s.put("level events at the jukebox (start)", events);
    for (label, command) in [
        (
            "comparator output (disc 13)",
            format!("data get block {} OutputSignal", xyz(PLAYLIST_COMPARATOR)),
        ),
        (
            "jukebox disc is 13",
            format!(
                "execute if data block {} RecordItem{{id:\"minecraft:music_disc_13\"}}",
                xyz(PLAYLIST_JUKEBOX)
            ),
        ),
        (
            "playlist position (start)",
            format!("data get block {} playlist_position", xyz(PLAYLIST_JUKEBOX)),
        ),
    ] {
        let answer = s.query(&command)?;
        s.put(label, answer);
    }
    // Disc 13 (178 s = 3560 ticks, plus the 20-tick padding) ends at tick 3582: it started
    // in tick 1 with its counter at 0, and each later tick checks then advances it.
    let mark = s.session("Alpha")?.mark();
    s.run_ticks("playlist: disc 13 ends and disc 11 starts", 3579)
        .await?;
    s.run_ticks("playlist: settles again", 3).await?;
    let events = level_events_at(&mut s, mark, PLAYLIST_JUKEBOX)?;
    s.put("level events at the jukebox (advance)", events);
    for (label, command) in [
        (
            "jukebox state",
            format!(
                "execute if block {} minecraft:jukebox[has_record=true,playlist_mode=true]",
                xyz(PLAYLIST_JUKEBOX)
            ),
        ),
        (
            "jukebox disc is 11",
            format!(
                "execute if data block {} RecordItem{{id:\"minecraft:music_disc_11\"}}",
                xyz(PLAYLIST_JUKEBOX)
            ),
        ),
        (
            "playlist position",
            format!("data get block {} playlist_position", xyz(PLAYLIST_JUKEBOX)),
        ),
        (
            "chest slot 2 disc is 13",
            format!(
                "execute if data block {} Items[{{Slot:2b,id:\"minecraft:music_disc_13\"}}]",
                xyz(PLAYLIST_CHEST)
            ),
        ),
        (
            "comparator output",
            format!("data get block {} OutputSignal", xyz(PLAYLIST_COMPARATOR)),
        ),
    ] {
        let answer = s.query(&command)?;
        s.put(label, answer);
    }
    let mut last = LastSaves::new();
    save_rows(
        &mut s,
        &mut last,
        "after the playlist advance",
        &[("home", chunk_of(PLAYLIST_JUKEBOX))],
        &[
            ("jukebox", PLAYLIST_JUKEBOX),
            ("chest", PLAYLIST_CHEST),
            ("comparator", PLAYLIST_COMPARATOR),
        ],
    )
    .await?;
    // The chest above the jukebox opens the jukebox menu: unfreeze so the use packet is
    // processed, click the chest, and read the menu packets from the trace by name.
    let _ = s.query("tick unfreeze")?;
    let mark = s.session("Alpha")?.mark();
    s.session("Alpha")?
        .use_item_on(
            plank_protocol::packets::play::InteractionHand::MainHand,
            PLAYLIST_CHEST,
            1,
            plank_testkit::interaction::face_centre(1),
        )
        .await?;
    let found = s
        .session("Alpha")?
        .pump_until(Duration::from_secs(10), &mut |t| {
            t.play_since_name(mark, "minecraft:open_screen")
                .next()
                .is_some()
        })
        .await?;
    s.put("menu opened", found.to_string());
    let trace = s.session("Alpha")?.trace().clone();
    if let Some(open) = trace
        .play_since_name(mark, "minecraft:open_screen")
        .find_map(|p| plank_protocol::decode_exact::<OpenScreen>(&p.body).ok())
    {
        let menu = u32::try_from(open.menu_type.0)
            .ok()
            .and_then(|id| plank_items::registry::entry_of("minecraft:menu", id))
            .unwrap_or("<unknown>");
        s.put("menu type", menu.to_owned());
        let data: Vec<String> = trace
            .play_since_name(mark, "minecraft:container_set_data")
            .filter_map(|p| plank_protocol::decode_exact::<ContainerSetData>(&p.body).ok())
            .filter(|d| d.container_id == open.container_id)
            .map(|d| format!("{}={}", d.id, d.value))
            .collect();
        s.put("menu data", data.join(", "));
        if let Some(content) = trace
            .play_since_name(mark, "minecraft:container_set_content")
            .filter_map(|p| {
                plank_testkit::stacks::decode_container_set_content_in(
                    plank_data::GameVersion::V26_4,
                    &p.body,
                )
                .ok()
            })
            .find(|c| c.container_id == open.container_id)
        {
            let slots: Vec<String> = content
                .items
                .iter()
                .enumerate()
                .filter(|(_, stack)| !stack.is_empty())
                .map(|(index, stack)| format!("{index}={}", encoded_text(stack)))
                .collect();
            s.put("menu content", slots.join(", "));
        }
    }
    finish(s).await
}

/// The `(event, data)` level events at `pos` in Alpha's trace since `mark`, joined.
fn level_events_at(s: &mut TickScript<'_>, mark: usize, pos: BlockPos) -> Result<String> {
    let trace = s.session("Alpha")?.trace();
    let events: Vec<String> = trace
        .play_since_name(mark, "minecraft:level_event")
        .filter_map(|p| plank_protocol::decode_exact::<LevelEvent>(&p.body).ok())
        .filter(|event| event.pos == pos)
        .map(|event| format!("{}/{}", event.event, event.data))
        .collect();
    Ok(events.join(", "))
}

/// A chest of discs above a jukebox loops in playlist mode (26.4); see the module
/// documentation.
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn block_entities_jukebox_playlist_26_4() {
    let setup = TickSetup {
        version: plank_data::GameVersion::V26_4,
        ..TickSetup::default()
    };
    // The Paper 26.4 runtime comes from its reference container.
    ensure_paper_26_4().expect("Paper 26.4 reference server");
    differential(
        "block_entities_jukebox_playlist_26_4",
        &setup,
        jukebox_playlist,
    );
}

// =============================================================================================
// Helpers
// =============================================================================================

#[test]
fn block_entities_helpers() {
    assert_eq!(
        first_difference("a | b | c", "a | x | c"),
        "first difference at line 1 (Paper 3 lines, Plank 3): Paper \"b\" / Plank \"x\""
    );
    assert!(first_difference("a | b", "a").contains("Plank \"<end>\""));
    assert_eq!(
        items(&[item(0, "coal", 2)]),
        "{Items:[{Slot:0b,id:\"minecraft:coal\",count:2}]}"
    );
    assert!(refused("Unknown or incomplete command"));
    assert!(!refused("Changed the block at 2, -60, 0"));
    for (_, pos) in FURNACE_SAVED.iter().chain(HOPPER_SAVED) {
        assert!((-60..=-58).contains(&pos.y) || pos.y == -61, "{pos:?}");
    }
}
