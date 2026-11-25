//! M10b W3 (`SQa`): summoned and dispensed projectiles on a throwaway Paper 26.3 and an in-process
//! Plank, both frozen and driven with `/tick step` (M10b design §3 W3 row `SQa`, §4; decisions
//! B2–B39; the cases of `projectiles.md` §7.2 1–14 and 18–20; spikes S1–S15 in
//! `reference/m10-research/spikes-m10b-x1.md`, whose Paper captures are
//! `tests/paper_m10b_projectiles.rs`). The player-shot cases (bows, crossbows, throws,
//! tridents thrown by a player) belong to the W4 package and are not here.
//!
//! Comparison rules (M10 design D8 amended after its S1, M10b design §4): Paper's entity
//! trackers run on the wall clock while the game is frozen, so movement is never compared
//! packet by packet. Each step is compared by its **event lines**
//! ([`projectile_event_lines`]: spawn bundles with their data and `projectile_power`,
//! removals, pickups, explosions, entity events, sounds, level events, block changes, the hit
//! packets `damage_event`, `hurt_animation`, `set_health`, `game_event`, effects), positions
//! and motion by **saved snapshots** (`save-all flush`, then the entity chunks read back on
//! both servers; Plank's `tellraw` resolves no `nbt` component). Projectiles are summoned with
//! exact `Motion`, `crit:0b`, an explicit `pickup`, `Owner` absent or a scripted player's
//! UUID, `LifeTime` for fireworks and `acceleration_power` for hurting projectiles, so nothing
//! draws a random that matters; sound pitches and seeds are hidden. Scripted players stand
//! still (players are never frozen: pickups, the arrow count decay and invulnerability run on
//! the wall clock). Values a tracker sends on its own slot that a case needs (a player's
//! knockback, the stuck-arrow count, the burning flag) are collected over the case into rows
//! of their own.
//!
//! * [`projectiles_ballistics`] (cases 1–3): an arrow, a spectral arrow, a trident, a
//!   snowball, an egg, an ownerless pearl, water splash and lingering potions, an experience
//!   bottle, a small and a large fireball, a summoned wind charge and a firework in open air,
//!   an arrow and a snowball through water; 45 steps, every projectile snapshotted after each.
//!   The egg's chick and the bottle's orbs are random (count, value) and left out.
//! * [`projectiles_players`] (cases 4–6, Loyalty): arrows at a creative player (the silent
//!   REVERSE bounce), at a survival player with an owner (game event 6 to the owner) and
//!   without one; the knockback each victim gets; pickups (allowed by a survival player,
//!   creative-only by a creative player only, disallowed never); a summoned Loyalty trident
//!   owned by a player returning to it; the stuck-arrow count decaying on the wall clock.
//! * [`projectiles_arrow_life`] (cases 7–8): an in-ground arrow with `life:1190s` removed ten
//!   ticks after landing, a floating arrow counting `life` only after 200 ticks (Paper), an
//!   arrow falling out when its block is removed (its `life` kept).
//! * [`projectiles_blocks`] (cases 9–13): target blocks hit at nine face points, a snowball's
//!   8-tick hold and a second hit in the window; wooden and stone buttons behind which arrows
//!   stick; burning arrows onto a campfire, a candle and TNT; chorus flowers and decorated pots
//!   with and without `projectiles_can_break_blocks`; tridents onto pointed dripstone at 0.7
//!   and 0.5 blocks per tick.
//! * [`projectiles_dispensers`] (case 14): the 13 dispensable projectile items, one dispenser
//!   each: the shot step (spawn bundle without its random motion, level events), the motion's
//!   direction and size, what stays in the dispenser.
//! * [`projectiles_wind_and_fireworks`] (cases 18–19): summoned wind charges onto each TRIGGER
//!   block (and onto an iron door and a copper bulb, which ignore them), a cluster of five
//!   (block changes compared exactly, its sounds not: design Q5); summoned fireworks with one
//!   and three explosions near survival players at four distances and one behind a wall.
//! * [`projectiles_potions`] (case 20, the cloud): a water splash potion onto a burning player
//!   standing in fire, with fire, a lit campfire and lit candles around; a lingering strength
//!   potion at the player's feet and its cloud to the end.
//!
//! Deliberate differences are pinned in [`KNOWN_PROJECTILES`] with the reason; a Plank bug
//! found by the suite is pinned there as "plank bug, reported" until a fix batch takes it.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_projectiles::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear scripts.
#![allow(clippy::too_many_lines)]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::future::Future;
use std::pin::Pin;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use plank_testkit::inventory_cases::Expect::{Has, Is, Lacks};
use plank_testkit::inventory_cases::{Known, Report, clip, compare, rows, side_by_side};
use plank_testkit::tick_cases::{
    EntityRender, Kind, RenderOptions, TickScript, TickServer, TickSetup, entity_tags, entity_text,
    owner_snbt, projectile_event_lines, render_full, saved_block_entity,
};
use plank_types::{BlockPos, ChunkPos};

// =============================================================================================
// Known differences
// =============================================================================================

/// Rows where Plank differs from Paper on purpose (or by a reported bug), per test
/// (`(test, pin)`); a pin must cover a row of its test.
const KNOWN_PROJECTILES: &[(&str, Known)] = &[
    // projectiles_players
    (
        "projectiles_players",
        Known {
            label: "knockback of *",
            paper: Has("(0.2184, 0.2752, 0.0000)"),
            plank: Has("(0.4000, 0.3608, 0.0000)"),
            why: KNOCKBACK_AFTER_TRAVEL,
        },
    ),
    (
        "projectiles_players",
        Known {
            label: "summon loyal @*",
            paper: Has("entity_data E8 [11=b3] | bundle"),
            plank: Has("entity_data E8 [11=b3, 12=true] | bundle"),
            why: "plank bug, reported: a trident loaded from NBT (a summon) keeps its foil flag \
                  (data index 12) false: vanilla sets it only when the trident is made from an \
                  item stack; Plank sets it from the stored item's enchantments",
        },
    ),
    (
        "projectiles_players",
        Known {
            label: "exact loyal loyalty t=11",
            paper: Has("Pos=[15.5d, -59.61310309170419d, -2.8921281269570382d]"),
            plank: Has("Pos=[15.5d, -59.613103092600916d, -2.892128127206675d]"),
            why: "plank bug, reported: a returning Loyalty trident aims at its owner's eye \
                  with an eye height of exactly 1.62; vanilla's is the float 1.62f widened \
                  (1.6200000047683716), so positions and motion drift by about 1e-9 per tick \
                  (the snapshots round to 8 decimals)",
        },
    ),
    // projectiles_blocks
    (
        "projectiles_blocks",
        Known {
            label: "blocks t=2 @Alpha",
            paper: Has("| bundle | level_event 2001 (-2, -60, -29) chorus_flower[age=0]"),
            plank: Lacks("| bundle | level_event 2001 (-2, -60, -29) chorus_flower[age=0]"),
            why: BREAK_EVENT_FIRST,
        },
    ),
    (
        "projectiles_blocks",
        Known {
            label: "blocks t=2 @Bravo",
            paper: Has("chorus_flower[age=0] | sound entity.arrow.hit neutral at (-1.5"),
            plank: Lacks("chorus_flower[age=0] | sound entity.arrow.hit neutral at (-1.5"),
            why: BREAK_EVENT_FIRST,
        },
    ),
    // projectiles_potions
    (
        "projectiles_potions",
        Known {
            label: "cloud t=3 @*",
            paper: Has(
                "area_effect_cloud at (1.5, -60, 0.5) data 0 motion (0.0000, 0.0000, 0.0000) | \
                 entity_data E3 [10=entity_effect #ffffc700] | bundle | level_event 2002",
            ),
            plank: Has("remove [E2] | bundle | add_entity E3 area_effect_cloud"),
            why: "plank bug, reported: a lingering potion adds its cloud before its splash \
                  events (Paper: the cloud's spawn bundle, level events 2002 and 1053, then the \
                  potion's removal); Plank adds the cloud after the removal",
        },
    ),
    // projectiles_wind_and_fireworks
    (
        "projectiles_wind_and_fireworks",
        Known {
            label: "knockback rocket *",
            paper: Has(", 0.2752, 0.0000)"),
            plank: Has("(0.4000, 0.3608, 0.0000)"),
            why: KNOCKBACK_AFTER_TRAVEL,
        },
    ),
    (
        "projectiles_wind_and_fireworks",
        Known {
            label: "step sounds rocket *",
            paper: Has("sound block.grass.step player at "),
            plank: Is("-"),
            why: "plank bug, reported (as M10's differential_combat and differential_living \
                  pins, kept by the M10 W5 fix batch: too large): Paper moves a knocked-back \
                  player's position on the server after the hit (its step sounds); Plank's \
                  server-side travel (M10 D42) moves only the motion",
        },
    ),
];

/// Why the knockback rows differ.
const KNOCKBACK_AFTER_TRAVEL: &str = "plank bug, reported: Paper sends a player knocked back by \
     a projectile or a firework the motion its server-side travel left after one tick (x and z \
     times 0.546, y minus 0.08 times 0.98: (0.4, 0.3608) becomes (0.2184, 0.2752)); Plank sends \
     the knockback itself";

/// Why the first projectile-breaking step differs.
const BREAK_EVENT_FIRST: &str = "plank bug, reported: a projectile breaking a block (a chorus \
     flower, a decorated pot) sends the break's level event 2001 at the start of the tick's \
     packets, before the sounds, entity events and spawns of the projectiles ticked earlier; \
     Paper sends everything in entity order (the break event right before that arrow's hit \
     sound)";

// =============================================================================================
// Running and comparing
// =============================================================================================

/// Rows starting with this hold a property that must be `true` on both servers.
const CHECK: &str = "check: ";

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
    KNOWN_PROJECTILES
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
/// nothing, and `check:` rows that are not `true` on a side.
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

/// Runs `commands` between ticks (nothing recorded), failing on a refused one, then everyone
/// settles.
async fn build(s: &mut TickScript<'_>, commands: &[String]) -> Result<()> {
    for command in commands {
        let answer = s.query(command)?;
        if refused(&answer) {
            bail!("{:?}: `{command}` answered {answer:?}", s.kind());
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

/// A scripted player: name, game mode and `tp` arguments (`x y z yaw pitch`).
type Player = (&'static str, &'static str, &'static str);

/// Joins `players` (frozen), renders entity packets with `render` (sound pitches hidden),
/// keeps tracker movement from holding the settles and sets the shared rules: noon frozen,
/// normal difficulty, no natural regeneration, no block drops (a broken chorus flower, pot or
/// dripstone would drop an item with a random motion); each player in its mode at its place.
async fn start<'a>(
    server: &'a TickServer,
    players: &[Player],
    render: EntityRender,
) -> Result<TickScript<'a>> {
    let names: Vec<&str> = players.iter().map(|(name, _, _)| *name).collect();
    let mut s = TickScript::start(server, &names).await?;
    s.settle_chunks(CHUNK_QUIET).await?;
    s.set_options(RenderOptions {
        pitch: false,
        debug_events: false,
    });
    s.set_entities(render);
    s.set_movement_quiet(true);
    let mut commands = vec![
        "gamerule advance_time false".to_owned(),
        "time set 6000".to_owned(),
        "difficulty normal".to_owned(),
        "gamerule natural_health_regeneration false".to_owned(),
        "gamerule block_drops false".to_owned(),
    ];
    for (name, mode, place) in players {
        commands.push(format!("gamemode {mode} {name}"));
        commands.push(format!("tp {name} {place}"));
    }
    build(&mut s, &commands).await?;
    s.settle_chunks(CHUNK_QUIET).await?;
    Ok(s)
}

/// A summon between ticks, recorded as `summon <tag>`, with the tags `sq` and `tag` added to
/// `nbt` (`,Key:value` pairs). Returns the label the first player saw.
async fn summon(
    s: &mut TickScript<'_>,
    tag: &str,
    entity: &str,
    pos: [f64; 3],
    nbt: &str,
) -> Result<String> {
    let full = format!("{{Tags:[\"sq\",\"{tag}\"]{nbt}}}");
    let got = s
        .summon(&format!("summon {tag}"), entity, pos, &full)
        .await?;
    Ok(got.unwrap_or_else(|| "unseen".to_owned()))
}

/// SNBT `Motion:[x d, y d, z d]` (with its leading comma).
fn motion(v: [f64; 3]) -> String {
    format!(",Motion:[{}d,{}d,{}d]", v[0], v[1], v[2])
}

/// Item SNBT `{id, count, components}`.
fn stack(id: &str, count: u32, components: &str) -> String {
    if components.is_empty() {
        format!("{{id:\"minecraft:{id}\",count:{count}}}")
    } else {
        format!("{{id:\"minecraft:{id}\",count:{count},components:{{{components}}}}}")
    }
}

/// A potion item's components (`potion_contents` with `potion`).
fn potion(name: &str) -> String {
    format!("\"minecraft:potion_contents\":{{potion:\"minecraft:{name}\"}}")
}

/// The keys a projectile snapshot shows (each only when the entity has it).
const SNAP_KEYS: &[&str] = &[
    "Pos",
    "Motion",
    "Rotation",
    "OnGround",
    "inGround",
    "inBlockState",
    "life",
    "shake",
    "pickup",
    "crit",
    "PierceLevel",
    "LeftOwner",
    "HasBeenShot",
    "dealtDamage",
    "Life",
    "LifeTime",
    "ShotAtAngle",
    "acceleration_power",
    "Radius",
    "RadiusOnUse",
    "RadiusPerTick",
    "Duration",
    "DurationOnUse",
    "WaitTime",
    "ReapplicationDelay",
    "Age",
    "potion_contents",
    "Item",
    "item",
];

/// The second tag of a summoned entity (`untagged` for entities the scene spawned).
fn tag_of(entity: &plank_nbt::Compound) -> String {
    let tags = entity_tags(entity);
    tags.split(',')
        .find(|t| !t.is_empty() && *t != "sq")
        .unwrap_or("untagged")
        .to_owned()
}

/// Tags of arrows that bounce off a player: a REVERSE deflection turns the yaw by a random
/// 170..190 degrees (design §4: REVERSE yaw offsets stripped), so their `Rotation` is left out.
const REVERSED_TAGS: &[&str] = &["bounce"];

/// Tags whose snapshot numbers are rounded to 8 decimals: the Loyalty trident, whose return
/// aims at the owner's eye (an exact row of its own is pinned, see [`KNOWN_PROJECTILES`]).
const ROUNDED_TAGS: &[&str] = &["loyal"];

/// An entity of tag `tag` as a snapshot line ([`SNAP_KEYS`], with [`REVERSED_TAGS`] and
/// [`ROUNDED_TAGS`] applied).
fn snap_text(entity: &plank_nbt::Compound, tag: &str) -> String {
    if REVERSED_TAGS.contains(&tag) {
        let keys: Vec<&str> = SNAP_KEYS
            .iter()
            .copied()
            .filter(|k| *k != "Rotation")
            .collect();
        return entity_text(entity, &keys);
    }
    let text = entity_text(entity, SNAP_KEYS);
    if ROUNDED_TAGS.contains(&tag) {
        rounded(&text, 8)
    } else {
        text
    }
}

/// `text` with every decimal number cut to `decimals` decimals.
fn rounded(text: &str, decimals: usize) -> String {
    let mut out = String::new();
    let mut number = String::new();
    let flush = |number: &mut String, out: &mut String| {
        if number.contains('.')
            && let Ok(value) = number.parse::<f64>()
        {
            let _ = write!(out, "{value:.decimals$}");
        } else {
            out.push_str(number);
        }
        number.clear();
    };
    for c in text.chars() {
        let starts = c.is_ascii_digit() || (c == '-' && number.is_empty());
        if starts || (!number.is_empty() && (c == '.' || c == 'e' || c.is_ascii_digit())) {
            number.push(c);
        } else {
            flush(&mut number, &mut out);
            out.push(c);
        }
    }
    flush(&mut number, &mut out);
    out
}

/// Saves and reads the entities of `chunks`; puts `snap <tag> <label>` with the
/// [`snap_text`] of the entity tagged `tag`, for each of `tags` (`-` once it is gone).
async fn snapshot(
    s: &mut TickScript<'_>,
    label: &str,
    chunks: &[ChunkPos],
    tags: &[&str],
) -> Result<()> {
    let entities = s.saved_entity_list(chunks).await?;
    let mut by_tag: BTreeMap<&str, Vec<String>> = tags.iter().map(|t| (*t, Vec::new())).collect();
    for entity in &entities {
        let tag = tag_of(entity);
        if let Some(lines) = by_tag.get_mut(tag.as_str()) {
            lines.push(snap_text(entity, &tag));
        }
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

/// Steps `n` single ticks labelled `<prefix> t=<k>` (`k` from `from`), taking a [`snapshot`]
/// of `tags` after each step in `snaps` (every step when `snaps` is empty).
async fn steps(
    s: &mut TickScript<'_>,
    prefix: &str,
    from: u32,
    n: u32,
    snaps: &[u32],
    chunks: &[ChunkPos],
    tags: &[&str],
) -> Result<()> {
    for k in from..from + n {
        let label = format!("{prefix} t={k}");
        s.step(&label).await?;
        if !tags.is_empty() && (snaps.is_empty() || snaps.contains(&k)) {
            snapshot(s, &label, chunks, tags).await?;
        }
    }
    Ok(())
}

/// A line transformation applied to every rendered line before the event lines are taken:
/// `None` drops the line.
type LineMap = dyn Fn(&str) -> Option<String>;

/// The script's report: each line through `map`, then the event lines
/// ([`projectile_event_lines`]), wind bursts' block counts blurred and block changes put in
/// chunk order ([`chunk_ordered`]); every player quits.
async fn finish(s: TickScript<'_>, map: &LineMap) -> Result<Report> {
    let report = s.report_with(|lines| {
        let mapped: Vec<String> = lines
            .iter()
            .filter_map(|l| map(l))
            .map(|l| blur_wind_blocks(&l))
            .collect();
        chunk_ordered(projectile_event_lines(&mapped))
    });
    s.finish().await?;
    Ok(report)
}

/// A wind burst's `explode` line with its block count replaced by `~`: the blocks a TRIGGER
/// explosion reaches come from rays of random length (compared through the block changes).
fn blur_wind_blocks(line: &str) -> String {
    if !(line.starts_with("explode ") && line.contains("wind_burst")) {
        return line.to_owned();
    }
    let Some(i) = line.find(" blocks ") else {
        return line.to_owned();
    };
    let rest = &line[i + " blocks ".len()..];
    let end = rest.find(' ').unwrap_or(rest.len());
    format!("{} blocks ~{}", &line[..i], &rest[end..])
}

/// The chunk of a block line (`block_update`, `section_update`, `block_entity`): its first
/// position's.
fn block_line_chunk(line: &str) -> Option<(i32, i32)> {
    let kind = ["block_update ", "section_update ", "block_entity "]
        .iter()
        .any(|p| line.starts_with(p));
    if !kind {
        return None;
    }
    let open = line.find('(')?;
    let close = open + line[open..].find(')')?;
    let numbers: Vec<i32> = line[open + 1..close]
        .split(", ")
        .filter_map(|n| n.parse().ok())
        .collect();
    match numbers[..] {
        [x, _, z] => Some((x >> 4, z >> 4)),
        _ => None,
    }
}

/// `lines` with every run of consecutive block lines stably sorted by chunk. Paper broadcasts
/// each chunk's block changes and then its block entity data, chunk after chunk in hash order;
/// the renderer orders runs of block updates by chunk, and this extends the order over the
/// block entity lines between them, keeping the order inside each chunk.
fn chunk_ordered(mut lines: Vec<String>) -> Vec<String> {
    let mut start = 0;
    while start < lines.len() {
        if block_line_chunk(&lines[start]).is_none() {
            start += 1;
            continue;
        }
        let end = lines[start..]
            .iter()
            .position(|l| block_line_chunk(l).is_none())
            .map_or(lines.len(), |n| start + n);
        lines[start..end].sort_by_key(|l| block_line_chunk(l));
        start = end;
    }
    lines
}

/// Keeps every line (a [`LineMap`] that changes nothing).
#[allow(clippy::unnecessary_wraps, reason = "the shape of a LineMap")]
fn every_line(line: &str) -> Option<String> {
    Some(line.to_owned())
}

/// The numbers of the spawn labels (`E12` → 12) a line mentions.
fn labels_in(line: &str) -> Vec<u32> {
    line.split(|c: char| !c.is_ascii_alphanumeric())
        .filter_map(|word| word.strip_prefix('E')?.parse().ok())
        .collect()
}

/// `line` without the entities spawned after the first `summoned` (random spawns: an egg's
/// chick, a bottle's orbs): a removal keeps its other labels, any other line naming one goes;
/// anything about a chicken goes too.
fn only_summoned(line: &str, summoned: u32) -> Option<String> {
    if line.contains("chicken") {
        return None;
    }
    if let Some(list) = line
        .strip_prefix("remove [")
        .and_then(|rest| rest.strip_suffix(']'))
    {
        let kept: Vec<&str> = list
            .split(", ")
            .filter(|label| labels_in(label).iter().all(|n| *n <= summoned))
            .collect();
        return (!kept.is_empty()).then(|| format!("remove [{}]", kept.join(", ")));
    }
    labels_in(line)
        .iter()
        .all(|n| *n <= summoned)
        .then(|| line.to_owned())
}

/// The lines of player `name` in every record whose label starts with `prefix`, rendered
/// in full (tracker lines included).
fn full_lines(s: &TickScript<'_>, prefix: &str, name: &str) -> Vec<String> {
    s.records()
        .iter()
        .filter(|r| r.label.starts_with(prefix))
        .filter_map(|r| r.player(name))
        .flat_map(|p| p.early.iter().chain(&p.lines).cloned())
        .collect()
}

/// Puts `<label>` with the lines of `name` (records labelled `prefix…`) that start with
/// `start`, joined (`-` when none).
fn put_lines(s: &mut TickScript<'_>, label: &str, prefix: &str, name: &str, start: &str) {
    let lines: Vec<String> = full_lines(s, prefix, name)
        .into_iter()
        .filter(|l| l.starts_with(start))
        .collect();
    let value = if lines.is_empty() {
        "-".to_owned()
    } else {
        lines.join(" | ")
    };
    s.put(label.to_owned(), value);
}

/// Every packet `name` received since it joined, rendered like the records (entities named
/// by the script's labels). Tracker updates come on the wall clock, also while the script reads
/// a snapshot between two records, so values a case follows over time are read from here.
fn trace_lines(s: &TickScript<'_>, name: &str) -> Vec<String> {
    let Some(player) = s.players().iter().find(|p| p.name == name) else {
        return Vec::new();
    };
    render_full(
        &player.session.trace().packets,
        s.options(),
        s.extras(),
        s.entities(),
        &mut s.labels().clone(),
    )
}

/// The values of synched data index `index` in the `entity_data <who>` lines `name` received
/// since it joined ([`trace_lines`]), in order (`12=1` → `1`).
fn put_data_values(s: &mut TickScript<'_>, label: &str, name: &str, who: &str, index: u32) {
    let head = format!("entity_data {who} [");
    let key = format!("{index}=");
    let values: Vec<String> = trace_lines(s, name)
        .iter()
        .filter_map(|l| l.strip_prefix(&head)?.strip_suffix(']').map(str::to_owned))
        .flat_map(|list| {
            list.split(", ")
                .filter_map(|item| item.strip_prefix(&key).map(str::to_owned))
                .collect::<Vec<_>>()
        })
        .collect();
    let value = if values.is_empty() {
        "-".to_owned()
    } else {
        values.join(", ")
    };
    s.put(label.to_owned(), value);
}

/// Puts `saved <name>` with the saved state of each of `positions`.
async fn saved_rows(s: &mut TickScript<'_>, positions: &[(&str, BlockPos)]) -> Result<()> {
    let list: Vec<BlockPos> = positions.iter().map(|(_, pos)| *pos).collect();
    let states = s.saved_states(&list).await?;
    for (name, pos) in positions {
        let state = states.get(pos).cloned().unwrap_or_default();
        s.put(format!("saved {name}"), state);
    }
    Ok(())
}

// =============================================================================================
// projectiles_ballistics (cases 1-3)
// =============================================================================================

/// One projectile of a lane: tag, entity type, start and extra NBT.
struct Lane {
    tag: &'static str,
    entity: &'static str,
    at: [f64; 3],
    nbt: String,
}

fn ballistics(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(ballistics_script(server))
}

/// The lanes of the ballistics case: z = 0.5, 2.5, … in open air (x from -19.5), two water
/// lanes through 5-deep pools at z = 27.5 and 30.5.
fn ballistic_lanes() -> Vec<Lane> {
    let z = |i: u32| f64::from(2 * i) + 0.5;
    let air = motion([1.0, 0.5, 0.0]);
    let arrow = format!("{air},crit:0b,pickup:0b");
    let firework = stack("firework_rocket", 1, "");
    vec![
        Lane {
            tag: "arrow",
            entity: "arrow",
            at: [-19.5, -55.0, z(0)],
            nbt: arrow.clone(),
        },
        Lane {
            tag: "spectral_arrow",
            entity: "spectral_arrow",
            at: [-19.5, -55.0, z(1)],
            nbt: arrow,
        },
        Lane {
            tag: "trident",
            entity: "trident",
            at: [-19.5, -55.0, z(2)],
            nbt: format!("{air},pickup:0b"),
        },
        Lane {
            tag: "snowball",
            entity: "snowball",
            at: [-19.5, -58.0, z(3)],
            nbt: air.clone(),
        },
        Lane {
            tag: "egg",
            entity: "egg",
            at: [-19.5, -58.0, z(4)],
            nbt: air.clone(),
        },
        Lane {
            tag: "ender_pearl",
            entity: "ender_pearl",
            at: [-19.5, -58.0, z(5)],
            nbt: air.clone(),
        },
        Lane {
            tag: "splash_potion",
            entity: "splash_potion",
            at: [-19.5, -58.0, z(6)],
            nbt: format!("{air},Item:{}", stack("splash_potion", 1, &potion("water"))),
        },
        Lane {
            tag: "lingering_potion",
            entity: "lingering_potion",
            at: [-19.5, -58.0, z(7)],
            nbt: format!(
                "{air},Item:{}",
                stack("lingering_potion", 1, &potion("water"))
            ),
        },
        Lane {
            tag: "experience_bottle",
            entity: "experience_bottle",
            at: [-19.5, -58.0, z(8)],
            nbt: air,
        },
        Lane {
            tag: "small_fireball",
            entity: "small_fireball",
            at: [-19.5, -50.0, z(9)],
            nbt: format!("{},acceleration_power:0.05d", motion([0.1, 0.0, 0.0])),
        },
        Lane {
            tag: "fireball",
            entity: "fireball",
            at: [-19.5, -50.0, z(10)],
            nbt: format!(
                "{},acceleration_power:0.05d,ExplosionPower:1b",
                motion([0.1, 0.0, 0.0])
            ),
        },
        Lane {
            tag: "wind_charge",
            entity: "wind_charge",
            at: [-19.5, -50.0, z(11)],
            nbt: motion([0.5, 0.0, 0.0]),
        },
        Lane {
            tag: "firework",
            entity: "firework_rocket",
            at: [-19.5, -59.0, z(12)],
            nbt: format!(
                "{},LifeTime:30,FireworksItem:{firework}",
                motion([0.05, 0.1, 0.0])
            ),
        },
        Lane {
            tag: "arrow_water",
            entity: "arrow",
            at: [-19.5, -59.5, 27.5],
            nbt: format!("{},crit:0b,pickup:0b", motion([1.0, 0.0, 0.0])),
        },
        Lane {
            tag: "snowball_water",
            entity: "snowball",
            at: [-19.5, -59.5, 30.5],
            nbt: motion([1.0, 0.0, 0.0]),
        },
    ]
}

async fn ballistics_script(server: &TickServer) -> Result<Report> {
    let mut s = start(
        server,
        &[("Alpha", "creative", "-12.5 -60 15.5 0 0")],
        EntityRender::PROJECTILES,
    )
    .await?;
    // Two pools for the water lanes, 5 deep, open above, walled in stone.
    build(
        &mut s,
        &[
            "gamerule mob_griefing false".to_owned(),
            fill(p(-21, -63, 26), p(1, -58, 31), "stone"),
            fill(p(-20, -62, 27), p(0, -58, 27), "water"),
            fill(p(-20, -62, 30), p(0, -58, 30), "water"),
        ],
    )
    .await?;
    let lanes = ballistic_lanes();
    for lane in &lanes {
        summon(&mut s, lane.tag, lane.entity, lane.at, &lane.nbt).await?;
    }
    let summoned = s.labels().spawn_count();
    s.put(
        "check: every lane spawned in view",
        (summoned == 15).to_string(),
    );
    let chunks = chunks_between(p(-32, -60, -16), p(63, -60, 47));
    let tags: Vec<&str> = lanes.iter().map(|lane| lane.tag).collect();
    steps(&mut s, "flight", 1, 20, &[], &chunks, &tags).await?;
    // The wind charge accelerates by 0.1 a tick: gone before it leaves the ticking chunks.
    act(&mut s, "kill the wind charge", "kill @e[tag=wind_charge]").await?;
    steps(&mut s, "flight", 21, 25, &[], &chunks, &tags).await?;
    finish(s, &move |line| only_summoned(line, summoned)).await
}

/// Ballistics: every projectile family in open air and through water (see the module
/// documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn projectiles_ballistics() {
    differential("projectiles_ballistics", &TickSetup::default(), ballistics);
}

// =============================================================================================
// projectiles_players (cases 4-6, Loyalty)
// =============================================================================================

fn players(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(players_script(server))
}

async fn players_script(server: &TickServer) -> Result<Report> {
    let mut s = start(
        server,
        &[
            ("Alpha", "creative", "15.5 -60 -5.5 0 0"),
            ("Bravo", "creative", "10.5 -60 0.5 90 0"),
            ("Charlie", "survival", "20.5 -60 0.5 90 0"),
            ("Delta", "survival", "30.5 -60 0.5 90 0"),
            ("Echo", "survival", "0.5 -60 10.5 0 0"),
            ("Foxtrot", "creative", "8.5 -60 10.5 0 0"),
        ],
        EntityRender::PROJECTILES,
    )
    .await?;
    s.wait(Duration::from_millis(500)).await?;
    let alpha = owner_snbt("Alpha");
    let chunks = chunks_between(p(-16, -60, -16), p(47, -60, 31));

    // Case 4-5: straight arrows (no gravity) at creative Bravo (the bounce), at survival
    // Charlie owned by Alpha (game event 6 to Alpha) and at survival Delta without an owner.
    let straight = format!("{},NoGravity:1b,crit:0b", motion([1.0, 0.0, 0.0]));
    summon(
        &mut s,
        "bounce",
        "arrow",
        [8.0, -59.0, 0.5],
        &format!("{straight},pickup:1b,Owner:{alpha}"),
    )
    .await?;
    summon(
        &mut s,
        "owned",
        "arrow",
        [18.0, -59.0, 0.5],
        &format!("{straight},pickup:1b,Owner:{alpha}"),
    )
    .await?;
    summon(
        &mut s,
        "ownerless",
        "arrow",
        [28.0, -59.0, 0.5],
        &format!("{straight},pickup:0b"),
    )
    .await?;
    let hit_tags = ["bounce", "owned", "ownerless"];
    steps(&mut s, "hits", 1, 10, &[], &chunks, &hit_tags).await?;
    for victim in ["Charlie", "Delta"] {
        put_lines(
            &mut s,
            &format!("knockback of {victim} seen by itself"),
            "hits",
            victim,
            &format!("motion @{victim}"),
        );
        put_lines(
            &mut s,
            &format!("knockback of {victim} seen by Alpha"),
            "hits",
            "Alpha",
            &format!("motion @{victim}"),
        );
    }

    // Case 6: arrows dropped beside survival Echo (allowed: taken once the shake is over;
    // creative only: never) and creative Foxtrot (creative only: taken; disallowed: never).
    let down = format!("{},crit:0b", motion([0.0, -0.5, 0.0]));
    for (tag, x, pickup) in [
        ("echo_allowed", 1.6, 1),
        ("echo_creative_only", -0.6, 2),
        ("foxtrot_creative_only", 9.6, 2),
        ("foxtrot_disallowed", 7.4, 0),
    ] {
        summon(
            &mut s,
            tag,
            "arrow",
            [x, -58.0, 10.5],
            &format!("{down},pickup:{pickup}b"),
        )
        .await?;
    }
    let pickup_tags = [
        "echo_allowed",
        "echo_creative_only",
        "foxtrot_creative_only",
        "foxtrot_disallowed",
    ];
    steps(&mut s, "pickup", 1, 14, &[], &chunks, &pickup_tags).await?;

    // Loyalty: a summoned Loyalty III trident owned by Alpha lands 3 blocks away, returns and
    // is taken by Alpha.
    let loyal = stack(
        "trident",
        1,
        "\"minecraft:enchantments\":{\"minecraft:loyalty\":3}",
    );
    summon(
        &mut s,
        "loyal",
        "trident",
        [15.5, -58.0, -2.5],
        &format!(
            "{},pickup:1b,Owner:{alpha},item:{loyal}",
            motion([0.0, -0.5, 0.0])
        ),
    )
    .await?;
    steps(&mut s, "loyalty", 1, 11, &[], &chunks, &["loyal"]).await?;
    // One exact position mid-return (the snapshots round to 8 decimals).
    let exact: Vec<String> = s
        .saved_entity_list(&chunks)
        .await?
        .iter()
        .filter(|e| tag_of(e) == "loyal")
        .map(|e| entity_text(e, &["Pos", "Motion"]))
        .collect();
    s.put("exact loyal loyalty t=11", exact.join(" | "));
    steps(&mut s, "loyalty", 12, 9, &[], &chunks, &["loyal"]).await?;

    // The stuck-arrow count (living index 12) decays on the wall clock: one arrow lasts
    // 20 × (30 − 1) player ticks.
    let marks = s.begin();
    s.wait(Duration::from_secs(33)).await?;
    s.end("arrow count decay", &marks).await?;
    for victim in ["Charlie", "Delta"] {
        put_data_values(
            &mut s,
            &format!("stuck arrows of {victim} seen by Alpha"),
            "Alpha",
            &format!("@{victim}"),
            12,
        );
    }
    finish(s, &every_line).await
}

/// Arrows at players, pickups, Loyalty and the stuck-arrow count (see the module
/// documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn projectiles_players() {
    differential("projectiles_players", &TickSetup::default(), players);
}

// =============================================================================================
// projectiles_arrow_life (cases 7-8)
// =============================================================================================

fn arrow_life(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(arrow_life_script(server))
}

async fn arrow_life_script(server: &TickServer) -> Result<Report> {
    let mut s = start(
        server,
        &[("Alpha", "creative", "0.5 -60 0.5 0 0")],
        EntityRender::PROJECTILES,
    )
    .await?;
    build(
        &mut s,
        &[set(p(6, -60, 0), "stone"), set(p(6, -59, 0), "stone")],
    )
    .await?;
    let down = format!("{},crit:0b,pickup:0b", motion([0.0, -0.5, 0.0]));
    summon(
        &mut s,
        "despawn",
        "arrow",
        [3.5, -59.0, 0.5],
        &format!("{down},life:1190s"),
    )
    .await?;
    summon(
        &mut s,
        "floating",
        "arrow",
        [3.5, -55.0, -3.5],
        &format!("{},NoGravity:1b,crit:0b,pickup:0b", motion([0.0, 0.0, 0.0])),
    )
    .await?;
    summon(&mut s, "fallout", "arrow", [6.5, -57.0, 0.5], &down).await?;
    let chunks = chunks_between(p(-16, -60, -16), p(15, -60, 15));
    let tags = ["despawn", "floating", "fallout"];
    steps(&mut s, "life", 1, 5, &[], &chunks, &tags).await?;
    act(
        &mut s,
        "the block under the fallout arrow goes",
        &set(p(6, -59, 0), "air"),
    )
    .await?;
    steps(&mut s, "life", 6, 15, &[], &chunks, &tags).await?;
    s.run_ticks("life to 197", 177).await?;
    snapshot(&mut s, "life t=197", &chunks, &tags).await?;
    steps(&mut s, "life", 198, 6, &[], &chunks, &tags).await?;
    s.run_ticks("life to 250", 47).await?;
    snapshot(&mut s, "life t=250", &chunks, &tags).await?;
    finish(s, &every_line).await
}

/// Arrow life: the despawn at 1200, flying arrows after 200 ticks, falling out (see the
/// module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn projectiles_arrow_life() {
    differential("projectiles_arrow_life", &TickSetup::default(), arrow_life);
}

// =============================================================================================
// projectiles_blocks (cases 9-13)
// =============================================================================================

fn blocks(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(blocks_script(server))
}

/// The points (y fraction, z fraction) of the west faces of the targets at (10, -59, 2i) that
/// the straight arrows hit (X1 S8).
const TARGET_POINTS: [(f64, f64); 9] = [
    (0.5, 0.5),
    (0.5, 0.75),
    (0.5, 0.95),
    (0.3, 0.5),
    (0.3, 0.75),
    (0.3, 0.95),
    (0.1, 0.5),
    (0.1, 0.75),
    (0.02, 0.98),
];

async fn blocks_script(server: &TickServer) -> Result<Report> {
    // Alpha hears the targets and buttons (z 0..24), Bravo the burning arrows, chorus
    // flowers, pots and dripstone (z -26..-35); each group is out of the other's earshot.
    let mut s = start(
        server,
        &[
            ("Alpha", "creative", "4.5 -60 12.5 0 0"),
            ("Bravo", "creative", "0.5 -60 -30.5 0 0"),
        ],
        EntityRender::PROJECTILES_NO_MOTION,
    )
    .await?;
    let mut scene: Vec<String> = Vec::new();
    for i in 0..9 {
        scene.push(set(p(10, -59, 2 * i), "target"));
    }
    scene.extend([
        set(p(10, -59, 18), "target"),
        set(p(10, -59, 20), "target"),
        // Buttons on the west faces of stone blocks: arrows pass them and stick in the stone.
        set(p(11, -59, 22), "stone"),
        set(p(10, -59, 22), "oak_button[face=wall,facing=west]"),
        set(p(11, -59, 24), "stone"),
        set(p(10, -59, 24), "stone_button[face=wall,facing=west]"),
        // Burning arrows fall onto these.
        set(p(-2, -60, -26), "campfire[lit=false]"),
        set(p(0, -60, -26), "candle[candles=1,lit=false]"),
        set(p(2, -60, -26), "tnt"),
        // Chorus flowers (on end stone) and decorated pots, rule on (z -29) and off (z -32).
        set(p(-2, -61, -29), "end_stone"),
        set(p(-2, -60, -29), "chorus_flower"),
        set(p(0, -60, -29), "decorated_pot"),
        set(p(-2, -61, -32), "end_stone"),
        set(p(-2, -60, -32), "chorus_flower"),
        set(p(0, -60, -32), "decorated_pot"),
        // Pointed dripstone tips for the tridents.
        set(
            p(-2, -60, -35),
            "pointed_dripstone[vertical_direction=up,thickness=tip]",
        ),
        set(
            p(0, -60, -35),
            "pointed_dripstone[vertical_direction=up,thickness=tip]",
        ),
    ]);
    build(&mut s, &scene).await?;
    let straight = format!("{},NoGravity:1b,crit:0b,pickup:0b", motion([1.0, 0.0, 0.0]));
    let mut tags: Vec<String> = Vec::new();
    for (i, (fy, fz)) in TARGET_POINTS.iter().enumerate() {
        let z = f64::from(u32::try_from(i).unwrap() * 2);
        let tag = format!("target_{i}");
        summon(&mut s, &tag, "arrow", [8.6, -59.0 + fy, z + fz], &straight).await?;
        tags.push(tag);
    }
    summon(
        &mut s,
        "target_snowball",
        "snowball",
        [8.6, -58.5, 18.5],
        &format!("{},NoGravity:1b", motion([1.0, 0.0, 0.0])),
    )
    .await?;
    // The second arrow, 5 blocks behind the first, hits the same target 5 ticks later.
    summon(
        &mut s,
        "target_first",
        "arrow",
        [8.6, -58.5, 20.5],
        &straight,
    )
    .await?;
    summon(
        &mut s,
        "target_second",
        "arrow",
        [3.6, -58.2, 20.2],
        &straight,
    )
    .await?;
    summon(&mut s, "oak_button", "arrow", [8.6, -58.5, 22.5], &straight).await?;
    summon(
        &mut s,
        "stone_button",
        "arrow",
        [8.6, -58.5, 24.5],
        &straight,
    )
    .await?;
    let falling = |extra: &str| format!("{},crit:0b,pickup:0b{extra}", motion([0.0, -1.0, 0.0]));
    for (tag, x) in [
        ("burning_campfire", -1.5),
        ("burning_candle", 0.5),
        ("burning_tnt", 2.5),
    ] {
        summon(
            &mut s,
            tag,
            "arrow",
            [x, -57.5, -25.5],
            &falling(",Fire:2000s"),
        )
        .await?;
    }
    for (tag, x) in [("chorus_on", -1.5), ("pot_on", 0.5)] {
        summon(&mut s, tag, "arrow", [x, -57.5, -28.5], &falling("")).await?;
    }
    summon(
        &mut s,
        "trident_fast",
        "trident",
        [-1.5, -59.0, -34.5],
        &format!("{},pickup:0b", motion([0.0, -0.7, 0.0])),
    )
    .await?;
    summon(
        &mut s,
        "trident_slow",
        "trident",
        [0.5, -59.0, -34.5],
        &format!("{},pickup:0b", motion([0.0, -0.5, 0.0])),
    )
    .await?;
    let chunks = chunks_between(p(-16, -60, -48), p(15, -60, 31));
    let snap_tags = [
        "burning_campfire",
        "burning_candle",
        "burning_tnt",
        "oak_button",
        "stone_button",
        "trident_fast",
        "trident_slow",
    ];
    let snaps = [1, 2, 3, 6, 40];
    steps(&mut s, "blocks", 1, 5, &snaps, &chunks, &snap_tags).await?;
    // The primed TNT (fuse 80, random push) goes before it explodes.
    act(&mut s, "kill the primed tnt", "kill @e[type=minecraft:tnt]").await?;
    steps(&mut s, "blocks", 6, 35, &snaps, &chunks, &snap_tags).await?;
    // The wooden button stays pressed while its arrow is there, and lets go at the check
    // after the arrow is gone.
    act(&mut s, "kill the button's arrow", "kill @e[tag=oak_button]").await?;
    steps(&mut s, "blocks", 41, 35, &[], &chunks, &[]).await?;
    act(
        &mut s,
        "projectiles may not break blocks",
        "gamerule projectiles_can_break_blocks false",
    )
    .await?;
    for (tag, x) in [("chorus_off", -1.5), ("pot_off", 0.5)] {
        summon(&mut s, tag, "arrow", [x, -57.5, -31.5], &falling("")).await?;
    }
    steps(
        &mut s,
        "rule off",
        1,
        6,
        &[3],
        &chunks,
        &["chorus_off", "pot_off"],
    )
    .await?;
    saved_rows(
        &mut s,
        &[
            ("oak button", p(10, -59, 22)),
            ("stone button", p(10, -59, 24)),
            ("campfire", p(-2, -60, -26)),
            ("candle", p(0, -60, -26)),
            ("tnt", p(2, -60, -26)),
            ("chorus on", p(-2, -60, -29)),
            ("pot on", p(0, -60, -29)),
            ("chorus off", p(-2, -60, -32)),
            ("pot off", p(0, -60, -32)),
            ("dripstone fast", p(-2, -60, -35)),
            ("dripstone slow", p(0, -60, -35)),
        ],
    )
    .await?;
    finish(s, &every_line).await
}

/// Block reactions: targets, buttons, burning arrows, breakable blocks, dripstone (see the
/// module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn projectiles_blocks() {
    differential("projectiles_blocks", &TickSetup::default(), blocks);
}

// =============================================================================================
// projectiles_dispensers (case 14)
// =============================================================================================

fn dispensers(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(dispensers_script(server))
}

/// The 13 dispensable projectile items: name, the stack loaded and the entity type it shoots.
fn dispenser_loads() -> Vec<(&'static str, String, &'static str)> {
    vec![
        ("arrow", stack("arrow", 2, ""), "arrow"),
        (
            "tipped_arrow",
            stack("tipped_arrow", 2, &potion("poison")),
            "arrow",
        ),
        (
            "spectral_arrow",
            stack("spectral_arrow", 2, ""),
            "spectral_arrow",
        ),
        ("egg", stack("egg", 2, ""), "egg"),
        ("blue_egg", stack("blue_egg", 2, ""), "egg"),
        ("brown_egg", stack("brown_egg", 2, ""), "egg"),
        ("snowball", stack("snowball", 2, ""), "snowball"),
        (
            "experience_bottle",
            stack("experience_bottle", 2, ""),
            "experience_bottle",
        ),
        (
            "splash_potion",
            stack("splash_potion", 1, &potion("water")),
            "splash_potion",
        ),
        (
            "lingering_potion",
            stack("lingering_potion", 1, &potion("water")),
            "lingering_potion",
        ),
        (
            "firework_rocket",
            stack(
                "firework_rocket",
                2,
                "\"minecraft:fireworks\":{flight_duration:1}",
            ),
            "firework_rocket",
        ),
        ("fire_charge", stack("fire_charge", 2, ""), "small_fireball"),
        ("wind_charge", stack("wind_charge", 2, ""), "wind_charge"),
    ]
}

async fn dispensers_script(server: &TickServer) -> Result<Report> {
    let mut s = start(
        server,
        &[("Alpha", "creative", "-4.5 -60 12.5 0 0")],
        EntityRender::PROJECTILES_NO_MOTION,
    )
    .await?;
    let loads = dispenser_loads();
    let place = |i: usize| p(0, -60, 2 * i32::try_from(i).unwrap());
    let mut scene = Vec::new();
    for (i, (_, load, _)) in loads.iter().enumerate() {
        let flat = &load[1..load.len() - 1];
        scene.push(format!(
            "setblock {} minecraft:dispenser[facing=east]{{Items:[{{Slot:0b,{flat}}}]}}",
            at(place(i))
        ));
    }
    build(&mut s, &scene).await?;
    let chunks = chunks_between(p(-16, -60, -16), p(31, -60, 31));
    for (i, (name, _, kind)) in loads.iter().enumerate() {
        let pos = place(i);
        act(
            &mut s,
            &format!("power the {name} dispenser"),
            &set(p(pos.x - 1, pos.y, pos.z), "redstone_block"),
        )
        .await?;
        s.steps(&format!("{name} dispenser"), 4).await?;
        // The spread is random: the shot goes east at a plausible speed.
        let entities = s.saved_entity_list(&chunks).await?;
        let id = format!("minecraft:{kind}");
        let shots: Vec<String> = entities
            .iter()
            .filter(|e| e.string("id") == Some(id.as_str()))
            .map(|e| {
                let v = e.numbers("Motion").unwrap_or_default();
                let speed = v.iter().map(|c| c * c).sum::<f64>().sqrt();
                let east = v.first().is_some_and(|x| *x > 0.0);
                (east && (0.3..2.5).contains(&speed)).to_string()
            })
            .collect();
        s.put(
            format!("check: one {name} shot east at a plausible speed"),
            (shots == ["true"]).to_string(),
        );
        act(
            &mut s,
            &format!("kill the {name} shot"),
            "kill @e[type=!minecraft:player]",
        )
        .await?;
    }
    // What stays in each dispenser.
    let positions: Vec<BlockPos> = (0..loads.len()).map(place).collect();
    let records = s
        .saved(&chunks_between(
            positions[0],
            positions[positions.len() - 1],
        ))
        .await?;
    for (i, (name, _, _)) in loads.iter().enumerate() {
        let left: Vec<String> = saved_block_entity(&records, place(i))
            .and_then(|be| be.list("Items"))
            .unwrap_or_default()
            .iter()
            .filter_map(plank_nbt::Tag::as_compound)
            .map(|item| {
                format!(
                    "{} {}",
                    item.get("count")
                        .and_then(plank_nbt::Tag::as_i64)
                        .unwrap_or(1),
                    item.string("id").unwrap_or("?")
                )
            })
            .collect();
        s.put(format!("left in the {name} dispenser"), left.join(", "));
    }
    finish(s, &launch_blurred).await
}

/// A dispensed firework's launch sound with its position replaced by `~`: it plays where the
/// rocket is after its first move, which the random spread decides.
#[allow(clippy::unnecessary_wraps, reason = "the shape of a LineMap")]
fn launch_blurred(line: &str) -> Option<String> {
    if let Some(rest) = line.strip_prefix("sound entity.firework_rocket.launch ")
        && let (Some(open), Some(close)) = (rest.find(" at ("), rest.find(')'))
    {
        return Some(format!(
            "sound entity.firework_rocket.launch {} at ~{}",
            &rest[..open],
            &rest[close + 1..]
        ));
    }
    Some(line.to_owned())
}

/// Dispensers: the 13 projectile items (see the module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn projectiles_dispensers() {
    differential("projectiles_dispensers", &TickSetup::default(), dispensers);
}

// =============================================================================================
// projectiles_wind_and_fireworks (cases 18-19)
// =============================================================================================

fn wind_and_fireworks(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(wind_and_fireworks_script(server))
}

/// The wind charge lanes (X1 S7): name and the blocks at (3i, -60, 0).
fn wind_lanes() -> Vec<(&'static str, Vec<(i32, &'static str)>)> {
    vec![
        (
            "door",
            vec![
                (0, "oak_door[half=lower,facing=north]"),
                (1, "oak_door[half=upper,facing=north]"),
            ],
        ),
        (
            "trapdoor",
            vec![(0, "oak_trapdoor[half=bottom,facing=north]")],
        ),
        ("gate", vec![(0, "oak_fence_gate[facing=north]")]),
        (
            "stone_button",
            vec![(0, "stone_button[face=floor,facing=north]")],
        ),
        (
            "oak_button",
            vec![(0, "oak_button[face=floor,facing=north]")],
        ),
        ("lever", vec![(0, "lever[face=floor,facing=north]")]),
        ("bell", vec![(0, "bell[attachment=floor,facing=north]")]),
        ("candle", vec![(0, "candle[lit=true,candles=1]")]),
        ("copper_bulb", vec![(0, "copper_bulb")]),
        (
            "iron_door",
            vec![
                (0, "iron_door[half=lower,facing=north]"),
                (1, "iron_door[half=upper,facing=north]"),
            ],
        ),
    ]
}

async fn wind_and_fireworks_script(server: &TickServer) -> Result<Report> {
    let mut s = start(
        server,
        &[
            ("Alpha", "creative", "13.5 -60 -6.5 0 0"),
            // Survival players east of the rockets at (0.5, -60, 20.5): 1.5, 3, 4 and 5.5
            // blocks; Echo behind a stone wall.
            ("Bravo", "survival", "2.0 -60 20.5 90 0"),
            ("Charlie", "survival", "3.5 -60 20.5 90 0"),
            ("Delta", "survival", "4.5 -60 20.5 90 0"),
            ("Echo", "survival", "2.0 -60 23.5 180 0"),
            ("Foxtrot", "survival", "6.0 -60 20.5 90 0"),
        ],
        EntityRender::PROJECTILES,
    )
    .await?;
    let lanes = wind_lanes();
    let mut scene = vec![
        "gamerule mob_griefing true".to_owned(),
        fill(p(-1, -60, 22), p(4, -57, 22), "stone"),
        // The cluster around (9, -60, 4) (design Q5).
        set(p(10, -60, 4), "lever[face=floor,facing=east]"),
        set(p(8, -60, 4), "stone_button[face=floor,facing=west]"),
        set(p(9, -60, 5), "oak_trapdoor[half=bottom,facing=south]"),
        set(p(9, -60, 3), "candle[lit=true,candles=2]"),
        set(p(10, -60, 5), "oak_fence_gate[facing=south]"),
    ];
    for (i, (_, blocks)) in lanes.iter().enumerate() {
        let x = 3 * i32::try_from(i).unwrap();
        for (dy, block) in blocks {
            scene.push(set(p(x, -60 + dy, 0), block));
        }
    }
    build(&mut s, &scene).await?;
    s.wait(Duration::from_millis(500)).await?;
    let down = motion([0.0, -0.5, 0.0]);
    for (i, (name, _)) in lanes.iter().enumerate() {
        let x = f64::from(3 * i32::try_from(i).unwrap()) + 0.5;
        summon(
            &mut s,
            &format!("wind_{name}"),
            "wind_charge",
            [x, -57.5, 0.5],
            &down,
        )
        .await?;
        s.steps(&format!("wind onto {name}"), 4).await?;
    }
    // Buttons let go 30 (wood) and 20 (stone) ticks after the press.
    s.steps("wind lanes after", 30).await?;
    summon(
        &mut s,
        "wind_cluster",
        "wind_charge",
        [9.5, -58.5, 4.5],
        &down,
    )
    .await?;
    s.steps("cluster", 4).await?;
    let mut lane_blocks: Vec<(String, BlockPos)> = Vec::new();
    for (i, (name, blocks)) in lanes.iter().enumerate() {
        let x = 3 * i32::try_from(i).unwrap();
        for (dy, _) in blocks {
            lane_blocks.push((format!("{name} y+{dy}"), p(x, -60 + dy, 0)));
        }
    }
    for (name, pos) in [
        ("cluster lever", p(10, -60, 4)),
        ("cluster stone button", p(8, -60, 4)),
        ("cluster trapdoor", p(9, -60, 5)),
        ("cluster candle", p(9, -60, 3)),
        ("cluster gate", p(10, -60, 5)),
    ] {
        lane_blocks.push((name.to_owned(), pos));
    }
    let named: Vec<(&str, BlockPos)> = lane_blocks
        .iter()
        .map(|(n, pos)| (n.as_str(), *pos))
        .collect();
    saved_rows(&mut s, &named).await?;

    // Case 19: rockets exploding at once (LifeTime 2) with one and three explosions.
    for (round, explosions) in [
        (1, "{shape:\"small_ball\",colors:[I;16711680]}"),
        (
            2,
            "{shape:\"small_ball\"},{shape:\"large_ball\"},{shape:\"star\"}",
        ),
    ] {
        let rocket = stack(
            "firework_rocket",
            1,
            &format!("\"minecraft:fireworks\":{{flight_duration:1,explosions:[{explosions}]}}"),
        );
        summon(
            &mut s,
            &format!("rocket_{round}"),
            "firework_rocket",
            [0.5, -60.0, 0.5 + 20.0],
            &format!(
                "{},LifeTime:2,FireworksItem:{rocket}",
                motion([0.0, 0.0, 0.0])
            ),
        )
        .await?;
        s.steps(&format!("rocket {round}"), 4).await?;
        // Invulnerability runs out on the wall clock; health back to full between rounds.
        s.wait(Duration::from_millis(1500)).await?;
        // Bravo, Charlie and Delta are within 5 blocks; Echo's wall stops the blast, Foxtrot
        // is out of reach (their rows are in the records).
        for victim in ["Bravo", "Charlie", "Delta"] {
            put_lines(
                &mut s,
                &format!("knockback rocket {round} of {victim}"),
                &format!("rocket {round}"),
                victim,
                &format!("motion @{victim}"),
            );
        }
        // Step sounds of players the blast moved (a row of their own, out of the records).
        let mut stepped: Vec<String> = ["Alpha", "Bravo", "Charlie", "Delta", "Echo", "Foxtrot"]
            .iter()
            .flat_map(|name| full_lines(&s, &format!("rocket {round}"), name))
            .filter(|l| l.starts_with(STEP_SOUND))
            .collect();
        stepped.sort();
        stepped.dedup();
        let value = if stepped.is_empty() {
            "-".to_owned()
        } else {
            stepped.join(" | ")
        };
        s.put(format!("step sounds rocket {round}"), value);
        build(
            &mut s,
            &["effect give @a minecraft:instant_health 1 10 true".to_owned()],
        )
        .await?;
        s.wait(Duration::from_millis(1200)).await?;
    }
    let mut report = finish(s, &|line: &str| {
        (!line.starts_with(STEP_SOUND)).then(|| line.to_owned())
    })
    .await?;
    // Q5: the cluster's block changes are compared, its sounds are not.
    for (label, value) in &mut report.rows {
        if label.starts_with("cluster ") {
            *value = value
                .split(" | ")
                .filter(|line| !line.starts_with("sound "))
                .collect::<Vec<_>>()
                .join(" | ");
        }
    }
    Ok(report)
}

/// A player's step sound on the flat world's grass.
const STEP_SOUND: &str = "sound block.grass.step ";

/// Wind charges at TRIGGER blocks and firework damage (see the module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn projectiles_wind_and_fireworks() {
    differential(
        "projectiles_wind_and_fireworks",
        &TickSetup::default(),
        wind_and_fireworks,
    );
}

// =============================================================================================
// projectiles_potions (case 20, the cloud)
// =============================================================================================

fn potions(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(potions_script(server))
}

async fn potions_script(server: &TickServer) -> Result<Report> {
    let mut s = start(
        server,
        &[
            ("Alpha", "creative", "-6.5 -60 0.5 -90 0"),
            ("Bravo", "survival", "0.5 -60 0.5 0 0"),
        ],
        EntityRender::PROJECTILES,
    )
    .await?;
    // Bravo stands in fire (fire resistance keeps its health out of the wall clock's way):
    // more fire, a lit campfire and lit candles around the impact (X1 S11). The fires' own
    // ticks come 30 ticks after they are set at the earliest, after this part.
    build(
        &mut s,
        &[
            "effect give Bravo minecraft:fire_resistance 1000 0 true".to_owned(),
            set(p(0, -60, 0), "fire"),
            set(p(2, -60, 0), "fire"),
            set(p(1, -60, 2), "fire"),
            set(p(3, -60, 1), "fire"),
            set(p(1, -60, -2), "campfire[lit=true]"),
            set(p(2, -60, 2), "candle[lit=true,candles=3]"),
        ],
    )
    .await?;
    s.wait(Duration::from_millis(1500)).await?;
    summon(
        &mut s,
        "splash",
        "splash_potion",
        [1.5, -58.5, 0.5],
        &format!(
            "{},Item:{}",
            motion([0.0, -0.5, 0.0]),
            stack("splash_potion", 1, &potion("water"))
        ),
    )
    .await?;
    s.steps("splash", 6).await?;
    s.wait(Duration::from_millis(800)).await?;
    put_data_values(&mut s, "Bravo's shared flags", "Alpha", "@Bravo", 0);
    saved_rows(
        &mut s,
        &[
            ("fire under Bravo", p(0, -60, 0)),
            ("fire east", p(2, -60, 0)),
            ("fire south", p(1, -60, 2)),
            ("fire far east", p(3, -60, 1)),
            ("campfire", p(1, -60, -2)),
            ("candles", p(2, -60, 2)),
        ],
    )
    .await?;

    // The cloud of a lingering strength potion at Bravo's feet.
    build(&mut s, &[fill(p(-3, -60, -3), p(4, -58, 4), "air")]).await?;
    s.wait(Duration::from_millis(600)).await?;
    summon(
        &mut s,
        "lingering",
        "lingering_potion",
        [1.5, -58.5, 0.5],
        &format!(
            "{},Item:{}",
            motion([0.0, -0.5, 0.0]),
            stack("lingering_potion", 1, &potion("strength"))
        ),
    )
    .await?;
    let chunks = chunks_between(p(-16, -60, -16), p(15, -60, 15));
    let snaps: Vec<u32> = (1..=45).filter(|k| k % 5 == 0 || *k <= 4).collect();
    steps(
        &mut s,
        "cloud",
        1,
        45,
        &snaps,
        &chunks,
        &["lingering", "untagged"],
    )
    .await?;
    s.run_ticks("cloud to 195", 150).await?;
    snapshot(&mut s, "cloud t=195", &chunks, &["untagged"]).await?;
    // Bravo's fire resistance is scaffolding: Paper resends it on the player's wall clock.
    finish(s, &|line: &str| {
        (!line.contains("fire_resistance")).then(|| line.to_owned())
    })
    .await
}

/// Splash water on a burning player and a lingering cloud (see the module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn projectiles_potions() {
    differential("projectiles_potions", &TickSetup::default(), potions);
}
