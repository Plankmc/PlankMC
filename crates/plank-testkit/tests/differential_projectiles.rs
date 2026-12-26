//! M10b W3 (`SQa`): summoned and dispensed projectiles on a throwaway Paper 26.3 and an in-process
//! Plank, both frozen and driven with `/tick step` (M10b design §3 W3 row `SQa`, §4; decisions
//! B2–B39; the cases of `projectiles.md` §7.2 1–14 and 18–20; spikes S1–S15 in
//! `reference/m10-research/spikes-m10b-x1.md`, whose Paper captures are
//! `tests/paper_m10b_projectiles.rs`). M10b W4 (`SQb`) adds the player-shot cases (bows,
//! crossbows, throws, tridents, wind charges and fireworks used by scripted players; case 15–17
//! and the thrown variants of 18–20), described after the list below.
//!
//! Comparison rules (M10 design D8 amended after its S1, M10b design §4): Paper's entity
//! trackers run on the wall clock while the game is frozen, so movement is never compared
//! packet by packet. Each step is compared by its **event lines**
//! ([`EventFilter::projectile_event_lines`]: spawn bundles with their data and `projectile_power`,
//! removals, pickups, explosions, entity events, sounds, level events, block changes, the hit
//! packets `damage_event`, `hurt_animation`, `set_health`, `game_event`, effects), positions
//! and motion by **saved snapshots** (`save-all flush`, then the entity chunks read back on
//! both servers; Plank's `tellraw` resolves no `nbt` component). Projectiles are summoned with
//! exact `Motion`, `crit:0b`, an explicit `pickup`, `Owner` absent or a scripted player's
//! UUID, `LifeTime` for fireworks and `acceleration_power` for hurting projectiles, so nothing
//! draws a random that matters; random sound pitches and seeds are hidden. Scripted players stand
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
//! Player-shot cases (W4, `SQb`). Players are never frozen: a draw runs in real time while the
//! level stays frozen, and the projectile waits for the next `/tick step`. Spreads are random,
//! so shots are compared by event lines with motions hidden (`PROJECTILES_NO_MOTION`), the draw
//! power, speed and direction of a shot as `check:` rows (ranges both servers must satisfy), and
//! throws are aimed at an obsidian wall whose distance puts the impact in the middle of a tick
//! on both servers ([`wall_start`]); impact positions, a cloud's spawn point and a hurt
//! animation's yaw (random spread) are blurred, and Paper's `/give` fake items, the end of an
//! item cooldown (wall clock) are left out. Items are given with `/give` (Plank has no `/item`).
//!
//! * [`projectiles_bows`] (case 15): draws of 0, 100, 400 and 1500 ms (no arrow at a release at
//!   once, the power grows, a full draw is a critical arrow at 3 blocks per tick along the
//!   look), a creative draw (pickup 2), Infinity with Power, Punch and Flame, the ammunition
//!   order (spectral arrows before arrows), a bow without arrows, a draw cancelled by a hotbar
//!   change and a bow on its last point.
//! * [`projectiles_crossbows`] (case 16): two players charging at once (the shared sound flags),
//!   shots, a partial charge, Quick Charge III, Multishot with Piercing II, a crossbow charged
//!   with a firework.
//! * [`projectiles_throws`] (case 17, 18, 20): a snowball, an ender pearl (teleport, 5 damage,
//!   the cooldown and a second use inside it), splash and lingering potions, a wind charge
//!   (cooldown 10); [`projectiles_egg`] and [`projectiles_bottle`] separately (their chicks and
//!   orbs are random and left out); [`projectiles_pearl_relog`]: a pearl in flight across its
//!   owner's relog (the pearl leaves with the owner and comes back as it was).
//! * [`projectiles_tridents`] (case 17 variants): released at once, thrown at a player,
//!   thrown down and picked up, Loyalty III, Riptide II on dry land and in water.
//! * [`projectiles_wind_impulse`] (case 18): a wind charge at the thrower's feet pushes it up.
//! * [`projectiles_fireworks_players`] (case 19): a rocket used on the floor, a gliding player
//!   with an elytra using a rocket and the elytra's wear.
//!
//! Deliberate differences are pinned in [`KNOWN_PROJECTILES`] (exact values) and
//! [`FIXES_PROJECTILES`] (narrow fixes) with the reason; a Plank bug found by the suite is pinned
//! there as "plank bug, reported" until a fix batch takes it.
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

use anyhow::{Context, Result, bail, ensure};
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_protocol::packets::play::{
    AddEntity, ClickType, ClientTickEnd, InteractionHand, MovePlayerPos, MovePlayerRot,
    PlayerActionKind, PlayerCommand, move_flags, player_command_action,
};
use plank_protocol::types::VarInt;
use plank_protocol::{State, decode_exact};
use plank_testkit::client::{Captured, Session};
use plank_testkit::combat_cases::{KnownCombat, Names, compare_combat, render_packet};
use plank_testkit::interaction::Click;
use plank_testkit::inventory_cases::{
    Expect, Known, Report, Row, clip, compare_subset, rows, side_by_side,
};
use plank_testkit::tick_cases::{
    EntityRender, EventFilter, Kind, OPERATOR_LEVEL, RenderOptions, TickScript, TickServer,
    TickSetup, entity_tags, entity_text, owner_snbt, render_full, saved_block_entity,
};
use plank_types::{BlockPos, ChunkPos};

// =============================================================================================
// Known differences
// =============================================================================================

/// Rows where Plank differs from Paper on purpose (or by a reported bug), per test
/// (`(test, pin)`); a pin must cover a row of its test.
const KNOWN_PROJECTILES: &[(&str, Known)] = &[(
    "projectiles_pearl_relog",
    Known {
        label: "Delta rejoins @Alpha",
        paper: Expect::Has(RELOG_SHAPE),
        plank: Expect::Has(RELOG_SHAPE),
        why: RELOG_NOISE,
    },
)];

/// What the rejoin shows Alpha on both servers, in this order: the owner's equipment (before
/// its add), the owner with its own data and equipment, then its pearl.
const RELOG_SHAPE: &str = "| bundle | add_entity E2 player at (1.1107531751182584, -60, 0.5) data 0 rot -90 0 head -90 | entity_data E2 [9=20f, 16=b127] | equipment E2 0=1 ender_pearl | bundle | bundle | add_entity E3 ender_pearl at (";

/// The pearl's spawn position (the throw's random spread, which the `check:` row of the same
/// script holds to the saved pearl) and the raw ids of entities Alpha has not seen yet differ
/// between two runs of the same server, so the row is compared by its shape.
const RELOG_NOISE: &str = "random: the pearl's position and raw entity ids differ from run to run";

/// Narrow fixes (`combat_cases::Fix`) for differences found in the other rows, each naming the
/// exact text that differs; everything else in those rows stays compared. See
/// [`KNOWN_PROJECTILES`].
const FIXES_PROJECTILES: &[KnownCombat] = &[];

/// The rows in which a hit player gets its health (known-differences: `Health before entity
/// data of a hit player`): Paper sends `set_health` before the synched health of the hit
/// players, Plank after it.
const HEALTH_AFTER_DATA: &[(&str, &[&str])] = &[
    ("projectiles_throws", &["pearl flight 3/5 @Alpha"]),
    ("projectiles_tridents", &["trident flight 3/4 @Bravo"]),
    (
        "projectiles_players",
        &["hits t=3 @Charlie", "hits t=3 @Delta"],
    ),
    (
        "projectiles_wind_and_fireworks",
        &[
            "rocket 1 3/4 @Bravo",
            "rocket 1 3/4 @Charlie",
            "rocket 1 3/4 @Delta",
            "rocket 2 3/4 @Bravo",
            "rocket 2 3/4 @Charlie",
            "rocket 2 3/4 @Delta",
        ],
    ),
];

/// Moves Plank's `set_health` line of a row back to where Paper has the same line, when only
/// synched values with a health (index 9) stand between, the row's own player's among them.
/// `false`: the two are not exchanged this way, and the pin is stale or something else changed.
fn exchange_health(label: &str, paper: &str, plank: &mut String) -> bool {
    let Some((_, player)) = label.rsplit_once(" @") else {
        return false;
    };
    let paper: Vec<&str> = paper.split(" | ").collect();
    let mut lines: Vec<&str> = plank.split(" | ").collect();
    let health = |l: &&str| l.starts_with("set_health ");
    let (Some(to), Some(from)) = (paper.iter().position(health), lines.iter().position(health))
    else {
        return false;
    };
    let own = format!("entity_data @{player} [9=");
    let between = lines.get(to..from).unwrap_or_default();
    if paper[to] != lines[from]
        || !between.iter().any(|l| l.starts_with(&own))
        || !between
            .iter()
            .all(|l| l.starts_with("entity_data @") && l.contains("[9="))
    {
        return false;
    }
    let line = lines.remove(from);
    lines.insert(to, line);
    *plank = lines.join(" | ");
    true
}

/// The rows of the experience bottle's flight.
const BOTTLE_FLIGHT: &str = "experience bottle flight ";

/// Takes the thrower's score lines (`entity_data @Alpha [18=…]`) out of the flight's rows and
/// adds, per player, whether each server sent one during the flight. Which step it arrives in
/// and its value are drawn: `ThrownExperienceBottle.onHit` draws the experience (3 to 11),
/// and the orbs it is split into move at random (`ExperienceOrb`'s constructor).
fn score_during_flight(rows: &mut Vec<Row>) {
    let mut sent: BTreeMap<String, [bool; 2]> = BTreeMap::new();
    for row in rows
        .iter_mut()
        .filter(|r| r.label.starts_with(BOTTLE_FLIGHT))
    {
        let player = row.label.rsplit_once(' ').map_or("", |(_, p)| p).to_owned();
        let seen = sent.entry(player).or_default();
        for (side, value) in [&mut row.paper, &mut row.plank].into_iter().enumerate() {
            let lines: Vec<&str> = value.split(" | ").collect();
            let kept: Vec<&str> = lines
                .iter()
                .copied()
                .filter(|l| {
                    !(l.starts_with("entity_data @Alpha [18=")
                        && l.ends_with(']')
                        && !l.contains(", "))
                })
                .collect();
            seen[side] |= kept.len() != lines.len();
            *value = if kept.is_empty() {
                "-".to_owned()
            } else {
                kept.join(" | ")
            };
        }
    }
    for (player, [paper, plank]) in sent {
        rows.push(Row::new(
            format!("{CHECK}score synced during the bottle's flight {player}"),
            paper.to_string(),
            plank.to_string(),
        ));
    }
}

/// The six players of [`players_script`].
const PLAYERS_SEEN: [&str; 6] = ["Alpha", "Bravo", "Charlie", "Delta", "Echo", "Foxtrot"];

/// The players whose stuck-arrow count ends after the hits.
const STUCK: [&str; 2] = ["Charlie", "Delta"];

/// The rows holding every value of a stuck-arrow count one viewer received, in order.
const STUCK_ROWS: &str = "stuck arrows of ";

/// Takes the end of a stuck-arrow count (`entity_data @Charlie [12=0]`) out of the steps'
/// rows: its step is the wall clock's, and it can fall between two recorded steps.
/// `LivingEntity.tick` counts `removeArrowTime` down in the player's own ticks, and players
/// tick while the game is frozen (`TickRateManager.isEntityFrozen`). A row of what came before
/// a step's `ticking_step` exists only when something did, so one that held nothing else is
/// absent like the other server's. What stays compared, per viewer and player, is the
/// [`STUCK_ROWS`] row of everything received: it must read one arrow, then none, on both
/// servers. Returns what does not.
fn arrow_count_end_at_any_step(rows: &mut [Row]) -> Vec<String> {
    let mut problems = Vec::new();
    let mut whole = 0;
    for row in rows.iter_mut() {
        if row.label.starts_with(STUCK_ROWS) {
            whole += 1;
            for (side, value) in [("Paper", &row.paper), ("Plank", &row.plank)] {
                if value != "1, 0" {
                    problems.push(format!("{side} {}: {value}, not 1, 0", row.label));
                }
            }
            continue;
        }
        let nothing = if row.label.contains(" (before ticking_step) @") {
            "<absent>"
        } else {
            "-"
        };
        for value in [&mut row.paper, &mut row.plank] {
            let kept: Vec<&str> = value
                .split(" | ")
                .filter(|line| {
                    !STUCK
                        .iter()
                        .any(|p| *line == format!("entity_data @{p} [12=0]"))
                })
                .collect();
            *value = if kept.is_empty() {
                nothing.to_owned()
            } else {
                kept.join(" | ")
            };
        }
    }
    let wanted = STUCK.len() * PLAYERS_SEEN.len();
    if whole != wanted {
        problems.push(format!("{whole} rows of stuck arrows, not {wanted}"));
    }
    problems
}

/// The two rows of a Riptide spin in water, one pair per viewer.
const SPIN_ROWS: [&str; 2] = ["riptide in water ", "after the spin "];

/// The row of docs/known-differences.md of [`PAPER_RELEASE_AIR`].
#[cfg(test)]
const RELEASE_AIR_ROW: &str = "Air on the first tick of a Riptide spin";

/// An open difference: the living tick after the release still has the standing eyes on
/// Paper, lifted out of the water, so the air rises once in the packet of the spin pose.
/// Plank has the spin's eyes by then, under water.
const PAPER_RELEASE_AIR: &str = "entity_data @Alpha [1=+4, 6=pose 4]";

/// `line` with its air (index 1) replaced by the step from `last`, and that step. `None`: not
/// a line of Alpha's synched data with an air value.
fn air_step(line: &str, last: &mut Option<i32>) -> Option<(String, String)> {
    let items = line
        .strip_prefix("entity_data @Alpha [")?
        .strip_suffix(']')?;
    let mut step = None;
    let items: Vec<String> = items
        .split(", ")
        .map(|item| {
            let Some(air) = item.strip_prefix("1=").and_then(|v| v.parse::<i32>().ok()) else {
                return item.to_owned();
            };
            let text = match last.replace(air) {
                None => "start".to_owned(),
                // Up to the maximum of 300.
                Some(before) if air == 300 && (1..4).contains(&(air - before)) => "+4".to_owned(),
                Some(before) => format!("{:+}", air - before),
            };
            step = Some(text.clone());
            format!("1={text}")
        })
        .collect();
    step.map(|step| (format!("entity_data @Alpha [{}]", items.join(", ")), step))
}

/// Compares Alpha's air in the rows of the spin in water by its rule, not its value: players
/// tick while the game is frozen, so the value it has when the rows begin, and how far it
/// gets by their end, are the wall clock's. Each update is written as its step (-1 under
/// water, +4 above), and an update of the air alone that goes on as the one before is
/// dropped: a change of direction stays where it is among the other lines, as does any other
/// step. The updates from the spin pose to the standing pose are the player's own ticks, so
/// their number is a row of its own. Returns the pins that no longer hold.
fn air_by_its_rule(rows: &mut Vec<Row>) -> Vec<String> {
    let mut problems = Vec::new();
    let viewers: Vec<String> = rows
        .iter()
        .filter_map(|r| r.label.strip_prefix(SPIN_ROWS[0]).map(str::to_owned))
        .collect();
    for viewer in viewers {
        let mut ticks = [String::new(), String::new()];
        for (side, ticks) in ticks.iter_mut().enumerate() {
            let mut last = None;
            let mut direction = None;
            let mut spinning = false;
            let mut updates = 0;
            for name in SPIN_ROWS {
                let label = format!("{name}{viewer}");
                let Some(row) = rows.iter_mut().find(|r| r.label == label) else {
                    problems.push(format!("no row {label}"));
                    continue;
                };
                let value = if side == 0 {
                    &mut row.paper
                } else {
                    &mut row.plank
                };
                let mut released = false;
                let mut kept = Vec::new();
                for line in value.split(" | ") {
                    let Some((mut line, mut step)) = air_step(line, &mut last) else {
                        kept.push(line.to_owned());
                        continue;
                    };
                    updates += usize::from(spinning);
                    if line.contains("6=pose 4") {
                        spinning = true;
                    } else if line.contains("6=pose 0") {
                        spinning = false;
                        *ticks = updates.to_string();
                    }
                    if side == 0 && name == SPIN_ROWS[0] && line == PAPER_RELEASE_AIR {
                        released = true;
                        line = line.replace("1=+4", "1=-1");
                        "-1".clone_into(&mut step);
                    }
                    let alone = line == format!("entity_data @Alpha [1={step}]");
                    let goes_on = direction.as_ref() == Some(&step);
                    if !(alone && goes_on && (step == "-1" || step == "+4")) {
                        kept.push(line);
                    }
                    direction = Some(step);
                }
                *value = kept.join(" | ");
                if side == 0 && name == SPIN_ROWS[0] && !released {
                    problems.push(format!(
                        "pin no longer needed or changed: Paper has no `{PAPER_RELEASE_AIR}` in \
                         {label}"
                    ));
                }
            }
        }
        let [paper, plank] = ticks;
        rows.push(Row::new(
            format!("air updates of the spin {viewer}"),
            paper,
            plank,
        ));
    }
    problems
}

#[test]
fn the_air_of_a_spin_is_compared_by_its_rule() {
    let air = |values: &[i32]| -> Vec<String> {
        values
            .iter()
            .map(|v| format!("entity_data @Alpha [1={v}]"))
            .collect()
    };
    // The rows of one server: the air at `start`, the release's line, and `tail` updates of
    // the air at the end of the second row.
    let rows_of = |start: i32, release: i32, tail: usize| -> [String; 2] {
        let mut water = vec![format!("entity_data @Alpha [1={start}, 8=b1]")];
        water.extend(air(&[start - 1]));
        water.push("sound x".to_owned());
        let spin = start - 1 + release;
        water.push(format!("entity_data @Alpha [1={spin}, 6=pose 4]"));
        water.extend(air(&[spin - 1, spin - 2]));
        let mut after = air(&[spin - 3]);
        after.push(format!(
            "entity_data @Alpha [1={}, 6=pose 0, 8=b0]",
            spin - 4
        ));
        for k in 0..tail {
            after.extend(air(&[spin - 4 + 4 * (i32::try_from(k).unwrap() + 1)]));
        }
        [water.join(" | "), after.join(" | ")]
    };
    let run = |paper: [String; 2], plank: [String; 2]| {
        let mut rows: Vec<Row> = SPIN_ROWS
            .iter()
            .zip(paper.into_iter().zip(plank))
            .map(|(name, (paper, plank))| Row::new(format!("{name}@Bravo"), paper, plank))
            .collect();
        let stale = air_by_its_rule(&mut rows);
        let differ: Vec<String> = rows
            .into_iter()
            .filter(|r| r.paper != r.plank)
            .map(|r| r.label)
            .collect();
        (stale, differ)
    };
    let paper = || rows_of(268, 4, 3);
    let plank = || rows_of(272, -1, 5);
    assert_eq!(run(paper(), plank()), (Vec::new(), Vec::new()));
    // A wrong step, a missing pose, one update less in the spin.
    for (from, to) in [
        ("[1=268]", "[1=267]"),
        (", 6=pose 0", ""),
        (" | entity_data @Alpha [1=269]", ""),
    ] {
        let broken = plank().map(|row| row.replace(from, to));
        assert_ne!(broken, plank(), "{from}");
        assert!(!run(paper(), broken).1.is_empty(), "{from}");
    }
    // Paper without the rise at the release: the pin is stale.
    assert!(!run(rows_of(268, -1, 3), plank()).0.is_empty());
    let docs = include_str!("../../../docs/known-differences.md");
    let start = format!("| {RELEASE_AIR_ROW} |");
    assert!(
        docs.lines()
            .any(|l| l.starts_with(&start) && l.ends_with("| Open |"))
    );
}

#[test]
fn the_end_of_a_stuck_arrow_count_may_be_at_any_step() {
    let end = |p: &str| format!("entity_data @{p} [12=0]");
    let row = |label: &str, paper: &str, plank: &str| {
        Row::new(label.to_owned(), paper.to_owned(), plank.to_owned())
    };
    // The twelve rows of everything received, the first one with `plank` on Plank's side.
    let rows = |plank: &str| -> Vec<Row> {
        let mut rows: Vec<Row> = (0..12)
            .map(|i| row(&format!("{STUCK_ROWS}{i}"), "1, 0", "1, 0"))
            .collect();
        rows[0].plank = plank.to_owned();
        rows
    };
    let mut all = rows("1, 0");
    let other = format!("sound x | {}", end("Delta"));
    all.push(row("pickup t=9 @Alpha", &end("Charlie"), "-"));
    all.push(row(
        "loyalty t=3 @Alpha",
        &other,
        "entity_data @Delta [12=1]",
    ));
    // Alone before a step on one server: a row the other one does not have at all.
    let early = "pickup t=9 (before ticking_step) @Alpha";
    all.push(row(early, &end("Charlie"), "<absent>"));
    all.push(row(early, &other, "<absent>"));
    assert!(arrow_count_end_at_any_step(&mut all).is_empty());
    let steps: Vec<(&str, &str)> = all[12..]
        .iter()
        .map(|r| (r.paper.as_str(), r.plank.as_str()))
        .collect();
    assert_eq!(
        steps,
        [
            ("-", "-"),
            ("sound x", "entity_data @Delta [12=1]"),
            ("<absent>", "<absent>"),
            ("sound x", "<absent>"),
        ]
    );
    // Never ended, ended twice, a row missing.
    for plank in ["1", "1, 0, 0", "-"] {
        assert!(
            !arrow_count_end_at_any_step(&mut rows(plank)).is_empty(),
            "{plank}"
        );
    }
    assert!(!arrow_count_end_at_any_step(&mut rows("1, 0")[1..]).is_empty());
}

#[test]
fn only_the_exchanged_health_line_is_moved() {
    let health = "set_health 15 food 20 saturation 5";
    let data = "entity_data @Alpha [9=15f]";
    let paper = format!("a | {health} | {data} | b");
    let mut plank = format!("a | {data} | {health} | b");
    assert!(exchange_health("x 1/2 @Alpha", &paper, &mut plank));
    assert_eq!(plank, paper);
    // Already in order, another value, or another line between.
    assert!(!exchange_health("x @Alpha", &paper, &mut paper.clone()));
    let mut other = format!("{data} | set_health 14 food 20 saturation 5");
    assert!(!exchange_health(
        "x @Alpha",
        &format!("{health} | {data}"),
        &mut other
    ));
    let mut between = format!("{data} | b | {health}");
    assert!(!exchange_health(
        "x @Alpha",
        &format!("{health} | {data}"),
        &mut between
    ));
}

#[test]
fn the_score_of_the_bottle_flight_is_compared_by_presence() {
    let score = "entity_data @Alpha [18=1]";
    let mut rows = vec![
        Row::new(
            format!("{BOTTLE_FLIGHT}6/7 @Bravo"),
            "-".to_owned(),
            score.to_owned(),
        ),
        Row::new(
            format!("{BOTTLE_FLIGHT}7/7 @Bravo"),
            score.to_owned(),
            "a".to_owned(),
        ),
    ];
    score_during_flight(&mut rows);
    let values: Vec<(&str, &str)> = rows
        .iter()
        .map(|r| (r.paper.as_str(), r.plank.as_str()))
        .collect();
    assert_eq!(values, [("-", "-"), ("-", "a"), ("true", "true")]);
}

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
    let mut rows = rows(&paper, &plank);
    let mut stale = Vec::new();
    for label in HEALTH_AFTER_DATA
        .iter()
        .filter(|(t, _)| *t == test)
        .flat_map(|(_, labels)| *labels)
    {
        let exchanged = rows
            .iter_mut()
            .find(|r| r.label == *label)
            .is_some_and(|r| exchange_health(label, &r.paper, &mut r.plank));
        if !exchanged {
            stale.push(format!(
                "pin no longer needed or changed: the health line of {label}"
            ));
        }
    }
    if test == "projectiles_bottle" {
        score_during_flight(&mut rows);
    }
    if test == "projectiles_players" {
        stale.extend(arrow_count_end_at_any_step(&mut rows));
    }
    if test == "projectiles_tridents" {
        stale.extend(air_by_its_rule(&mut rows));
    }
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
    let fixes: Vec<KnownCombat> = FIXES_PROJECTILES
        .iter()
        .filter(|k| k.test == test)
        .copied()
        .collect();
    let pinned = |label: &str| {
        known.iter().any(|k| match k.label.strip_suffix('*') {
            Some(prefix) => label.starts_with(prefix),
            None => k.label == label,
        })
    };
    // Rows pinned to exact values by `KNOWN_PROJECTILES`, every other row through the narrow
    // fixes of `FIXES_PROJECTILES` (nothing else may differ).
    let (pinned_rows, other_rows): (Vec<Row>, Vec<Row>) =
        rows.iter().cloned().partition(|r| pinned(&r.label));
    let mut failures: Vec<String> = compare_subset(&pinned_rows, &known)
        .iter()
        .chain(compare_combat(test, &other_rows, &fixes).iter())
        .map(|failure| clip(failure, 2500))
        .collect();
    failures.append(&mut stale);
    if rows.is_empty() {
        failures.push("NO ROWS: nothing was compared".to_owned());
    }
    for row in &rows {
        if row.label.starts_with(CHECK) && !pinned(&row.label) {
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
    for command in commands.iter().flat_map(|c| expanded(c)) {
        let answer = s.query(&command)?;
        if refused(&answer) {
            bail!("{:?}: `{command}` answered {answer:?}", s.kind());
        }
    }
    s.settle().await
}

/// A `loadout <who> <slot> <item>` command (see [`give`]) as the commands that do it; any
/// other command as it is.
fn expanded(command: &str) -> Vec<String> {
    let Some(rest) = command.strip_prefix("loadout ") else {
        return vec![command.to_owned()];
    };
    let mut parts = rest.splitn(3, ' ');
    let (who, slot, item) = (
        parts.next().unwrap_or_default(),
        parts.next().unwrap_or_default(),
        parts.next().unwrap_or_default(),
    );
    let give = format!("give {who} minecraft:{item}");
    if slot == "weapon.mainhand" {
        vec![format!("clear {who}"), give]
    } else {
        vec![give]
    }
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

/// Joins `players` (frozen), renders entity packets with `render` (random sound pitches hidden),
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
/// ([`EventFilter::projectile_event_lines`]), wind bursts' block counts blurred and block changes put in
/// chunk order ([`chunk_ordered`]); every player quits.
async fn finish(s: TickScript<'_>, map: &LineMap) -> Result<Report> {
    // One filter per player: what each client holds is followed from record to record.
    let mut filters: BTreeMap<String, EventFilter> = BTreeMap::new();
    let report = s.report_by_player(|player, lines| {
        let mapped: Vec<String> = lines
            .iter()
            .filter_map(|l| map(l))
            .map(|l| blur_wind_blocks(&l))
            .collect();
        let filter = filters.entry(player.to_owned()).or_default();
        chunk_ordered(filter.projectile_event_lines(&mapped))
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
    for victim in STUCK {
        for viewer in PLAYERS_SEEN {
            put_data_values(
                &mut s,
                &format!("{STUCK_ROWS}{victim} seen by {viewer}"),
                viewer,
                &format!("@{victim}"),
                12,
            );
        }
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
    // A breeze's charge reacts with blocks only while mob_griefing is on (canTriggerBlocks);
    // a player's wind charge reacts either way (x = block x + 0.5, the charge falls from -57.5).
    build(
        &mut s,
        &[
            set(p(14, -60, 8), "oak_door[half=lower,facing=north]"),
            set(p(14, -59, 8), "oak_door[half=upper,facing=north]"),
            set(p(17, -60, 8), "oak_trapdoor[half=bottom,facing=north]"),
            set(p(20, -60, 8), "oak_door[half=lower,facing=north]"),
            set(p(20, -59, 8), "oak_door[half=upper,facing=north]"),
            set(p(23, -60, 8), "oak_door[half=lower,facing=north]"),
            set(p(23, -59, 8), "oak_door[half=upper,facing=north]"),
            "gamerule mob_griefing false".to_owned(),
        ],
    )
    .await?;
    s.wait(Duration::from_millis(500)).await?;
    for (name, x, kind) in [
        ("breeze_off_door", 14, "breeze_wind_charge"),
        ("breeze_off_trapdoor", 17, "breeze_wind_charge"),
        ("wind_off_door", 20, "wind_charge"),
    ] {
        summon(&mut s, name, kind, [f64::from(x) + 0.5, -57.5, 8.5], &down).await?;
        s.steps(name, 6).await?;
    }
    build(&mut s, &["gamerule mob_griefing true".to_owned()]).await?;
    summon(
        &mut s,
        "breeze_on_door",
        "breeze_wind_charge",
        [23.5, -57.5, 8.5],
        &down,
    )
    .await?;
    s.steps("breeze on", 6).await?;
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
        ("breeze off door", p(14, -60, 8)),
        ("breeze off trapdoor", p(17, -60, 8)),
        ("wind off door", p(20, -60, 8)),
        ("breeze on door", p(23, -60, 8)),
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
        (!line.contains("fire_resistance") && !is_strength_resend(line)).then(|| line.to_owned())
    })
    .await
}

/// Whether `line` is the resend of the cloud's strength at 600 ticks left. A server resends an
/// effect whenever the ticks left are a multiple of 600, and a player ticks while the game is
/// frozen, so the row it lands in depends on how long the steps take. Only that packet reads
/// like this: the cloud gives 900 ticks, and an added effect carries the blend flag (8).
fn is_strength_resend(line: &str) -> bool {
    line.contains(" strength amplifier 0 duration 600 ") && line.ends_with(" flags 6")
}

#[test]
fn only_the_resend_of_the_clouds_strength_is_left_out() {
    assert!(is_strength_resend(
        "effect @Bravo strength amplifier 0 duration 600 flags 6"
    ));
    for kept in [
        "effect @Bravo strength amplifier 0 duration 900 flags 14",
        "effect @Bravo strength amplifier 0 duration 900 flags 6",
        "effect @Bravo strength amplifier 0 duration 600 flags 14",
        "effect @Bravo strength amplifier 1 duration 600 flags 6",
        "effect @Bravo regeneration amplifier 0 duration 600 flags 6",
        "remove_effect @Bravo strength",
    ] {
        assert!(!is_strength_resend(kept), "{kept}");
    }
}

/// Splash water on a burning player and a lingering cloud (see the module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn projectiles_potions() {
    differential("projectiles_potions", &TickSetup::default(), potions);
}

// =============================================================================================
// Player-shot cases (W4, SQb): scripted players shoot and throw
// =============================================================================================
//
// Players are never frozen, so a draw runs in real time while the level stays frozen: the
// projectile waits for the next `/tick step`. Spreads are random (the `Motion` of a shot differs
// between servers), so shots are compared by their event lines with motions hidden
// ([`EntityRender::PROJECTILES_NO_MOTION`]), the draw power and the speed of a shot as
// `check:` rows (ranges both servers must satisfy), and throws are aimed at a wall whose
// distance puts the impact in the middle of a tick on both servers ([`wall_start`]).

/// `player_action` `RELEASE_USE_ITEM` (sequence 0, as the client sends it).
async fn release_use(s: &mut TickScript<'_>, who: &str) -> Result<()> {
    s.session(who)?
        .player_action(PlayerActionKind::ReleaseUseItem, p(0, 0, 0), 0, 0)
        .await
}

/// A client's look: `move_player_rot` to `yaw`/`pitch` (on the ground) and `client_tick_end`.
/// A draw that is released later shoots along the rotation the server last learned, which a
/// real client sends with its movement before it uses an item.
async fn aim(s: &mut TickScript<'_>, who: &str, yaw: f32, pitch: f32) -> Result<()> {
    let session = s.session(who)?;
    session
        .send(&MovePlayerRot {
            yaw,
            pitch,
            flags: move_flags::ON_GROUND,
        })
        .await?;
    session.send(&ClientTickEnd).await
}

/// `who` uses its main-hand item looking at `yaw`/`pitch`; with a `hold` it keeps it for that
/// long (plus the settle) and releases it. Recorded as one action labelled `label`.
async fn use_main(
    s: &mut TickScript<'_>,
    label: &str,
    who: &str,
    yaw: f32,
    pitch: f32,
    hold: Option<u64>,
) -> Result<()> {
    let marks = s.begin();
    if hold.is_some() {
        aim(s, who, yaw, pitch).await?;
    }
    s.session(who)?
        .use_item(InteractionHand::MainHand, yaw, pitch)
        .await?;
    if let Some(ms) = hold {
        if ms > 0 {
            s.wait(Duration::from_millis(ms)).await?;
        }
        release_use(s, who).await?;
    }
    s.end(label, &marks).await?;
    Ok(())
}

/// `Alpha` starts to charge its crossbow and releases it once it heard the middle loading
/// sound (13 of the 25 ticks), however long the server takes to get there. Recorded as one
/// action labelled `label`.
async fn partial_charge(s: &mut TickScript<'_>, label: &str) -> Result<()> {
    const MIDDLE: &str = "sound item.crossbow.loading_middle ";
    let marks = s.begin();
    aim(s, "Alpha", -90.0, 0.0).await?;
    let session = s.session("Alpha")?;
    let mark = session.mark();
    session
        .use_item(InteractionHand::MainHand, -90.0, 0.0)
        .await?;
    let heard = session
        .pump_until(Duration::from_secs(10), &mut |trace| {
            trace.play_since(mark, cb::SOUND).any(|packet| {
                render_packet(packet, &Names::default())
                    .is_some_and(|line| line.starts_with(MIDDLE))
            })
        })
        .await?;
    ensure!(heard, "{label}: no middle loading sound within 10 s");
    release_use(s, "Alpha").await?;
    s.end(label, &marks).await?;
    Ok(())
}

/// Like [`use_main`] without a hold, for a crossbow shot that spawns a projectile: after the
/// use it waits inside the record until the spawn packet the shooter receives arrives, so a
/// packet that the server sends a little later is not lost to the record closing.
async fn shoot_main(
    s: &mut TickScript<'_>,
    label: &str,
    who: &str,
    yaw: f32,
    pitch: f32,
) -> Result<()> {
    let marks = s.begin();
    s.session(who)?
        .use_item(InteractionHand::MainHand, yaw, pitch)
        .await?;
    let mark = marks[0];
    let seen = s
        .session(who)?
        .pump_until(Duration::from_secs(10), &mut |trace| {
            trace
                .packets
                .get(mark..)
                .unwrap_or_default()
                .iter()
                .any(|p| p.state == State::Play && p.id == cb::ADD_ENTITY)
        })
        .await?;
    anyhow::ensure!(
        seen,
        "the shot projectile's spawn never reached the shooter"
    );
    s.end(label, &marks).await?;
    Ok(())
}

/// Puts `item` in the inventory of `who` (Plank has no `/item`): `weapon.mainhand` empties the
/// inventory first and so lands in the selected slot 0, any other slot name appends the item
/// to the next free slot (so the order of the calls is the order of the slots). [`build`]
/// expands it.
fn give(who: &str, slot: &str, item: &str) -> String {
    format!("loadout {who} {slot} {item}")
}

/// The saved entities of `chunks` whose type is one of `kinds` (`minecraft:` dropped).
async fn saved_of(
    s: &mut TickScript<'_>,
    chunks: &[ChunkPos],
    kinds: &[&str],
) -> Result<Vec<plank_nbt::Compound>> {
    Ok(s.saved_entity_list(chunks)
        .await?
        .into_iter()
        .filter(|e| {
            e.string("id")
                .is_some_and(|id| kinds.contains(&id.trim_start_matches("minecraft:")))
        })
        .collect())
}

/// The length of an entity's saved `Motion`.
fn speed_of(entity: &plank_nbt::Compound) -> f64 {
    entity
        .numbers("Motion")
        .unwrap_or_default()
        .iter()
        .map(|c| c * c)
        .sum::<f64>()
        .sqrt()
}

/// Puts `label` with `keys` of every entity (sorted lines), and `check: <label> speed in
/// <lo>..<hi>` for all of them being in range.
fn put_shots(
    s: &mut TickScript<'_>,
    label: &str,
    shots: &[plank_nbt::Compound],
    keys: &[&str],
    range: Option<(f64, f64)>,
) {
    let mut lines: Vec<String> = shots.iter().map(|e| entity_text(e, keys)).collect();
    lines.sort();
    let value = if lines.is_empty() {
        "-".to_owned()
    } else {
        lines.join(" | ")
    };
    s.put(label.to_owned(), value);
    if let Some((lo, hi)) = range {
        let ok = !shots.is_empty() && shots.iter().all(|e| (lo..hi).contains(&speed_of(e)));
        s.put(
            format!("check: {label} speed in {lo}..{hi}"),
            ok.to_string(),
        );
    }
}

/// Puts `<label>` with the living flags (8) and pose (6) values of the `entity_data @Alpha` lines
/// `name` received in the records labelled `prefix…`, in order (the air supply next to them
/// counts down on the wall clock and is left out).
fn put_flag_items(s: &mut TickScript<'_>, label: &str, prefix: &str, name: &str) {
    let items: Vec<String> = full_lines(s, prefix, name)
        .iter()
        .filter_map(|l| l.strip_prefix("entity_data @Alpha ["))
        .filter_map(|l| l.strip_suffix(']'))
        .flat_map(|list| list.split(", ").map(str::to_owned).collect::<Vec<_>>())
        .filter(|item| item.starts_with("8=") || item.starts_with("6="))
        .collect();
    s.put(label.to_owned(), items.join(", "));
}

/// Puts `check: <label> flies along <dir>`: every shot's `Motion` points within 12 degrees of
/// `dir` (a unit vector).
fn put_direction(
    s: &mut TickScript<'_>,
    label: &str,
    shots: &[plank_nbt::Compound],
    dir: [f64; 3],
) {
    let ok = !shots.is_empty()
        && shots.iter().all(|e| {
            let v = e.numbers("Motion").unwrap_or_default();
            let len = speed_of(e);
            v.len() == 3
                && len > 0.0
                && v.iter().zip(dir).map(|(a, b)| a * b).sum::<f64>() / len > 0.978
        });
    s.put(
        format!("check: {label} flies along {dir:?}"),
        ok.to_string(),
    );
}

/// The wall of the throw cases: obsidian at x = [`WALL_X`], z -6..=6, y -61..=-50.
const WALL_X: i32 = 12;

/// Where a thrower must stand (x) so that a projectile thrown east at `speed` with `drag`
/// first reaches the wall face during tick `hit_tick`, half a step either side of it.
fn wall_start(speed: f64, drag: f64, hit_tick: u32) -> f64 {
    let travelled = |k: u32| {
        (0..k)
            .map(|i| speed * drag.powi(i32::try_from(i).unwrap()))
            .sum::<f64>()
    };
    f64::from(WALL_X) - f64::midpoint(travelled(hit_tick), travelled(hit_tick - 1))
}

/// The chunks every player-shot case reads back.
fn shot_chunks() -> Vec<ChunkPos> {
    chunks_between(p(-16, -60, -16), p(47, -60, 31))
}

// ---------------------------------------------------------------------------------------------
// projectiles_bows (case 15)
// ---------------------------------------------------------------------------------------------

fn bows(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(bows_script(server))
}

async fn bows_script(server: &TickServer) -> Result<Report> {
    let mut s = start(
        server,
        &[
            ("Alpha", "survival", "0.5 -60 0.5 -90 0"),
            ("Bravo", "creative", "-3.5 -60 3.5 0 0"),
        ],
        EntityRender::PROJECTILES_NO_MOTION,
    )
    .await?;
    let chunks = shot_chunks();
    let kinds = ["arrow", "spectral_arrow"];
    build(
        &mut s,
        &[
            give("Alpha", "weapon.mainhand", "bow"),
            give("Alpha", "hotbar.1", "arrow 64"),
        ],
    )
    .await?;
    s.wait(Duration::from_millis(500)).await?;

    // The draw curve: the power of a shot grows with the use ticks (the hold plus the settle);
    // a release at once draws nothing, a full draw is a critical arrow.
    let mut powers = Vec::new();
    for ms in [0_u64, 100, 300, 1500] {
        let label = format!("draw {ms} ms");
        if ms == 0 {
            released_within_a_tick(&mut s, &label, -10.0).await?;
        } else {
            use_main(&mut s, &label, "Alpha", -90.0, -10.0, Some(ms)).await?;
        }
        let shots = saved_of(&mut s, &chunks, &kinds).await?;
        powers.push(shots.first().map(|e| speed_of(e) / 3.0));
        if ms == 1500 {
            put_shots(
                &mut s,
                "full draw arrow",
                &shots,
                &["pickup", "crit", "PierceLevel", "damage"],
                Some((2.9, 3.1)),
            );
            put_direction(&mut s, "full draw arrow", &shots, [0.985, 0.174, 0.0]);
        } else {
            s.put(
                format!("arrows after the {ms} ms draw"),
                shots.len().to_string(),
            );
        }
        build(&mut s, &["kill @e[type=minecraft:arrow]".to_owned()]).await?;
    }
    let [none, short, medium, full] = powers[..] else {
        bail!("four draws")
    };
    s.put(
        "check: no arrow at a release at once",
        none.is_none().to_string(),
    );
    s.put(
        "check: the power grows with the draw",
        (short.is_some_and(|a| a > 0.2)
            && short.zip(medium).is_some_and(|(a, b)| a < b && b < 0.97)
            && full.is_some_and(|c| c > 0.97))
        .to_string(),
    );

    // Creative: no ammunition used, the arrow only for creative players.
    build(&mut s, &["gamemode creative Alpha".to_owned()]).await?;
    s.wait(Duration::from_millis(300)).await?;
    use_main(
        &mut s,
        "creative full draw",
        "Alpha",
        -90.0,
        -10.0,
        Some(1500),
    )
    .await?;
    let shots = saved_of(&mut s, &chunks, &kinds).await?;
    put_shots(&mut s, "creative arrow", &shots, &["pickup", "crit"], None);
    build(
        &mut s,
        &[
            "kill @e[type=minecraft:arrow]".to_owned(),
            "gamemode survival Alpha".to_owned(),
            give(
                "Alpha",
                "weapon.mainhand",
                "bow[enchantments={infinity:1,power:5,punch:2,flame:1}]",
            ),
            give("Alpha", "hotbar.1", "arrow 64"),
        ],
    )
    .await?;
    s.wait(Duration::from_millis(300)).await?;

    // Infinity, Power V, Punch II and Flame: the arrow is not used up; its damage, burning and
    // pickup show the enchantments.
    use_main(
        &mut s,
        "infinity full draw",
        "Alpha",
        -90.0,
        -10.0,
        Some(1500),
    )
    .await?;
    let shots = saved_of(&mut s, &chunks, &kinds).await?;
    put_shots(
        &mut s,
        "infinity arrow",
        &shots,
        &["pickup", "crit", "damage", "Fire"],
        None,
    );
    build(
        &mut s,
        &[
            "kill @e[type=minecraft:arrow]".to_owned(),
            give("Alpha", "weapon.mainhand", "bow"),
            give("Alpha", "hotbar.1", "spectral_arrow 8"),
            give("Alpha", "hotbar.2", "arrow 64"),
        ],
    )
    .await?;
    s.wait(Duration::from_millis(300)).await?;

    // The ammunition search takes the first fitting stack of the inventory: the spectral arrows
    // before the arrows.
    use_main(
        &mut s,
        "spectral arrows first",
        "Alpha",
        -90.0,
        -10.0,
        Some(1500),
    )
    .await?;
    let shots = saved_of(&mut s, &chunks, &kinds).await?;
    put_shots(&mut s, "spectral shot", &shots, &["pickup", "crit"], None);
    build(
        &mut s,
        &[
            "kill @e[type=minecraft:arrow]".to_owned(),
            "kill @e[type=minecraft:spectral_arrow]".to_owned(),
            "clear Alpha minecraft:spectral_arrow".to_owned(),
            "clear Alpha minecraft:arrow".to_owned(),
        ],
    )
    .await?;
    s.wait(Duration::from_millis(300)).await?;

    // No ammunition: the bow is not drawn at all.
    use_main(
        &mut s,
        "draw without arrows",
        "Alpha",
        -90.0,
        -10.0,
        Some(800),
    )
    .await?;

    // A draw cancelled by selecting another slot shoots nothing.
    build(&mut s, &[give("Alpha", "hotbar.1", "arrow 16")]).await?;
    s.wait(Duration::from_millis(300)).await?;
    let marks = s.begin();
    s.session("Alpha")?
        .use_item(InteractionHand::MainHand, -90.0, -10.0)
        .await?;
    s.wait(Duration::from_millis(400)).await?;
    s.session("Alpha")?.set_carried_item(1).await?;
    s.end("draw then hotbar change", &marks).await?;
    s.session("Alpha")?.set_carried_item(0).await?;
    s.settle().await?;

    // A bow on its last point breaks with the shot.
    build(
        &mut s,
        &[
            give("Alpha", "weapon.mainhand", "bow[damage=383]"),
            give("Alpha", "hotbar.1", "arrow 16"),
        ],
    )
    .await?;
    s.wait(Duration::from_millis(300)).await?;
    use_main(&mut s, "last point", "Alpha", -90.0, -10.0, Some(1500)).await?;
    finish(s, &scaffold_lines).await
}

/// Bow draws: the power curve, creative, Infinity, ammunition order and a broken bow (see the
/// module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn projectiles_bows() {
    differential("projectiles_bows", &TickSetup::default(), bows);
}

// ---------------------------------------------------------------------------------------------
// projectiles_crossbows (case 16)
// ---------------------------------------------------------------------------------------------

fn crossbows(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(crossbows_script(server))
}

/// Several players use their main-hand items at once and release together after `hold` ms.
async fn use_together(
    s: &mut TickScript<'_>,
    label: &str,
    who: &[&str],
    yaw: f32,
    pitch: f32,
    hold: u64,
) -> Result<()> {
    let marks = s.begin();
    for name in who {
        s.session(name)?
            .use_item(InteractionHand::MainHand, yaw, pitch)
            .await?;
        // The packets of two connections are handled as they arrive: a pause keeps the order.
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    s.wait(Duration::from_millis(hold)).await?;
    for name in who {
        release_use(s, name).await?;
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    s.end(label, &marks).await?;
    Ok(())
}

async fn crossbows_script(server: &TickServer) -> Result<Report> {
    let mut s = start(
        server,
        &[
            ("Alpha", "survival", "0.5 -60 0.5 -90 0"),
            ("Bravo", "survival", "0.5 -60 4.5 -90 0"),
            ("Charlie", "creative", "-4.5 -60 2.5 -90 0"),
        ],
        EntityRender::PROJECTILES_NO_MOTION,
    )
    .await?;
    let chunks = shot_chunks();
    let kinds = ["arrow", "spectral_arrow"];
    build(
        &mut s,
        &[
            give("Alpha", "weapon.mainhand", "crossbow"),
            give("Bravo", "weapon.mainhand", "crossbow"),
            give("Alpha", "hotbar.1", "arrow 64"),
            give("Bravo", "hotbar.1", "arrow 64"),
        ],
    )
    .await?;
    s.wait(Duration::from_millis(600)).await?;
    let arrow_keys = ["pickup", "crit", "PierceLevel", "ShotAtAngle"];

    // Two players charging at once: the sound flags are shared, so the start and middle sounds
    // play once between them and the end sound twice (X1 S10).
    use_together(
        &mut s,
        "Alpha and Bravo charge together",
        &["Alpha", "Bravo"],
        -90.0,
        0.0,
        1700,
    )
    .await?;
    // A loaded crossbow shoots with the next use.
    use_main(&mut s, "Alpha shoots", "Alpha", -90.0, 0.0, None).await?;
    let shots = saved_of(&mut s, &chunks, &kinds).await?;
    put_shots(
        &mut s,
        "Alpha's arrow",
        &shots,
        &arrow_keys,
        Some((3.0, 3.3)),
    );
    put_direction(&mut s, "Alpha's arrow", &shots, [1.0, 0.0, 0.0]);
    build(&mut s, &["kill @e[type=minecraft:arrow]".to_owned()]).await?;
    use_main(&mut s, "Bravo shoots", "Bravo", -90.0, 0.0, None).await?;
    build(&mut s, &["kill @e[type=minecraft:arrow]".to_owned()]).await?;

    // One player alone: all three sounds; a partial charge shoots nothing.
    use_main(
        &mut s,
        "Alpha charges alone",
        "Alpha",
        -90.0,
        0.0,
        Some(1700),
    )
    .await?;
    use_main(&mut s, "Alpha shoots again", "Alpha", -90.0, 0.0, None).await?;
    build(&mut s, &["kill @e[type=minecraft:arrow]".to_owned()]).await?;
    partial_charge(&mut s, "partial charge").await?;
    partial_charge(&mut s, "use after a partial charge").await?;

    // Quick Charge III (10 ticks, no middle sound).
    build(
        &mut s,
        &[
            give(
                "Alpha",
                "weapon.mainhand",
                "crossbow[enchantments={quick_charge:3}]",
            ),
            give("Alpha", "hotbar.1", "arrow 64"),
        ],
    )
    .await?;
    s.wait(Duration::from_millis(300)).await?;
    use_main(&mut s, "quick charge III", "Alpha", -90.0, 0.0, Some(800)).await?;
    use_main(&mut s, "quick charge shot", "Alpha", -90.0, 0.0, None).await?;
    build(&mut s, &["kill @e[type=minecraft:arrow]".to_owned()]).await?;

    // Multishot with Piercing II: three arrows, the middle one a real one, the sides
    // creative-only pickups.
    build(
        &mut s,
        &[
            give(
                "Alpha",
                "weapon.mainhand",
                "crossbow[enchantments={multishot:1,piercing:2}]",
            ),
            give("Alpha", "hotbar.1", "arrow 64"),
        ],
    )
    .await?;
    s.wait(Duration::from_millis(300)).await?;
    use_main(&mut s, "multishot charge", "Alpha", -90.0, 0.0, Some(1700)).await?;
    use_main(&mut s, "multishot shot", "Alpha", -90.0, 0.0, None).await?;
    let shots = saved_of(&mut s, &chunks, &kinds).await?;
    put_shots(
        &mut s,
        "multishot arrows",
        &shots,
        &arrow_keys,
        Some((3.0, 3.3)),
    );
    build(&mut s, &["kill @e[type=minecraft:arrow]".to_owned()]).await?;

    // A crossbow charged with a firework rocket (a component, as a chest's loot or a
    // /give has it): the rocket flies at 1.6 and is marked as shot at an angle.
    build(
        &mut s,
        &[give(
            "Alpha",
            "weapon.mainhand",
            "crossbow[charged_projectiles=[{id:\"minecraft:firework_rocket\",count:1,components:{\"minecraft:fireworks\":{flight_duration:1,explosions:[{shape:\"small_ball\"}]}}}]]",
        )],
    )
    .await?;
    s.wait(Duration::from_millis(300)).await?;
    shoot_main(&mut s, "firework shot", "Alpha", -90.0, 0.0).await?;
    let rockets = saved_of(&mut s, &chunks, &["firework_rocket"]).await?;
    put_shots(
        &mut s,
        "crossbow firework",
        &rockets,
        &["ShotAtAngle"],
        Some((1.5, 1.7)),
    );
    let lifetimes: Vec<bool> = rockets
        .iter()
        .map(|e| {
            e.get("LifeTime")
                .and_then(plank_nbt::Tag::as_i64)
                .is_some_and(|l| (20..=31).contains(&l))
        })
        .collect();
    s.put(
        "check: the rocket's life is 20..31 ticks",
        (lifetimes == [true]).to_string(),
    );
    s.steps("firework flight", 3).await?;
    finish(s, &|line: &str| {
        scaffold_lines(line).and_then(|l| launch_blurred(&l))
    })
    .await
}

/// Crossbow charging (the two-player quirk), shots, Quick Charge, Multishot with Piercing and
/// a firework (see the module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn projectiles_crossbows() {
    differential("projectiles_crossbows", &TickSetup::default(), crossbows);
}

// ---------------------------------------------------------------------------------------------
// projectiles_throws (case 17 and the thrown variants of 18 and 20)
// ---------------------------------------------------------------------------------------------

/// `line` with every `(…)` group replaced by `(~)` when it starts with one of `prefixes`: a
/// throw's random spread moves where it lands, so impact positions are not compared.
fn positions_blurred(line: &str, prefixes: &[&str]) -> String {
    if !prefixes.iter().any(|p| line.starts_with(p)) {
        return line.to_owned();
    }
    let mut out = String::new();
    let mut depth = 0;
    for c in line.chars() {
        match c {
            '(' if depth == 0 => {
                depth = 1;
                out.push_str("(~");
            }
            ')' if depth == 1 => {
                depth = 0;
                out.push(')');
            }
            _ if depth > 0 => {}
            _ => out.push(c),
        }
    }
    out
}

/// The lines whose positions depend on the throw's spread.
const IMPACT_LINES: &[&str] = &[
    "player_position",
    "level_event",
    "sound ",
    "explode",
    "level_particles",
];

/// Whether `line` is the end of an item cooldown (`cooldown <item> 0`): it comes 10 or 20
/// player ticks after the throw on the wall clock, in whichever record is running then.
fn is_cooldown_end(line: &str) -> bool {
    line.starts_with("cooldown ") && line.ends_with(" 0")
}

/// Whether `line` removes only entities no `add_entity` of the script named (`remove [#3]`):
/// Paper's `/give` spawns a fake item entity for the pickup animation and removes it at the
/// next tick, which the frozen script sees as its first step.
fn is_fake_item_removal(line: &str) -> bool {
    line.strip_prefix("remove [")
        .and_then(|rest| rest.strip_suffix(']'))
        .is_some_and(|list| list.split(", ").all(|e| e.starts_with('#')))
}

/// The scaffolding every player-shot case leaves out: the end of an item cooldown (it comes on
/// the wall clock) and the removal of Paper's `/give` fake items.
#[allow(clippy::unnecessary_wraps, reason = "the shape of a LineMap")]
fn scaffold_lines(line: &str) -> Option<String> {
    (!is_cooldown_end(line) && !is_fake_item_removal(line)).then(|| line.to_owned())
}

/// [`scaffold_lines`], then the positions that depend on a throw's random spread blurred:
/// impacts, a cloud's spawn point and the yaw of a hurt animation.
fn throw_lines(line: &str) -> Option<String> {
    let line = scaffold_lines(line)?;
    if line.starts_with("add_entity ") && line.contains(" area_effect_cloud at (") {
        return Some(positions_blurred(&line, &["add_entity "]));
    }
    if let Some(at) = line.strip_prefix("hurt_animation ").and(line.find(" yaw ")) {
        return Some(format!("{} yaw ~", &line[..at]));
    }
    Some(positions_blurred(&line, IMPACT_LINES))
}

/// The distinct `cooldown <item> 0` lines `name` received, as a row.
fn put_cooldown_ends(s: &mut TickScript<'_>, label: &str, name: &str) {
    let mut ends: Vec<String> = trace_lines(s, name)
        .into_iter()
        .filter(|l| is_cooldown_end(l))
        .collect();
    ends.sort();
    ends.dedup();
    s.put(label.to_owned(), ends.join(" | "));
}

fn throws(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(throws_script(server))
}

/// The wall as a build command.
fn wall() -> String {
    fill(p(WALL_X, -61, -6), p(WALL_X, -50, 6), "obsidian")
}

/// Throws the main-hand item and keeps the record open until the projectile's spawn bundle
/// reached the thrower: under load Paper sends it on the next tick, which would otherwise be
/// the flight record's early row.
async fn throw_main(s: &mut TickScript<'_>, label: &str, who: &str) -> Result<()> {
    let marks = s.begin();
    s.session(who)?
        .use_item(InteractionHand::MainHand, -90.0, 0.0)
        .await?;
    let mark = marks[0];
    let seen = s
        .session(who)?
        .pump_until(Duration::from_secs(10), &mut |trace| {
            trace
                .packets
                .get(mark..)
                .unwrap_or_default()
                .iter()
                .any(|p| p.state == State::Play && p.id == cb::ADD_ENTITY)
        })
        .await?;
    anyhow::ensure!(
        seen,
        "the thrown projectile's spawn never reached the thrower"
    );
    s.end(label, &marks).await?;
    Ok(())
}

/// One throw: Alpha stands at the start `wall_start` gives, throws east at the wall, the
/// projectile flies `ticks` ticks (impact on the way), and everything that is not a player goes.
async fn throw_at_wall(
    s: &mut TickScript<'_>,
    name: &str,
    item: &str,
    speed: f64,
    drag: f64,
    hit_tick: u32,
    ticks: u32,
) -> Result<()> {
    let x = wall_start(speed, drag, hit_tick);
    build(
        s,
        &[
            format!("tp Alpha {x} -60 0.5 -90 0"),
            give("Alpha", "weapon.mainhand", item),
            "effect give Alpha minecraft:instant_health 1 5 true".to_owned(),
        ],
    )
    .await?;
    s.wait(Duration::from_millis(400)).await?;
    throw_main(s, &format!("throw {name}"), "Alpha").await?;
    s.steps(&format!("{name} flight"), ticks).await?;
    build(s, &["kill @e[type=!minecraft:player]".to_owned()]).await
}

async fn throws_script(server: &TickServer) -> Result<Report> {
    let mut s = start(
        server,
        &[
            ("Alpha", "survival", "8.5 -60 0.5 -90 0"),
            ("Bravo", "creative", "-3.5 -60 3.5 0 0"),
        ],
        EntityRender::PROJECTILES_NO_MOTION,
    )
    .await?;
    build(&mut s, &[wall()]).await?;
    s.wait(Duration::from_millis(500)).await?;

    // A snowball (event 3 on impact, no cooldown).
    throw_at_wall(&mut s, "snowball", "snowball 3", 1.5, 0.99, 3, 5).await?;

    // An ender pearl: teleports the thrower to its start-of-tick position, 5 damage, a cooldown
    // of 20 ticks during which a second use does nothing.
    let x = wall_start(1.5, 0.99, 3);
    build(
        &mut s,
        &[
            format!("tp Alpha {x} -60 0.5 -90 0"),
            give("Alpha", "weapon.mainhand", "ender_pearl 4"),
        ],
    )
    .await?;
    s.wait(Duration::from_millis(400)).await?;
    use_main(&mut s, "throw pearl", "Alpha", -90.0, 0.0, None).await?;
    use_main(
        &mut s,
        "pearl during the cooldown",
        "Alpha",
        -90.0,
        0.0,
        None,
    )
    .await?;
    s.steps("pearl flight", 5).await?;
    s.wait(Duration::from_millis(1500)).await?;
    put_cooldown_ends(&mut s, "cooldown ends of the pearl", "Alpha");
    build(&mut s, &["kill @e[type=!minecraft:player]".to_owned()]).await?;

    // Splash and lingering potions (the cloud's first ticks), thrown with the extra upward
    // angle potions have.
    let potion_speed = 0.5 * 20.0_f64.to_radians().cos();
    throw_at_wall(
        &mut s,
        "splash water",
        "splash_potion[potion_contents={potion:\"minecraft:water\"}]",
        potion_speed,
        0.99,
        4,
        6,
    )
    .await?;
    throw_at_wall(
        &mut s,
        "lingering strength",
        "lingering_potion[potion_contents={potion:\"minecraft:strong_strength\"}]",
        potion_speed,
        0.99,
        4,
        6,
    )
    .await?;

    // A wind charge: cooldown 10, bursts on the wall.
    throw_at_wall(&mut s, "wind charge", "wind_charge 3", 1.5, 1.0, 3, 5).await?;
    s.wait(Duration::from_millis(1000)).await?;
    put_cooldown_ends(&mut s, "cooldown ends of the wind charge", "Alpha");
    finish(s, &throw_lines).await
}

/// Thrown snowball, pearl, potions and wind charge against a wall (see the module
/// documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn projectiles_throws() {
    differential("projectiles_throws", &TickSetup::default(), throws);
}

// ---------------------------------------------------------------------------------------------
// projectiles_egg and projectiles_bottle (random spawns after the throw)
// ---------------------------------------------------------------------------------------------

/// A throw at the wall whose impact spawns random entities (an egg's chicks, a bottle's orbs):
/// they spawn after the last entity of the script, so their labels and lines are dropped
/// ([`only_summoned`]).
async fn random_throw(
    server: &TickServer,
    name: &str,
    item: &str,
    speed: f64,
    hit_tick: u32,
    after_hit: u32,
    mode: &'static str,
) -> Result<Report> {
    let mut s = start(
        server,
        &[
            ("Alpha", mode, "8.5 -60 0.5 -90 0"),
            ("Bravo", "creative", "-3.5 -60 3.5 0 0"),
        ],
        EntityRender::PROJECTILES_NO_MOTION,
    )
    .await?;
    let x = wall_start(speed, 0.99, hit_tick);
    build(
        &mut s,
        &[
            wall(),
            format!("tp Alpha {x} -60 0.5 -90 0"),
            give("Alpha", "weapon.mainhand", item),
        ],
    )
    .await?;
    s.wait(Duration::from_millis(500)).await?;
    use_main(&mut s, &format!("throw {name}"), "Alpha", -90.0, 0.0, None).await?;
    let summoned = s.labels().spawn_count();
    s.steps(&format!("{name} flight"), hit_tick + after_hit)
        .await?;
    s.wait(Duration::from_millis(500)).await?;
    finish(s, &move |line: &str| {
        // The orbs a creative player collects come at random times: their `set_experience`
        // lines are left out with them.
        only_summoned(line, summoned)
            .filter(|l| !l.starts_with("set_experience "))
            .and_then(|l| throw_lines(&l))
    })
    .await
}

fn egg(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(random_throw(server, "egg", "egg 3", 1.5, 3, 3, "survival"))
}

/// A thrown egg (its chicks are random and left out; see the module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn projectiles_egg() {
    differential("projectiles_egg", &TickSetup::default(), egg);
}

fn bottle(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(random_throw(
        server,
        "experience bottle",
        "experience_bottle 3",
        0.7 * 20.0_f64.to_radians().cos(),
        4,
        // Long enough for the drawn orbs of every throw to reach the thrower.
        10,
        "creative",
    ))
}

/// A thrown experience bottle by a creative player (its orbs are random, as is when
/// they reach a survival player; they are left out; see the module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn projectiles_bottle() {
    differential("projectiles_bottle", &TickSetup::default(), bottle);
}

// ---------------------------------------------------------------------------------------------
// projectiles_fishing (the fishing rod: cast, hook in water, reel in)
// ---------------------------------------------------------------------------------------------

/// A survival player casts a fishing rod straight down into a pool, the hook spawns (its
/// `add_entity` data is its owner's id) and bobs for a few ticks (the first bite waits at least
/// 100 ticks, so none comes), then reels in: the retrieve sound and the removal. The cast's
/// motion is random (`triangle` draws), so motions are hidden; the hook's start, its spawn
/// bundle, the sounds and the removal are compared as event lines. A bite is random (100 to 600
/// ticks), so the catch itself is covered by Plank's unit tests.
async fn fishing_script(server: &TickServer) -> Result<Report> {
    let mut s = start(
        server,
        &[("Alpha", "survival", "0.5 -60 4.5 180 90")],
        EntityRender::PROJECTILES_NO_MOTION,
    )
    .await?;
    build(
        &mut s,
        &[
            fill(p(-3, -62, -3), p(3, -61, 3), "water"),
            give("Alpha", "weapon.mainhand", "fishing_rod"),
        ],
    )
    .await?;
    s.wait(Duration::from_millis(500)).await?;
    use_main(&mut s, "cast", "Alpha", 180.0, 90.0, None).await?;
    s.steps("hook flight", 6).await?;
    use_main(&mut s, "reel in", "Alpha", 180.0, 90.0, None).await?;
    s.steps("after reel in", 2).await?;
    s.wait(Duration::from_millis(500)).await?;
    finish(s, &|line: &str| throw_lines(line)).await
}

fn fishing(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(fishing_script(server))
}

/// A fishing rod cast into water and reeled in (see [`fishing_script`]).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn projectiles_fishing() {
    differential("projectiles_fishing", &TickSetup::default(), fishing);
}

// ---------------------------------------------------------------------------------------------
// projectiles_pearl_relog (case 17, the player file)
// ---------------------------------------------------------------------------------------------

fn pearl_relog(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(pearl_relog_script(server))
}

/// The pearls of the level as snapshot lines (position and motion).
async fn pearl_lines(s: &mut TickScript<'_>) -> Result<Vec<String>> {
    Ok(saved_of(s, &shot_chunks(), &["ender_pearl"])
        .await?
        .iter()
        .map(|e| entity_text(e, &["Pos", "Motion", "LeftOwner"]))
        .collect())
}

/// The entity type id of `minecraft:ender_pearl`.
fn pearl_type() -> i32 {
    plank_data::entities::entity_type_id("minecraft:ender_pearl")
        .map(i32::from)
        .expect("the ender pearl entity type")
}

/// Whether `packet` spawns a pearl.
fn is_pearl_spawn(packet: &Captured) -> bool {
    packet.state == State::Play
        && packet.id == cb::ADD_ENTITY
        && decode_exact::<AddEntity>(&packet.body)
            .is_ok_and(|add| add.entity_type.0 == pearl_type())
}

/// Pumps `session` until `done` holds or 30 s pass.
async fn pump_session_until(
    session: &mut Session,
    what: &str,
    mut done: impl FnMut(&Session) -> bool,
) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if done(session) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            bail!("{what}: still not observed after 30 s");
        }
        session.pump_for(Duration::from_millis(20)).await?;
    }
}

/// The number of `ticking_step` packets `session` received.
fn ticking_steps(session: &Session) -> usize {
    session
        .trace()
        .packets
        .iter()
        .filter(|packet| packet.state == State::Play && packet.id == cb::TICKING_STEP)
        .count()
}

async fn pearl_relog_script(server: &TickServer) -> Result<Report> {
    let mut s = start(
        server,
        &[("Alpha", "creative", "-3.5 -60 3.5 0 0")],
        EntityRender::PROJECTILES_NO_MOTION,
    )
    .await?;
    let x = wall_start(1.5, 0.99, 8);
    let target = [x, -60.0, 0.5];
    let addr = server.addr();
    let mut delta = Session::join_op(addr, "Delta", OPERATOR_LEVEL).await?;
    build(
        &mut s,
        &[
            wall(),
            "gamemode survival Delta".to_owned(),
            format!("tp Delta {x} -60 0.5 -90 0"),
            give("Delta", "weapon.mainhand", "ender_pearl 2"),
        ],
    )
    .await?;
    // The teleport arrived and was confirmed (the client answers 100 ms after receiving it).
    pump_session_until(&mut delta, "Delta's teleport", |session| {
        session.position().is_some_and(|pos| {
            (pos[0] - target[0]).abs() < 1e-6
                && (pos[1] - target[1]).abs() < 1e-6
                && (pos[2] - target[2]).abs() < 1e-6
        })
    })
    .await?;

    // Delta throws at the wall 11 blocks away: the pearl needs 8 ticks to get there.
    let marks = s.begin();
    delta
        .use_item(InteractionHand::MainHand, -90.0, 0.0)
        .await?;
    // Alpha sees the spawned pearl: the throw reached the server.
    let mark = marks[0];
    pump_session_until(s.session("Alpha")?, "the thrown pearl", |session| {
        session
            .trace()
            .packets
            .get(mark..)
            .unwrap_or_default()
            .iter()
            .any(is_pearl_spawn)
    })
    .await?;
    s.end("Delta throws", &marks).await?;
    for i in 1..=3 {
        let before_step = ticking_steps(&delta);
        s.step(&format!("flight {i}")).await?;
        pump_session_until(&mut delta, "Delta's next ticking_step", |session| {
            ticking_steps(session) > before_step
        })
        .await?;
    }
    let before = pearl_lines(&mut s).await?;

    // The pearl leaves with its owner and is saved in the player's file: wait until it is
    // gone from the level instead of a fixed sleep.
    let marks = s.begin();
    drop(delta.disconnect().await?);
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let away = pearl_lines(&mut s).await?;
        if away.is_empty() {
            break;
        }
        if Instant::now() >= deadline {
            bail!("the pearl did not leave the level within 30 s");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    s.end("Delta quits", &marks).await?;
    let away = pearl_lines(&mut s).await?;
    s.put("pearls while Delta is away", away.len().to_string());

    // It comes back where it was and flies on: wait until the saved pearl is restored and
    // Alpha has seen it spawn again.
    let marks = s.begin();
    let mut delta = Session::join_op(addr, "Delta", OPERATOR_LEVEL).await?;
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let restored = pearl_lines(&mut s).await?;
        if !before.is_empty() && restored == before {
            break;
        }
        if Instant::now() >= deadline {
            bail!("the pearl was not restored on rejoin within 30 s: {restored:?}");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let mark = marks[0];
    pump_session_until(s.session("Alpha")?, "the restored pearl", |session| {
        session
            .trace()
            .packets
            .get(mark..)
            .unwrap_or_default()
            .iter()
            .any(is_pearl_spawn)
    })
    .await?;
    s.end("Delta rejoins", &marks).await?;
    let after = pearl_lines(&mut s).await?;
    s.put(
        "check: the pearl comes back where and how it was",
        (!before.is_empty() && before == after).to_string(),
    );
    for i in 4..=11 {
        let before_step = ticking_steps(&delta);
        s.step(&format!("flight {i}")).await?;
        pump_session_until(&mut delta, "Delta's next ticking_step", |session| {
            ticking_steps(session) > before_step
        })
        .await?;
    }
    let gone = pearl_lines(&mut s).await?;
    s.put("pearls after the impact", gone.len().to_string());
    // The pearl's impact teleports its owner: wait for Delta's position update.
    pump_session_until(&mut delta, "the impact teleport", |session| {
        session
            .position()
            .is_some_and(|pos| (pos[0] - target[0]).abs() > 0.25)
    })
    .await?;
    drop(delta.disconnect().await?);
    finish(s, &throw_lines).await
}

/// A pearl in flight across its owner's relog (see the module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn projectiles_pearl_relog() {
    differential(
        "projectiles_pearl_relog",
        &TickSetup::default().with_operators(&["Delta"]),
        pearl_relog,
    );
}

// ---------------------------------------------------------------------------------------------
// projectiles_tridents (case 17 variants: throw, hit, Loyalty, Riptide)
// ---------------------------------------------------------------------------------------------

fn tridents(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(tridents_script(server))
}

/// Alpha draws the trident or bow in its hand at `pitch` and releases it at once, both within
/// one server tick, recorded as `label`. A tracker pass sends the newest synched data only, so
/// the using flag set and cleared within one tick shows once and across two ticks twice: at
/// twenty ticks a second a tick fell between the two packets on one server and not on the
/// other now and then. At one tick a second the command returns well inside the gap between
/// two ticks.
async fn released_within_a_tick(s: &mut TickScript<'_>, label: &str, pitch: f32) -> Result<()> {
    s.command("tick rate 1").await?;
    let marks = s.begin();
    aim(s, "Alpha", -90.0, pitch).await?;
    s.session("Alpha")?
        .use_item(InteractionHand::MainHand, -90.0, pitch)
        .await?;
    release_use(s, "Alpha").await?;
    s.end(label, &marks).await?;
    s.command("tick rate 20").await?;
    Ok(())
}

/// Alpha, under water, draws its Riptide trident, holds it and spins off, recorded as
/// `label`. Its air value goes out in every server tick, so whether the record's first air
/// value shares a packet with the using flag depends on a tick passing before the draw is
/// handled. The record starts and the draw is sent within one gap of a game at one tick a
/// second, so the first tick of the record carries both.
async fn riptide_drawn_within_a_tick(s: &mut TickScript<'_>, label: &str) -> Result<()> {
    s.command("tick rate 1").await?;
    let marks = s.begin();
    aim(s, "Alpha", -90.0, -30.0).await?;
    s.session("Alpha")?
        .use_item(InteractionHand::MainHand, -90.0, -30.0)
        .await?;
    s.query("tick rate 20")?;
    // Long enough for the rest of the slow tick and the ten ticks a draw needs.
    s.wait(Duration::from_millis(2500)).await?;
    release_use(s, "Alpha").await?;
    s.end(label, &marks).await?;
    Ok(())
}

async fn tridents_script(server: &TickServer) -> Result<Report> {
    let mut s = start(
        server,
        &[
            ("Alpha", "survival", "0.5 -60 0.5 -90 0"),
            ("Bravo", "survival", "6.5 -60 0.5 90 0"),
            ("Charlie", "creative", "-4.5 -60 3.5 -90 0"),
        ],
        EntityRender::PROJECTILES_NO_MOTION,
    )
    .await?;
    let chunks = shot_chunks();
    build(&mut s, &[give("Alpha", "weapon.mainhand", "trident")]).await?;
    s.wait(Duration::from_millis(500)).await?;

    // Released at once: nothing is thrown. Held: thrown at Bravo, 8 damage, the trident
    // bounces off.
    released_within_a_tick(&mut s, "trident released at once", 0.0).await?;
    use_main(
        &mut s,
        "trident thrown at Bravo",
        "Alpha",
        -90.0,
        0.0,
        Some(1000),
    )
    .await?;
    let shots = saved_of(&mut s, &chunks, &["trident"]).await?;
    put_shots(
        &mut s,
        "thrown trident",
        &shots,
        &["pickup", "dealtDamage", "PierceLevel"],
        Some((2.3, 2.7)),
    );
    put_direction(&mut s, "thrown trident", &shots, [1.0, 0.0, 0.0]);
    s.steps("trident flight", 4).await?;
    build(
        &mut s,
        &[
            "kill @e[type=minecraft:trident]".to_owned(),
            "effect give Bravo minecraft:instant_health 1 5 true".to_owned(),
            give("Alpha", "weapon.mainhand", "trident"),
        ],
    )
    .await?;
    s.wait(Duration::from_millis(300)).await?;

    // Thrown at the ground, it sticks and Alpha takes it back (its damage is 1).
    use_main(
        &mut s,
        "trident thrown down",
        "Alpha",
        -90.0,
        90.0,
        Some(1000),
    )
    .await?;
    let shots = saved_of(&mut s, &chunks, &["trident"]).await?;
    put_direction(&mut s, "trident thrown down", &shots, [0.0, -1.0, 0.0]);
    s.steps("trident in the ground", 12).await?;
    s.wait(Duration::from_millis(300)).await?;

    // Loyalty III: thrown down, it comes back by itself.
    build(
        &mut s,
        &[
            "kill @e[type=minecraft:trident]".to_owned(),
            give(
                "Alpha",
                "weapon.mainhand",
                "trident[enchantments={loyalty:3}]",
            ),
        ],
    )
    .await?;
    s.wait(Duration::from_millis(300)).await?;
    use_main(
        &mut s,
        "loyalty trident thrown",
        "Alpha",
        -90.0,
        90.0,
        Some(1000),
    )
    .await?;
    s.steps("loyalty return", 30).await?;
    s.wait(Duration::from_millis(300)).await?;

    // Riptide II: on dry land the trident does nothing; in water Alpha is flung (flags 8=4
    // and the spin pose; no trident entity), and the spin ends on the wall clock.
    build(
        &mut s,
        &[
            "kill @e[type=minecraft:trident]".to_owned(),
            give(
                "Alpha",
                "weapon.mainhand",
                "trident[enchantments={riptide:2}]",
            ),
        ],
    )
    .await?;
    s.wait(Duration::from_millis(300)).await?;
    use_main(
        &mut s,
        "riptide on dry land",
        "Alpha",
        -90.0,
        -30.0,
        Some(1000),
    )
    .await?;
    build(
        &mut s,
        &[
            fill(p(-2, -60, -2), p(2, -59, 2), "water"),
            "tp Alpha 0.5 -60 0.5 -90 -30".to_owned(),
        ],
    )
    .await?;
    s.wait(Duration::from_millis(500)).await?;
    riptide_drawn_within_a_tick(&mut s, "riptide in water").await?;
    let marks = s.begin();
    s.wait(Duration::from_millis(1500)).await?;
    s.end("after the spin", &marks).await?;
    put_flag_items(
        &mut s,
        "flags seen while riptiding",
        "riptide in water",
        "Bravo",
    );
    put_flag_items(
        &mut s,
        "flags seen after the spin",
        "after the spin",
        "Bravo",
    );
    let thrown = saved_of(&mut s, &chunks, &["trident"]).await?;
    s.put("tridents after riptide", thrown.len().to_string());

    // A `use_item` alone: Paper snaps the player to the packet's rotation, so a trident
    // released later flies the way that use looked (Plank keeps the last rotation a movement
    // packet carried).
    build(
        &mut s,
        &[
            fill(p(-2, -60, -2), p(2, -59, 2), "air"),
            "tp Alpha 0.5 -60 0.5 -90 0".to_owned(),
            give("Alpha", "weapon.mainhand", "trident"),
        ],
    )
    .await?;
    s.wait(Duration::from_millis(500)).await?;
    aim(&mut s, "Alpha", -90.0, 0.0).await?;
    let marks = s.begin();
    s.session("Alpha")?
        .use_item(InteractionHand::MainHand, -90.0, 90.0)
        .await?;
    s.wait(Duration::from_millis(1000)).await?;
    release_use(&mut s, "Alpha").await?;
    s.end("trident used without a look", &marks).await?;
    let shots = saved_of(&mut s, &chunks, &["trident"]).await?;
    s.put(
        "check: a use_item alone aims the release",
        shots
            .iter()
            .all(|e| e.numbers("Motion").is_some_and(|v| v[1] < -1.0))
            .to_string(),
    );
    finish(s, &throw_lines).await
}

/// Tridents: throw, hit, ground and pickup, Loyalty and Riptide (see the module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn projectiles_tridents() {
    differential("projectiles_tridents", &TickSetup::default(), tridents);
}

// ---------------------------------------------------------------------------------------------
// projectiles_wind_impulse (case 18: the thrower is pushed)
// ---------------------------------------------------------------------------------------------

fn wind_impulse(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(wind_impulse_script(server))
}

/// The knockback numbers of the `explode` lines `name` received in the records labelled
/// `prefix…` (`knockback (x, y, z)`), each as three numbers.
fn knockbacks(s: &TickScript<'_>, prefix: &str, name: &str) -> Vec<[f64; 3]> {
    full_lines(s, prefix, name)
        .iter()
        .filter(|l| l.starts_with("explode "))
        .filter_map(|l| {
            let at = l.find("knockback (")? + "knockback (".len();
            let end = at + l[at..].find(')')?;
            let numbers: Vec<f64> = l[at..end]
                .split(',')
                .filter_map(|n| n.trim().parse().ok())
                .collect();
            <[f64; 3]>::try_from(numbers).ok()
        })
        .collect()
}

async fn wind_impulse_script(server: &TickServer) -> Result<Report> {
    let mut s = start(
        server,
        &[
            ("Alpha", "survival", "0.5 -60 0.5 -90 90"),
            ("Bravo", "creative", "-6.5 -60 3.5 0 0"),
        ],
        EntityRender::PROJECTILES_NO_MOTION,
    )
    .await?;
    build(&mut s, &[give("Alpha", "weapon.mainhand", "wind_charge 4")]).await?;
    s.wait(Duration::from_millis(500)).await?;

    // Thrown at the floor under the thrower's feet: the burst pushes it up and the second use
    // 10 ticks later is allowed again (the cooldown line itself is compared in the throws).
    use_main(&mut s, "throw down", "Alpha", -90.0, 90.0, None).await?;
    s.steps("burst", 4).await?;
    let pushes = knockbacks(&s, "burst", "Alpha");
    s.put(
        "check: the burst pushes the thrower up",
        (pushes.len() == 1
            && pushes[0][1] > 0.3
            && pushes[0][0].abs() < 0.3
            && pushes[0][2].abs() < 0.3)
            .to_string(),
    );
    let bravo = knockbacks(&s, "burst", "Bravo");
    s.put(
        "check: the watcher is not pushed",
        bravo.is_empty().to_string(),
    );
    s.wait(Duration::from_millis(1000)).await?;
    // A burst in the air (thrown up): nothing to push against.
    use_main(&mut s, "throw up", "Alpha", -90.0, -90.0, None).await?;
    s.steps("burst up", 3).await?;
    finish(s, &throw_lines).await
}

/// A wind charge thrown at the thrower's feet (see the module documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn projectiles_wind_impulse() {
    differential(
        "projectiles_wind_impulse",
        &TickSetup::default(),
        wind_impulse,
    );
}

// ---------------------------------------------------------------------------------------------
// projectiles_fireworks_players (case 19 used by players, elytra gliding and wear)
// ---------------------------------------------------------------------------------------------

fn fireworks_players(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(fireworks_players_script(server))
}

/// A client's movement: `move_player_pos` with no flags (in the air) and `client_tick_end`.
async fn move_in_air(s: &mut TickScript<'_>, who: &str, pos: [f64; 3]) -> Result<()> {
    let session = s.session(who)?;
    session
        .send(&MovePlayerPos {
            x: pos[0],
            y: pos[1],
            z: pos[2],
            flags: 0,
        })
        .await?;
    session.send(&ClientTickEnd).await
}

async fn fireworks_players_script(server: &TickServer) -> Result<Report> {
    let mut s = start(
        server,
        &[
            ("Alpha", "survival", "0.5 -60 0.5 -90 0"),
            ("Bravo", "creative", "-6.5 -60 3.5 0 0"),
        ],
        EntityRender::PROJECTILES_NO_MOTION,
    )
    .await?;
    let chunks = shot_chunks();
    let rocket = "firework_rocket[fireworks={flight_duration:1,explosions:[{shape:\"small_ball\",colors:[I;16711680]}]}] 8";
    build(
        &mut s,
        &[
            give("Alpha", "weapon.mainhand", rocket),
            give("Alpha", "hotbar.1", "elytra"),
        ],
    )
    .await?;
    // Shift-click the elytra (menu slot 37) onto the chest slot.
    let click = Click::pickup(0, 37, 0).input(ClickType::QuickMove);
    let marks = s.begin();
    s.session("Alpha")?.click(&click).await?;
    s.end("equip the elytra", &marks).await?;
    s.wait(Duration::from_millis(500)).await?;

    // A rocket used on the floor: it spawns at the clicked point pushed along the face, with a
    // random life of 20 to 31 ticks.
    s.use_on_step_handled("rocket on the floor", "Alpha", p(4, -61, 0), 1)
        .await?;
    let rockets = saved_of(&mut s, &chunks, &["firework_rocket"]).await?;
    put_shots(&mut s, "floor rocket", &rockets, &["Pos"], None);
    let lives: Vec<bool> = rockets
        .iter()
        .map(|e| {
            e.get("LifeTime")
                .and_then(plank_nbt::Tag::as_i64)
                .is_some_and(|l| (20..=31).contains(&l))
        })
        .collect();
    s.put(
        "check: the rocket's life is 20..31 ticks",
        (lives == [true]).to_string(),
    );
    s.steps("rocket flight", 2).await?;
    build(
        &mut s,
        &["kill @e[type=minecraft:firework_rocket]".to_owned()],
    )
    .await?;

    // Gliding: up in the air with an elytra, start gliding as a client does (a jump in the
    // air), then use a rocket.
    build(&mut s, &["tp Alpha 0.5 -45 0.5 -90 0".to_owned()]).await?;
    s.wait(Duration::from_millis(500)).await?;
    let id = s
        .session("Alpha")?
        .trace()
        .own_entity_id()
        .context("Alpha has no entity id")?;
    let marks = s.begin();
    move_in_air(&mut s, "Alpha", [0.5, -45.0, 0.5]).await?;
    s.session("Alpha")?
        .send(&PlayerCommand {
            entity_id: VarInt(id),
            action: VarInt(player_command_action::START_FALL_FLYING),
            data: VarInt(0),
        })
        .await?;
    // A move after the start: the server's floating check exempts a gliding player only for
    // the moves it receives while it glides.
    move_in_air(&mut s, "Alpha", [0.5, -45.0, 0.5]).await?;
    s.end("start gliding", &marks).await?;
    use_main(&mut s, "rocket while gliding", "Alpha", -90.0, 0.0, None).await?;
    s.steps("boost flight", 3).await?;
    // The elytra wears on the wall clock (one point per second of flight): a count in a range
    // instead of the equipment lines, which come when the second ends.
    let marks = s.begin();
    s.wait(Duration::from_millis(2500)).await?;
    s.end("gliding for a while", &marks).await?;
    let wear = full_lines(&s, "gliding for a while", "Bravo")
        .iter()
        .filter(|l| l.starts_with("equipment @Alpha") && l.contains("elytra"))
        .count();
    s.put(
        "check: the elytra wore 1 to 4 times in 2.5 s",
        (1..=4).contains(&wear).to_string(),
    );
    finish(s, &|line: &str| {
        scaffold_lines(line)
            .filter(|l| !(l.starts_with("equipment @Alpha") && l.contains("elytra {damage")))
            .and_then(|l| launch_blurred(&l))
    })
    .await
}

/// Fireworks used on a block and by a gliding player, elytra wear (see the module
/// documentation).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn projectiles_fireworks_players() {
    differential(
        "projectiles_fireworks_players",
        &TickSetup::default(),
        fireworks_players,
    );
}

// =============================================================================================
// Potions on mobs: splash, lingering and water bottles reach every living entity
// =============================================================================================
//
// Mobs are summoned without AI at night (a zombie burns in daylight), eight blocks apart so no
// potion reaches the next mob, and a potion is thrown at each. The effects, health, fire and air
// of every mob are compared from the saved entities, and `check:` rows hold that each potion was
// really thrown and gone, and what each mob took.

/// One mob and the potion thrown at it.
struct MobCase {
    tag: &'static str,
    mob: &'static str,
    /// Extra SNBT of the mob (`,Key:value`).
    nbt: &'static str,
    /// `splash_potion` or `lingering_potion`.
    thrown: &'static str,
    potion: &'static str,
    /// The effect (`minecraft:` id) the mob must have afterwards on both servers, if any, and
    /// whether it must be there.
    effect: Option<(&'static str, bool)>,
}

const MOB_KEYS: &[&str] = &["active_effects", "Health", "Fire", "Air"];

#[allow(clippy::cast_precision_loss, reason = "small slot numbers")]
async fn mob_potions_script(server: &TickServer, cases: &[MobCase], ticks: u32) -> Result<Report> {
    let mut s = start(
        server,
        &[("Alpha", "creative", "0.5 -60 0.5 0 0")],
        EntityRender::PROJECTILES,
    )
    .await?;
    build(&mut s, &["time set midnight".to_owned()]).await?;
    let slot = |i: usize| -24.5 + 8.0 * i as f64;
    for (i, case) in cases.iter().enumerate() {
        let nbt = format!(",NoAI:1b,Silent:1b,PersistenceRequired:1b{}", case.nbt);
        summon(&mut s, case.tag, case.mob, [slot(i), -60.0, 8.5], &nbt).await?;
    }
    s.wait(Duration::from_millis(500)).await?;
    let mut thrown = Vec::new();
    for (i, case) in cases.iter().enumerate() {
        let tag = format!("{}_potion", case.tag);
        let seen = summon(
            &mut s,
            &tag,
            case.thrown,
            [slot(i), -58.5, 8.5],
            &format!(
                "{},Item:{}",
                motion([0.0, -0.5, 0.0]),
                stack(case.thrown, 1, &potion(case.potion))
            ),
        )
        .await?;
        thrown.push((tag, seen != "unseen"));
    }
    s.steps("throw", ticks).await?;
    let chunks = chunks_between(p(-32, -60, -16), p(31, -60, 31));
    let entities = s.saved_entity_list(&chunks).await?;
    for (case, (potion_tag, seen)) in cases.iter().zip(&thrown) {
        let mob = entities.iter().find(|e| tag_of(e) == case.tag);
        let mut text = mob.map_or_else(|| "-".to_owned(), |e| entity_text(e, MOB_KEYS));
        if case.mob == "enderman" {
            // A hurt enderman teleports at random (maybe out of the saved chunks): the row is
            // "gone or hurt"; the exact damage is the blaze's row.
            let gone_or_hurt = mob.is_none_or(|e| e.float("Health").is_some_and(|h| h < 40.0));
            text = format!("gone or hurt={gone_or_hurt}");
        }
        s.put(
            format!("mob {} after {}", case.tag, case.potion),
            text.clone(),
        );
        s.put(
            format!("{CHECK}{} was thrown", case.potion_label(potion_tag)),
            seen.to_string(),
        );
        if case.thrown == "splash_potion" {
            let gone = !entities.iter().any(|e| tag_of(e) == *potion_tag);
            s.put(
                format!("{CHECK}{} landed", case.potion_label(potion_tag)),
                gone.to_string(),
            );
        }
        if let Some((effect, present)) = case.effect {
            s.put(
                format!(
                    "{CHECK}{} {} {effect}",
                    case.tag,
                    if present { "has" } else { "lacks" }
                ),
                (text.contains(effect) == present).to_string(),
            );
        }
    }
    finish(s, &|_: &str| None).await
}

impl MobCase {
    fn potion_label(&self, tag: &str) -> String {
        format!("{} {} ({tag})", self.thrown, self.potion)
    }
}

fn mob_potions(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(async move {
        let cases = [
            MobCase {
                tag: "cow_poison",
                mob: "cow",
                nbt: "",
                thrown: "splash_potion",
                potion: "poison",
                effect: Some(("minecraft:poison", true)),
            },
            MobCase {
                tag: "cow_regen",
                mob: "cow",
                nbt: "",
                thrown: "splash_potion",
                potion: "regeneration",
                effect: Some(("minecraft:regeneration", true)),
            },
            MobCase {
                tag: "zombie_healing",
                mob: "zombie",
                nbt: ",Health:20f",
                thrown: "splash_potion",
                potion: "healing",
                effect: None,
            },
            MobCase {
                tag: "cow_cloud",
                mob: "cow",
                nbt: "",
                thrown: "lingering_potion",
                potion: "poison",
                effect: Some(("minecraft:poison", true)),
            },
        ];
        mob_potions_script(server, &cases, 60).await
    })
}

/// Splash and lingering poison and regeneration on a cow, healing on a zombie (it hurts the undead).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn projectiles_potions_on_mobs() {
    differential(
        "projectiles_potions_on_mobs",
        &TickSetup::default(),
        mob_potions,
    );
}

fn water_bottles(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(async move {
        let cases = [
            MobCase {
                tag: "burning_pig",
                mob: "pig",
                nbt: ",Fire:400s",
                thrown: "splash_potion",
                potion: "water",
                effect: None,
            },
            MobCase {
                tag: "enderman",
                mob: "enderman",
                nbt: "",
                thrown: "splash_potion",
                potion: "water",
                effect: None,
            },
            MobCase {
                tag: "blaze",
                mob: "blaze",
                nbt: "",
                thrown: "splash_potion",
                potion: "water",
                effect: None,
            },
            MobCase {
                tag: "axolotl",
                mob: "axolotl",
                nbt: ",Air:100",
                thrown: "splash_potion",
                potion: "water",
                effect: None,
            },
        ];
        mob_potions_script(server, &cases, 12).await
    })
}

/// A water bottle on a burning pig, an enderman, a blaze and a dry axolotl.
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn projectiles_water_on_mobs() {
    differential(
        "projectiles_water_on_mobs",
        &TickSetup::default(),
        water_bottles,
    );
}

fn immunity(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(async move {
        let case = |tag, mob, thrown, potion, effect| MobCase {
            tag,
            mob,
            nbt: "",
            thrown,
            potion,
            effect: Some(effect),
        };
        let cases = [
            case(
                "zombie_poison",
                "zombie",
                "splash_potion",
                "poison",
                ("minecraft:poison", false),
            ),
            case(
                "zombie_regen",
                "zombie",
                "splash_potion",
                "regeneration",
                ("minecraft:regeneration", false),
            ),
            case(
                "silverfish_infested",
                "silverfish",
                "splash_potion",
                "infested",
                ("minecraft:infested", false),
            ),
            case(
                "slime_oozing",
                "slime",
                "splash_potion",
                "oozing",
                ("minecraft:oozing", false),
            ),
            case(
                "cow_poison",
                "cow",
                "splash_potion",
                "poison",
                ("minecraft:poison", true),
            ),
            case(
                "zombie_cloud",
                "zombie",
                "lingering_potion",
                "poison",
                ("minecraft:poison", false),
            ),
            case(
                "zombie_slowness",
                "zombie",
                "splash_potion",
                "slowness",
                ("minecraft:slowness", true),
            ),
        ];
        mob_potions_script(server, &cases, 40).await
    })
}

/// Poison and regeneration on a zombie, infested on a silverfish and oozing on a slime are
/// refused; a cow takes poison and a zombie slowness.
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn projectiles_potions_immunity() {
    differential(
        "projectiles_potions_immunity",
        &TickSetup::default(),
        immunity,
    );
}
