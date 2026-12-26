//! M10 W5-SL: living players on a throwaway Paper 26.3 and an in-process Plank, at the real
//! 20 ticks per second (M10 design §3 W5 row SL, §4, D21–D35; spikes S9–S15 and S21 in
//! `reference/m10-research/spikes-m10.md`).
//!
//! Players are never frozen by `/tick freeze`, so each scenario runs in real time with scripted
//! survival clients ([`plank_testkit::living_cases`]) and is compared as **sequences of
//! observed values per event**: every packet a player received since the case began, normalised
//! by [`LivingCrew::lines`] (noise left out, entities named by spawn order, random sound pitches and
//! random volumes hidden, `update_attributes` compared as a set of attributes — Paper's order is
//! a per-start hash order, D21 — and each run of effect packets of one tick compared as a set —
//! Paper ticks a player's effects in hash-map order, D27). The rows are **per packet kind**
//! (each synched data value and each attribute counts as a kind of its own), so how a server
//! groups values into packets inside one tick is not compared; where the order is the subject
//! (a death, a respawn) an `order` row lists the landmark packets in order. Rows named
//! `(ticks) …` carry the tick of each value after the first of its kind; they must have the same
//! length on both servers and agree within two ticks plus 10 % (the scripted client's arrival
//! jitter and the script's RCON round trips between two events of a kind). Cases that
//! a wall-clock stretch cuts (a player standing in fire for two seconds) keep only their first
//! events of the named packets, which no jitter can change. Rows named `(server ticks) …`
//! ([`food_and_eating`], [`death_and_respawn`] and [`effects_and_totems`]) carry real server
//! ticks instead, read from a clock in the packet stream ([`LivingCrew::start_clock`]), and
//! must be equal; there every step of the client or the script starts a part of its own.
//!
//! * [`damage_and_armor`]: `/damage` and its cooldown branch (5, 5, 7 at once and 150 ms apart),
//!   difficulty scaling of a mob source (an armor stand) at easy, normal, hard and peaceful (the
//!   refusal), the armor and toughness grid through attribute bases, diamond armor with
//!   Protection IV against `player_attack`, resistance I–V and absorption II (D22, D23).
//! * [`falls`]: scripted falls of 3, 4, 10 and 23.5 blocks onto stone and 10 blocks onto hay,
//!   slime, a bed, water, honey and powder snow, 4 onto an upward dripstone, the landing move's
//!   own delta, Feather Falling IV, `fall_damage false` and creative (D25).
//! * [`contact_and_air`]: fire, lava (to death), cactus, magma standing and sneaking, a sweet
//!   berry bush still and moving, a lit campfire, powder snow to 140 frozen ticks, drowning,
//!   breath of the nautilus holding the air and water breathing refilling it, suffocation in
//!   sand and none in glass, and the void in creative (D11, D24).
//! * [`food_and_eating`]: hunger timelines with Paper's duplicate `set_health` on each food
//!   decrement, the saturation effect, natural regeneration and starvation; eating bread, a
//!   golden apple, a cake slice, a honey bottle, suspicious stew, chorus fruit and milk (D28–D30,
//!   D33).
//! * [`effects_and_totems`]: `/effect give` flags and their packets to the player and an
//!   observer, a refused weaker effect, `/effect clear`, the hidden chain, the 600-tick refresh,
//!   absorption removed at zero, poison stopping at 1, instant health at full and instant damage,
//!   a totem in each hand, weaving on a player's and on a mob's death, and infested
//!   letting silverfish out under repeated hurts (D27, D31, D33's `update_attributes` snapshot).
//! * [`death_and_respawn`]: the death order with an inventory, armor, experience and an open
//!   chest, the body removed after 20 ticks, the respawn sequence, `keep_inventory`,
//!   `show_death_messages false`, a fall death, a plain `/spawnpoint`, a bed, a missing bed, an
//!   overworld anchor, `immediate_respawn`, the load window and `/kill` through a totem (D31,
//!   D32).
//!
//! Rows named `check: …` hold a property that must be `true` on both servers; every other row
//! must be equal. Real differences are pinned in [`KNOWN_LIVING`] with the reason; a Plank bug a
//! scenario found is pinned with "plank bug, reported".
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_living::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear scripts.
#![allow(
    clippy::too_many_lines,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation
)]

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use plank_protocol::decode_exact;
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_protocol::packets::play::{InteractionHand, SetEntityData, input_flags};
use plank_testkit::inventory_cases::Expect::{Between, Has, Is, OneOf};
use plank_testkit::inventory_cases::{Expect, Known, Report, clip, compare, rows, side_by_side};
use plank_testkit::living_cases::{
    LANDING_WATCH, LivingCrew, LivingLine, LoadedPolicy, Marks, RespawnPolicy,
    fold_used_stack_resend, server_tick_row, server_ticks_close, tick_offsets, ticks_close,
};
use plank_testkit::tick_cases::{Kind, TickServer, TickSetup, parse_game_time};
use plank_types::BlockPos;

// =============================================================================================
// Known differences
// =============================================================================================

/// Rows where Plank differs from Paper, per test (`(test, pin)`); a pin must cover a row of its
/// test. "Plank bug, reported" marks a difference this suite found that the M10 fix batch owns;
/// the others are recorded differences (`docs/known-differences.md`).
const KNOWN_LIVING: &[(&str, Known)] = &[
    // ---- damage_and_armor
    pin(
        "damage_and_armor",
        "protection_4_player_attack @Bravo sound",
        OneOf(&[
            "sound entity.player.hurt src 7 at (0.5, -60, 0.5) vol 1 | sound block.grass.step src 7 at (0.375, -60, 0.5) vol 0.15 pitch 1.000",
            "sound entity.player.hurt src 7 at (0.5, -60, 0.5) vol 1 | sound block.grass.step src 7 at (0.25, -60, 0.5) vol 0.15 pitch 1.000",
        ]),
        OneOf(&[
            "sound entity.player.hurt src 7 at (0.5, -60, 0.5) vol 1 | sound block.grass.step src 7 at (0.375, -60, 0.5) vol 0.15 pitch 1.000",
            "sound entity.player.hurt src 7 at (0.5, -60, 0.5) vol 1 | sound block.grass.step src 7 at (0.25, -60, 0.5) vol 0.15 pitch 1.000",
        ]),
        KNOCKBACK_STEP,
    ),
    pin(
        "damage_and_armor",
        "(ticks) protection_4_player_attack @Bravo sound",
        OneOf(&["0 1", "0 5", "0 6"]),
        OneOf(&["0 5", "0 6"]),
        KNOCKBACK_STEP,
    ),
    // ---- falls
    // ---- death_and_respawn
    pin(
        "death_and_respawn",
        "respawn sync @Alpha (immediate)",
        Has("self update_attributes/max_health x4"),
        Has("self update_attributes/max_health x4"),
        IMMEDIATE_RACE,
    ),
    pin(
        "death_and_respawn",
        "respawn sync @Bravo (immediate)",
        Has("Alpha update_attributes/max_health x1"),
        Has("Alpha update_attributes/max_health x1"),
        IMMEDIATE_RACE,
    ),
    pin(
        "death_and_respawn",
        "respawn set_entity_motion @Alpha (immediate)",
        OneOf(&[
            "set_entity_motion self (0.0000, 0.0000, 0.0000)",
            "set_entity_motion self (0.0000, -0.0784, 0.0000)",
        ]),
        OneOf(&[
            "set_entity_motion self (0.0000, 0.0000, 0.0000)",
            "set_entity_motion self (0.0000, -0.0784, 0.0000)",
        ]),
        IMMEDIATE_RACE,
    ),
    pin(
        "death_and_respawn",
        "respawn set_entity_motion @Bravo (immediate)",
        OneOf(&[
            "set_entity_motion Alpha (0.0000, 0.0000, 0.0000)",
            "set_entity_motion Alpha (0.0000, -0.0784, 0.0000)",
        ]),
        OneOf(&[
            "set_entity_motion Alpha (0.0000, 0.0000, 0.0000)",
            "set_entity_motion Alpha (0.0000, -0.0784, 0.0000)",
        ]),
        IMMEDIATE_RACE,
    ),
    pin(
        "death_and_respawn",
        "respawn set_health @Alpha (immediate)",
        OneOf(&[
            "set_health 20 food 20 sat 5",
            "set_health 0 food 20 sat 5 | set_health 20 food 20 sat 5",
        ]),
        OneOf(&[
            "set_health 20 food 20 sat 5",
            "set_health 0 food 20 sat 5 | set_health 20 food 20 sat 5",
        ]),
        IMMEDIATE_RACE,
    ),
    pin(
        "death_and_respawn",
        "(server ticks) respawn set_health @Alpha (immediate)",
        OneOf(&["?", "0 ?"]),
        OneOf(&["?", "0 ?"]),
        IMMEDIATE_RACE,
    ),
    pin(
        "death_and_respawn",
        "death orbs total @Alpha (full_inventory)",
        Between(55, 70),
        Between(55, 70),
        ORB_MERGE_RACE,
    ),
    pin(
        "death_and_respawn",
        "death orbs total @Bravo (full_inventory)",
        Between(55, 70),
        Between(55, 70),
        ORB_MERGE_RACE,
    ),
    // ---- effects_and_totems
    pin(
        "effects_and_totems",
        "(server ticks) death update_attributes/max_health @Alpha (weaving)",
        Is("0 0"),
        Is("0 1"),
        TRACKER_ORDER,
    ),
    // ---- food_and_eating
    pin(
        "food_and_eating",
        "eat player_position @Alpha (chorus_fruit)",
        OneOf(&["player_position", "player_position | player_position"]),
        OneOf(&["player_position", "player_position | player_position"]),
        "Paper sometimes follows chorus fruit's random teleport with a second position packet (a correction of the random destination); not a Plank difference",
    ),
    pin(
        "food_and_eating",
        "(server ticks) eat player_position @Alpha (chorus_fruit)",
        Has("0"),
        Has("0"),
        "sometimes equal: the optional second position packet (see the row above), which most \
         runs have on both servers or on neither",
    ),
    pin(
        "food_and_eating",
        "eat order @Alpha (chorus_fruit)",
        OneOf(&[
            "9:use_item_complete > sound > set_health > sound > player_position > 46:teleport_particles > sound > level_event > cooldown > set_health > container_set_slot > player_position > cooldown",
            "9:use_item_complete > sound > set_health > sound > player_position > 46:teleport_particles > sound > level_event > cooldown > set_health > container_set_slot > cooldown",
        ]),
        OneOf(&[
            "9:use_item_complete > sound > set_health > sound > player_position > 46:teleport_particles > sound > level_event > cooldown > set_health > container_set_slot > player_position > cooldown",
            "9:use_item_complete > sound > set_health > sound > player_position > 46:teleport_particles > sound > level_event > cooldown > set_health > container_set_slot > cooldown",
        ]),
        CHORUS_TELEPORT,
    ),
    pin(
        "death_and_respawn",
        "(server ticks) death update_attributes/max_health @Alpha (full_inventory)",
        Is("0 0"),
        Is("0 1"),
        TRACKER_ORDER,
    ),
];

/// A pin of `test`.
const fn pin(
    test: &'static str,
    label: &'static str,
    paper: Expect,
    plank: Expect,
    why: &'static str,
) -> (&'static str, Known) {
    (
        test,
        Known {
            label,
            paper,
            plank,
            why,
        },
    )
}

const TRACKER_ORDER: &str = "reported: the second value goes out with the dying player's tracker in the next tick on both servers, but at another place in it. The tick clock is an entity with a tracker too: Paper runs all trackers in the order the entities were added (the player before the clock), Plank the players' after all others, so there the clock has stepped already (docs/known-differences.md, row \"Tracker order\")";
const KNOCKBACK_STEP: &str = "the grass step sound after the knockback comes from the server-side travel's move at the landing tick; which travel tick emits it (and so which eighth-block quantum its position falls in) depends on the host's tick alignment, on both servers";
const CHORUS_TELEPORT: &str = "the chorus destination is drawn from the eater's unseeded entity random; when the accepted teleport is handled before the position reset of the next tick and the jump is long, either server corrects it with a second position packet, so the packet count varies from run to run on both servers";
const IMMEDIATE_RACE: &str = "sometimes equal: not a difference: with immediate_respawn the client's respawn races the dead player's first tick on both servers (a respawn before it: no set_health 0, no health data 0, the zero motion of the reset; after it: set_health 0 and the restored motion first); Paper showed both across runs, so either outcome is accepted on both sides";
const ORB_MERGE_RACE: &str = "varies between runs on both servers: they merge equal orbs at random as they spawn (D15) and the value an orb shows when first seen depends on how many merged into it later in real time, so the observed total was 62 to 70 on Paper and 63 to 70 on Plank; Plank merges the same way (it showed 63 once), and neither can exceed the 70 of level 10";

// =============================================================================================
// Running and comparing
// =============================================================================================

/// Rows starting with this hold a property that must be `true` on both servers.
const CHECK: &str = "check: ";

/// Rows starting with this hold tick offsets, compared with [`ticks_close`].
const TICKS: &str = "(ticks) ";

/// The ticks two servers' timelines may differ by (plus 10 %).
const TICK_SLACK: i64 = 2;

/// Rows starting with this hold server ticks read from the tick clock
/// ([`LivingCrew::start_clock`]), compared with [`server_ticks_close`]; a `?` is a value
/// without a known server tick ([`Living::count_server_ticks`]), whose time is not compared.
const SERVER_TICKS: &str = "(server ticks) ";

/// The server ticks two servers' timelines may differ by.
const SERVER_TICK_SLACK: i64 = 0;

/// Rows starting with this say whether Paper's meal of the case that follows ended early by
/// its lag rule ([`judge_meal`]); Plank has no such rule, so its value is always `false`.
const LAGGED: &str = "(info) meal cut short by lag: ";

/// Where the tick clock hangs: 16 blocks above the ground, over everyone's head (the highest
/// place a player stands or falls through below it is -50; the fall from -35 is 12 blocks
/// east), and without any effect.
const CLOCK: [f64; 3] = [3.5, -44.0, 3.5];

/// Rows carrying information only, printed but not compared.
const INFO: &str = "(info) ";

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

/// A script: runs on a started server and returns its rows.
type Script = for<'a> fn(&'a TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + 'a>>;

/// Flat, no structures, operators Alpha and Bravo.
fn setup() -> TickSetup {
    TickSetup::default().with_operators(&["Alpha", "Bravo"])
}

/// Starts a server of `kind`, runs `script` on it and stops it.
fn run(kind: Kind, script: Script, started: Option<&dyn Fn()>) -> Report {
    let server =
        TickServer::start(kind, &setup()).unwrap_or_else(|e| panic!("starting {kind:?}: {e:#}"));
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
fn both(script: Script) -> (Report, Report) {
    side_by_side(
        |started| run(Kind::Paper, script, Some(&|| started.now())),
        || run(Kind::Plank, script, None),
    )
}

/// The pins of `test`.
fn known_rows(test: &str) -> Vec<Known> {
    KNOWN_LIVING
        .iter()
        .filter(|(t, _)| *t == test)
        .map(|(_, k)| *k)
        .collect()
}

/// Prints every row and returns every problem: rows that differ outside the pins (tick rows
/// within the slack count as equal), pins that changed or cover nothing, and `check:` rows that
/// are not `true` on a side (outside the pins). `(info)` rows are printed only.
fn problems(test: &str, paper: &Report, plank: &Report) -> Vec<String> {
    let mut compared = Vec::new();
    let all = rows(paper, plank);
    // The meals a lag rule cut short, as the ends of their row labels (`(bread)`).
    let lagged: Vec<String> = all
        .iter()
        .filter(|row| row.paper == "true")
        .filter_map(|row| row.label.strip_prefix(LAGGED)?.split_once(':'))
        .map(|(_, meal)| format!("({meal})"))
        .collect();
    for mut row in all {
        // The ticks of such a meal count the server's lag; how many packets there are and
        // what they hold is still compared, and each side's length in its check row.
        if row.label.starts_with(SERVER_TICKS)
            && lagged.iter().any(|meal| row.label.ends_with(meal.as_str()))
            && row.paper.split(' ').count() == row.plank.split(' ').count()
        {
            row.plank.clone_from(&row.paper);
        }
        if row.label.starts_with(TICKS)
            && row.paper != row.plank
            && ticks_close(&row.paper, &row.plank, TICK_SLACK)
        {
            row.plank.clone_from(&row.paper);
        }
        if row.label.starts_with(SERVER_TICKS)
            && row.paper != row.plank
            && server_ticks_close(&row.paper, &row.plank, SERVER_TICK_SLACK)
        {
            row.plank.clone_from(&row.paper);
        }
        let mark = if row.paper == row.plank { " " } else { "!" };
        println!(
            "{mark} {}\n    Paper: {}\n    Plank: {}",
            row.label,
            clip(&row.paper, 3000),
            clip(&row.plank, 3000)
        );
        if !row.label.starts_with(INFO) {
            compared.push(row);
        }
    }
    let known = known_rows(test);
    let mut failures = compare(&compared, &known);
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

/// Runs `script` on both servers and panics with every problem.
fn differential(test: &str, script: Script) {
    let (mut paper, mut plank) = both(script);
    for (kind, report) in [(Kind::Paper, &mut paper), (Kind::Plank, &mut plank)] {
        without_racy_lines(kind, report);
    }
    let failures = problems(test, &paper, &plank);
    assert!(
        failures.is_empty(),
        "{test}: {} problems\n\n{}",
        failures.len(),
        failures.join("\n\n")
    );
}

// =============================================================================================
// Racy lines
// =============================================================================================

/// The floor block resent unchanged (`block_update` of the grass under the arena): Paper sends
/// it to a player now and then (seen on slow hosts inside the protection case's window), with
/// no change of the world behind it.
const FLOOR_RESEND: &str = "block_update (0, -61, 0) grass_block[snowy=false]";

/// Takes out of `report` the lines whose presence or value depends on the host's speed, never
/// a difference between the servers' rules:
///
/// * a resend of the unchanged floor block ([`FLOOR_RESEND`]), with its tick;
/// * Paper's resend of a completed use's stack to the trackers (`eat set_equipment
///   @<watcher>`), in Paper's report only ([`fold_used_stack_resend`]).
fn without_racy_lines(kind: Kind, report: &mut Report) {
    let mut drop_ticks: Vec<(String, Vec<usize>)> = Vec::new();
    for (label, value) in &mut report.rows {
        if label.starts_with(TICKS) {
            continue;
        }
        let entries: Vec<&str> = value.split(" | ").collect();
        let floor: Vec<usize> = entries
            .iter()
            .enumerate()
            .filter(|(_, e)| **e == FLOOR_RESEND)
            .map(|(i, _)| i)
            .collect();
        if !floor.is_empty() {
            let kept: Vec<&str> = entries
                .iter()
                .enumerate()
                .filter(|(i, _)| !floor.contains(i))
                .map(|(_, e)| *e)
                .collect();
            *value = kept.join(" | ");
            drop_ticks.push((format!("{TICKS}{label}"), floor));
            continue;
        }
        if label.starts_with("eat set_equipment @") {
            let mut fixed = entries.clone();
            fold_used_stack_resend(kind, &mut fixed);
            *value = fixed.join(" | ");
        }
    }
    for (ticks_label, dropped) in drop_ticks {
        if let Some((_, ticks)) = report.rows.iter_mut().find(|(l, _)| *l == ticks_label) {
            let kept: Vec<&str> = ticks
                .split(' ')
                .enumerate()
                .filter(|(i, _)| !dropped.contains(i))
                .map(|(_, t)| t)
                .collect();
            *ticks = kept.join(" ");
        }
    }
    // A row left with nothing was only the racy line: as if it never came.
    report.rows.retain(|(_, value)| !value.is_empty());
}

// =============================================================================================
// Script helpers
// =============================================================================================

fn secs(s: f64) -> Duration {
    Duration::from_secs_f64(s)
}

/// Which lines of a timeline a row keeps.
#[derive(Clone, Copy)]
struct View {
    /// Packet names to keep (empty: every packet).
    packets: &'static [&'static str],
    /// Packet names to leave out.
    skip: &'static [&'static str],
    /// At most this many lines (0: all).
    limit: usize,
    /// A rewrite of each kept line's text (positions of random teleports, …).
    map: fn(&str) -> String,
    /// Whether a line is kept at all (after `packets` and `skip`).
    keep: fn(&LivingLine) -> bool,
    /// The record ends with the server tick of the first line that starts with this: later
    /// lines are left out.
    until: Option<&'static str>,
}

/// Every line.
fn any_line(_: &LivingLine) -> bool {
    true
}

/// Lines other than the motion of dropped items and orbs (random, D31).
fn no_drop_motion(line: &LivingLine) -> bool {
    !(line.packet == "set_entity_motion" && line.text.starts_with("set_entity_motion E"))
}

/// Whether a line spawns an experience orb or shows its value (`E<n> 8=<value>`).
fn is_orb(line: &LivingLine) -> bool {
    (line.packet == "add_entity" && line.text.contains("experience_orb"))
        || (line.packet == "set_entity_data/8" && orb_value(&line.text).is_some())
}

/// The value of an orb's synched value line (`E3 8=17`).
fn orb_value(text: &str) -> Option<u32> {
    text.split_once(" 8=")?.1.parse().ok()
}

/// A death's lines without the random parts: the drops' motion, the orbs (Paper merges equal
/// orbs at random as they spawn, D15: only their total is compared), the removal of dropped
/// entities from the dead player's client and the open chest's sounds ([`chest_rows`]).
fn death_line(line: &LivingLine) -> bool {
    let removed_drop =
        line.packet == "remove_entities" && line.text.starts_with("remove_entities [E");
    let random = is_orb(line) || is_chest_sound(line) || removed_drop;
    no_drop_motion(line) && !random
}

/// The lid of the chest a player dies at: [`chest_rows`] compares it.
fn is_chest_sound(line: &LivingLine) -> bool {
    line.packet == "sound" && line.text.contains("block.chest.")
}

/// The sounds of the chest that was open at a death. It closes in the check of its viewers
/// every 5 ticks from its opening, a client step before the death: so the content is compared,
/// the ticks from the opening to the closing modulo 5, and that it closed at the first check
/// after the death.
fn chest_rows(l: &mut Living, opened: &Marks, death: &Marks, names: &[&str]) -> Result<()> {
    for name in names {
        let chest = |marks: &Marks| -> Result<Vec<LivingLine>> {
            let mut lines = l.crew.lines(marks, name)?;
            lines.retain(is_chest_sound);
            Ok(lines)
        };
        let (all, closing) = (chest(opened)?, chest(death)?);
        let lines = l.crew.lines(death, name)?;
        let died = lines.iter().find(|line| line.text.contains("3:death"));
        let died = died.and_then(|line| line.tick);
        let texts: Vec<&str> = all.iter().map(|line| line.text.as_str()).collect();
        let content = texts.join(" | ");
        let ticks = |from: Option<i64>, to: Option<&LivingLine>| Some(to?.tick? - from?);
        let opening = ticks(all.first().and_then(|o| o.tick), closing.first());
        let phase = opening.map_or_else(|| "?".to_owned(), |t| t.rem_euclid(5).to_string());
        let first = ticks(died, closing.first()).is_some_and(|t| (0..=5).contains(&t));
        l.put(format!("death chest @{name}"), content);
        l.put(format!("death chest @{name} ticks open, modulo 5"), phase);
        l.put(
            format!("{CHECK}death chest @{name} closed at the first check"),
            first.to_string(),
        );
    }
    Ok(())
}

impl View {
    const ALL: Self = Self {
        packets: &[],
        skip: &[],
        limit: 0,
        map: str::to_owned,
        keep: any_line,
        until: None,
    };

    /// Only these packets, all of them.
    const fn only(packets: &'static [&'static str]) -> Self {
        Self {
            packets,
            skip: &[],
            limit: 0,
            map: str::to_owned,
            keep: any_line,
            until: None,
        }
    }

    /// Only the first `limit` of these packets.
    const fn first(packets: &'static [&'static str], limit: usize) -> Self {
        Self {
            packets,
            skip: &[],
            limit,
            map: str::to_owned,
            keep: any_line,
            until: None,
        }
    }

    fn keeps(&self, line: &LivingLine) -> bool {
        let kind = line.packet.split('/').next().unwrap_or(&line.packet);
        (self.packets.is_empty() || self.packets.contains(&kind))
            && !self.skip.contains(&kind)
            && (self.keep)(line)
    }

    /// Every packet but these.
    const fn except(skip: &'static [&'static str]) -> Self {
        Self {
            packets: &[],
            skip,
            limit: 0,
            map: str::to_owned,
            keep: any_line,
            until: None,
        }
    }
}

/// Command feedback broadcast to operators (not a living event).
const ADMIN_CHAT: &str = "chat [chat.type.admin]";

/// Hurts and health.
const HURTS: &[&str] = &["damage_event", "set_health"];

/// Hurts only.
const DAMAGE: &[&str] = &["damage_event"];

/// The players of one script and its rows.
struct Living {
    crew: LivingCrew,
    report: Report,
    /// The server this is.
    kind: Kind,
    /// Whether the tick rows count server ticks ([`Living::count_server_ticks`]).
    server_ticks: bool,
}

impl Living {
    /// Normal difficulty, no natural regeneration, no admin chat; joins `names`; Bravo (when
    /// present) watches from (3.5, -60, 0.5).
    async fn start(server: &TickServer, names: &[&str]) -> Result<Self> {
        let mut crew = LivingCrew::join(server, names).await?;
        crew.rcons(&[
            "difficulty normal",
            "gamerule natural_health_regeneration false",
            "gamerule log_admin_commands false",
        ])
        .await?;
        if names.contains(&"Bravo") {
            crew.teleport("Bravo", 3.5, -60.0, 0.5).await?;
        }
        crew.pump(secs(1.0)).await?;
        Ok(Self {
            crew,
            report: Report::default(),
            server_ticks: false,
            kind: server.kind(),
        })
    }

    /// Starts the tick clock and counts server ticks in the tick rows from here on, not arrival
    /// times. A client loses the clock with its own respawn until it is sent the entities
    /// again: in the rows of that player the values in between show `?` for their tick. Their
    /// content, number and order are compared like all others, their time is **not**.
    async fn count_server_ticks(&mut self) -> Result<()> {
        self.crew.start_clock(CLOCK[0], CLOCK[1], CLOCK[2]).await?;
        self.server_ticks = true;
        Ok(())
    }

    fn marks(&self) -> Marks {
        self.crew.marks()
    }

    fn put(&mut self, label: impl Into<String>, value: impl Into<String>) {
        self.report.put(label, value);
    }

    async fn rcon(&mut self, command: &str) -> Result<String> {
        self.crew.rcon(command).await
    }

    async fn rcons(&mut self, commands: &[&str]) -> Result<()> {
        self.crew.rcons(commands).await?;
        Ok(())
    }

    async fn pump(&mut self, s: f64) -> Result<()> {
        self.crew.pump(secs(s)).await
    }

    async fn heal(&mut self, name: &str) -> Result<()> {
        self.crew.heal(name).await
    }

    /// The lines of `name` since `marks` that `view` keeps.
    fn kept(&self, marks: &Marks, name: &str, view: View) -> Result<Vec<LivingLine>> {
        let mut lines: Vec<LivingLine> = self
            .crew
            .values(marks, name)?
            .into_iter()
            .filter(|l| !l.text.starts_with(ADMIN_CHAT) && view.keeps(l))
            .map(|mut l| {
                l.text = (view.map)(&l.text);
                l
            })
            .collect();
        if let Some(start) = view.until
            && let Some(end) = lines.iter().position(|l| l.text.starts_with(start))
        {
            let last = lines[end].tick;
            let mut index = 0;
            lines.retain(|l| {
                let kept = index <= end
                    || (!l.text.starts_with(start) && l.tick.is_some() && l.tick <= last);
                index += 1;
                kept
            });
        }
        if view.limit > 0 {
            lines.truncate(view.limit);
        }
        Ok(lines)
    }

    /// Pumps until `name` has received as many lines as `view` keeps at most since `marks`:
    /// a record with a fixed number of lines must not end before its last one. A server that
    /// never sends them is recorded short after 60 s, and the rows show it.
    async fn until_full(&mut self, marks: &Marks, name: &str, view: View) -> Result<()> {
        let deadline = std::time::Instant::now() + secs(60.0);
        while self.kept(marks, name, view)?.len() < view.limit
            && std::time::Instant::now() <= deadline
        {
            self.pump(0.1).await?;
        }
        Ok(())
    }

    /// A check that the meal of `case` since `marks` took Alpha `ticks` server ticks, from the
    /// start of the use to its end ([`judge_meal`]).
    fn meal(&mut self, case: &str, marks: &Marks, ticks: i64) -> Result<()> {
        let using: Vec<LivingLine> = self
            .crew
            .values(marks, "Alpha")?
            .into_iter()
            .filter(|l| l.packet == "set_entity_data/8" && l.text.starts_with("self "))
            .collect();
        let lasted = match using.as_slice() {
            [first, .., last] => first
                .tick
                .zip(last.tick)
                .map(|(from, to)| (to - from, last.ms - first.ms)),
            _ => None,
        };
        let (value, lagged) = judge_meal(self.kind, lasted, ticks);
        self.put(format!("{CHECK}{case} meal length"), value);
        self.put(format!("{LAGGED}{case}"), lagged.to_string());
        Ok(())
    }

    /// The server tick of the last packet `name` has received.
    fn tick_now(&self, name: &str) -> Result<Option<i64>> {
        Ok(self.crew.server_ticks(name)?.last().copied().flatten())
    }

    /// The server tick of the first synced data `name` was sent about itself from trace
    /// position `mark` on: when the server acted on what the client sent there.
    fn tick_of_own_data(&self, name: &str, mark: usize) -> Result<Option<i64>> {
        let player = self.crew.get(name)?;
        let own = player.entity_id();
        let at = player.trace().packets.iter().skip(mark).position(|p| {
            p.id == cb::SET_ENTITY_DATA
                && decode_exact::<SetEntityData>(&p.body).is_ok_and(|d| d.entity_id.0 == own)
        });
        let ticks = self.crew.server_ticks(name)?;
        Ok(at.and_then(|at| ticks.get(mark + at).copied().flatten()))
    }

    /// A check that the first hurt of `name` since `marks` came `expected` server ticks after
    /// tick `from`.
    fn onset(
        &mut self,
        case: &str,
        marks: &Marks,
        name: &str,
        from: Option<i64>,
        expected: std::ops::RangeInclusive<i64>,
    ) -> Result<()> {
        let hurt = self.kept(marks, name, View::first(DAMAGE, 1))?;
        let after = hurt
            .first()
            .and_then(|line| line.tick)
            .zip(from)
            .map(|(hurt, from)| hurt - from);
        let value = match after {
            Some(after) if expected.contains(&after) => "true".to_owned(),
            after => format!("{after:?} ticks, expected {expected:?}"),
        };
        self.put(format!("{CHECK}{case} @{name} first hurt in time"), value);
        Ok(())
    }

    /// Reads until the game time advanced by `ticks` (for a script without the tick clock).
    async fn game_ticks(&mut self, ticks: i64) -> Result<()> {
        let start = parse_game_time(&self.rcon("time query gametime").await?)?;
        let deadline = std::time::Instant::now() + secs(60.0);
        while parse_game_time(&self.rcon("time query gametime").await?)? < start + ticks {
            if std::time::Instant::now() > deadline {
                bail!("RUN ERROR: the game time did not advance {ticks} ticks within 60 s");
            }
        }
        Ok(())
    }

    /// [`LivingCrew::fall`] with a server tick between the last move in the air and the
    /// landing move: a fall through a climbable block is harmless only when a tick clears the
    /// fall distance before the landing.
    async fn fall_with_tick(
        &mut self,
        name: &str,
        x: f64,
        z: f64,
        top: f64,
        land_y: f64,
    ) -> Result<()> {
        self.crew.teleport(name, x, top, z).await?;
        let mut y = top;
        while y > land_y {
            y = (y - 1.0).max(land_y);
            self.crew.player(name)?.move_to(x, y, z, false).await?;
            self.crew.ticks(1).await?;
        }
        self.game_ticks(2).await?;
        self.crew.player(name)?.move_to(x, land_y, z, true).await?;
        self.pump(LANDING_WATCH.as_secs_f64()).await
    }

    /// The rows of `name` per packet kind (values of synched data and attributes count as
    /// kinds of their own, see [`LivingCrew::values`]): `<case> @<name> <kind>` with the kept
    /// values in order, and `(ticks) <case> @<name> <kind>` with their ticks after the first
    /// of that kind. The order of different kinds inside one tick is not compared here (see
    /// [`Living::order`]).
    fn record(&mut self, case: &str, marks: &Marks, name: &str, view: View) -> Result<()> {
        let mut lines = self.kept(marks, name, view)?;
        let mut rows = Vec::new();
        if case.starts_with("respawn:") {
            let (counts, values) = sync_summary(&mut lines);
            rows.push((label(case, name, "sync"), counts));
            rows.push((label(case, name, "sync values"), values));
        }
        let own_respawn = self
            .crew
            .values(marks, name)?
            .iter()
            .any(|l| l.packet == "respawn");
        let mut kinds: Vec<&str> = Vec::new();
        for line in &lines {
            if !kinds.contains(&line.packet.as_str()) {
                kinds.push(&line.packet);
            }
        }
        for kind in kinds {
            let of_kind: Vec<LivingLine> =
                lines.iter().filter(|l| l.packet == kind).cloned().collect();
            let texts: Vec<&str> = of_kind.iter().map(|l| l.text.as_str()).collect();
            let (prefix, ticks) = if self.server_ticks {
                let ticks = server_tick_row(&of_kind, own_respawn);
                (
                    SERVER_TICKS,
                    ticks.with_context(|| label(case, name, kind))?,
                )
            } else {
                let ticks = tick_offsets(&of_kind);
                let ticks: Vec<String> = ticks.iter().map(ToString::to_string).collect();
                (TICKS, ticks.join(" "))
            };
            rows.push((label(case, name, kind), texts.join(" | ")));
            rows.push((format!("{prefix}{}", label(case, name, kind)), ticks));
        }
        if rows.is_empty() {
            rows.push((label(case, name, "-"), "-".to_owned()));
        }
        for (label, value) in rows {
            self.put(label, value);
        }
        Ok(())
    }

    /// A row with the order in which `name` received the packets of `landmarks` since
    /// `marks` (entity events by name, repeats of one kind in a row collapsed): the order of
    /// a death or a respawn, where Paper's order is the specification.
    fn order(&mut self, case: &str, marks: &Marks, name: &str, landmarks: &[&str]) -> Result<()> {
        let mut order: Vec<String> = Vec::new();
        for line in self.kept(marks, name, View::ALL)? {
            let kind = line.packet.split('/').next().unwrap_or(&line.packet);
            if !landmarks.contains(&kind) || is_chest_sound(&line) {
                continue;
            }
            let item = if kind == "entity_event" {
                line.text.rsplit(' ').next().unwrap_or(kind).to_owned()
            } else {
                kind.to_owned()
            };
            if order.last() != Some(&item) {
                order.push(item);
            }
        }
        self.put(label(case, name, "order"), order.join(" > "));
        Ok(())
    }

    /// [`Living::record`] of every packet for each of `names`.
    fn case(&mut self, case: &str, marks: &Marks, names: &[&str]) -> Result<()> {
        for name in names {
            self.record(case, marks, name, View::ALL)?;
        }
        Ok(())
    }

    /// The `set_health` values (`health/food/saturation`) of `name` since `marks`.
    fn healths(&self, marks: &Marks, name: &str) -> Result<Vec<String>> {
        Ok(self
            .kept(marks, name, View::only(&["set_health"]))?
            .iter()
            .map(|l| {
                l.text
                    .trim_start_matches("set_health ")
                    .replace(" food ", "/")
                    .replace(" sat ", "/")
            })
            .collect())
    }

    /// A row with the `set_health` values of `name` since `marks`.
    fn health_row(&mut self, label: &str, marks: &Marks, name: &str) -> Result<()> {
        let values = self.healths(marks, name)?;
        self.put(format!("{label} @{name} healths"), values.join(" "));
        Ok(())
    }

    /// A row with the last health `name` was sent.
    fn last_health(&mut self, label: &str, name: &str) -> Result<()> {
        let health = self
            .crew
            .get(name)?
            .health()
            .map_or_else(|| "-".to_owned(), |h| h.to_string());
        self.put(format!("{label} @{name} health"), health);
        Ok(())
    }

    /// How many lines of `packet` `name` received since `marks`.
    fn count(&self, marks: &Marks, name: &str, packet: &'static str) -> Result<usize> {
        Ok(self
            .crew
            .lines(marks, name)?
            .iter()
            .filter(|l| l.packet == packet)
            .count())
    }

    /// The block changes `name` saw since `marks`, the floor's resend ([`FLOOR_RESEND`])
    /// left out: where the webs of a weaving death show.
    fn cobweb_updates(&self, marks: &Marks, name: &str) -> Result<usize> {
        Ok(self
            .crew
            .lines(marks, name)?
            .iter()
            .filter(|l| l.packet == "block_update" || l.packet == "section_blocks_update")
            .filter(|l| l.text != FLOOR_RESEND)
            .count())
    }

    /// A row with the total value of the orbs `name` saw spawn since `marks`.
    fn orb_total(&mut self, case: &str, marks: &Marks, name: &str) -> Result<()> {
        let mut seen: BTreeMap<String, u32> = BTreeMap::new();
        for line in self.crew.values(marks, name)? {
            if line.packet == "set_entity_data/8"
                && let Some(value) = orb_value(&line.text)
            {
                let entity = line.text.split(' ').next().unwrap_or("?").to_owned();
                seen.entry(entity).or_insert(value);
            }
        }
        let total: u32 = seen.values().sum();
        self.put(label(case, name, "orbs total"), total.to_string());
        Ok(())
    }

    /// The operator feedback lines (`chat.type.admin`) `name` received since `marks`.
    fn feedback(&self, marks: &Marks, name: &str) -> Result<String> {
        Ok(self
            .crew
            .lines(marks, name)?
            .iter()
            .filter(|l| l.text.starts_with(ADMIN_CHAT))
            .map(|l| l.text.clone())
            .collect::<Vec<_>>()
            .join(" | "))
    }

    /// Kills a living `name` and respawns it at once: full health, food 20, saturation 5,
    /// exhaustion 0, no effects, an empty inventory (the drops are removed).
    async fn fresh(&mut self, name: &str) -> Result<()> {
        if !self.crew.get(name)?.is_dead() {
            self.rcon(&format!("kill {name}")).await?;
            if !self.crew.until_dead(name, secs(5.0)).await? {
                bail!("{name} did not die");
            }
        }
        self.pump(0.3).await?;
        self.crew.respawn_and_load(name).await?;
        self.rcons(&[
            "kill @e[type=minecraft:item]",
            "kill @e[type=minecraft:experience_orb]",
        ])
        .await?;
        self.pump(0.5).await
    }

    fn finish(self) -> Report {
        self.crew.finish();
        self.report
    }

    /// The marks once every step so far has reached every client: a recorded part starts here,
    /// so its first packet is the server's answer to the next step and not a late one of the
    /// step before.
    async fn settled(&mut self) -> Result<Marks> {
        self.crew.wait_server_ticks(SETTLE_TICKS).await?;
        Ok(self.marks())
    }

    /// [`Living::finish`] after a check that the tick clock missed no tick.
    async fn finish_clocked(mut self) -> Result<Report> {
        self.crew.check_clock().await?;
        Ok(self.finish())
    }

    /// Gives `name` two effects of one kind with no tick in between, which the tick clock
    /// proves: the commands go out back to back, and when a tick fell between them all the
    /// same, the effects are cleared and given again. Returns the marks before the pair.
    async fn give_in_one_tick(&mut self, name: &str, pair: [&str; 2]) -> Result<Marks> {
        for _ in 0..PAIR_TRIES {
            let marks = self.marks();
            self.crew.rcon_burst(&pair).await?;
            self.pump(0.2).await?;
            let given: Vec<Option<i64>> = self
                .crew
                .lines(&marks, name)?
                .iter()
                .filter(|l| l.packet == "update_mob_effect")
                .map(|l| l.tick)
                .collect();
            if let [Some(first), Some(second)] = given[..]
                && first == second
            {
                return Ok(marks);
            }
            println!("{pair:?} fell into the ticks {given:?}, given again");
            self.rcon(&format!("effect clear {name}")).await?;
            self.pump(0.5).await?;
        }
        bail!("{pair:?} never fell into one tick in {PAIR_TRIES} tries")
    }
}

/// The server ticks [`Living::settled`] waits: a step's packet reaches the server, its effect
/// the tracking of the next tick, and that the clients.
const SETTLE_TICKS: i64 = 5;

/// How often [`Living::give_in_one_tick`] tries.
const PAIR_TRIES: u32 = 10;

/// A row label: `<case> @<name> <kind>`, or `<group> <kind> @<name> (<case>)` for a case
/// named `<group>:<case>` (deaths and respawns), so one pin can cover a kind in every case of
/// its group.
fn label(case: &str, name: &str, kind: &str) -> String {
    match case.split_once(':') {
        Some((group, rest)) => format!("{group} {kind} @{name} ({rest})"),
        None => format!("{case} @{name} {kind}"),
    }
}

/// Judges a meal of `ticks` ticks that `lasted` so many server ticks and milliseconds on a
/// server of `kind`: the value of its check row, and whether Paper's lag rule cut it short.
/// Paper ends the meal of a food once the wall time of one tick more than its length has
/// passed, however few ticks ran (its lag compensation for eating); a server that falls behind
/// therefore ends it early. Every other length, on either side, is wrong.
fn judge_meal(kind: Kind, lasted: Option<(i64, u128)>, ticks: i64) -> (String, bool) {
    // The arrival times are the client's: 100 ms of room for them.
    let rule = u128::try_from(ticks + 1).unwrap_or(0) * 50;
    let lagged = kind == Kind::Paper
        && matches!(lasted, Some((took, ms)) if took < ticks && ms + 100 >= rule);
    let value = if lagged || matches!(lasted, Some((took, _)) if took == ticks) {
        "true".to_owned()
    } else {
        format!("(ticks, ms) {lasted:?}, expected {ticks} ticks")
    };
    (value, lagged)
}

#[test]
fn a_meal_of_its_length_is_right_on_both_servers() {
    for kind in [Kind::Paper, Kind::Plank] {
        assert_eq!(
            judge_meal(kind, Some((32, 1600)), 32),
            ("true".to_owned(), false)
        );
    }
}

#[test]
fn a_short_meal_is_paper_lag_only_after_its_wall_time() {
    assert_eq!(
        judge_meal(Kind::Paper, Some((29, 1650)), 32),
        ("true".to_owned(), true)
    );
    let (value, lagged) = judge_meal(Kind::Paper, Some((29, 1450)), 32);
    assert!(value != "true" && !lagged);
}

#[test]
fn a_long_meal_and_a_short_one_on_plank_are_wrong() {
    for kind in [Kind::Paper, Kind::Plank] {
        let (value, lagged) = judge_meal(kind, Some((33, 1700)), 32);
        assert!(value != "true" && !lagged);
    }
    let (value, lagged) = judge_meal(Kind::Plank, Some((29, 1700)), 32);
    assert!(value != "true" && !lagged);
}

/// The packets of a respawn's full resynchronisation, summarised instead of compared one by
/// one: every synched data value and attribute (the player's own and the other players'),
/// post effects, and the chunk and simulation radius.
fn is_sync(line: &LivingLine) -> bool {
    line.packet.starts_with("set_entity_data/")
        || line.packet.starts_with("update_attributes/")
        || matches!(
            line.packet.as_str(),
            "post_effects" | "set_chunk_cache_radius" | "set_simulation_distance"
        )
}

/// Synced kinds whose last value legitimately differs between the servers, each with its
/// reason: only their number is compared.
const VARYING_SYNC: &[(&str, &str)] = &[];

/// Removes the [`is_sync`] lines from `lines` and returns them twice, each sorted: as a count
/// (`<who> <kind> ×<n>, …`) and as the last value of each (`<who> <kind>: <text> | …`).
fn sync_summary(lines: &mut Vec<LivingLine>) -> (String, String) {
    let mut kinds: BTreeMap<String, (usize, String)> = BTreeMap::new();
    lines.retain(|line| {
        if !is_sync(line) {
            return true;
        }
        let who = if line.packet.contains('/') {
            line.text.split(' ').next().unwrap_or("?")
        } else {
            "-"
        };
        let entry = kinds.entry(format!("{who} {}", line.packet)).or_default();
        entry.0 += 1;
        let varies = VARYING_SYNC.iter().any(|(kind, _)| *kind == line.packet);
        entry.1 = if varies {
            "(varies)".to_owned()
        } else {
            line.text.clone()
        };
        false
    });
    let counts: Vec<String> = kinds
        .iter()
        .map(|(k, (n, _))| format!("{k} x{n}"))
        .collect();
    let values: Vec<String> = kinds
        .iter()
        .map(|(k, (_, last))| format!("{k}: {last}"))
        .collect();
    (counts.join(", "), values.join(" | "))
}

#[test]
fn sync_summary_tells_a_changed_value_apart() {
    let line = |text: &str| LivingLine {
        ms: 0,
        tick: None,
        packet: "set_entity_data/1".to_owned(),
        text: text.to_owned(),
    };
    let (counts, values) = sync_summary(&mut vec![line("self 1=300")]);
    let (other_counts, other_values) = sync_summary(&mut vec![line("self 1=299")]);
    assert_eq!(counts, other_counts);
    assert_ne!(values, other_values);
}

/// Whether an RCON answer refused the command.
fn refused(answer: &str) -> bool {
    let lower = answer.to_ascii_lowercase();
    [
        "invulnerable",
        "unable",
        "unknown",
        "incorrect",
        "expected",
        "could not",
        "failed",
    ]
    .iter()
    .any(|w| lower.contains(w))
}

// =============================================================================================
// /damage, scaling, armor, resistance, absorption
// =============================================================================================

/// See the module documentation.
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn damage_and_armor() {
    differential("damage_and_armor", |server| Box::pin(damage_script(server)));
}

async fn damage_script(server: &TickServer) -> Result<Report> {
    let mut l = Living::start(server, &["Alpha", "Bravo"]).await?;
    let both = ["Alpha", "Bravo"];
    l.crew
        .build(&["summon minecraft:armor_stand 0.5 -60 -3.5"])
        .await?;
    l.pump(0.5).await?;

    // A plain hurt: Paper's max-health snapshot, the event, the next tick's data and health.
    l.heal("Alpha").await?;
    let m = l.marks();
    l.rcon("damage Alpha 10 minecraft:generic").await?;
    l.pump(1.2).await?;
    l.case("generic_10", &m, &both)?;

    // The cooldown branch: 5, 5, 7 at once (the second refused, the third takes 2 silently).
    l.heal("Alpha").await?;
    let m = l.marks();
    // Back to back: the second and third hit must fall into the first one's window.
    l.crew
        .rcon_burst(&[
            "damage Alpha 5 minecraft:generic",
            "damage Alpha 5 minecraft:generic",
            "damage Alpha 7 minecraft:generic",
        ])
        .await?;
    l.pump(1.2).await?;
    let events = l.count(&m, "Alpha", "damage_event")?;
    l.put("cooldown_burst @Alpha damage_events", events.to_string());
    l.last_health("cooldown_burst", "Alpha")?;

    // 5, then 7 three ticks later: 15 then 13, one event.
    l.heal("Alpha").await?;
    let m = l.marks();
    l.rcon("damage Alpha 5 minecraft:generic").await?;
    l.pump(0.15).await?;
    l.rcon("damage Alpha 7 minecraft:generic").await?;
    l.pump(1.2).await?;
    l.record("cooldown_spaced", &m, "Alpha", View::only(HURTS))?;

    // A mob source by difficulty (the armor stand stands in for a mob).
    for difficulty in ["easy", "normal", "hard", "peaceful"] {
        l.rcon(&format!("difficulty {difficulty}")).await?;
        l.heal("Alpha").await?;
        let m = l.marks();
        let answer = l
            .rcon("damage Alpha 10 minecraft:mob_attack by @e[type=minecraft:armor_stand,limit=1]")
            .await?;
        l.put(
            format!("scaling_{difficulty} refused"),
            refused(&answer).to_string(),
        );
        l.pump(1.0).await?;
        l.record(
            &format!("scaling_{difficulty}"),
            &m,
            "Alpha",
            View::only(HURTS),
        )?;
    }
    l.rcon("difficulty normal").await?;

    // Armor and toughness through attribute bases.
    for armor in [0, 10, 20] {
        for toughness in [0, 8] {
            l.rcons(&[
                &format!("attribute Alpha minecraft:armor base set {armor}"),
                &format!("attribute Alpha minecraft:armor_toughness base set {toughness}"),
            ])
            .await?;
            for damage in [4, 10] {
                l.heal("Alpha").await?;
                l.rcon(&format!("damage Alpha {damage} minecraft:generic"))
                    .await?;
                l.pump(0.7).await?;
                l.last_health(
                    &format!("armor_{armor}_toughness_{toughness}_damage_{damage}"),
                    "Alpha",
                )?;
            }
        }
    }
    l.rcons(&[
        "attribute Alpha minecraft:armor base set 0",
        "attribute Alpha minecraft:armor_toughness base set 0",
    ])
    .await?;
    l.pump(0.5).await?;

    // Diamond armor with Protection IV, equipped with shift clicks, against a player attack.
    for piece in ["helmet", "chestplate", "leggings", "boots"] {
        l.rcon(&format!(
            "give Alpha minecraft:diamond_{piece}[minecraft:enchantments={{\"minecraft:protection\":4}}]"
        ))
        .await?;
    }
    l.pump(0.5).await?;
    for slot in 36..40 {
        l.crew.player("Alpha")?.quick_move(slot).await?;
        l.pump(0.2).await?;
    }
    l.pump(0.5).await?;
    l.heal("Alpha").await?;
    let m = l.marks();
    l.rcon("damage Alpha 10 minecraft:player_attack by Bravo")
        .await?;
    l.pump(1.2).await?;
    l.case("protection_4_player_attack", &m, &both)?;
    l.rcon("clear Alpha").await?;
    l.pump(0.5).await?;

    // Resistance I to V against 10.
    for amplifier in 0..5 {
        l.heal("Alpha").await?;
        l.rcon(&format!(
            "effect give Alpha minecraft:resistance 10 {amplifier}"
        ))
        .await?;
        l.pump(0.3).await?;
        let m = l.marks();
        l.rcon("damage Alpha 10 minecraft:generic").await?;
        l.pump(1.0).await?;
        let case = format!("resistance_{}", amplifier + 1);
        if amplifier == 4 {
            l.case(&case, &m, &both)?;
        } else {
            l.record(&case, &m, "Alpha", View::only(HURTS))?;
        }
        l.rcon("effect clear Alpha").await?;
    }

    // Absorption II: 6 taken by absorption alone, then 10 through it.
    l.heal("Alpha").await?;
    let m = l.marks();
    l.rcon("effect give Alpha minecraft:absorption 30 1")
        .await?;
    l.pump(1.0).await?;
    l.rcon("damage Alpha 6 minecraft:generic").await?;
    l.pump(1.0).await?;
    l.rcon("damage Alpha 10 minecraft:generic").await?;
    l.pump(1.2).await?;
    l.case("absorption_2", &m, &both)?;
    Ok(l.finish())
}

// =============================================================================================
// Falls
// =============================================================================================

/// See the module documentation.
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn falls() {
    differential("falls", |server| Box::pin(falls_script(server)));
}

async fn falls_script(server: &TickServer) -> Result<Report> {
    let mut l = Living::start(server, &["Alpha", "Bravo"]).await?;
    l.crew
        .build(&[
            "setblock 0 -60 -10 minecraft:stone",
            "setblock 4 -60 -10 minecraft:hay_block",
            "setblock 8 -60 -10 minecraft:slime_block",
            "setblock 12 -60 -10 minecraft:red_bed[facing=south,part=foot]",
            "setblock 12 -60 -9 minecraft:red_bed[facing=south,part=head]",
            "fill 16 -62 -10 16 -61 -10 minecraft:water",
            "setblock 20 -60 -10 minecraft:honey_block",
            "setblock 24 -60 -10 minecraft:powder_snow",
            "setblock 28 -60 -10 minecraft:pointed_dripstone[vertical_direction=up,thickness=tip]",
            "setblock 33 -60 -10 minecraft:stone",
            "fill 32 -60 -10 32 -50 -10 minecraft:vine[east=true]",
        ])
        .await?;
    // Max health 40, so the long falls are not lethal.
    l.rcon("effect give Alpha minecraft:health_boost infinite 4 true")
        .await?;
    l.pump(0.5).await?;
    let a = "Alpha";
    // (case, x, landing height, height)
    let falls: [(&str, f64, f64, f64); 12] = [
        ("stone_3", 0.5, -59.0, 3.0),
        ("stone_4", 0.5, -59.0, 4.0),
        ("stone_10", 0.5, -59.0, 10.0),
        ("stone_23.5", 0.5, -59.0, 23.5),
        ("hay_10", 4.5, -59.0, 10.0),
        ("slime_10", 8.5, -59.0, 10.0),
        ("bed_10", 12.5, -59.4375, 10.0),
        ("water_10", 16.5, -62.0, 10.0),
        ("honey_10", 20.5, -59.0625, 10.0),
        ("powder_snow_10", 24.5, -59.1, 10.0),
        ("dripstone_4", 28.5, -59.3125, 4.0),
        // A fall through a column of vines: the climbable block resets the fall distance on
        // every server tick, so the landing hurts little or nothing.
        ("vine_11", 32.5, -60.0, 11.0),
    ];
    for (case, x, land, height) in falls {
        l.heal(a).await?;
        let m = l.marks();
        if case == "vine_11" {
            l.fall_with_tick(a, x, -9.5, land + height, land).await?;
        } else {
            l.crew
                .fall(a, x, -9.5, land + height, land, 1.0, false)
                .await?;
        }
        if case == "stone_10" {
            l.case(case, &m, &[a, "Bravo"])?;
        } else {
            l.record(case, &m, a, View::only(HURTS))?;
        }
    }

    // The landing move carries the last 1-block delta (4 blocks onto stone).
    l.heal(a).await?;
    let m = l.marks();
    l.crew.fall(a, 0.5, -9.5, -55.0, -59.0, 1.0, true).await?;
    l.record("stone_4_landing_delta", &m, a, View::only(HURTS))?;

    // Fine steps: the float deltas of 40 moves of 0.1 (and 57 of 0.07) sum to a hair under
    // 4 blocks; `calculateFallPower`'s 1e-6 still makes it damage (the client predicts it).
    for (case, step) in [("stone_4_steps_0.1", 0.1), ("stone_4_steps_0.07", 0.07)] {
        l.heal(a).await?;
        let m = l.marks();
        l.crew.fall(a, 0.5, -9.5, -55.0, -59.0, step, false).await?;
        l.record(case, &m, a, View::only(HURTS))?;
        // The sounds go to the others only: Bravo hears the fall sound when it hurt.
        l.record(
            &format!("{case}_sound"),
            &m,
            "Bravo",
            View::only(&["sound"]),
        )?;
    }

    // Feather Falling IV boots, equipped with a shift click.
    l.rcon("give Alpha minecraft:diamond_boots[minecraft:enchantments={\"minecraft:feather_falling\":4}]")
        .await?;
    l.pump(0.5).await?;
    l.crew.player(a)?.quick_move(36).await?;
    l.pump(0.5).await?;
    l.heal(a).await?;
    let m = l.marks();
    l.crew.fall(a, 0.5, -9.5, -49.0, -59.0, 1.0, false).await?;
    l.record("feather_falling_4_stone_10", &m, a, View::only(HURTS))?;
    l.rcon("clear Alpha").await?;

    // fall_damage false.
    l.heal(a).await?;
    l.rcon("gamerule fall_damage false").await?;
    let m = l.marks();
    l.crew.fall(a, 0.5, -9.5, -49.0, -59.0, 1.0, false).await?;
    l.record("stone_10_fall_damage_false", &m, a, View::only(HURTS))?;
    l.rcon("gamerule fall_damage true").await?;

    // Creative.
    l.rcon("gamemode creative Alpha").await?;
    l.pump(0.5).await?;
    let m = l.marks();
    l.crew.fall(a, 0.5, -9.5, -49.0, -59.0, 1.0, false).await?;
    l.record("stone_10_creative", &m, a, View::only(HURTS))?;
    l.rcon("gamemode survival Alpha").await?;
    Ok(l.finish())
}

/// Walking beside a bamboo stalk whose random offset moves it away from the walker (the
/// stalk's collision box follows the offset): no move is refused.
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn walks() {
    differential("walks", |server| Box::pin(walks_script(server)));
}

async fn walks_script(server: &TickServer) -> Result<Report> {
    let mut l = Living::start(server, &["Alpha"]).await?;
    // The stalk at (40, -10) is drawn 0.25 to the east of its cell's centre, so a walker at
    // x = 40.2 passes it; at the centre its box would block the walker.
    l.crew
        .build(&[
            "setblock 40 -61 -10 minecraft:dirt",
            "setblock 40 -60 -10 minecraft:bamboo",
        ])
        .await?;
    l.pump(0.5).await?;
    let a = "Alpha";
    l.crew.teleport(a, 40.2, -60.0, -13.5).await?;
    l.pump(0.5).await?;
    let m = l.marks();
    l.crew
        .walk(a, (40.2, -60.0, -13.5), (40.2, -60.0, -6.5), 0.2)
        .await?;
    l.record("bamboo_walk_past", &m, a, View::only(&["player_position"]))?;
    Ok(l.finish())
}

/// See the module documentation.
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn soul_speed_boots() {
    differential("soul_speed_boots", |server| {
        Box::pin(soul_speed_boots_script(server))
    });
}

/// Soul Speed's location modifiers follow the boots: equipping them while standing
/// on soul sand activates `movement_speed` and `movement_efficiency` at once, and
/// removing the boots (server-side, the slot emptied) drops both again, without any
/// block change in between.
async fn soul_speed_boots_script(server: &TickServer) -> Result<Report> {
    let mut l = Living::start(server, &["Alpha"]).await?;
    l.crew
        .build(&["fill 38 -61 -12 42 -61 -8 minecraft:soul_sand"])
        .await?;
    // Soul sand is 0.875 high: on it, not above it, the boots wear as they should.
    l.crew.teleport("Alpha", 40.5, -60.125, -10.5).await?;
    l.pump(1.0).await?;
    let a = "Alpha";
    // Boots on by shift-click while standing still on the soul sand.
    let m = l.marks();
    l.rcon(
        "give Alpha minecraft:diamond_boots[minecraft:enchantments={\"minecraft:soul_speed\":3}]",
    )
    .await?;
    l.pump(0.5).await?;
    l.crew.player(a)?.quick_move(36).await?;
    l.pump(1.0).await?;
    l.record(
        "soul_speed_equipped",
        &m,
        a,
        View::only(&["update_attributes"]),
    )?;
    // Boots off server-side: the slot empties and the modifiers leave with them.
    let m = l.marks();
    l.rcon("item replace entity Alpha armor.feet with minecraft:air")
        .await?;
    l.pump(1.0).await?;
    l.record(
        "soul_speed_removed",
        &m,
        a,
        View::only(&["update_attributes"]),
    )?;
    Ok(l.finish())
}

// =============================================================================================
// Contact damage, air, suffocation, the void
// =============================================================================================

/// See the module documentation.
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn contact_and_air() {
    differential("contact_and_air", |server| Box::pin(contact_script(server)));
}

/// Where a contact scene's player waits outside.
const OUT: (f64, f64, f64) = (2.5, -60.0, 14.5);

/// Between scenes: extinguished in the water hole, no effects, full health.
async fn reset_contact(l: &mut Living) -> Result<()> {
    if l.crew.get("Alpha")?.is_dead() {
        l.crew.respawn_and_load("Alpha").await?;
    }
    l.crew.teleport("Alpha", 32.5, -62.0, 10.5).await?;
    l.pump(0.5).await?;
    l.rcon("effect clear Alpha").await?;
    l.heal("Alpha").await
}

/// The largest value of synched data `index` `name` received for itself since `marks`.
fn max_data(l: &Living, marks: &Marks, name: &str, index: &str) -> Result<String> {
    let key = format!("{index}=");
    let best = l
        .crew
        .lines(marks, name)?
        .iter()
        .filter(|line| line.text.starts_with("set_entity_data self"))
        .flat_map(|line| {
            line.text
                .split(['[', ',', ']'])
                .map(str::trim)
                .filter_map(|part| part.strip_prefix(key.as_str()))
                .filter_map(|v| v.trim_end_matches('f').parse::<f64>().ok())
                .collect::<Vec<_>>()
        })
        .fold(None, |best: Option<f64>, v| {
            Some(best.map_or(v, |b| b.max(v)))
        });
    Ok(best.map_or_else(|| "-".to_owned(), |b| b.to_string()))
}

/// The last value of synched data `index` `name` received for itself since `marks`.
fn last_data(l: &Living, marks: &Marks, name: &str, index: &str) -> Result<String> {
    let key = format!("{index}=");
    let last = l
        .crew
        .lines(marks, name)?
        .iter()
        .filter(|line| line.text.starts_with("set_entity_data self"))
        .flat_map(|line| {
            line.text
                .split(['[', ',', ']'])
                .map(str::trim)
                .filter_map(|part| part.strip_prefix(key.as_str()))
                .filter_map(|v| v.trim_end_matches('f').parse::<f64>().ok())
                .collect::<Vec<_>>()
        })
        .last();
    Ok(last.map_or_else(|| "-".to_owned(), |b| b.to_string()))
}

async fn contact_script(server: &TickServer) -> Result<Report> {
    let mut l = Living::start(server, &["Alpha"]).await?;
    l.crew
        .build(&[
            "setblock 0 -61 10 minecraft:netherrack",
            "setblock 0 -60 10 minecraft:fire",
            "setblock 8 -61 10 minecraft:lava",
            "setblock 12 -61 10 minecraft:sand",
            "setblock 12 -60 10 minecraft:cactus",
            "setblock 16 -60 10 minecraft:sweet_berry_bush[age=3]",
            "setblock 20 -61 10 minecraft:magma_block",
            "setblock 24 -60 10 minecraft:campfire[lit=true]",
            "fill 28 -60 10 28 -59 10 minecraft:powder_snow",
            "fill 32 -62 10 32 -61 10 minecraft:water",
            "fill 35 -63 9 37 -57 11 minecraft:glass",
            "fill 36 -63 10 36 -58 10 minecraft:water",
            "fill 40 -60 10 40 -59 10 minecraft:sand",
            "fill 44 -60 10 44 -59 10 minecraft:glass",
            // A one-cell water source on a daylight detector (top 0.375): a player standing
            // on it has its eyes 0.95 above the source's bottom, above the 8/9 surface.
            "fill 47 -62 9 49 -62 11 minecraft:stone",
            "fill 47 -61 9 49 -60 11 minecraft:stone",
            "setblock 48 -61 10 minecraft:daylight_detector",
            "setblock 48 -60 10 minecraft:water",
        ])
        .await?;
    let a = "Alpha";
    // The clock dates the packets for the onset checks; the tick rows stay arrival times.
    l.crew.start_clock(CLOCK[0], CLOCK[1], CLOCK[2]).await?;
    reset_contact(&mut l).await?;

    // Fire: in for 2 s (in_fire at once, ignition after the grace), then out until it burns
    // out.
    let m = l.marks();
    l.crew.teleport(a, 0.5, -60.0, 10.5).await?;
    l.pump(1.8).await?;
    l.record("fire_inside", &m, a, View::first(DAMAGE, 3))?;
    l.crew.teleport(a, OUT.0, OUT.1, OUT.2).await?;
    let m = l.marks();
    l.pump(3.0).await?;
    l.record("fire_burning", &m, a, View::first(DAMAGE, 2))?;
    reset_contact(&mut l).await?;

    // Lava: 4.0 at once and every 10 ticks, to death.
    let m = l.marks();
    l.crew.teleport(a, 8.5, -61.0, 10.5).await?;
    l.crew.until_dead(a, secs(6.0)).await?;
    l.pump(0.5).await?;
    l.record(
        "lava",
        &m,
        a,
        View::only(&["damage_event", "set_health", "player_combat_kill"]),
    )?;
    reset_contact(&mut l).await?;

    // Cactus: 0.05 inside its cell, outside its collision box, standing still.
    let m = l.marks();
    l.crew.teleport(a, 11.75, -60.0, 10.5).await?;
    l.pump(1.3).await?;
    l.record("cactus", &m, a, View::first(HURTS, 4))?;
    reset_contact(&mut l).await?;

    // Magma: standing, sneaking (no damage), released (a hurt at once).
    let m = l.marks();
    l.crew.teleport(a, 20.5, -60.0, 10.5).await?;
    l.pump(1.3).await?;
    l.record("magma_standing", &m, a, View::first(HURTS, 4))?;
    l.crew.player(a)?.input(input_flags::SHIFT).await?;
    l.pump(0.6).await?;
    let m = l.marks();
    l.pump(1.5).await?;
    let hurts = l.count(&m, a, "damage_event")?;
    l.put("magma_sneaking @Alpha damage_events", hurts.to_string());
    let m = l.marks();
    let released = l.crew.player(a)?.mark();
    l.crew.player(a)?.input(0).await?;
    let view = View::first(DAMAGE, 1);
    l.until_full(&m, a, view).await?;
    l.record("magma_released", &m, a, view)?;
    // Counted from the server's answer to the release, so that a server that reads it late
    // is not taken for a late hurt.
    let from = l.tick_of_own_data(a, released)?;
    // Magma hurts in every tick a player stands on it without sneaking (the sneaking has
    // outlasted the 10-tick hurt window): the hurt comes in the tick that acts on the
    // release, give or take the order inside that tick.
    l.onset("magma_released", &m, a, from, -2..=4)?;
    reset_contact(&mut l).await?;

    // Sweet berry bush: still (nothing), then moving 0.05 per tick.
    let m = l.marks();
    l.crew.teleport(a, 16.5, -60.0, 10.5).await?;
    l.pump(1.5).await?;
    let hurts = l.count(&m, a, "damage_event")?;
    l.put("berry_bush_still @Alpha damage_events", hurts.to_string());
    let m = l.marks();
    for i in 0..30 {
        let x = if i % 2 == 0 { 16.55 } else { 16.5 };
        l.crew.player(a)?.move_to(x, -60.0, 10.5, true).await?;
        l.crew.ticks(1).await?;
    }
    l.record("berry_bush_moving", &m, a, View::first(DAMAGE, 2))?;
    reset_contact(&mut l).await?;

    // A lit campfire.
    let m = l.marks();
    l.crew.teleport(a, 24.5, -59.5625, 10.5).await?;
    l.pump(1.3).await?;
    l.record("campfire", &m, a, View::first(HURTS, 4))?;
    reset_contact(&mut l).await?;

    // Powder snow: frozen ticks to 140, then freeze damage; out, they thaw.
    let m = l.marks();
    let from = l.tick_now(a)?;
    l.crew.teleport(a, 28.5, -60.0, 10.5).await?;
    let view = View::first(DAMAGE, 1);
    l.until_full(&m, a, view).await?;
    let frozen = max_data(&l, &m, a, "7")?;
    l.put("powder_snow @Alpha frozen ticks max", frozen);
    l.record("powder_snow", &m, a, view)?;
    // Freezing takes 140 ticks, and the damage falls in ticks of the player's age that are a
    // multiple of 40: 140 to 180 ticks, give or take the teleport's way.
    l.onset("powder_snow", &m, a, from, 138..=186)?;
    let modifier = l
        .crew
        .lines(&m, a)?
        .iter()
        .any(|line| line.text.contains("powder_snow"));
    l.put(
        format!("{CHECK}powder_snow @Alpha speed modifier synced"),
        modifier.to_string(),
    );
    l.crew.teleport(a, OUT.0, OUT.1, OUT.2).await?;
    l.pump(4.0).await?;
    reset_contact(&mut l).await?;

    // Submersion at the surface: standing on the detector, the eyes are above the source's
    // 8/9 surface, so the air stays full (the official eye test).
    // The reset left Alpha under water: the air refills first (4 a tick, 75 ticks from
    // nothing).
    l.crew.teleport(a, OUT.0, OUT.1, OUT.2).await?;
    l.crew.wait_server_ticks(80).await?;
    l.crew.teleport(a, 48.5, -60.625, 10.5).await?;
    l.pump(0.25).await?;
    let answer = l.rcon("data get entity Alpha Air").await?;
    let air = answer
        .rsplit(' ')
        .next()
        .unwrap_or("?")
        .trim_end_matches('s');
    l.put("submersion_surface @Alpha air", air);
    l.crew.teleport(a, OUT.0, OUT.1, OUT.2).await?;
    l.pump(0.5).await?;

    // Drowning: air down to 0, then -20 → bubbles and 2.0, every 20 ticks.
    let m = l.marks();
    let from = l.tick_now(a)?;
    l.crew.teleport(a, 36.5, -63.0, 10.5).await?;
    let view = View::first(&["damage_event", "entity_event", "set_health"], 6);
    l.until_full(&m, a, view).await?;
    l.record("drowning", &m, a, view)?;
    // Full air (300) drains by 1 a tick and the first damage comes at -20: 320 ticks, give
    // or take the teleport's way.
    l.onset("drowning", &m, a, from, 316..=328)?;
    l.crew.teleport(a, OUT.0, OUT.1, OUT.2).await?;
    l.pump(2.0).await?;
    reset_contact(&mut l).await?;

    // Air with effects: Breath of the Nautilus holds the air underwater without
    // refilling it; Water Breathing refills it (4 per tick) to full.
    l.crew.teleport(a, 36.5, -63.0, 10.5).await?;
    l.pump(2.0).await?;
    l.rcon("effect give Alpha minecraft:breath_of_the_nautilus 30 0")
        .await?;
    l.pump(1.0).await?;
    let m = l.marks();
    l.pump(2.0).await?;
    let airs: Vec<String> = l
        .crew
        .lines(&m, a)?
        .iter()
        .filter(|line| line.text.starts_with("set_entity_data self"))
        .filter_map(|line| {
            line.text.split(['[', ',', ']']).find_map(|part| {
                part.trim()
                    .strip_prefix("1=")
                    .map(|v| v.trim_end_matches('f').to_owned())
            })
        })
        .collect();
    l.put(
        format!("{CHECK}breath_of_the_nautilus @Alpha air held underwater"),
        airs.windows(2).all(|w| w[0] == w[1]).to_string(),
    );
    l.rcon("effect clear Alpha").await?;
    let m = l.marks();
    l.rcon("effect give Alpha minecraft:water_breathing 30 0")
        .await?;
    l.pump(3.0).await?;
    let refilled = last_data(&l, &m, a, "1")?;
    l.put(
        format!("{CHECK}water_breathing @Alpha air refilled underwater"),
        (refilled == "300").to_string(),
    );
    l.rcon("effect clear Alpha").await?;
    l.crew.teleport(a, OUT.0, OUT.1, OUT.2).await?;
    l.pump(1.0).await?;
    reset_contact(&mut l).await?;

    // Suffocation: the eye in sand (in_wall), then in glass (nothing).
    let m = l.marks();
    l.crew.teleport(a, 40.5, -60.0, 10.5).await?;
    l.pump(1.3).await?;
    l.record("suffocation_sand", &m, a, View::first(HURTS, 4))?;
    l.crew.teleport(a, 44.5, -60.0, 10.5).await?;
    let m = l.marks();
    l.pump(1.5).await?;
    let hurts = l.count(&m, a, "damage_event")?;
    l.put("suffocation_glass @Alpha damage_events", hurts.to_string());
    reset_contact(&mut l).await?;

    // The void in creative: 4.0 every 10 ticks through the invulnerability, to death.
    l.rcon("gamemode creative Alpha").await?;
    l.pump(0.5).await?;
    let m = l.marks();
    l.rcon("tp Alpha 0.5 -130 0.5").await?;
    l.crew.until_dead(a, secs(10.0)).await?;
    l.pump(0.5).await?;
    l.record(
        "void_creative",
        &m,
        a,
        View::only(&["damage_event", "set_health", "player_combat_kill"]),
    )?;
    Ok(l.finish())
}

// =============================================================================================
// Food, regeneration, eating
// =============================================================================================

/// See the module documentation.
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn food_and_eating() {
    differential("food_and_eating", |server| Box::pin(food_script(server)));
}

/// The tick clock ([`LivingCrew::start_clock`]) changes nothing a client sees: on each server
/// the same quiet scene (a bite of bread and a hit) gives both players the same values of every
/// kind, in the same order, before and after the clock was started.
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn the_tick_clock_changes_nothing() {
    let (paper, plank) = both(|server| Box::pin(clock_script(server)));
    for (side, report) in [("Paper", &paper), ("Plank", &plank)] {
        for row in rows(report, report) {
            println!("{side} {}: {}", row.label, clip(&row.paper, 3000));
            assert_eq!(row.paper, "true", "{side}: {}", row.label);
        }
    }
}

async fn clock_script(server: &TickServer) -> Result<Report> {
    let mut l = Living::start(server, &["Alpha", "Bravo"]).await?;
    // The first bite also brings the advancements.
    let mut seen = Vec::new();
    for scene in ["first", "without", "with"] {
        if scene == "with" {
            l.crew.start_clock(CLOCK[0], CLOCK[1], CLOCK[2]).await?;
        }
        l.fresh("Alpha").await?;
        l.rcons(&[
            "give Alpha minecraft:bread 4",
            "effect give Alpha minecraft:hunger 3 255",
        ])
        .await?;
        l.pump(4.0).await?;
        let m = l.marks();
        l.crew
            .player("Alpha")?
            .use_item(InteractionHand::MainHand)
            .await?;
        l.pump(2.3).await?;
        l.rcon("damage Alpha 5 minecraft:generic").await?;
        l.pump(1.0).await?;
        let mut kinds: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for name in ["Alpha", "Bravo"] {
            for line in l.kept(&m, name, View::ALL)? {
                kinds
                    .entry(format!("@{name} {}", line.packet))
                    .or_default()
                    .push(line.text);
            }
        }
        for (kind, values) in &mut kinds {
            if kind.ends_with(" set_equipment") {
                fold_used_stack_resend(server.kind(), values);
            }
        }
        seen.push(kinds);
    }
    let [_, without, with] = &seen[..] else {
        bail!("three scenes expected");
    };
    anyhow::ensure!(!without.is_empty(), "the quiet scene shows nothing");
    for kind in without.keys().chain(with.keys()) {
        let (a, b) = (without.get(kind), with.get(kind));
        let same = if a == b {
            "true".to_owned()
        } else {
            format!("without the clock {a:?}, with it {b:?}")
        };
        l.put(format!("{kind} the same"), same);
    }
    l.finish_clocked().await
}

/// Chorus fruit teleports at random: positions are left out.
fn without_positions(text: &str) -> String {
    if text.starts_with("player_position") || text.starts_with("teleport_entity") {
        return text.split(' ').next().unwrap_or(text).to_owned();
    }
    if text.contains("chorus_fruit.teleport") || text.starts_with("level_event") {
        return text
            .split(" at (")
            .next()
            .unwrap_or(text)
            .split(" (")
            .next()
            .unwrap_or(text)
            .to_owned();
    }
    text.to_owned()
}

/// Selects hotbar slot `slot` and records it as `select:<case>`: a client step, so a part of
/// its own.
async fn select(l: &mut Living, case: &str, slot: i16) -> Result<()> {
    let m = l.settled().await?;
    l.crew.player("Alpha")?.select(slot).await?;
    l.crew.wait_server_ticks(SETTLE_TICKS).await?;
    l.case(&format!("select:{case}"), &m, &["Alpha", "Bravo"])
}

/// The landmarks of a completed use's order.
const USE_ORDER: &[&str] = &[
    "entity_event",
    "player_position",
    "sound",
    "level_event",
    "set_health",
    "update_mob_effect",
    "cooldown",
    "set_equipment",
    "container_set_slot",
];

/// The other starts of a cooldown, each before the living tick: a click (an ender pearl) and
/// a shield disabled by an axe. Both show how many ticks the cooldown runs.
async fn cooldown_starts(l: &mut Living) -> Result<()> {
    let cooldowns = View::only(&["cooldown"]);
    l.rcons(&[
        "item replace entity Alpha hotbar.4 with minecraft:ender_pearl 2",
        "item replace entity Alpha hotbar.5 with minecraft:shield",
        "item replace entity Bravo weapon.mainhand with minecraft:iron_axe",
    ])
    .await?;
    select(l, "pearl", 4).await?;
    let m = l.settled().await?;
    l.crew
        .player("Alpha")?
        .use_item(InteractionHand::MainHand)
        .await?;
    l.crew.wait_server_ticks(2).await?;
    l.rcon("kill @e[type=minecraft:ender_pearl]").await?;
    l.crew.wait_server_ticks(25).await?;
    l.record("cooldown:pearl", &m, "Alpha", cooldowns)?;

    // Alpha faces Bravo, three blocks to the east.
    select(l, "shield", 5).await?;
    let alpha = l.crew.player("Alpha")?;
    alpha.set_look(-90.0, 0.0);
    alpha.use_item(InteractionHand::MainHand).await?;
    l.crew.wait_server_ticks(10).await?;
    let m = l.settled().await?;
    l.rcon("damage Alpha 1 minecraft:player_attack by Bravo")
        .await?;
    l.crew.wait_server_ticks(110).await?;
    l.record("cooldown:shield", &m, "Alpha", cooldowns)?;
    let started = l.count(&m, "Alpha", "cooldown")?;
    l.put(
        format!("{CHECK}cooldown:shield started and ended"),
        (started == 2).to_string(),
    );
    l.rcon("item replace entity Bravo weapon.mainhand with minecraft:air")
        .await?;
    l.crew.player("Alpha")?.set_look(0.0, 0.0);
    Ok(())
}

/// The longest wait for the first sound of a meal, in server ticks (it comes after 8).
const FIRST_BITE: usize = 30;

/// The line of a bite's sound, which the others hear.
const BITE_SOUND: &str = "sound entity.generic.eat ";

/// Selects the item in hotbar slot `slot` ([`select`]), then uses it and waits `ticks` server
/// ticks. Returns the marks before the use.
async fn eat(l: &mut Living, case: &str, slot: i16, ticks: i64) -> Result<Marks> {
    select(l, case, slot).await?;
    let m = l.settled().await?;
    // Align the use to a tick boundary: the answer to an RCON command comes back after
    // the server handled it, so the use packet arrives within the next tick instead of
    // racing the living tick of the tick the clock was last seen in.
    l.rcon("time query gametime").await?;
    l.crew
        .player("Alpha")?
        .use_item(InteractionHand::MainHand)
        .await?;
    l.crew.wait_server_ticks(ticks).await?;
    Ok(m)
}

async fn food_script(server: &TickServer) -> Result<Report> {
    let mut l = Living::start(server, &["Alpha", "Bravo"]).await?;
    let a = "Alpha";
    let both = ["Alpha", "Bravo"];
    l.count_server_ticks().await?;
    l.fresh(a).await?;

    // Hunger 50 for 10 s: 50 exhaustion in 4.0 chunks (saturation 5 → 0, then food).
    let m = l.marks();
    l.rcon("effect give Alpha minecraft:hunger 10 49").await?;
    l.pump(11.0).await?;
    l.health_row("hunger_50", &m, a)?;
    l.record("hunger_50", &m, a, View::only(&["set_health"]))?;

    // The saturation effect after a hurt: set_health when applied and after its removal.
    l.rcon("damage Alpha 6 minecraft:generic").await?;
    l.pump(1.0).await?;
    let m = l.marks();
    l.rcon("effect give Alpha minecraft:saturation 1 19")
        .await?;
    l.pump(1.5).await?;
    l.case("saturation_effect", &m, &[a])?;

    // Natural regeneration at food 20 with saturation: +1 every 10 ticks to full.
    let m = l.marks();
    l.rcon("gamerule natural_health_regeneration true").await?;
    l.crew
        .until_health(a, secs(8.0), &|h| h.health >= 20.0)
        .await?;
    l.pump(0.5).await?;
    l.rcon("gamerule natural_health_regeneration false").await?;
    l.health_row("natural_regeneration", &m, a)?;
    l.record("natural_regeneration", &m, a, View::only(&["set_health"]))?;

    // Starvation from health 4 at normal: down to 1, never below.
    l.rcon("damage Alpha 16 minecraft:generic").await?;
    l.pump(1.0).await?;
    let m = l.marks();
    l.rcon("effect give Alpha minecraft:hunger 8 255").await?;
    l.crew
        .until_health(a, secs(30.0), &|h| h.health <= 1.0)
        .await?;
    l.pump(5.0).await?;
    l.health_row("starvation", &m, a)?;
    l.record("starvation", &m, a, View::only(HURTS))?;

    // Eating, from food 6 (a fresh player after hunger 256 for 3 s).
    l.fresh(a).await?;
    l.rcon("effect give Alpha minecraft:hunger 3 255").await?;
    l.pump(3.5).await?;
    l.rcons(&[
        "give Alpha minecraft:bread 4",
        "give Alpha minecraft:golden_apple 2",
        "give Alpha minecraft:honey_bottle 1",
    ])
    .await?;
    l.crew.build(&["setblock 2 -60 2 minecraft:cake"]).await?;
    l.pump(0.5).await?;
    let m = eat(&mut l, "bread", 0, 46).await?;
    l.meal("eat:bread", &m, 32)?;
    l.case("eat:bread", &m, &both)?;
    for name in both {
        l.order("eat:bread", &m, name, USE_ORDER)?;
    }
    let m = eat(&mut l, "golden_apple", 1, 46).await?;
    l.meal("eat:golden_apple", &m, 32)?;
    l.case("eat:golden_apple", &m, &both)?;
    for name in both {
        l.order("eat:golden_apple", &m, name, USE_ORDER)?;
    }
    select(&mut l, "cake_slice", 3).await?;
    let m = l.settled().await?;
    l.crew
        .player(a)?
        .use_item_on(InteractionHand::MainHand, BlockPos::new(2, -60, 2))
        .await?;
    l.crew.wait_server_ticks(20).await?;
    l.case("eat:cake_slice", &m, &both)?;
    let m = eat(&mut l, "honey_bottle", 2, 56).await?;
    l.meal("eat:honey_bottle", &m, 40)?;
    l.case("eat:honey_bottle", &m, &both)?;

    // A release after 10 ticks: nothing consumed.
    l.fresh(a).await?;
    l.rcon("effect give Alpha minecraft:hunger 3 255").await?;
    l.pump(3.5).await?;
    l.rcons(&[
        "give Alpha minecraft:bread 4",
        "give Alpha minecraft:suspicious_stew[minecraft:suspicious_stew_effects=[{id:\"minecraft:night_vision\",duration:600}]]",
        "give Alpha minecraft:chorus_fruit 4",
        "give Alpha minecraft:milk_bucket 1",
    ])
    .await?;
    l.pump(0.5).await?;
    // (The release follows the first bite's sound, 4 ticks before the next one; it is a client
    // step, so what follows it is a part of its own.)
    let m = eat(&mut l, "bread_released", 0, 1).await?;
    let mut bitten = false;
    for _ in 0..FIRST_BITE {
        bitten = l
            .crew
            .lines(&m, "Bravo")?
            .iter()
            .any(|line| line.text.starts_with(BITE_SOUND));
        if bitten {
            break;
        }
        l.crew.wait_server_ticks(1).await?;
    }
    anyhow::ensure!(
        bitten,
        "bread_released: no bite sound within {FIRST_BITE} ticks"
    );
    // A stall can deliver the next bite with the first: the record ends with the first one.
    let view = View {
        until: Some(BITE_SOUND),
        ..View::ALL
    };
    for name in both {
        l.record("eat:bread_released", &m, name, view)?;
    }
    let m = l.marks();
    l.crew.player(a)?.release_use().await?;
    l.crew.wait_server_ticks(20).await?;
    l.case("release:bread_released", &m, &both)?;
    let m = eat(&mut l, "suspicious_stew", 1, 46).await?;
    l.meal("eat:suspicious_stew", &m, 32)?;
    l.case("eat:suspicious_stew", &m, &both)?;

    // Chorus fruit: the random teleport (positions left out) and the 20-tick cooldown.
    // Bravo watches from above: two players that touch push each other, Alpha lands up to 8
    // blocks away to each side and never on the block at -51 (the search for the ground starts
    // at -52 at most), and every landing is within hearing (16).
    l.crew.build(&["setblock 0 -51 0 minecraft:stone"]).await?;
    l.crew.teleport("Bravo", 0.5, -50.0, 0.5).await?;
    let m = eat(&mut l, "chorus_fruit", 2, 60).await?;
    l.meal("eat:chorus_fruit", &m, 32)?;
    // Paper resends the blocks around the destination.
    let view = View {
        packets: &[],
        skip: &["block_update"],
        limit: 0,
        map: without_positions,
        keep: any_line,
        until: None,
    };
    for name in both {
        l.record("eat:chorus_fruit", &m, name, view)?;
        l.order("eat:chorus_fruit", &m, name, USE_ORDER)?;
    }
    let landed = l.crew.get(a)?.position().unwrap_or([0.0; 3]);
    let within = (landed[0] - 0.5).abs() <= 8.5 && (landed[2] - 0.5).abs() <= 8.5;
    l.put(
        format!("{CHECK}chorus_fruit @Alpha within 8 blocks"),
        within.to_string(),
    );
    l.put(
        format!("{INFO}chorus_fruit @Alpha landed"),
        format!("{landed:?}"),
    );
    l.crew.teleport("Bravo", 3.5, -60.0, 0.5).await?;
    // The block is above the world spawn: a later respawn would land on it.
    l.crew.build(&["setblock 0 -51 0 minecraft:air"]).await?;
    l.crew.teleport(a, 0.5, -60.0, 0.5).await?;

    cooldown_starts(&mut l).await?;

    // Milk clears the night vision.
    let m = eat(&mut l, "milk", 3, 46).await?;
    l.case("eat:milk", &m, &both)?;

    // The ominous bottle: bad omen of the component's amplifier, 120000 ticks, no particles
    // but an icon, then the consumable's dispose sound.
    l.fresh(a).await?;
    l.rcon(
        "item replace entity Alpha hotbar.0 with minecraft:ominous_bottle[minecraft:ominous_bottle_amplifier=3]",
    )
    .await?;
    l.pump(0.5).await?;
    let m = eat(&mut l, "ominous_bottle", 0, 46).await?;
    // One effect is asked for: the answer to the whole list is cut.
    let answer = l
        .rcon("execute if data entity Alpha active_effects[{id:\"minecraft:bad_omen\"}]")
        .await?;
    anyhow::ensure!(
        crate::differential_block_contact::condition_result(&answer) == Some(true),
        "the ominous bottle gave no bad omen: {answer}"
    );
    l.case("eat:ominous_bottle", &m, &both)?;
    l.finish_clocked().await
}

// =============================================================================================
// Effects and totems
// =============================================================================================

/// See the module documentation.
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn effects_and_totems() {
    differential("effects_and_totems", |server| {
        Box::pin(effects_script(server))
    });
}

async fn effects_script(server: &TickServer) -> Result<Report> {
    let mut l = Living::start(server, &["Alpha", "Bravo"]).await?;
    let a = "Alpha";
    let both = ["Alpha", "Bravo"];
    // The tick rows count server ticks: the time of a packet's arrival depends on the host,
    // and a server that is behind runs its ticks back to back.
    l.count_server_ticks().await?;

    for (case, command) in [
        ("give_speed_2", "effect give Alpha minecraft:speed 30 1"),
        (
            "give:hidden_particles",
            "effect give Alpha minecraft:jump_boost 30 0 true",
        ),
        (
            "give:infinite",
            "effect give Alpha minecraft:haste infinite 0",
        ),
    ] {
        let m = l.marks();
        l.rcon(command).await?;
        l.pump(1.0).await?;
        l.case(case, &m, &both)?;
        let feedback = l.feedback(&m, a)?;
        l.put(label(case, a, "operator feedback"), feedback);
    }
    let m = l.marks();
    let answer = l.rcon("effect give Alpha minecraft:speed 10 0").await?;
    l.put("give_weaker_shorter refused", refused(&answer).to_string());
    l.pump(0.6).await?;
    l.case("give_weaker_shorter", &m, &both)?;
    let m = l.marks();
    l.rcon("effect clear Alpha").await?;
    l.pump(1.0).await?;
    l.case("clear_all", &m, &both)?;

    // A mob target: the same give, clear one, clear all and a refused clear reach it, and
    // the feedback names it. The pig stands still (NoAI, no gravity, silent).
    l.rcons(&[
        "summon minecraft:pig 1.5 -60 0.5 {NoAI:1b,NoGravity:1b,Silent:1b,PersistenceRequired:1b}",
    ])
    .await?;
    l.pump(0.5).await?;
    let select = "@e[type=minecraft:pig,limit=1]";
    for (case, command, has_effect) in [
        (
            "mob_give",
            format!("effect give {select} minecraft:speed 30 1"),
            Some("speed"),
        ),
        (
            "mob_clear_one",
            format!("effect clear {select} minecraft:speed"),
            None,
        ),
        (
            "mob_give_again",
            format!("effect give {select} minecraft:haste 30"),
            Some("haste"),
        ),
        ("mob_clear_all", format!("effect clear {select}"), None),
    ] {
        let m = l.marks();
        l.rcon(&command).await?;
        l.pump(0.6).await?;
        l.case(case, &m, &both)?;
        let feedback = l.feedback(&m, a)?;
        l.put(label(case, a, "operator feedback"), feedback);
        let effects = l
            .rcon(&format!("data get entity {select} active_effects"))
            .await?;
        let has = has_effect.is_some_and(|name| effects.contains(name));
        l.put(format!("check:{case} pig effect state"), has.to_string());
    }
    let m = l.marks();
    let answer = l.rcon(&format!("effect clear {select}")).await?;
    l.put("mob_clear_all_refused", refused(&answer).to_string());
    l.pump(0.6).await?;
    l.case("mob_clear_all_refused", &m, &both)?;

    // The hidden chain: strength II for 5 s over strength I for 40 s.
    // Both in one tick: the hidden effect's remaining duration depends on the ticks between
    // them (a freeze would not help, players keep ticking).
    let m = l
        .give_in_one_tick(
            a,
            [
                "effect give Alpha minecraft:strength 40 0",
                "effect give Alpha minecraft:strength 5 1",
            ],
        )
        .await?;
    l.pump(6.0).await?;
    l.record(
        "hidden_chain",
        &m,
        a,
        View::only(&["update_mob_effect", "remove_mob_effect"]),
    )?;
    l.rcon("effect clear Alpha").await?;

    // The refresh at a remaining multiple of 600: luck for 620 ticks is resent after 20.
    let m = l.marks();
    l.rcon("effect give Alpha minecraft:luck 31 0").await?;
    l.pump(2.0).await?;
    l.record(
        "refresh_600",
        &m,
        a,
        View::only(&["update_mob_effect", "remove_mob_effect"]),
    )?;
    l.rcon("effect clear Alpha").await?;
    l.pump(0.5).await?;

    // Absorption removed in the tick it reaches zero. The two commands are parts of their own:
    // the time between them is the client's.
    let m = l.settled().await?;
    l.rcon("effect give Alpha minecraft:absorption 60 0")
        .await?;
    l.pump(1.0).await?;
    l.case("absorption_given", &m, &both)?;
    let m = l.settled().await?;
    l.rcon("damage Alpha 5 minecraft:generic").await?;
    l.pump(1.2).await?;
    l.case("absorption_removed_at_zero", &m, &both)?;
    l.rcon("effect clear Alpha").await?;
    l.heal(a).await?;

    // Poison II from health 3: hurts with the give, stops at 1.
    l.rcon("damage Alpha 17 minecraft:generic").await?;
    l.pump(1.0).await?;
    let m = l.marks();
    l.rcon("effect give Alpha minecraft:poison 3 1").await?;
    l.pump(3.5).await?;
    l.case("poison_down_to_one", &m, &[a])?;
    l.rcon("effect clear Alpha").await?;
    l.heal(a).await?;
    l.pump(0.5).await?;

    // Instant health at full health (snapshot, no set_health), then instant damage.
    let m = l.settled().await?;
    l.rcon("effect give Alpha minecraft:instant_health 1 0")
        .await?;
    l.pump(1.0).await?;
    l.case("instant:full_health", &m, &both)?;
    let m = l.settled().await?;
    l.rcon("effect give Alpha minecraft:instant_damage 1 0")
        .await?;
    l.pump(1.0).await?;
    l.case("instant:damage", &m, &both)?;
    l.heal(a).await?;
    l.pump(0.5).await?;

    // Totems: in the main hand, then in the off hand.
    l.rcon("give Alpha minecraft:totem_of_undying").await?;
    l.pump(0.5).await?;
    l.crew.player(a)?.select(0).await?;
    l.pump(0.3).await?;
    let m = l.marks();
    l.rcon("damage Alpha 100 minecraft:generic").await?;
    // Regeneration heals in ticks 1 and 26, again in 51.
    l.crew.wait_server_ticks(35).await?;
    l.case("totem:main_hand", &m, &both)?;
    l.rcon("effect clear Alpha").await?;
    l.heal(a).await?;
    l.rcon("give Alpha minecraft:totem_of_undying").await?;
    l.pump(0.5).await?;
    l.crew.player(a)?.swap_hands().await?;
    l.pump(0.5).await?;
    let m = l.marks();
    l.rcon("damage Alpha 100 minecraft:generic").await?;
    // Regeneration heals in ticks 1 and 26, again in 51.
    l.crew.wait_server_ticks(35).await?;
    l.case("totem:off_hand", &m, &both)?;
    l.rcon("effect clear Alpha").await?;
    l.heal(a).await?;

    // Weaving: cobwebs placed when the body is removed, 20 ticks after the death.
    let weaving_death = ["effect give Alpha minecraft:weaving 60 0", "kill Alpha"];
    let m = l.marks();
    l.rcons(&weaving_death).await?;
    l.crew.wait_server_ticks(40).await?;
    // The webs go to random free cells around the body: their level events and block changes
    // are counted, not compared.
    let view = View::except(&["level_event", "block_update", "section_blocks_update"]);
    for name in both {
        l.record("death:weaving", &m, name, view)?;
        // Event 3 at the death, event 60 when the body is removed.
        let row = format!(
            "{SERVER_TICKS}{}",
            label("death:weaving", name, "entity_event")
        );
        let removed = l.report.rows.iter().any(|(l, v)| *l == row && v == "0 20");
        l.put(
            format!("{CHECK}death:weaving @{name} body removed 20 ticks after the death"),
            removed.to_string(),
        );
    }
    // A web stays in a random one of 15 cells only with a floor under it, which only the
    // middle layer of the 3×3×3 cube (the body's own level) has: about 1 death in 440 leaves
    // none. The check then asks one more death, which is not recorded (both without a web:
    // about 1 run in 190,000).
    let mut webs = l.cobweb_updates(&m, "Bravo")?;
    if webs == 0 {
        l.crew.respawn_and_load(a).await?;
        let m = l.marks();
        l.rcons(&weaving_death).await?;
        l.crew.wait_server_ticks(40).await?;
        webs = l.cobweb_updates(&m, "Bravo")?;
    }
    l.put(
        format!("{CHECK}death:weaving @Bravo cobwebs placed"),
        (webs > 0).to_string(),
    );

    // Weaving on a mob's death: killed weaving pigs drop cobwebs around their bodies. Three
    // of them, their 3×3×3 cubes apart, so that chance alone leaves no web about 1 time in 80
    // million.
    let weavers = "@e[type=minecraft:pig,tag=weaver]";
    let summons = [5.5, 10.5, 15.5].map(|z| {
        format!(
            "summon minecraft:pig 5.5 -60 {z} \
             {{Tags:[\"weaver\"],NoAI:1b,NoGravity:1b,Silent:1b,PersistenceRequired:1b}}"
        )
    });
    for summon in &summons {
        l.rcon(summon).await?;
    }
    l.rcon(&format!("effect give {weavers} minecraft:weaving 30 0"))
        .await?;
    l.pump(0.6).await?;
    let m = l.marks();
    l.rcon(&format!("kill {weavers}")).await?;
    l.crew.wait_server_ticks(30).await?;
    let removed = l
        .crew
        .lines(&m, "Bravo")?
        .iter()
        .filter(|line| line.text.contains("60:death"))
        .count();
    l.put(
        format!("{CHECK}mob_death:weaving @Bravo bodies removed"),
        (removed == summons.len()).to_string(),
    );
    let webs = l.cobweb_updates(&m, "Bravo")?;
    l.put(
        format!("{CHECK}mob_death:weaving @Bravo cobwebs placed"),
        (webs > 0).to_string(),
    );

    // Infested: a pig with Resistance V takes no damage, but every hurt rolls (one in
    // ten) to let silverfish out.
    let infested_pig = "@e[type=minecraft:pig,x=9,y=-60,z=5,distance=..2,limit=1]";
    l.rcons(&[
        "summon minecraft:pig 9.5 -60 5.5 {NoAI:1b,NoGravity:1b,Silent:1b,PersistenceRequired:1b}",
        &format!("effect give {infested_pig} minecraft:infested 60 0"),
        &format!("effect give {infested_pig} minecraft:resistance 60 4"),
    ])
    .await?;
    l.pump(0.6).await?;
    let m = l.marks();
    // Rising amounts: equal hits inside the damage cooldown are refused before they
    // land; rising ones each exceed `lastHurt` and land (Resistance V still deals 0).
    // 150 hits: none lets a silverfish out about once in 7 million runs per server.
    let hits: Vec<String> = (1..=150)
        .map(|n| format!("damage {infested_pig} {n} minecraft:generic"))
        .collect();
    let hits: Vec<&str> = hits.iter().map(String::as_str).collect();
    l.crew.rcon_burst(&hits).await?;
    l.pump(1.5).await?;
    let spawned = l
        .crew
        .lines(&m, "Bravo")?
        .iter()
        .any(|line| line.text.starts_with("add_entity") && line.text.contains("silverfish"));
    l.put(
        format!("{CHECK}infested @Bravo silverfish spawned"),
        spawned.to_string(),
    );
    l.finish_clocked().await
}

// =============================================================================================
// Death and respawn
// =============================================================================================

/// See the module documentation.
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn death_and_respawn() {
    differential("death_and_respawn", |server| Box::pin(death_script(server)));
}

/// The `max_health` sync of a death: with the instance's creation only, so once per player
/// and never after something else created it, with or without armour, seen by the player and
/// by its viewers.
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn max_health_is_synced_when_a_death_creates_it() {
    differential("max_health_is_synced_when_a_death_creates_it", |server| {
        Box::pin(max_health_script(server))
    });
}

async fn max_health_script(server: &TickServer) -> Result<Report> {
    let names = ["Alpha", "Bravo", "Carol"];
    let mut l = Living::start(server, &names).await?;
    let max_health = View {
        keep: |line| line.packet == "update_attributes/max_health",
        ..View::ALL
    };
    l.rcon("attribute Carol minecraft:max_health base set 20")
        .await?;
    for (case, victim, armour, created) in [
        ("first death, armour", "Alpha", true, true),
        ("second death, armour", "Alpha", true, false),
        ("first death, bare", "Bravo", false, true),
        ("second death, armour", "Bravo", true, false),
        ("first death after /attribute", "Carol", true, false),
    ] {
        if armour {
            l.rcon(&format!(
                "item replace entity {victim} armor.chest with minecraft:iron_chestplate"
            ))
            .await?;
        }
        l.pump(1.0).await?;
        let m = l.marks();
        l.rcon(&format!("kill {victim}")).await?;
        l.pump(0.6).await?;
        for name in names {
            l.record(&format!("{victim} {case}"), &m, name, max_health)?;
        }
        // The player always gets the hurt's own value; the viewers only a new instance.
        let viewer = if victim == "Bravo" { "Alpha" } else { "Bravo" };
        let lines = l.crew.values(&m, viewer)?;
        let seen = lines.iter().any(max_health.keep);
        l.put(
            format!("{CHECK}{victim} {case} seen by {viewer} only when created"),
            (seen == created).to_string(),
        );
        l.rcon("kill @e[type=minecraft:item]").await?;
        l.crew.respawn_and_load(victim).await?;
    }
    Ok(l.finish())
}

/// Kills `name` with RCON and records the death (3 s: the body removal included).
async fn kill_case(l: &mut Living, case: &str, names: &[&str]) -> Result<()> {
    let m = l.settled().await?;
    l.rcon("kill Alpha").await?;
    l.crew.wait_server_ticks(60).await?;
    let view = View {
        keep: death_line,
        ..View::ALL
    };
    for name in names {
        l.record(case, &m, name, view)?;
        l.order(case, &m, name, DEATH_ORDER)?;
        l.orb_total(case, &m, name)?;
    }
    // The drops would be picked up again after the respawn.
    l.rcons(&[
        "kill @e[type=minecraft:item]",
        "kill @e[type=minecraft:experience_orb]",
    ])
    .await?;
    l.pump(0.3).await
}

/// The landmarks of a death's order (D31).
const DEATH_ORDER: &[&str] = &[
    "damage_event",
    "sound",
    "animate",
    "add_entity",
    "container_close",
    "player_combat_kill",
    "system_chat",
    "entity_event",
    "set_health",
    "remove_entities",
];

/// The landmarks of a respawn's order (D32).
const RESPAWN_ORDER: &[&str] = &[
    "game_event",
    "respawn",
    "player_position",
    "set_default_spawn_position",
    "change_difficulty",
    "set_experience",
    "container_set_content",
    "set_health",
    "add_entity",
];

/// Respawns Alpha and records the sequence.
async fn respawn_case(l: &mut Living, case: &str, names: &[&str]) -> Result<()> {
    let m = l.marks();
    l.crew.respawn_and_load("Alpha").await?;
    for name in names {
        l.record(case, &m, name, RESPAWN_VIEW)?;
        l.order(case, &m, name, RESPAWN_ORDER)?;
    }
    Ok(())
}

/// A respawn's lines: Paper sometimes (not always) resends the block at the respawned
/// player's feet (`block_update … air`), so block changes are left out.
const RESPAWN_VIEW: View = View::except(&["block_update"]);

async fn death_script(server: &TickServer) -> Result<Report> {
    let mut l = Living::start(server, &["Alpha", "Bravo"]).await?;
    let both = ["Alpha", "Bravo"];
    // Out of the orbs' reach (8 blocks), within hearing (16).
    l.crew.teleport("Bravo", 10.5, -60.0, 0.5).await?;
    l.count_server_ticks().await?;
    l.crew
        .build(&[
            "setblock 2 -60 2 minecraft:chest",
            "setblock 6 -60 6 minecraft:red_bed[facing=south,part=foot]",
            "setblock 6 -60 7 minecraft:red_bed[facing=south,part=head]",
            "setblock 12 -60 12 minecraft:respawn_anchor[charges=2]",
        ])
        .await?;

    // An inventory, iron armor, a shield, experience and an open chest.
    l.rcons(&[
        "give Alpha minecraft:iron_helmet",
        "give Alpha minecraft:iron_chestplate",
        "give Alpha minecraft:iron_leggings",
        "give Alpha minecraft:iron_boots",
        "give Alpha minecraft:shield",
    ])
    .await?;
    l.pump(0.5).await?;
    for slot in 36..41 {
        l.crew.player("Alpha")?.quick_move(slot).await?;
        l.pump(0.2).await?;
    }
    l.rcons(&[
        "give Alpha minecraft:diamond_sword",
        "give Alpha minecraft:diamond_pickaxe[minecraft:enchantments={\"minecraft:vanishing_curse\":1}]",
        "give Alpha minecraft:cobblestone 100",
        "give Alpha minecraft:oak_planks 30",
        "xp add Alpha 10 levels",
    ])
    .await?;
    let opened = l.settled().await?;
    l.crew
        .player("Alpha")?
        .use_item_on(InteractionHand::MainHand, BlockPos::new(2, -60, 2))
        .await?;
    l.pump(0.8).await?;
    let death = l.marks();
    kill_case(&mut l, "death:full_inventory", &both).await?;
    chest_rows(&mut l, &opened, &death, &both)?;
    respawn_case(&mut l, "respawn:world_spawn", &both).await?;

    // keep_inventory: no drops, the kept inventory and experience sent with the respawn.
    l.rcons(&[
        "gamerule keep_inventory true",
        "clear Alpha",
        "xp set Alpha 0 points",
        "xp set Alpha 0 levels",
        "give Alpha minecraft:bread 5",
        "xp add Alpha 5 levels",
    ])
    .await?;
    l.pump(0.5).await?;
    kill_case(&mut l, "death:keep_inventory", &both).await?;
    respawn_case(&mut l, "respawn:keep_inventory", &["Alpha"]).await?;
    l.rcons(&[
        "gamerule keep_inventory false",
        "clear Alpha",
        "xp set Alpha 0 levels",
        "xp set Alpha 0 points",
        "gamerule show_death_messages false",
    ])
    .await?;
    l.pump(0.5).await?;

    // No death messages: an empty combat-kill text and no chat.
    kill_case(&mut l, "death:no_messages", &both).await?;
    l.crew.respawn_and_load("Alpha").await?;
    l.rcon("gamerule show_death_messages true").await?;

    // A fall of 25 blocks: the fall message, the fall sounds after the death.
    let m = l.marks();
    l.crew
        .fall("Alpha", 15.5, 0.5, -35.0, -60.0, 1.0, false)
        .await?;
    l.crew.until_dead("Alpha", secs(2.0)).await?;
    l.pump(1.5).await?;
    l.case("death:fall", &m, &both)?;
    l.order("death:fall", &m, "Bravo", DEATH_ORDER)?;
    l.crew.respawn_and_load("Alpha").await?;

    // A plain /spawnpoint with an angle, a bed, a missing bed, an overworld anchor.
    l.rcon("spawnpoint Alpha 10 -60 10 90 0").await?;
    kill_case(&mut l, "(spawnpoint death)", &[]).await?;
    respawn_case(&mut l, "respawn:spawnpoint", &both).await?;
    l.rcon("spawnpoint Alpha 6 -60 6").await?;
    kill_case(&mut l, "(bed death)", &[]).await?;
    respawn_case(&mut l, "respawn:bed", &["Alpha"]).await?;
    l.rcons(&[
        "setblock 6 -60 7 minecraft:air",
        "setblock 6 -60 6 minecraft:air",
    ])
    .await?;
    kill_case(&mut l, "(missing bed death)", &[]).await?;
    respawn_case(&mut l, "respawn:missing_bed", &["Alpha"]).await?;
    l.rcon("spawnpoint Alpha 12 -60 12").await?;
    kill_case(&mut l, "(anchor death)", &[]).await?;
    respawn_case(&mut l, "respawn:anchor_overworld", &["Alpha"]).await?;
    l.rcon("spawnpoint Alpha 0 -60 0").await?;

    // immediate_respawn: game event 11, the respawn at once, no body left behind.
    l.crew.player("Alpha")?.respawn = RespawnPolicy::Immediate;
    // Each command is a part of its own.
    let m = l.settled().await?;
    l.rcon("gamerule immediate_respawn true").await?;
    l.crew.wait_server_ticks(SETTLE_TICKS).await?;
    l.case("gamerule:immediate_on", &m, &both)?;
    let m = l.settled().await?;
    l.rcon("kill Alpha").await?;
    l.crew.wait_server_ticks(50).await?;
    for name in both {
        l.record("respawn:immediate", &m, name, RESPAWN_VIEW)?;
    }
    let m = l.settled().await?;
    l.rcon("gamerule immediate_respawn false").await?;
    l.crew.wait_server_ticks(SETTLE_TICKS).await?;
    l.case("gamerule:immediate_off", &m, &both)?;
    l.crew.player("Alpha")?.respawn = RespawnPolicy::Manual;

    // The load window: damage refused until player_loaded or 60 ticks.
    l.rcon("kill Alpha").await?;
    l.crew.until_dead("Alpha", secs(5.0)).await?;
    l.pump(0.5).await?;
    l.crew.player("Alpha")?.loaded = LoadedPolicy::Hold;
    l.crew.respawn_and_load("Alpha").await?;
    let early = l.rcon("damage Alpha 2 minecraft:generic").await?;
    l.put("load_window early refused", refused(&early).to_string());
    l.pump(3.0).await?;
    let late = l.rcon("damage Alpha 2 minecraft:generic").await?;
    l.put(
        "load_window after 60 ticks refused",
        refused(&late).to_string(),
    );
    l.crew.player("Alpha")?.send_loaded().await?;
    l.crew.player("Alpha")?.loaded = LoadedPolicy::Auto;
    l.pump(1.0).await?;

    // /kill through a totem: the totem is dropped, not used. (On the ground first: a forced
    // spawn point respawns 0.1 above it, and a body still falling has another motion.)
    l.crew.teleport("Alpha", 0.5, -60.0, 0.5).await?;
    l.heal("Alpha").await?;
    l.rcon("give Alpha minecraft:totem_of_undying").await?;
    l.pump(0.5).await?;
    l.crew.player("Alpha")?.select(0).await?;
    l.pump(0.3).await?;
    kill_case(&mut l, "death:kill_through_totem", &both).await?;
    l.finish_clocked().await
}
