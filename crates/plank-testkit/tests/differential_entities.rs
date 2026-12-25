//! M10 W5-SE: item entities, experience orbs, falling blocks and primed TNT on a throwaway
//! Paper 26.3 and an in-process Plank, both frozen and driven with `/tick step` (M10 design §3
//! W5 row SE, §4; decisions D7–D20, D39–D41; spikes S1–S8 in
//! `reference/m10-research/spikes-m10.md`, whose Paper captures are `tests/paper_m10_entities.rs`).
//!
//! Comparison rules (D3, D8 amended after S1): Paper's entity trackers run on the wall clock in
//! frozen ticks, so movement packets are never compared line by line. Each step is compared by
//! its **event lines** ([`EventFilter`]: spawn bundles, removals, pickups, explosions, transient
//! blocks, teleports, entity events, sounds, block lines, synched values that change), and
//! positions and motion by **saved
//! snapshots** (`save-all flush`, then the entity chunks read back, keys compared on both
//! servers: Plank's `tellraw` resolves no `nbt` component). The sound pitches drawn at random
//! are hidden; spawn motion is hidden. Random values are compared structurally or
//! statistically:
//!
//! * [`entities_falling_blocks`]: summoned sand at six heights (landing steps), sand set over
//!   air (the block-spawned fall), sand onto a torch, a bottom slab, a water source and a fence,
//!   concrete powder fast and slow into water, a gravel column of 5, unsupported scaffolding,
//!   two stalactites whose ceiling goes; snapshots and the saved end states.
//! * [`entities_anvil_chips`]: 800 anvils per height (3, 6 and 11 blocks) filled over air and
//!   left to fall (the fall distance one tick before the landing compared exactly); the
//!   chipped share per height compared between the servers (two-proportion z within 4) and
//!   printed against both readings of the counted blocks (design §6 Q4). Both servers count
//!   3, 5 and 10 blocks (the float moves end the falls at 3.00000002, 5.99999997 and
//!   10.99999994), so each is held to that reading (within 4 σ); every landing's level event
//!   1031 counted exactly (the saves between the steps are recorded, so a slow server's late
//!   landing packets still count).
//! * [`entities_item_glide`]: items sliding at 0.3 on stone, ice, packed ice, blue ice, frosted
//!   ice, slime, honey and soul sand, and items touching, 1e-7 short of and 1e-7 into a wall
//!   (D10 after S7); snapshots over 40 ticks.
//! * [`entities_items_water_merge`]: an item carried by flowing water, an item and a log
//!   dropped into a pool (the splash volume, floating, merging afloat), the merge pairs of S3
//!   (equal stacks survivor-agnostic, 10 + 20, 20 + 10, different components, unmergeable,
//!   age and pickup delay carried).
//! * [`entities_contact`]: items in lava, in fire, at a cactus, netherite in lava; hopper
//!   pickup (active, passive, the cooldown gate, a full block above); wooden, stone and
//!   weighted pressure plates and a tripwire pressed by items and released.
//! * [`entities_tnt`]: TNT primed by Alpha's lever, TNT in water, between obsidian and bedrock
//!   walls, and knockback on items, a primed TNT and Alpha (summoned TNT with no motion, so the
//!   explosion centre and the pushes are exact).
//! * [`entities_tnt_statistics`]: chain fuses of a 9 × 9 TNT plane against the uniform 10..29
//!   (each server), and ten lone craters' block counts (means within three pooled standard
//!   deviations plus a floor of 3).
//! * [`entities_experience`]: an orb following a survival player, five orbs taken one by one
//!   (the pickup cooldown), Mending, ore experience (structure: the item first, orbs worth
//!   3..7) and furnace experience (a taken result and a broken furnace).
//! * [`entities_freeze_and_chunks`]: frozen entities stay put through wall time and move on a
//!   step; a chunk holding an item, an orb, a primed TNT and a falling block unloaded (the game
//!   unfrozen) and loaded again, saved keys and values compared.
//! * [`entities_cleared_values`]: synched values merged back to their default (an enderman's
//!   carried block, an armadillo's state, a shulker's face, a copper golem's weathering) are
//!   sent again.
//!
//! Deliberate differences are pinned in [`KNOWN_ENTITIES`] with the reason; a Plank bug found
//! by the suite is pinned there as "plank bug, reported" until a fix batch takes it.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_entities::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear scripts.
#![allow(clippy::too_many_lines)]
// Statistics on small counts.
#![allow(clippy::cast_precision_loss)]

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use plank_protocol::packets::play::ClickType;
use plank_testkit::inventory_cases::{
    Expect, Known, Report, blind, clip, compare, rows, side_by_side,
};
use plank_testkit::tick_cases::{
    EntityRender, EventFilter, Kind, RenderExtras, RenderOptions, TickScript, TickServer,
    TickSetup, block_entity_rows, block_state_histogram, chunks_of, entity_tags, entity_text,
    vanilla_keys,
};
use plank_types::{BlockPos, ChunkPos};

// =============================================================================================
// Known differences
// =============================================================================================

/// Rows where Plank differs from Paper on purpose (or by a reported bug), per test
/// (`(test, pin)`); a pin must cover a row of its test.
const KNOWN_ENTITIES: &[(&str, Known)] = &[
    // entities_tnt
    (
        "entities_tnt",
        Known {
            label: "a: Alpha flips the lever @Alpha",
            paper: Expect::Has(
                "entity.tnt.primed block at (6.5, -60, 6.5) volume 1 pitch 1.000 | sound block.lever.click",
            ),
            plank: Expect::Has(
                "sound block.lever.click block at (5.5, -59.5, 6.5) volume 0.3 pitch 0.600 | bundle",
            ),
            why: "plank bug, reported: a lever pull plays its click before the neighbour \
                  updates it causes (Paper: the TNT's spawn bundle and primed sound first, then \
                  the click)",
        },
    ),
];

// =============================================================================================
// Running and comparing
// =============================================================================================

/// Rows starting with this hold a property that must be `true` on both servers.
const CHECK: &str = "check: ";

/// Records whose label starts with this are left out of the reports (bulk runs that only feed
/// counts).
const RAW: &str = "(raw) ";

/// Rows starting with this hold numbers judged statistically, not compared exactly.
const STAT: &str = "stat ";

/// How long a join's or a teleport's chunks may pause before their loading counts as done.
const CHUNK_QUIET: Duration = Duration::from_millis(1500);

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

/// A script: runs on a started server and returns its rows.
type Script = for<'a> fn(&'a TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + 'a>>;

/// A statistical judge: the problems it finds in the `stat` rows of Paper's and Plank's
/// reports.
type Judge = fn(&Report, &Report) -> Vec<String>;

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

/// Runs `script` against the 26.4 reference server.
fn on_26_4(test: &str, script: Script) {
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    let setup = TickSetup {
        version: plank_data::GameVersion::V26_4,
        ..TickSetup::default()
    };
    differential(test, &setup, script, None);
}

/// The pins of `test`.
fn known_rows(test: &str) -> Vec<Known> {
    KNOWN_ENTITIES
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
/// nothing, `check:` rows that are not `true` on a side, and what `judge` finds in the `stat`
/// rows (which are not compared exactly).
fn differential(test: &str, setup: &TickSetup, script: Script, judge: Option<Judge>) {
    let t0 = Instant::now();
    let (paper, plank) = side_by_side(
        |started| run(Kind::Paper, setup, script, Some(&|| started.now())),
        || run(Kind::Plank, setup, script, None),
    );
    let all = rows(&paper, &plank);
    let rows: Vec<_> = all
        .into_iter()
        .filter(|r| !r.label.starts_with(STAT))
        .collect();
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
    for row in &rows {
        if pinned(&row.label) {
            continue;
        }
        if row.paper != row.plank {
            failures.push(format!(
                "WHERE {}: {}",
                row.label,
                first_difference(&row.paper, &row.plank)
            ));
        }
        if row.label.starts_with(CHECK) {
            for (side, value) in [("Paper", &row.paper), ("Plank", &row.plank)] {
                if value != "true" {
                    failures.push(format!("CHECK FAILED ON {side} {}: {value}", row.label));
                }
            }
        }
    }
    if let Some(judge) = judge {
        for (label, value) in paper.rows.iter().chain(&plank.rows) {
            if label.starts_with(STAT) {
                println!("  {label}: {value}");
            }
        }
        failures.extend(judge(&paper, &plank));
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

fn fill(min: BlockPos, max: BlockPos, block: &str) -> String {
    format!("fill {} {} minecraft:{block}", at(min), at(max))
}

/// Every position of the box `min..=max`.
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

/// The chunks of the box `min..=max` (x and z).
fn chunks_between(min: BlockPos, max: BlockPos) -> Vec<ChunkPos> {
    let mut out = Vec::new();
    for cz in (min.z >> 4)..=(max.z >> 4) {
        for cx in (min.x >> 4)..=(max.x >> 4) {
            out.push(ChunkPos::new(cx, cz));
        }
    }
    out
}

/// The block name of a state (`anvil` of `anvil[facing=north]`).
fn block_of(state: &str) -> &str {
    state.split('[').next().unwrap_or(state)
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

/// Runs `commands` between ticks (nothing recorded), failing on a refused one; the players'
/// packets are read now and then so nothing piles up, then everyone settles.
async fn build(s: &mut TickScript<'_>, commands: &[String]) -> Result<()> {
    for (i, command) in commands.iter().enumerate() {
        let answer = s.query(command)?;
        if refused(&answer) {
            bail!("{:?}: `{command}` answered {answer:?}", s.kind());
        }
        if i % 16 == 15 {
            s.session("Alpha")?
                .pump_for(Duration::from_millis(5))
                .await?;
        }
    }
    s.settle().await
}

/// A recorded command between ticks, failing when refused.
async fn act(s: &mut TickScript<'_>, label: &str, command: &str) -> Result<()> {
    let answer = s.command_step(label, command).await?;
    if refused(&answer) {
        bail!("{:?}: `{command}` answered {answer:?}", s.kind());
    }
    Ok(())
}

/// Joins `players` (frozen), waits for their chunks, renders entity events without motion and
/// sound pitches, keeps tracker movement from holding the settles, and sets the shared rules:
/// the time of day `time` frozen, normal difficulty, Alpha in `mode` at (0.5, -60, 0.5).
async fn start<'a>(
    server: &'a TickServer,
    players: &[&str],
    time: u32,
    mode: &str,
) -> Result<TickScript<'a>> {
    let mut s = TickScript::start(server, players).await?;
    s.settle_chunks(CHUNK_QUIET).await?;
    s.set_options(RenderOptions {
        pitch: false,
        debug_events: false,
    });
    s.set_entities(EntityRender::NO_MOTION);
    s.set_movement_quiet(true);
    build(
        &mut s,
        &[
            "gamerule advance_time false".to_owned(),
            format!("time set {time}"),
            "difficulty normal".to_owned(),
            format!("gamemode {mode} Alpha"),
            "tp Alpha 0.5 -60 0.5 0 0".to_owned(),
        ],
    )
    .await?;
    Ok(s)
}

/// A summon between ticks, recorded as `label`, with the tags `se` and `tag` added to `nbt`
/// (an SNBT compound without its closing brace's tags).
async fn summon(
    s: &mut TickScript<'_>,
    label: &str,
    entity: &str,
    pos: [f64; 3],
    tag: &str,
    nbt: &str,
) -> Result<String> {
    let inner = nbt.trim().trim_start_matches('{').trim_end_matches('}');
    let sep = if inner.is_empty() { "" } else { "," };
    let full = format!("{{{inner}{sep}Tags:[\"se\",\"{tag}\"]}}");
    let got = s.summon(label, entity, pos, &full).await?;
    Ok(got.unwrap_or_else(|| "unseen".to_owned()))
}

/// Item NBT: `count` × `id`, motion, pickup delay (`extra`: more `,Key:value` pairs).
fn item(id: &str, count: u32, motion: [f64; 3], pickup_delay: i32, extra: &str) -> String {
    format!(
        "{{Item:{{id:\"minecraft:{id}\",count:{count}}},Motion:[{}d,{}d,{}d],PickupDelay:{pickup_delay}s{extra}}}",
        motion[0], motion[1], motion[2]
    )
}

/// Falling block NBT for block `name` (26.3: `BlockState` is a block state string).
fn falling(name: &str, extra: &str) -> String {
    format!("{{BlockState:\"minecraft:{name}\",Time:1{extra}}}")
}

/// Primed TNT NBT with `fuse` and no motion (so its explosion centre is exact).
fn still_tnt(fuse: i32) -> String {
    format!("{{fuse:{fuse}s,Motion:[0.0d,0.0d,0.0d]}}")
}

/// The keys a snapshot shows. `Fire` is left out (compared raw once, in
/// `entities_item_glide`).
const SNAP_KEYS: &[&str] = &[
    "Pos",
    "Motion",
    "OnGround",
    "Age",
    "PickupDelay",
    "Health",
    "Item",
    "Value",
    "Count",
    "Time",
    "BlockState",
    "fuse",
];

/// An entity as a snapshot line: its `keys`, every number exact.
fn snap_text(entity: &plank_nbt::Compound, keys: &[&str]) -> String {
    entity_text(entity, keys)
}

/// The second tag of a summoned entity (`untagged` for entities the scene spawned).
fn tag_of(entity: &plank_nbt::Compound) -> String {
    let tags = entity_tags(entity);
    tags.split(',')
        .find(|t| !t.is_empty() && *t != "se")
        .unwrap_or("untagged")
        .to_owned()
}

/// Saves and reads the entities of `chunks`; puts `snap <tag> <label>` (each tagged entity's
/// `keys`, entities sharing a tag sorted) for the tags in `tags` (all tagged ones when empty).
/// A tag nobody holds any more shows `-`.
async fn snapshot(
    s: &mut TickScript<'_>,
    label: &str,
    chunks: &[ChunkPos],
    tags: &[&str],
    keys: &[&str],
) -> Result<()> {
    let entities = s.saved_entity_list(chunks).await?;
    let mut by_tag: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for tag in tags {
        by_tag.entry((*tag).to_owned()).or_default();
    }
    for entity in &entities {
        let tag = tag_of(entity);
        // Items the scene dropped scatter at random: never snapshotted.
        if tag == "untagged"
            && (!tags.contains(&"untagged") || entity.string("id") == Some("minecraft:item"))
        {
            continue;
        }
        if !tags.is_empty() && !tags.contains(&tag.as_str()) {
            continue;
        }
        by_tag.entry(tag).or_default().push(snap_text(entity, keys));
    }
    for (tag, mut lines) in by_tag {
        lines.sort();
        let value = if lines.is_empty() {
            "-".to_owned()
        } else {
            lines.join(" | ")
        };
        s.put(format!("snap {tag} {label}"), value);
    }
    Ok(())
}

/// Steps one tick at a time until `target` steps ran, each labelled `<prefix> t=<n>` (`n`
/// counted from `offset + 1`), taking a snapshot after the steps in `snaps`.
async fn steps_to(
    s: &mut TickScript<'_>,
    prefix: &str,
    offset: u32,
    target: u32,
    snaps: &[u32],
    snap: &dyn Fn(u32) -> Option<SnapSpec>,
) -> Result<()> {
    let base = s.steps_run();
    while s.steps_run() < base + target {
        let n = s.steps_run() - base + 1 + offset;
        s.step(&format!("{prefix} t={n}")).await?;
        if snaps.contains(&n)
            && let Some(spec) = snap(n)
        {
            snapshot(
                s,
                &format!("{prefix} t={n}"),
                &spec.chunks,
                &spec.tags,
                &spec.keys,
            )
            .await?;
        }
    }
    Ok(())
}

/// What [`steps_to`] snapshots.
struct SnapSpec {
    chunks: Vec<ChunkPos>,
    tags: Vec<&'static str>,
    keys: Vec<&'static str>,
}

fn spec(chunks: Vec<ChunkPos>, tags: &[&'static str]) -> SnapSpec {
    SnapSpec {
        chunks,
        tags: tags.to_vec(),
        keys: SNAP_KEYS.to_vec(),
    }
}

/// An `explode` line with its random fields (centre, block count, knockback) replaced by `~`.
fn blur_explode(line: &str) -> String {
    let Some(rest) = line.strip_prefix("explode at ") else {
        return line.to_owned();
    };
    let Some(r) = rest.find(" r ") else {
        return line.to_owned();
    };
    let after_r = &rest[r + 3..];
    let radius = after_r.split_whitespace().next().unwrap_or("?");
    let Some(k) = after_r.find(" knockback ") else {
        return line.to_owned();
    };
    let knock = &after_r[k + " knockback ".len()..];
    let tail = if knock.starts_with('(') {
        knock.find(')').map_or("", |i| &knock[i + 1..])
    } else {
        knock.find(' ').map_or("", |i| &knock[i..])
    };
    format!("explode at ~ r {radius} blocks ~ knockback ~{tail}")
}

/// `line` with each whole entity label of `aliases` replaced (`E3` but not `E31`).
fn alias(line: &str, aliases: &[(String, String)]) -> String {
    let mut out = line.to_owned();
    for (from, to) in aliases {
        let bytes = out.as_bytes();
        let mut result = String::new();
        let mut last = 0;
        let mut search = 0;
        while let Some(found) = out[search..].find(from.as_str()) {
            let i = search + found;
            let end = i + from.len();
            let before_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
            let after_ok = end >= bytes.len() || !bytes[end].is_ascii_digit();
            if before_ok && after_ok {
                result.push_str(&out[last..i]);
                result.push_str(to);
                last = end;
            }
            search = end;
        }
        result.push_str(&out[last..]);
        out = result;
    }
    out
}

/// The script's report: event lines only (D8), explosions blurred (their exact form is put as
/// rows where the scene is deterministic), labels aliased, raw records left out; every player
/// quits.
async fn finish(s: TickScript<'_>, aliases: &[(String, String)]) -> Result<Report> {
    // One filter per player: what each client holds is followed from record to record.
    let mut filters: BTreeMap<String, EventFilter> = BTreeMap::new();
    let mut report = s.report_by_player(|player, lines| {
        filters
            .entry(player.to_owned())
            .or_default()
            .event_lines(lines)
            .iter()
            .map(|l| alias(&blur_explode(l), aliases))
            .collect()
    });
    report.rows.retain(|(label, _)| !label.starts_with(RAW));
    s.finish().await?;
    Ok(report)
}

/// Alpha's event lines per record, in order: the label, the lines before the `ticking_step`
/// and the record's lines, one filter following every record.
fn alpha_events(s: &TickScript<'_>) -> Vec<(String, Vec<String>, Vec<String>)> {
    let mut filter = EventFilter::default();
    s.records()
        .iter()
        .filter_map(|r| {
            let player = r.player("Alpha")?;
            let early = filter.event_lines(&player.early);
            let lines = filter.event_lines(&player.lines);
            Some((r.label.clone(), early, lines))
        })
        .collect()
}

/// Alpha's lines (event lines) of every record whose label starts with `prefix`.
fn lines_of(s: &TickScript<'_>, prefix: &str) -> Vec<String> {
    alpha_events(s)
        .into_iter()
        .filter(|(label, _, _)| label.starts_with(prefix))
        .flat_map(|(_, _, lines)| lines)
        .collect()
}

/// Puts `explode exact <name>` with every explode line of the records labelled `prefix…`.
fn put_explosions(s: &mut TickScript<'_>, prefix: &str, name: &str) {
    let lines: Vec<String> = lines_of(s, prefix)
        .into_iter()
        .filter(|l| l.starts_with("explode "))
        .collect();
    let value = if lines.is_empty() {
        "-".to_owned()
    } else {
        lines.join(" | ")
    };
    s.put(format!("explode exact {name}"), value);
}

/// Puts `saved <label> <name>` with the saved states of `positions` (`name` per position).
async fn saved_rows(
    s: &mut TickScript<'_>,
    label: &str,
    positions: &[(&str, BlockPos)],
) -> Result<()> {
    let list: Vec<BlockPos> = positions.iter().map(|(_, pos)| *pos).collect();
    let states = s.saved_states(&list).await?;
    for (name, pos) in positions {
        let state = states.get(pos).cloned().unwrap_or_default();
        s.put(format!("saved {label} {name}"), state);
    }
    Ok(())
}

// =============================================================================================
// entities_falling_blocks
// =============================================================================================

/// The tags of the sand summoned 1..6 blocks up.
const SAND_TAGS: [&str; 6] = [
    "sand_h1", "sand_h2", "sand_h3", "sand_h4", "sand_h5", "sand_h6",
];

fn falling_blocks(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(falling_blocks_script(server))
}

async fn falling_blocks_script(server: &TickServer) -> Result<Report> {
    let mut s = start(server, &["Alpha"], 6000, "creative").await?;
    build(
        &mut s,
        &[
            set(p(2, -60, -8), "torch"),
            set(p(4, -60, -8), "stone_slab[type=bottom]"),
            set(p(6, -61, -8), "water"),
            set(p(8, -60, -8), "oak_fence"),
            fill(p(10, -63, -11), p(12, -61, -9), "water"),
            fill(p(14, -63, -11), p(16, -61, -9), "water"),
            set(p(-9, -55, -4), "stone"),
            set(
                p(-9, -56, -4),
                "pointed_dripstone[vertical_direction=down,thickness=tip]",
            ),
            set(p(-12, -54, -4), "stone"),
            set(
                p(-12, -55, -4),
                "pointed_dripstone[vertical_direction=down,thickness=frustum]",
            ),
            set(
                p(-12, -56, -4),
                "pointed_dripstone[vertical_direction=down,thickness=tip]",
            ),
        ],
    )
    .await?;
    let mut tags: Vec<&'static str> = Vec::new();
    for (i, tag) in SAND_TAGS.iter().enumerate() {
        let h = i32::try_from(i).unwrap() + 1;
        summon(
            &mut s,
            &format!("summon sand {h} up"),
            "falling_block",
            [f64::from(2 + 2 * h) + 0.5, f64::from(-60 + h), -3.5],
            tag,
            &falling("sand", ""),
        )
        .await?;
        tags.push(tag);
    }
    for (x, tag) in [
        (2, "onto_torch"),
        (4, "onto_slab"),
        (6, "onto_water"),
        (8, "onto_fence"),
    ] {
        summon(
            &mut s,
            &format!("summon sand {tag}"),
            "falling_block",
            [f64::from(x) + 0.5, -56.0, -7.5],
            tag,
            &falling("sand", ""),
        )
        .await?;
        tags.push(tag);
    }
    summon(
        &mut s,
        "summon fast powder",
        "falling_block",
        [11.5, -50.0, -9.5],
        "powder_fast",
        &falling("white_concrete_powder", ",Motion:[0.0d,-2.0d,0.0d]"),
    )
    .await?;
    summon(
        &mut s,
        "summon slow powder",
        "falling_block",
        [15.5, -56.0, -9.5],
        "powder_slow",
        &falling("white_concrete_powder", ""),
    )
    .await?;
    tags.extend(["powder_fast", "powder_slow", "untagged"]);
    act(&mut s, "sand set over air", &set(p(18, -56, -4), "sand")).await?;
    act(
        &mut s,
        "gravel column",
        &fill(p(-3, -59, -4), p(-3, -55, -4), "gravel"),
    )
    .await?;
    act(
        &mut s,
        "unsupported scaffolding",
        &set(p(-6, -57, -4), "scaffolding"),
    )
    .await?;
    act(
        &mut s,
        "ceiling of the short stalactite goes",
        &set(p(-9, -55, -4), "air"),
    )
    .await?;
    act(
        &mut s,
        "ceiling of the long stalactite goes",
        &set(p(-12, -54, -4), "air"),
    )
    .await?;

    let area = chunks_between(p(-16, -60, -16), p(31, -60, -1));
    // One step, then the exact numbers of a summoned sand and the saved block states of the
    // scaffolding and stalactite pieces (non-default states).
    s.step("fall t=1").await?;
    let entities = s.saved_entity_list(&area).await?;
    let exact: Vec<String> = entities
        .iter()
        .filter(|e| tag_of(e) == "sand_h6")
        .map(|e| entity_text(e, &["Pos", "Motion"]))
        .collect();
    s.put("exact: sand 6 up after one tick", exact.join(" | "));
    let mut states: Vec<String> = entities
        .iter()
        .filter(|e| tag_of(e) == "untagged" && e.string("id") == Some("minecraft:falling_block"))
        .map(|e| entity_text(e, &["BlockState"]))
        .filter(|state| !state.contains("gravel"))
        .collect();
    states.sort();
    s.put(
        "saved BlockState of non-default falling states",
        states.join(" | "),
    );
    let keys: Vec<&'static str> = vec!["Pos", "Motion", "OnGround", "Time", "BlockState", "Item"];
    let untagged_keys: Vec<&'static str> = vec!["Pos", "Motion", "OnGround", "Time"];
    let tags_for_snap = tags.clone();
    let chunks = area.clone();
    let snap = move |_n: u32| {
        Some(SnapSpec {
            chunks: chunks.clone(),
            tags: tags_for_snap.clone(),
            keys: keys.clone(),
        })
    };
    // Only 20 ticks: later, the dropped stalactite items may merge after random hops.
    let base = s.steps_run();
    while s.steps_run() < base + 19 {
        let n = s.steps_run() - base + 2;
        s.step(&format!("fall t={n}")).await?;
        if [2, 5, 10, 16].contains(&n)
            && let Some(spec) = snap(n)
        {
            let tagged: Vec<&str> = spec
                .tags
                .iter()
                .copied()
                .filter(|t| *t != "untagged")
                .collect();
            snapshot(
                &mut s,
                &format!("fall t={n}"),
                &spec.chunks,
                &tagged,
                &spec.keys,
            )
            .await?;
            snapshot(
                &mut s,
                &format!("fall t={n}"),
                &spec.chunks,
                &["untagged"],
                &untagged_keys,
            )
            .await?;
        }
    }

    let mut positions: Vec<(String, BlockPos)> = Vec::new();
    for h in 1..=6 {
        positions.push((format!("sand {h} up landing"), p(2 + 2 * h, -60, -4)));
    }
    for (x, name) in [(2, "torch"), (4, "slab"), (6, "water"), (8, "fence")] {
        for y in -61..=-58 {
            positions.push((format!("{name} y={y}"), p(x, y, -8)));
        }
    }
    for (x, name) in [(11, "fast pool"), (15, "slow pool")] {
        for y in -63..=-59 {
            positions.push((format!("{name} y={y}"), p(x, y, -10)));
        }
    }
    for y in -60..=-55 {
        positions.push((format!("gravel y={y}"), p(-3, y, -4)));
        positions.push((format!("scaffolding y={y}"), p(-6, y, -4)));
        positions.push((format!("short stalactite y={y}"), p(-9, y, -4)));
        positions.push((format!("long stalactite y={y}"), p(-12, y, -4)));
        positions.push((format!("set sand y={y}"), p(18, y, -4)));
    }
    let named: Vec<(&str, BlockPos)> = positions
        .iter()
        .map(|(n, pos)| (n.as_str(), *pos))
        .collect();
    saved_rows(&mut s, "end", &named).await?;
    // Items the landings dropped (their scatter is random: kinds only).
    let entities = s
        .saved_entity_list(&chunks_between(p(-16, -60, -16), p(31, -60, -1)))
        .await?;
    let mut dropped: BTreeMap<String, i64> = BTreeMap::new();
    for item in entities
        .iter()
        .filter(|e| tag_of(e) == "untagged")
        .filter_map(|e| e.compound("Item"))
    {
        let id = item.string("id").unwrap_or("?").to_owned();
        *dropped.entry(id).or_default() += item
            .get("count")
            .and_then(plank_nbt::Tag::as_i64)
            .unwrap_or(0);
    }
    s.put(
        "end: dropped items by kind",
        dropped
            .iter()
            .map(|(id, n)| format!("{id} {n}"))
            .collect::<Vec<_>>()
            .join(", "),
    );
    finish(s, &[]).await
}

/// Falling blocks: landing steps, what they land on, columns, scaffolding and stalactites (see
/// the module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn entities_falling_blocks() {
    differential(
        "entities_falling_blocks",
        &TickSetup::default(),
        falling_blocks,
        None,
    );
}

// =============================================================================================
// entities_anvil_chips
// =============================================================================================

/// Drop heights of the anvil statistics, each over two 20 × 20 fields (x from -30 + 20 i, z
/// from each of [`ANVIL_ROWS`]): 800 anvils per height.
const ANVIL_HEIGHTS: [i32; 3] = [3, 6, 11];

/// The first z of each anvil field.
const ANVIL_ROWS: [i32; 2] = [-29, 10];

/// Anvils per height.
const ANVILS: u32 = 800;

/// The blocks both servers count for a k-block anvil fall (the chip chance is 0.05 + 0.05 per
/// block): `ceil(fall distance − 1)` of the float moves' sum, which ends a 3-block fall just
/// above 3 and the 6- and 11-block falls just below 6 and 11 (Plank's unit test
/// `anvil_drop_counted_blocks` pins the same).
const fn anvil_blocks(k: i32) -> i32 {
    match k {
        3 => 3,
        _ => k - 1,
    }
}

fn anvil_chips(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(anvil_chips_script(server))
}

async fn anvil_chips_script(server: &TickServer) -> Result<Report> {
    let mut s = start(server, &["Alpha"], 6000, "creative").await?;
    // Block lines only: 2400 entities need no rendering.
    s.set_entities(EntityRender::default());
    let mut fills = Vec::new();
    for (i, k) in ANVIL_HEIGHTS.iter().enumerate() {
        let x0 = -30 + 20 * i32::try_from(i).unwrap();
        for z0 in ANVIL_ROWS {
            fills.push(fill(
                p(x0, -60 + k, z0),
                p(x0 + 19, -60 + k, z0 + 19),
                "anvil",
            ));
        }
    }
    for command in &fills {
        let answer = s.query(command)?;
        if refused(&answer) {
            bail!("{:?}: `{command}` answered {answer:?}", s.kind());
        }
    }
    s.settle().await?;
    let area = chunks_between(p(-30, -60, -29), p(29, -60, 29));
    // Step by step until every anvil landed: per height, the fall distance one tick before
    // the landing (the chip chance counts blocks from it) and the landing step.
    let mut last: BTreeMap<i32, (u32, String)> = BTreeMap::new();
    for n in 1..=40 {
        s.step(&format!("{RAW}fall t={n}")).await?;
        // A slow server can still be sending the step's 800 landings when the step's quiet
        // period ends: the save's settle reads them, and the save records them itself.
        let entities = s.saved_entity_list(&area).await?;
        let mut falling = 0;
        for entity in &entities {
            let Some(x) = entity
                .list("Pos")
                .and_then(|pos| pos.first())
                .and_then(|x| match x {
                    plank_nbt::Tag::Double(x) => Some(*x),
                    _ => None,
                })
            else {
                continue;
            };
            falling += 1;
            let Some(k) = (-30..30)
                .step_by(20)
                .zip(ANVIL_HEIGHTS)
                .find(|(x0, _)| x >= f64::from(*x0) && x < f64::from(*x0 + 20))
                .map(|(_, k)| k)
            else {
                continue;
            };
            let distance = entity
                .get("fall_distance")
                .map_or_else(|| "-".to_owned(), |d| format!("{d:?}"));
            last.insert(k, (n, distance));
        }
        // The anvils start falling with their scheduled tick (delay 2).
        if falling == 0 && !last.is_empty() {
            break;
        }
    }
    // Every landing sends level event 1031. A slow server can send a tick's packets after the
    // step settled: they land in the recorded save after it or open the next record (before
    // its `ticking_step`), so the events are
    // counted in whole records and the script steps on (nothing falls any more) until every
    // landing was heard or the count stops growing.
    let expected = ANVILS as usize * ANVIL_HEIGHTS.len();
    let mut heard = landing_events(&s);
    for n in 1..=ANVIL_EXTRA_STEPS {
        if heard >= expected {
            break;
        }
        s.step(&format!("{RAW}after the landings t={n}")).await?;
        let now = landing_events(&s);
        if now == heard && n > 1 {
            break;
        }
        heard = now;
    }
    for k in ANVIL_HEIGHTS {
        let (n, distance) = last.get(&k).cloned().unwrap_or((0, "-".to_owned()));
        s.put(
            format!("k={k}: last falling tick and its fall distance"),
            format!("t={n} {distance}"),
        );
    }
    // Where the landings were heard (printed only: which tick, before or after the delimiter).
    for record in s.records() {
        if let Some(p) = record.player("Alpha") {
            let count = |lines: &[String]| {
                lines
                    .iter()
                    .filter(|l| l.starts_with("level_event 1031 "))
                    .count()
            };
            let (early, late) = (count(&p.early), count(&p.lines));
            if early + late > 0 {
                println!(
                    "{:?} {}: 1031 x {early} before ticking_step, {late} after",
                    s.kind(),
                    record.label
                );
            }
        }
    }
    s.put(
        "level events 1031 (anvil landed)",
        landing_events(&s).to_string(),
    );
    let records = s.saved(&area).await?;
    for (i, k) in ANVIL_HEIGHTS.iter().enumerate() {
        let x0 = -30 + 20 * i32::try_from(i).unwrap();
        let mut kinds: BTreeMap<String, u32> = BTreeMap::new();
        let mut start: BTreeMap<String, u32> = BTreeMap::new();
        for z0 in ANVIL_ROWS {
            for (state, n) in
                block_state_histogram(&records, p(x0, -60, z0), p(x0 + 19, -60, z0 + 19))
            {
                *kinds.entry(block_of(&state).to_owned()).or_default() += n;
            }
            for (state, n) in
                block_state_histogram(&records, p(x0, -60 + k, z0), p(x0 + 19, -60 + k, z0 + 19))
            {
                *start.entry(block_of(&state).to_owned()).or_default() += n;
            }
        }
        let anvils = kinds.get("anvil").copied().unwrap_or(0);
        let chipped = kinds.get("chipped_anvil").copied().unwrap_or(0);
        let damaged = kinds.get("damaged_anvil").copied().unwrap_or(0);
        s.put(
            format!("k={k}: landed anvils of any kind"),
            (anvils + chipped + damaged).to_string(),
        );
        s.put(format!("k={k}: damaged (two steps)"), damaged.to_string());
        s.put(
            format!("{CHECK}k={k}: all {ANVILS} anvils landed"),
            (anvils + chipped + damaged == ANVILS).to_string(),
        );
        s.put(
            format!("k={k}: start layer"),
            start
                .iter()
                .map(|(state, n)| format!("{state} {n}"))
                .collect::<Vec<_>>()
                .join(", "),
        );
        s.put(format!("{STAT}k={k} chipped"), chipped.to_string());
    }
    finish(s, &[]).await
}

/// At most this many steps after the last falling anvil wait for late landing events.
const ANVIL_EXTRA_STEPS: u32 = 10;

/// The anvil landings (level event 1031) Alpha heard in every record so far, before and after
/// each `ticking_step` (a tick's late packets open the next record).
fn landing_events(s: &TickScript<'_>) -> usize {
    s.records()
        .iter()
        .filter_map(|r| r.player("Alpha"))
        .flat_map(|p| p.early.iter().chain(&p.lines))
        .filter(|l| l.starts_with("level_event 1031 "))
        .count()
}

/// The two-proportion z score of `a` of `n` against `b` of `n`.
fn two_proportion_z(a: u32, b: u32, n: u32) -> f64 {
    let n = f64::from(n);
    let (pa, pb) = (f64::from(a) / n, f64::from(b) / n);
    let pooled = f64::midpoint(pa, pb);
    let sd = (pooled * (1.0 - pooled) * 2.0 / n).sqrt();
    if sd == 0.0 { 0.0 } else { (pa - pb) / sd }
}

fn stat(report: &Report, label: &str) -> Option<u32> {
    report.get(label)?.parse().ok()
}

fn judge_anvils(paper: &Report, plank: &Report) -> Vec<String> {
    const N: u32 = ANVILS;
    let mut problems = Vec::new();
    for k in ANVIL_HEIGHTS {
        let label = format!("{STAT}k={k} chipped");
        let (Some(a), Some(b)) = (stat(paper, &label), stat(plank, &label)) else {
            problems.push(format!("{label}: missing on a side"));
            continue;
        };
        let z = two_proportion_z(a, b, N);
        // Both readings of the counted blocks for a k-block fall (design §6 Q4).
        let reading = |blocks: i32| 0.05 + 0.05 * f64::from(blocks);
        let sigma = |count: u32, prob: f64| {
            (f64::from(count) - prob * f64::from(N)) / (prob * (1.0 - prob) * f64::from(N)).sqrt()
        };
        println!(
            "anvils k={k}: Paper {a}/{N}, Plank {b}/{N}, z = {z:.2}; against 0.05 + 0.05 × {k}:              Paper {:.2} σ, Plank {:.2} σ; against 0.05 + 0.05 × {}: Paper {:.2} σ, Plank {:.2} σ",
            sigma(a, reading(k)),
            sigma(b, reading(k)),
            k - 1,
            sigma(a, reading(k - 1)),
            sigma(b, reading(k - 1)),
        );
        // Which whole number of blocks a k-block fall counts depends on whether the landing
        // fall distance ends just above or just below k ([`anvil_blocks`]); both servers are
        // held to that reading.
        let blocks = anvil_blocks(k);
        for (side, count) in [("Paper", a), ("Plank", b)] {
            let off = sigma(count, reading(blocks));
            if off.abs() > 4.0 {
                problems.push(format!(
                    "anvils k={k}: {side} chipped {count}/{N}, {off:.2} σ from 0.05 + 0.05 × {blocks}"
                ));
            }
        }
        if z.abs() > 4.0 {
            problems.push(format!(
                "anvils k={k}: chipped Paper {a}/{N} vs Plank {b}/{N}: z = {z:.2} beyond 4"
            ));
        }
    }
    problems
}

/// Anvil chip statistics: 800 natural anvil falls per height (see the module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn entities_anvil_chips() {
    differential(
        "entities_anvil_chips",
        &TickSetup::default(),
        anvil_chips,
        Some(judge_anvils),
    );
}

// =============================================================================================
// entities_item_glide
// =============================================================================================

/// The strips (z) and their block; the item's starting height on it.
const STRIPS: [(i32, &str, f64); 8] = [
    (2, "stone", -60.0),
    (4, "ice", -60.0),
    (6, "packed_ice", -60.0),
    (8, "blue_ice", -60.0),
    (10, "frosted_ice", -60.0),
    (12, "slime_block", -60.0),
    (14, "honey_block", -60.0625),
    (16, "soul_sand", -60.125),
];

const GLIDE_TAGS: [&str; 11] = [
    "glide_stone",
    "glide_ice",
    "glide_packed_ice",
    "glide_blue_ice",
    "glide_frosted_ice",
    "glide_slime_block",
    "glide_honey_block",
    "glide_soul_sand",
    "wall_touch",
    "wall_gap",
    "wall_overlap",
];

fn item_glide(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(item_glide_script(server))
}

async fn item_glide_script(server: &TickServer) -> Result<Report> {
    // Night: frosted ice does not melt in the dark (its scheduled ticks only reschedule).
    let mut s = start(server, &["Alpha"], 18000, "creative").await?;
    let mut commands = vec!["tp Alpha 0.5 -60 18.5 0 0".to_owned()];
    for (z, block, _) in STRIPS {
        commands.push(fill(p(2, -61, z), p(22, -61, z), block));
    }
    commands.push(fill(p(16, -60, 20), p(16, -59, 24), "stone"));
    build(&mut s, &commands).await?;
    for ((z, block, y), tag) in STRIPS.iter().zip(GLIDE_TAGS) {
        summon(
            &mut s,
            &format!("item on {block}"),
            "item",
            [2.5, *y, f64::from(*z) + 0.5],
            tag,
            &item("stone", 1, [0.3, 0.0, 0.0], 32767, ""),
        )
        .await?;
    }
    // The item box is 0.25 wide: x = 15.875 touches the wall exactly.
    for (tag, x, z) in [
        ("wall_touch", 15.875, 20),
        ("wall_gap", 15.875 - 1e-7, 22),
        ("wall_overlap", 15.875 + 1e-7, 24),
    ] {
        summon(
            &mut s,
            &format!("item {tag}"),
            "item",
            [x, -60.0, f64::from(z) + 0.5],
            tag,
            &item("stone", 1, [0.1, 0.0, 0.0], 32767, ""),
        )
        .await?;
    }
    let area = chunks_between(p(0, -60, 0), p(31, -60, 31));
    s.step("glide t=1").await?;
    // Saved state with nothing normalised: the sign of a collided axis and the fire ticks of an
    // item that never burnt.
    let entities = s.saved_entity_list(&area).await?;
    for (tag, key) in [("wall_touch", "Motion"), ("glide_stone", "Fire")] {
        let value: Vec<String> = entities
            .iter()
            .filter(|e| tag_of(e) == tag)
            .map(|e| entity_text(e, &[key]))
            .collect();
        s.put(
            format!("raw {key} of {tag} after one tick"),
            value.join(" | "),
        );
    }
    snapshot(
        &mut s,
        "glide t=1",
        &area,
        &GLIDE_TAGS,
        &["Pos", "Motion", "OnGround"],
    )
    .await?;
    // The overlapping item is pushed out in a random direction (move towards the closest
    // space draws on the entity random): only where it ends is compared.
    let tags: Vec<&'static str> = GLIDE_TAGS
        .iter()
        .copied()
        .filter(|t| *t != "wall_overlap")
        .collect();
    let chunks = area.clone();
    let snap = move |_n: u32| {
        Some(SnapSpec {
            chunks: chunks.clone(),
            tags: tags.clone(),
            keys: vec!["Pos", "Motion", "OnGround"],
        })
    };
    steps_to(
        &mut s,
        "glide",
        1,
        39,
        &[2, 3, 4, 5, 6, 8, 10, 12, 16, 20, 30, 40],
        &snap,
    )
    .await?;
    let entities = s.saved_entity_list(&area).await?;
    let out = entities
        .iter()
        .filter(|e| tag_of(e) == "wall_overlap")
        .filter_map(|e| e.list("Pos").and_then(|p| p.first()).cloned())
        .any(|x| matches!(x, plank_nbt::Tag::Double(x) if x <= 15.875));
    s.put(
        format!("{CHECK}the overlapping item left the wall"),
        out.to_string(),
    );
    finish(s, &[]).await
}

/// Items sliding on every friction block and against a wall (see the module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn entities_item_glide() {
    differential(
        "entities_item_glide",
        &TickSetup::default(),
        item_glide,
        None,
    );
}

/// [`entities_item_glide`] against Paper 26.4.
#[test]
#[ignore = "differential: needs Docker (throwaway Paper 26.4)"]
fn entities_item_glide_26_4() {
    on_26_4("entities_item_glide_26_4", item_glide);
}

// =============================================================================================
// entities_items_water_merge
// =============================================================================================

const MERGE_TAGS: [&str; 9] = [
    "flow_diag",
    "merge_b",
    "merge_b2",
    "merge_c",
    "merge_inf",
    "merge_e",
    "flow",
    "log_hi",
    "log_lo",
];

fn items_water_merge(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(items_water_merge_script(server))
}

async fn items_water_merge_script(server: &TickServer) -> Result<Report> {
    let mut s = start(server, &["Alpha"], 6000, "creative").await?;
    build(
        &mut s,
        &[
            set(p(4, -60, 4), "water"),
            fill(p(10, -63, 2), p(12, -61, 4), "water"),
        ],
    )
    .await?;
    // The water spreads over the flat ground (not compared).
    s.run_ticks(&format!("{RAW}water spreads"), 60).await?;
    summon(
        &mut s,
        "item in flowing water",
        "item",
        [6.5, -60.0, 4.5],
        "flow",
        &item("stone", 1, [0.0, 0.0, 0.0], 32767, ""),
    )
    .await?;
    summon(
        &mut s,
        "item in diagonal flowing water",
        "item",
        [6.5, -60.0, 6.5],
        "flow_diag",
        &item("stone", 1, [0.0, 0.0, 0.0], 32767, ""),
    )
    .await?;
    summon(
        &mut s,
        "log dropped 6 blocks into the pool",
        "item",
        [11.5, -55.0, 3.5],
        "log_hi",
        &item("oak_log", 1, [0.0, 0.0, 0.0], 6000, ""),
    )
    .await?;
    summon(
        &mut s,
        "log dropped 3 blocks into the pool",
        "item",
        [11.5, -58.0, 3.5],
        "log_lo",
        &item("oak_log", 1, [0.0, 0.0, 0.0], 6000, ""),
    )
    .await?;
    // Merge pairs 0.3 apart on grass, the first of each pair first (spike S3).
    let mut eq = Vec::new();
    for x in [2.5, 2.8] {
        eq.push(
            summon(
                &mut s,
                "merge eq 10 dirt",
                "item",
                [x, -60.0, 20.5],
                "merge_eq",
                &item("dirt", 10, [0.0, 0.0, 0.0], 6000, ""),
            )
            .await?,
        );
    }
    for (tag, x, counts) in [("merge_b", 5.5, [10, 20]), ("merge_b2", 8.5, [20, 10])] {
        for (dx, count) in [(0.0, counts[0]), (0.3, counts[1])] {
            summon(
                &mut s,
                &format!("{tag} {count} dirt"),
                "item",
                [x + dx, -60.0, 20.5],
                tag,
                &item("dirt", count, [0.0, 0.0, 0.0], 6000, ""),
            )
            .await?;
        }
    }
    summon(
        &mut s,
        "merge_c named dirt",
        "item",
        [11.5, -60.0, 20.5],
        "merge_c",
        "{Item:{id:\"minecraft:dirt\",count:10,components:{\"minecraft:custom_name\":\"x\"}},PickupDelay:6000s}",
    )
    .await?;
    summon(
        &mut s,
        "merge_c plain dirt",
        "item",
        [11.8, -60.0, 20.5],
        "merge_c",
        &item("dirt", 10, [0.0, 0.0, 0.0], 6000, ""),
    )
    .await?;
    for x in [14.5, 14.8] {
        summon(
            &mut s,
            "merge_inf dirt",
            "item",
            [x, -60.0, 20.5],
            "merge_inf",
            &item("dirt", 10, [0.0, 0.0, 0.0], 32767, ""),
        )
        .await?;
    }
    summon(
        &mut s,
        "merge_e sand age 100 delay 200",
        "item",
        [2.5, -60.0, 23.5],
        "merge_e",
        &item("sand", 5, [0.0, 0.0, 0.0], 200, ",Age:100s"),
    )
    .await?;
    summon(
        &mut s,
        "merge_e sand age 500 delay 50",
        "item",
        [2.8, -60.0, 23.5],
        "merge_e",
        &item("sand", 5, [0.0, 0.0, 0.0], 50, ",Age:500s"),
    )
    .await?;
    let aliases: Vec<(String, String)> = eq
        .iter()
        .map(|label| (label.clone(), "E(eq)".to_owned()))
        .collect();

    let chunks = chunks_between(p(0, -60, 0), p(15, -60, 31));
    let snap = move |n: u32| {
        let mut tags: Vec<&'static str> = MERGE_TAGS.to_vec();
        if n >= 40 {
            tags.push("merge_eq");
        }
        Some(spec(chunks.clone(), &tags))
    };
    steps_to(
        &mut s,
        "items",
        0,
        42,
        &[1, 2, 3, 4, 6, 8, 12, 16, 24, 39, 40, 41],
        &snap,
    )
    .await?;
    // The equal pair, survivor-agnostic: how many items and the total.
    let entities = s
        .saved_entity_list(&chunks_between(p(0, -60, 0), p(15, -60, 31)))
        .await?;
    let eq_items: Vec<_> = entities
        .iter()
        .filter(|e| tag_of(e) == "merge_eq")
        .collect();
    let total: i64 = eq_items
        .iter()
        .filter_map(|e| e.compound("Item"))
        .filter_map(|i| i.get("count").and_then(plank_nbt::Tag::as_i64))
        .sum();
    s.put(
        "merge eq: items and total count after 42 ticks",
        format!("{} items, {total}", eq_items.len()),
    );
    finish(s, &aliases).await
}

/// Flowing water, splashes and merging (see the module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn entities_items_water_merge() {
    differential(
        "entities_items_water_merge",
        &TickSetup::default(),
        items_water_merge,
        None,
    );
}

// =============================================================================================
// entities_contact
// =============================================================================================

const H1: BlockPos = p(6, -60, 4);
const H2: BlockPos = p(8, -60, 4);
const H3: BlockPos = p(10, -60, 4);
const H4: BlockPos = p(12, -60, 4);

const CONTACT_TAGS: [&str; 4] = ["lava", "fire", "cactus", "netherite"];

fn contact(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(contact_script(server))
}

async fn contact_script(server: &TickServer) -> Result<Report> {
    let mut s = start(server, &["Alpha"], 6000, "creative").await?;
    build(
        &mut s,
        &[
            // Lava, fire, cactus (z = 10), netherite in lava (z = 14).
            set(p(4, -60, 10), "lava"),
            set(p(10, -60, 10), "fire"),
            set(p(14, -61, 10), "sand"),
            set(p(14, -60, 10), "cactus"),
            set(p(4, -60, 14), "lava"),
            // Hoppers facing down: an item above h1, h2 cooling down, a stone above h3, glass
            // above h4 (items in their bowls).
            set(H1, "hopper[facing=down,enabled=true]"),
            format!(
                "{}{{TransferCooldown:6}}",
                set(H2, "hopper[facing=down,enabled=true]")
            ),
            set(H3, "hopper[facing=down,enabled=true]"),
            set(p(10, -59, 4), "stone"),
            set(H4, "hopper[facing=down,enabled=true]"),
            set(p(12, -59, 4), "glass"),
            // Plates (z = -4) and a tripwire (x = 12, z -10..-6).
            set(p(2, -60, -4), "oak_pressure_plate"),
            set(p(4, -60, -4), "stone_pressure_plate"),
            set(p(6, -60, -4), "light_weighted_pressure_plate"),
            set(p(8, -60, -4), "heavy_weighted_pressure_plate"),
            set(p(12, -60, -11), "stone"),
            set(p(12, -60, -5), "stone"),
            set(
                p(12, -60, -9),
                "tripwire[attached=true,north=true,south=true]",
            ),
            set(
                p(12, -60, -8),
                "tripwire[attached=true,north=true,south=true]",
            ),
            set(
                p(12, -60, -7),
                "tripwire[attached=true,north=true,south=true]",
            ),
            set(p(12, -60, -10), "tripwire_hook[facing=south,attached=true]"),
            set(p(12, -60, -6), "tripwire_hook[facing=north,attached=true]"),
        ],
    )
    .await?;
    let none = [0.0, 0.0, 0.0];
    let chunks = chunks_between(p(0, -60, 0), p(15, -60, 15));

    // Hoppers.
    for (label, tag, pos) in [
        ("item onto h1", "h1", [6.5, -58.5, 4.5]),
        ("item onto h2", "h2", [8.5, -58.5, 4.5]),
        ("item in the h3 bowl", "h3", [10.5, -59.3, 4.5]),
        ("item in the h4 bowl", "h4", [12.5, -59.3, 4.5]),
    ] {
        summon(
            &mut s,
            label,
            "item",
            pos,
            tag,
            &item("dirt", 3, none, 0, ""),
        )
        .await?;
    }
    let hoppers = [("h1", H1), ("h2", H2), ("h3", H3), ("h4", H4)];
    for n in 1..=8 {
        s.step(&format!("hoppers t={n}")).await?;
        if [1, 5, 6, 7].contains(&n) {
            let records = s.saved(&chunks_of(&[H1])).await?;
            for (row, value) in block_entity_rows(&records, &format!("hoppers t={n}"), &hoppers) {
                s.put(row, value);
            }
        }
    }

    // Lava, fire, cactus: when each item goes (its removal step), and its health per step.
    let mut burning = BTreeMap::new();
    for (label, tag, pos, id) in [
        ("item in lava", "lava", [4.5, -60.0, 10.5], "oak_planks"),
        ("item in fire", "fire", [10.5, -60.0, 10.5], "oak_planks"),
        (
            "item at the cactus",
            "cactus",
            [15.1, -60.0, 10.5],
            "oak_planks",
        ),
        (
            "netherite in lava",
            "netherite",
            [4.5, -60.0, 14.5],
            "netherite_ingot",
        ),
    ] {
        let got = summon(
            &mut s,
            label,
            "item",
            pos,
            tag,
            &item(id, 1, none, 32767, ""),
        )
        .await?;
        burning.insert(got, tag);
    }
    let mut gone: BTreeMap<&str, u32> = BTreeMap::new();
    for n in 1..=20 {
        s.step(&format!("{RAW}burn t={n}")).await?;
        for line in lines_of(&s, &format!("{RAW}burn t={n}")) {
            if let Some(list) = line.strip_prefix("remove [") {
                for label in list.trim_end_matches(']').split(", ") {
                    if let Some(tag) = burning.get(label) {
                        gone.entry(tag).or_insert(n);
                    }
                }
            }
        }
        if n <= 5 {
            snapshot(
                &mut s,
                &format!("burn t={n}"),
                &chunks,
                &CONTACT_TAGS,
                &["Health"],
            )
            .await?;
        }
    }
    for tag in CONTACT_TAGS {
        s.put(
            format!("burn: {tag} item removed in step"),
            gone.get(tag).map_or_else(|| "-".to_owned(), u32::to_string),
        );
    }
    let sounds: Vec<String> = alpha_events(&s)
        .into_iter()
        .filter(|(label, _, _)| label.starts_with(&format!("{RAW}burn")))
        .flat_map(|(label, _, lines)| {
            lines
                .into_iter()
                .filter(|l| l.starts_with("sound "))
                .map(move |l| format!("{} {l}", label.trim_start_matches(RAW)))
        })
        .collect();
    s.put("burn: sounds", sounds.join(" | "));
    let entities = s.saved_entity_list(&chunks).await?;
    let netherite: Vec<String> = entities
        .iter()
        .filter(|e| tag_of(e) == "netherite")
        .map(|e| entity_text(e, &["Health", "Fire"]))
        .collect();
    s.put(
        "burn: netherite after 20 ticks in lava",
        netherite.join(" | "),
    );

    // Plates.
    for (label, x, n) in [
        ("item onto the wooden plate", 2.5, 1),
        ("item onto the stone plate", 4.5, 1),
        ("items onto the light plate", 6.5, 3),
        ("items onto the heavy plate", 8.5, 3),
    ] {
        for _ in 0..n {
            summon(
                &mut s,
                label,
                "item",
                [x, -59.5, -3.5],
                "plate",
                &item("stone", 1, none, 32767, ""),
            )
            .await?;
        }
    }
    for n in 1..=30 {
        s.step(&format!("plates t={n}")).await?;
    }
    act(
        &mut s,
        &format!("{RAW}items off the plates"),
        "kill @e[tag=plate]",
    )
    .await?;
    let mut removed: Vec<String> = lines_of(&s, &format!("{RAW}items off the plates"))
        .into_iter()
        .filter(|l| l.starts_with("remove ["))
        .collect();
    removed.sort();
    s.put(
        "items off the plates: removals (sorted)",
        removed.join(" | "),
    );
    for n in 1..=25 {
        s.step(&format!("plates released t={n}")).await?;
    }

    // Tripwire.
    summon(
        &mut s,
        "item onto the string",
        "item",
        [12.5, -59.5, -7.5],
        "string",
        &item("stone", 1, none, 32767, ""),
    )
    .await?;
    for n in 1..=12 {
        s.step(&format!("string t={n}")).await?;
    }
    act(&mut s, "item off the string", "kill @e[tag=string]").await?;
    for n in 1..=12 {
        s.step(&format!("string released t={n}")).await?;
    }
    finish(s, &[]).await
}

/// Lava, fire, cactus, hoppers, plates and tripwire (see the module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn entities_contact() {
    differential("entities_contact", &TickSetup::default(), contact, None);
}

/// [`entities_contact`] against Paper 26.4.
#[test]
#[ignore = "differential: needs Docker (throwaway Paper 26.4)"]
fn entities_contact_26_4() {
    on_26_4("entities_contact_26_4", contact);
}

// =============================================================================================
// entities_tnt
// =============================================================================================

const KNOCK_TAGS: [&str; 4] = ["star_near", "star_far", "dirt_far", "tnt_pushed"];

fn tnt(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(tnt_script(server))
}

async fn tnt_script(server: &TickServer) -> Result<Report> {
    let mut s = start(server, &["Alpha"], 6000, "creative").await?;
    build(
        &mut s,
        &[
            "gamerule block_drops false".to_owned(),
            "gamerule mob_griefing true".to_owned(),
            // An obsidian floor: explosions break only what stands on it.
            fill(p(-4, -61, -4), p(30, -61, 30), "obsidian"),
            // a: a TNT and a floor lever beside it.
            set(p(6, -60, 6), "tnt"),
            set(p(5, -60, 6), "lever[face=floor,facing=east,powered=false]"),
            // b: a water basin (inside x 15..17, z 3..5, y -60..-58).
            fill(p(14, -60, 2), p(18, -57, 6), "obsidian"),
            fill(p(15, -60, 3), p(17, -57, 5), "water"),
            // c: walls of bedrock (x = 21) and obsidian (x = 27), dirt beside the TNT.
            fill(p(21, -60, 14), p(21, -59, 18), "bedrock"),
            fill(p(27, -60, 14), p(27, -59, 18), "obsidian"),
            set(p(23, -60, 16), "dirt"),
            set(p(25, -60, 16), "dirt"),
            "tp Alpha 2.5 -60 6.5 -90 0".to_owned(),
        ],
    )
    .await?;
    // a: Alpha flips the lever; the TNT explodes 80 ticks later.
    s.use_on_step_handled("a: Alpha flips the lever", "Alpha", p(5, -60, 6), 1)
        .await?;
    for n in 1..=82 {
        s.step(&format!("a: t={n}")).await?;
    }
    // b: a TNT under water.
    build(&mut s, &["tp Alpha 10.5 -60 4.5 -90 0".to_owned()]).await?;
    summon(
        &mut s,
        "b: TNT in water",
        "tnt",
        [16.5, -60.0, 4.5],
        "tnt_water",
        &still_tnt(4),
    )
    .await?;
    for n in 1..=6 {
        s.step(&format!("b: t={n}")).await?;
    }
    put_explosions(&mut s, "b: ", "b: TNT in water");
    // c: a TNT between the walls.
    build(&mut s, &["tp Alpha 24.5 -60 10.5 0 0".to_owned()]).await?;
    summon(
        &mut s,
        "c: TNT between walls",
        "tnt",
        [24.5, -60.0, 16.5],
        "tnt_walls",
        &still_tnt(3),
    )
    .await?;
    for n in 1..=5 {
        s.step(&format!("c: t={n}")).await?;
    }
    put_explosions(&mut s, "c: ", "c: walls");
    let mut walls: Vec<BlockPos> = cuboid(p(21, -60, 14), p(21, -59, 18));
    walls.extend(cuboid(p(27, -60, 14), p(27, -59, 18)));
    let states = s
        .saved_states(&[walls.clone(), vec![p(23, -60, 16), p(25, -60, 16)]].concat())
        .await?;
    let mut kept: BTreeMap<String, u32> = BTreeMap::new();
    for pos in &walls {
        *kept
            .entry(states.get(pos).cloned().unwrap_or_default())
            .or_default() += 1;
    }
    s.put(
        "c: wall blocks after the explosion",
        kept.iter()
            .map(|(k, n)| format!("{k} {n}"))
            .collect::<Vec<_>>()
            .join(", "),
    );
    s.put(
        "c: dirt beside the TNT",
        format!(
            "{} {}",
            states.get(&p(23, -60, 16)).cloned().unwrap_or_default(),
            states.get(&p(25, -60, 16)).cloned().unwrap_or_default()
        ),
    );
    // d: knockback on nether stars (explosion-proof), a dirt item, a primed TNT and Alpha.
    build(&mut s, &["tp Alpha 14.5 -60 20.5 90 0".to_owned()]).await?;
    summon(
        &mut s,
        "d: TNT",
        "tnt",
        [8.5, -60.0, 20.5],
        "tnt_kb",
        &still_tnt(6),
    )
    .await?;
    let none = [0.0, 0.0, 0.0];
    summon(
        &mut s,
        "d: nether star 2 east",
        "item",
        [10.5, -60.0, 20.5],
        "star_near",
        &item("nether_star", 1, none, 32767, ""),
    )
    .await?;
    summon(
        &mut s,
        "d: nether star 3.5 south",
        "item",
        [8.5, -60.0, 24.0],
        "star_far",
        &item("nether_star", 1, none, 32767, ""),
    )
    .await?;
    summon(
        &mut s,
        "d: dirt 7.5 north",
        "item",
        [8.5, -60.0, 13.0],
        "dirt_far",
        &item("dirt", 1, none, 32767, ""),
    )
    .await?;
    summon(
        &mut s,
        "d: primed TNT 3 west",
        "tnt",
        [5.5, -60.0, 20.5],
        "tnt_pushed",
        &still_tnt(100),
    )
    .await?;
    let chunks = chunks_between(p(0, -60, 0), p(31, -60, 31));
    let snap = move |_n: u32| Some(spec(chunks.clone(), &KNOCK_TAGS));
    steps_to(&mut s, "d:", 0, 9, &[5, 6, 7, 9], &snap).await?;
    put_explosions(&mut s, "d:", "d: knockback");
    act(
        &mut s,
        "d: the pushed TNT is removed",
        "kill @e[tag=tnt_pushed]",
    )
    .await?;
    finish(s, &[]).await
}

/// TNT by lever, in water, between walls, and its knockback (see the module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn entities_tnt() {
    differential("entities_tnt", &TickSetup::default(), tnt, None);
}

// =============================================================================================
// entities_tnt_statistics
// =============================================================================================

/// The ten lone TNT of the crater statistics (x, z).
const CRATERS: [(i32, i32); 10] = [
    (-40, -40),
    (-20, -40),
    (0, -40),
    (20, -40),
    (40, -40),
    (-40, 40),
    (-20, 40),
    (0, 40),
    (20, 40),
    (40, 40),
];

fn tnt_statistics(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(tnt_statistics_script(server))
}

async fn tnt_statistics_script(server: &TickServer) -> Result<Report> {
    let mut s = start(server, &["Alpha"], 6000, "creative").await?;
    build(
        &mut s,
        &[
            "gamerule block_drops false".to_owned(),
            "gamerule mob_griefing true".to_owned(),
        ],
    )
    .await?;
    // Craters: ten summoned TNT with no motion on the flat ground.
    for (x, z) in CRATERS {
        let command = format!(
            "summon minecraft:tnt {x}.5 -60.0 {z}.5 {{fuse:20s,Motion:[0.0d,0.0d,0.0d],Tags:[\"se\",\"crater\"]}}"
        );
        let answer = s.query(&command)?;
        if refused(&answer) {
            bail!("{:?}: `{command}` answered {answer:?}", s.kind());
        }
    }
    s.settle().await?;
    s.run_ticks(&format!("{RAW}craters"), 25).await?;
    let counts: Vec<String> = lines_of(&s, &format!("{RAW}craters"))
        .iter()
        .filter_map(|l| {
            let rest = l.strip_prefix("explode ")?;
            let after = rest.split(" blocks ").nth(1)?;
            after.split_whitespace().next().map(str::to_owned)
        })
        .collect();
    s.put("crater explosions", counts.len().to_string());
    s.put(format!("{STAT}crater blocks"), counts.join(","));

    // Chain: a 9 × 9 plane of TNT primed by a redstone block at its west edge.
    build(&mut s, &[fill(p(-4, -60, 16), p(4, -60, 24), "tnt")]).await?;
    act(
        &mut s,
        "chain: primed",
        &set(p(-5, -60, 20), "redstone_block"),
    )
    .await?;
    s.run_ticks(&format!("{RAW}chain"), 400).await?;
    // A slow server can still be sending the last explosions when the run's quiet period
    // ends: one more step reads them, and the counts below take every record (before its
    // `ticking_step` too).
    s.step(&format!("{RAW}chain tail")).await?;
    let mut tnt_labels = std::collections::BTreeSet::new();
    let mut fuses = Vec::new();
    let mut explosions = 0;
    let raw_chain = format!("{RAW}chain");
    let chain_lines: Vec<String> = alpha_events(&s)
        .into_iter()
        .filter(|(label, _, _)| label.starts_with("chain") || label.starts_with(&raw_chain))
        .flat_map(|(_, early, lines)| early.into_iter().chain(lines))
        .collect();
    for line in &chain_lines {
        if let Some(rest) = line.strip_prefix("add_entity ") {
            let mut words = rest.split_whitespace();
            if let (Some(label), Some("tnt")) = (words.next(), words.next()) {
                tnt_labels.insert(label.to_owned());
            }
        } else if let Some(rest) = line.strip_prefix("entity_data ") {
            let mut words = rest.splitn(2, ' ');
            let (Some(label), Some(values)) = (words.next(), words.next()) else {
                continue;
            };
            if tnt_labels.contains(label)
                && let Some(fuse) = values
                    .trim_start_matches('[')
                    .split(", ")
                    .find_map(|v| v.strip_prefix("8="))
            {
                fuses.push(fuse.trim_end_matches(']').to_owned());
            }
        } else if line.starts_with("explode ") {
            explosions += 1;
        }
    }
    println!(
        "{:?} chain: {} primed TNT, {explosions} explosions",
        s.kind(),
        tnt_labels.len()
    );
    s.put("chain: primed TNT entities", tnt_labels.len().to_string());
    // How deep the chain goes (and so when the last one explodes) is random.
    s.put(
        format!("{CHECK}chain: nearly every primed TNT exploded"),
        // An explosion's packet reaches only the players within 64 blocks: a TNT the blasts
        // threw out of Alpha's range sends none (80 of 81 and 76 of 81 were seen on Paper and
        // on Plank alike, 81 of 81 on others), so a few missing ones are no difference.
        (explosions * 10 >= tnt_labels.len() * 9).to_string(),
    );
    s.put(format!("{STAT}chain fuses"), fuses.join(","));
    finish(s, &[]).await
}

fn numbers(report: &Report, label: &str) -> Vec<f64> {
    report
        .get(label)
        .unwrap_or_default()
        .split(',')
        .filter_map(|v| v.trim().parse().ok())
        .collect()
}

fn mean_sd(values: &[f64]) -> (f64, f64) {
    let n = values.len() as f64;
    let mean = values.iter().sum::<f64>() / n;
    let var = values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / (n - 1.0).max(1.0);
    (mean, var.sqrt())
}

fn judge_tnt(paper: &Report, plank: &Report) -> Vec<String> {
    let mut problems = Vec::new();
    // Chain fuses: uniform over 10..29 (mean 19.5, sd 5.766), each server.
    for (side, report) in [("Paper", paper), ("Plank", plank)] {
        let fuses = numbers(report, &format!("{STAT}chain fuses"));
        if fuses.len() < 40 {
            problems.push(format!("{side}: only {} chain fuses", fuses.len()));
            continue;
        }
        if let Some(bad) = fuses.iter().find(|f| !(10.0..=29.0).contains(*f)) {
            problems.push(format!("{side}: chain fuse {bad} outside 10..29"));
        }
        let (mean, sd) = mean_sd(&fuses);
        let sigma = 5.766 / (fuses.len() as f64).sqrt();
        println!(
            "{side}: {} chain fuses, mean {mean:.2} (sd {sd:.2}), {:.2} σ from 19.5",
            fuses.len(),
            (mean - 19.5) / sigma
        );
        if (mean - 19.5).abs() > 5.0 * sigma {
            problems.push(format!(
                "{side}: chain fuse mean {mean:.2} beyond 5 σ of 19.5"
            ));
        }
    }
    // Craters: Plank's mean block count within three pooled standard deviations plus 3 of
    // Paper's.
    let a = numbers(paper, &format!("{STAT}crater blocks"));
    let b = numbers(plank, &format!("{STAT}crater blocks"));
    if a.len() < 10 || b.len() < 10 {
        problems.push(format!(
            "crater counts: Paper {}, Plank {}",
            a.len(),
            b.len()
        ));
    } else {
        let (ma, sa) = mean_sd(&a);
        let (mb, sb) = mean_sd(&b);
        let pooled = f64::midpoint(sa * sa, sb * sb).sqrt();
        println!("craters: Paper mean {ma:.1} sd {sa:.1}, Plank mean {mb:.1} sd {sb:.1}");
        if (ma - mb).abs() > 3.0 * pooled + 3.0 {
            problems.push(format!(
                "crater block counts: Paper mean {ma:.1}, Plank {mb:.1} (pooled sd {pooled:.1})"
            ));
        }
    }
    problems
}

/// Chain fuses and crater sizes (see the module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn entities_tnt_statistics() {
    differential(
        "entities_tnt_statistics",
        &TickSetup::default(),
        tnt_statistics,
        Some(judge_tnt),
    );
}

// =============================================================================================
// entities_experience
// =============================================================================================

fn experience(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(experience_script(server))
}

/// The spawns of a record as `item` / `experience_orb <value>` (in order).
fn spawn_kinds(lines: &[String]) -> Vec<String> {
    let mut kinds: BTreeMap<String, String> = BTreeMap::new();
    let mut order = Vec::new();
    for line in lines {
        if let Some(rest) = line.strip_prefix("add_entity ") {
            let mut words = rest.split_whitespace();
            if let (Some(label), Some(kind)) = (words.next(), words.next()) {
                kinds.insert(label.to_owned(), kind.to_owned());
                order.push(label.to_owned());
            }
        } else if let Some(rest) = line.strip_prefix("entity_data ") {
            let mut words = rest.splitn(2, ' ');
            if let (Some(label), Some(values)) = (words.next(), words.next())
                && kinds.get(label).is_some_and(|k| k == "experience_orb")
                && let Some(value) = values
                    .trim_start_matches('[')
                    .trim_end_matches(']')
                    .split(", ")
                    .find_map(|v| v.strip_prefix("8="))
            {
                kinds.insert(label.to_owned(), format!("experience_orb {value}"));
            }
        }
    }
    order.iter().filter_map(|l| kinds.get(l).cloned()).collect()
}

async fn experience_script(server: &TickServer) -> Result<Report> {
    let mut s = start(server, &["Alpha"], 6000, "survival").await?;
    s.set_extras(RenderExtras::MENUS);
    build(
        &mut s,
        &[
            "xp set Alpha 0 points".to_owned(),
            "xp set Alpha 0 levels".to_owned(),
        ],
    )
    .await?;
    let chunks = chunks_between(p(-16, -60, -16), p(15, -60, 15));
    // Follow: an orb of 3 five blocks east of Alpha.
    summon(
        &mut s,
        "orb 5 blocks east",
        "experience_orb",
        [5.5, -60.0, 0.5],
        "orb_follow",
        "{Value:3s,Motion:[0.0d,0.0d,0.0d]}",
    )
    .await?;
    let follow = chunks.clone();
    let snap = move |_n: u32| {
        Some(SnapSpec {
            chunks: follow.clone(),
            tags: vec!["orb_follow"],
            keys: vec!["Pos", "Motion", "Age", "Value", "Count"],
        })
    };
    steps_to(
        &mut s,
        "follow",
        0,
        24,
        &[1, 2, 3, 4, 6, 8, 10, 12, 14, 16, 20, 24],
        &snap,
    )
    .await?;
    // Cooldown: five orbs of 1 on one spot two blocks away, taken one at a time.
    let mut orbs = Vec::new();
    for i in 0..5 {
        orbs.push(
            summon(
                &mut s,
                &format!("cooldown orb {i}"),
                "experience_orb",
                [2.5, -60.0, 2.5],
                "orb_cd",
                "{Value:1s,Motion:[0.0d,0.0d,0.0d]}",
            )
            .await?,
        );
    }
    let aliases: Vec<(String, String)> = orbs
        .iter()
        .map(|label| (label.clone(), "E(cooldown orb)".to_owned()))
        .collect();
    for n in 1..=24 {
        s.step(&format!("cooldown t={n}")).await?;
    }
    build(&mut s, &["kill @e[type=experience_orb]".to_owned()]).await?;
    // Mending: a damaged pickaxe with Mending in the main hand, three orbs of 5 at Alpha.
    build(
        &mut s,
        &[
            "clear Alpha".to_owned(),
            "give Alpha minecraft:diamond_pickaxe[damage=100,enchantments={\"minecraft:mending\":1}]"
                .to_owned(),
        ],
    )
    .await?;
    // `give` spawns and discards a fake item entity on Paper (its removal reaches the client).
    s.step(&format!("{RAW}after give")).await?;
    for i in 0..3 {
        summon(
            &mut s,
            &format!("mending orb {i} at Alpha"),
            "experience_orb",
            [0.5, -60.0, 0.5],
            "orb_mending",
            "{Value:5s,Motion:[0.0d,0.0d,0.0d]}",
        )
        .await?;
        s.step(&format!("mending {i}")).await?;
    }
    // Furnaces: a result of 3 ingots taken (10 recipes used: one orb of 7 at Alpha), and a
    // furnace with 10 recipes broken (the furnace item, then one orb of 7 at its centre).
    let f1 = p(-3, -60, 0);
    let f2 = p(-6, -60, -6);
    build(
        &mut s,
        &[
            format!(
                "{}{{Items:[{{Slot:2b,id:\"minecraft:iron_ingot\",count:3}}],RecipesUsed:{{\"minecraft:iron_ingot_from_smelting_raw_iron\":10}}}}",
                set(f1, "furnace[facing=east]")
            ),
            format!(
                "{}{{RecipesUsed:{{\"minecraft:iron_ingot_from_smelting_raw_iron\":10}}}}",
                set(f2, "furnace[facing=east]")
            ),
            "tp Alpha -1.5 -60 0.5 90 0".to_owned(),
        ],
    )
    .await?;
    let window = s.open_menu("furnace: open", "Alpha", f1).await?;
    s.click_step_handled(
        "furnace: take the result",
        "Alpha",
        &blind(window, 2, 0, ClickType::QuickMove),
    )
    .await?;
    s.close_menu("furnace: close", "Alpha", window).await?;
    for n in 1..=3 {
        s.step(&format!("furnace taken t={n}")).await?;
    }
    // Ore: a diamond ore broken by `setblock … destroy` (the item, then orbs worth 3..7).
    build(&mut s, &[set(p(6, -60, -6), "diamond_ore")]).await?;
    act(
        &mut s,
        &format!("{RAW}ore broken"),
        "setblock 6 -60 -6 minecraft:air destroy",
    )
    .await?;
    let kinds = spawn_kinds(&lines_of(&s, &format!("{RAW}ore broken")));
    let total: u32 = kinds
        .iter()
        .filter_map(|k| k.strip_prefix("experience_orb "))
        .filter_map(|v| v.parse::<u32>().ok())
        .sum();
    s.put(
        format!("{CHECK}ore: the item spawns first, then orbs"),
        (kinds.first().is_some_and(|k| k == "item")
            && kinds.len() >= 2
            && kinds[1..].iter().all(|k| k.starts_with("experience_orb")))
        .to_string(),
    );
    s.put(
        format!("{CHECK}ore: orbs worth 3..7 in all"),
        (3..=7).contains(&total).to_string(),
    );
    build(
        &mut s,
        &[
            "kill @e[type=experience_orb]".to_owned(),
            "kill @e[type=item]".to_owned(),
            "xp set Alpha 0 points".to_owned(),
            "clear Alpha".to_owned(),
        ],
    )
    .await?;
    act(
        &mut s,
        &format!("{RAW}furnace broken"),
        "setblock -6 -60 -6 minecraft:air destroy",
    )
    .await?;
    let kinds = spawn_kinds(&lines_of(&s, &format!("{RAW}furnace broken")));
    s.put("furnace broken: spawns", kinds.join(", "));
    snapshot(
        &mut s,
        "furnace broken",
        &chunks,
        &["untagged"],
        &["Value", "Count"],
    )
    .await?;
    finish(s, &aliases).await
}

/// Orbs following, the pickup cooldown, Mending, ore and furnace experience (see the module
/// documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn entities_experience() {
    differential(
        "entities_experience",
        &TickSetup::default(),
        experience,
        None,
    );
}

/// [`entities_experience`] against Paper 26.4.
#[test]
#[ignore = "differential: needs Docker (throwaway Paper 26.4)"]
fn entities_experience_26_4() {
    on_26_4("entities_experience_26_4", experience);
}

// =============================================================================================
// entities_freeze_and_chunks
// =============================================================================================

/// The chunk that unloads and its entities' tags.
const FAR_CHUNK: ChunkPos = ChunkPos::new(8, 8);
const CHUNK_TAGS: [&str; 4] = ["kept_item", "kept_orb", "kept_tnt", "kept_sand"];

/// How long the unload of [`FAR_CHUNK`] may take once the game runs.
const UNLOAD_MAX: Duration = Duration::from_secs(120);

fn freeze_and_chunks(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(freeze_and_chunks_script(server))
}

/// Puts each tagged entity of `entities`: its vanilla keys (`keys <label> <tag>`) and its
/// values that do not depend on wall time (`values <label> <tag>`).
fn put_kept(s: &mut TickScript<'_>, label: &str, entities: &[plank_nbt::Compound]) {
    let mut seen: BTreeMap<String, (String, String)> = BTreeMap::new();
    for tag in CHUNK_TAGS {
        seen.insert(tag.to_owned(), ("-".to_owned(), "-".to_owned()));
    }
    for entity in entities {
        let tag = tag_of(entity);
        if !CHUNK_TAGS.contains(&tag.as_str()) {
            continue;
        }
        let keys = vanilla_keys(entity).join(",");
        let values = entity_text(
            entity,
            &[
                "Pos",
                "Item",
                "Value",
                "Count",
                "BlockState",
                "NoGravity",
                "PickupDelay",
                "block_state",
                "DropItem",
                "HurtEntities",
                "FallHurtAmount",
                "FallHurtMax",
                "Air",
                "Invulnerable",
            ],
        );
        seen.insert(tag, (keys, values));
    }
    for (tag, (keys, values)) in seen {
        s.put(format!("keys {label} {tag}"), keys);
        s.put(format!("values {label} {tag}"), values);
    }
}

/// The `fuse` of the kept TNT and the `Time` of the kept sand in `entities`.
fn clocks(entities: &[plank_nbt::Compound]) -> (Option<i64>, Option<i64>) {
    let get = |tag: &str, key: &str| {
        entities
            .iter()
            .find(|e| tag_of(e) == tag)
            .and_then(|e| e.get(key))
            .and_then(plank_nbt::Tag::as_i64)
    };
    (get("kept_tnt", "fuse"), get("kept_sand", "Time"))
}

async fn freeze_and_chunks_script(server: &TickServer) -> Result<Report> {
    let mut s = start(server, &["Alpha"], 6000, "creative").await?;
    // Freeze: an item gliding on ice and a falling sand stay put through frozen wall time.
    build(&mut s, &[fill(p(2, -61, -6), p(20, -61, -6), "ice")]).await?;
    summon(
        &mut s,
        "frozen: item on ice",
        "item",
        [2.5, -60.0, -5.5],
        "frz_item",
        &item("stone", 1, [0.3, 0.0, 0.0], 32767, ""),
    )
    .await?;
    summon(
        &mut s,
        "frozen: falling sand",
        "falling_block",
        [6.5, -50.0, -8.5],
        "frz_sand",
        &falling("sand", ""),
    )
    .await?;
    let near = chunks_between(p(0, -60, -16), p(31, -60, -1));
    let tags = ["frz_item", "frz_sand"];
    let keys: Vec<&str> = SNAP_KEYS.to_vec();
    snapshot(&mut s, "frozen: before", &near, &tags, &keys).await?;
    let before = s.saved_entity_list(&near).await?;
    let marks = s.begin();
    s.wait(Duration::from_millis(1500)).await?;
    s.end("frozen: 1.5 s of frozen ticks", &marks).await?;
    let after = s.saved_entity_list(&near).await?;
    let text = |list: &[plank_nbt::Compound]| -> Vec<String> {
        let mut lines: Vec<String> = list
            .iter()
            .filter(|e| tags.contains(&tag_of(e).as_str()))
            .map(|e| entity_text(e, SNAP_KEYS))
            .collect();
        lines.sort();
        lines
    };
    s.put(
        format!("{CHECK}frozen: nothing moved in 1.5 s of frozen ticks"),
        (text(&before) == text(&after) && text(&before).len() == 2).to_string(),
    );
    s.step("frozen: one step").await?;
    snapshot(&mut s, "frozen: after one step", &near, &tags, &keys).await?;

    // Chunks: chunk (8, 8) holds an item, an orb, a primed TNT and a falling block.
    let base = [136.5, -60.0, 136.5];
    build(&mut s, &["tp Alpha 124.5 -60 124.5 0 0".to_owned()]).await?;
    s.settle_chunks(CHUNK_QUIET).await?;
    build(
        &mut s,
        &[fill(p(128, -61, 128), p(143, -61, 143), "obsidian")],
    )
    .await?;
    let none = [0.0, 0.0, 0.0];
    summon(
        &mut s,
        "chunk: item",
        "item",
        base,
        "kept_item",
        &item("emerald", 2, none, 32767, ",Age:-32768s"),
    )
    .await?;
    summon(
        &mut s,
        "chunk: orb",
        "experience_orb",
        [base[0] + 2.0, base[1], base[2]],
        "kept_orb",
        "{Value:7s,Motion:[0.0d,0.0d,0.0d]}",
    )
    .await?;
    summon(
        &mut s,
        "chunk: tnt",
        "tnt",
        [base[0] + 4.0, base[1], base[2]],
        "kept_tnt",
        &still_tnt(32000),
    )
    .await?;
    summon(
        &mut s,
        "chunk: falling block",
        "falling_block",
        [base[0] + 6.0, base[1], base[2]],
        "kept_sand",
        &falling(
            "red_sand",
            ",NoGravity:1b,Time:-100000,Motion:[0.0d,0.0d,0.0d]",
        ),
    )
    .await?;
    summon(
        &mut s,
        "chunk: probe",
        "item",
        [base[0], base[1], base[2] + 4.0],
        "probe",
        &item("stone", 1, none, 32767, ",Age:-32768s"),
    )
    .await?;
    for n in 1..=3 {
        s.step(&format!("chunk: loaded t={n}")).await?;
    }
    let loaded = s.saved_entity_list(&[FAR_CHUNK]).await?;
    put_kept(&mut s, "loaded", &loaded);
    // Alpha leaves; the game runs until the chunk unloaded (selectors find nothing there).
    build(&mut s, &["tp Alpha 2000.5 -60 2000.5 0 0".to_owned()]).await?;
    s.settle_chunks(CHUNK_QUIET).await?;
    build(&mut s, &["tick unfreeze".to_owned()]).await?;
    let t0 = Instant::now();
    let mut unloaded = false;
    while t0.elapsed() < UNLOAD_MAX {
        let answer = s.query("tp @e[tag=probe] 136.5 -60.0 140.5")?;
        if answer.to_ascii_lowercase().contains("no entity") {
            unloaded = true;
            break;
        }
        s.wait(Duration::from_secs(1)).await?;
    }
    build(&mut s, &["tick freeze".to_owned()]).await?;
    println!(
        "{:?}: chunk (8, 8) unloaded: {unloaded} after {:.1} s",
        s.kind(),
        t0.elapsed().as_secs_f64()
    );
    s.put(
        format!("{CHECK}chunk: unloaded once Alpha left"),
        unloaded.to_string(),
    );
    let records = s.server().entity_records(&[FAR_CHUNK])?;
    let saved: Vec<plank_nbt::Compound> = records.get(&FAR_CHUNK).map_or_else(Vec::new, |r| {
        plank_testkit::tick_cases::saved_entities(r)
            .into_iter()
            .cloned()
            .collect()
    });
    put_kept(&mut s, "unloaded", &saved);
    // Back: the chunk loads again and its entities tick on from the saved state. A server
    // that loads them anew spawns them under new ids: the spawns are followed, though not
    // compared, so that the reloaded TNT is still known as TNT (its fuse is no event).
    let back = s.begin();
    build(&mut s, &["tp Alpha 124.5 -60 124.5 0 0".to_owned()]).await?;
    s.settle_chunks(CHUNK_QUIET).await?;
    s.end_unreported(&back).await?;
    let reloaded = s.saved_entity_list(&[FAR_CHUNK]).await?;
    put_kept(&mut s, "reloaded", &reloaded);
    // How long the chunk kept ticking after Alpha left depends on wall time: the clocks are
    // compared by how they move after the reload.
    let (fuse0, time0) = clocks(&reloaded);
    for n in 1..=5 {
        s.step(&format!("chunk: reloaded t={n}")).await?;
    }
    let (fuse1, time1) = clocks(&s.saved_entity_list(&[FAR_CHUNK]).await?);
    s.put(
        "chunk: fuse and time over 5 steps after the reload",
        format!(
            "fuse {:?} time {:?}",
            fuse0.zip(fuse1).map(|(a, b)| a - b),
            time0.zip(time1).map(|(a, b)| b - a)
        ),
    );
    finish(s, &[]).await
}

/// Frozen entities, and a chunk unloaded and loaded again (see the module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn entities_freeze_and_chunks() {
    differential(
        "entities_freeze_and_chunks",
        &TickSetup::default(),
        freeze_and_chunks,
        None,
    );
}

// =============================================================================================
// Synched values that go back to their default
// =============================================================================================

/// Summons one mob without AI with `before`, then `/data merge`s `after` and records both its
/// synched data and the saved `key`.
async fn reset_scene(
    server: &TickServer,
    kind: &str,
    key: &'static str,
    before: &str,
    after: &str,
) -> Result<Report> {
    let mut s = start(server, &["Alpha"], 6000, "creative").await?;
    let pos = [3.5, -60.0, 0.5];
    let chunks = chunks_of(&[p(3, -60, 0)]);
    let nbt = format!("{{{key}:{before},NoAI:1b,Silent:1b,PersistenceRequired:1b}}");
    summon(&mut s, "summon", kind, pos, "reset", &nbt).await?;
    for n in 1..=3 {
        s.step(&format!("before t={n}")).await?;
    }
    snapshot(&mut s, "before", &chunks, &["reset"], &[key]).await?;
    act(
        &mut s,
        "merge",
        &format!("data merge entity @e[tag=reset,limit=1] {{{key}:{after}}}"),
    )
    .await?;
    for n in 1..=5 {
        s.step(&format!("after t={n}")).await?;
    }
    snapshot(&mut s, "after", &chunks, &["reset"], &[key]).await?;
    finish(s, &[]).await
}

fn armadillo_unrolls(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(reset_scene(
        server,
        "armadillo",
        "state",
        "\"scared\"",
        "\"idle\"",
    ))
}

/// A curled armadillo (`state` scared) goes back to idle, the value's default: the clients must
/// be sent it, or they keep drawing a ball.
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn entities_armadillo_unrolls() {
    differential(
        "entities_armadillo_unrolls",
        &TickSetup::default(),
        armadillo_unrolls,
        None,
    );
}

fn enderman_drops_block(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(reset_scene(
        server,
        "enderman",
        "carriedBlockState",
        "\"minecraft:grass_block\"",
        "\"minecraft:air\"",
    ))
}

/// An enderman's carried block goes away (an air state reads as none, the value's default): the
/// clients must be sent it, or the block stays in its arms.
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn entities_enderman_drops_block() {
    differential(
        "entities_enderman_drops_block",
        &TickSetup::default(),
        enderman_drops_block,
        None,
    );
}

// =============================================================================================
// entities_cleared_values
// =============================================================================================

fn cleared_values(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(cleared_values_script(server))
}

async fn cleared_values_script(server: &TickServer) -> Result<Report> {
    let mut s = start(server, &["Alpha"], 6000, "creative").await?;
    // A block over the shulker, so that both of its faces hold.
    build(&mut s, &[set(p(8, -59, 4), "stone")]).await?;
    for (kind, x, nbt, merge) in [
        (
            "enderman",
            2,
            "carriedBlockState:\"minecraft:stone\"",
            "{carriedBlockState:\"minecraft:air\"}",
        ),
        ("armadillo", 5, "state:\"scared\"", "{state:\"idle\"}"),
        ("shulker", 8, "AttachFace:1b", "{AttachFace:0b}"),
        (
            "copper_golem",
            11,
            "weather_state:\"exposed\"",
            "{weather_state:\"unaffected\"}",
        ),
    ] {
        summon(
            &mut s,
            &format!("{RAW}{kind}"),
            kind,
            [f64::from(x) + 0.5, -60.0, 4.5],
            kind,
            &format!("{{NoAI:1b,Silent:1b,{nbt}}}"),
        )
        .await?;
        for n in 1..=3 {
            s.step(&format!("{RAW}{kind} paired t={n}")).await?;
        }
        let label = format!("{RAW}{kind} merged");
        act(
            &mut s,
            &label,
            &format!("data merge entity @e[tag={kind},limit=1] {merge}"),
        )
        .await?;
        for n in 1..=4 {
            s.step(&format!("{label} t={n}")).await?;
        }
        let sent: Vec<String> = lines_of(&s, &label)
            .into_iter()
            .filter(|line| line.starts_with("entity_data "))
            .collect();
        s.put(
            format!("{CHECK}{kind} sends it"),
            (!sent.is_empty()).to_string(),
        );
        s.put(format!("{kind} cleared"), sent.join(" | "));
    }
    finish(s, &[]).await
}

/// Values merged back to their default reach the client (see the module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn entities_cleared_values() {
    differential(
        "entities_cleared_values",
        &TickSetup::default(),
        cleared_values,
        None,
    );
}
