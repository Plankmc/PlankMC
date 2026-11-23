//! M10 W5-SL: living players on a throwaway Paper 26.3 and an in-process Plank, at the real
//! 20 ticks per second (M10 design §3 W5 row SL, §4, D21–D35; spikes S9–S15 and S21 in
//! `reference/m10-research/spikes-m10.md`).
//!
//! Players are never frozen by `/tick freeze`, so each scenario runs in real time with scripted
//! survival clients ([`plank_testkit::living_cases`]) and is compared as **sequences of
//! observed values per event**: every packet a player received since the case began, normalised
//! by [`LivingCrew::lines`] (noise left out, entities named by spawn order, sound pitches and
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
//! events of the named packets, which no jitter can change.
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
//!   suffocation in sand and none in glass, and the void in creative (D11, D24).
//! * [`food_and_eating`]: hunger timelines with Paper's duplicate `set_health` on each food
//!   decrement, the saturation effect, natural regeneration and starvation; eating bread, a
//!   golden apple, a cake slice, a honey bottle, suspicious stew, chorus fruit and milk (D28–D30,
//!   D33).
//! * [`effects_and_totems`]: `/effect give` flags and their packets to the player and an
//!   observer, a refused weaker effect, `/effect clear`, the hidden chain, the 600-tick refresh,
//!   absorption removed at zero, poison stopping at 1, instant health at full and instant damage,
//!   a totem in each hand and weaving on death (D27, D31, D33's `update_attributes` snapshot).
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

use anyhow::{Result, bail};
use plank_protocol::packets::play::{InteractionHand, input_flags};
use plank_testkit::inventory_cases::Expect::{Has, Is, Lacks, OneOf};
use plank_testkit::inventory_cases::{Expect, Known, Report, clip, compare, rows, side_by_side};
use plank_testkit::living_cases::{
    LivingCrew, LivingLine, LoadedPolicy, Marks, RespawnPolicy, tick_offsets, ticks_close,
};
use plank_testkit::tick_cases::{Kind, TickServer, TickSetup};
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
        "protection_4_player_attack @Bravo set_entity_motion",
        Is(
            "set_entity_motion Alpha (-0.4000, 0.3608, 0.0000) | set_entity_motion Alpha (-0.4000, 0.3608, 0.0000)",
        ),
        Is("set_entity_motion Alpha (-0.4000, 0.3608, 0.0000)"),
        "plank bug, reported: Paper sends the knockback motion of a hurt player to its trackers twice in the next tick (S21), Plank once",
    ),
    pin(
        "damage_and_armor",
        "(ticks) protection_4_player_attack @Bravo set_entity_motion",
        Is("0 0"),
        Is("0"),
        "plank bug, reported: the second knockback motion (see the row above)",
    ),
    pin(
        "damage_and_armor",
        "protection_4_player_attack @Bravo sound",
        Has("block.grass.step"),
        Is("sound entity.player.hurt src 7 at (0.5, -60, 0.5) vol 1"),
        "plank bug, reported: Paper plays a step sound for the knocked-back player's server-side move after the hit; Plank does not",
    ),
    pin(
        "damage_and_armor",
        "(ticks) protection_4_player_attack @Bravo sound",
        Has("0 "),
        Is("0"),
        "plank bug, reported: the step sound (see the row above)",
    ),
    // ---- falls
    pin(
        "falls",
        "stone_10 @Alpha level_particles",
        Is("minecraft:level_particles"),
        Is("<absent>"),
        LANDING_DUST,
    ),
    pin(
        "falls",
        "(ticks) stone_10 @Alpha level_particles",
        Is("0"),
        Is("<absent>"),
        LANDING_DUST,
    ),
    pin(
        "falls",
        "stone_10 @Bravo level_particles",
        Is("minecraft:level_particles"),
        Is("<absent>"),
        LANDING_DUST,
    ),
    pin(
        "falls",
        "(ticks) stone_10 @Bravo level_particles",
        Is("0"),
        Is("<absent>"),
        LANDING_DUST,
    ),
    // ---- death_and_respawn
    pin(
        "death_and_respawn",
        "death update_attributes/max_health @Alpha (full_inventory)",
        Is("self max_health=20 [] | self max_health=20 []"),
        Is("self max_health=20 []"),
        DEATH_ATTRIBUTES,
    ),
    pin(
        "death_and_respawn",
        "(ticks) death update_attributes/max_health @Alpha (full_inventory)",
        Has("0 "),
        Is("0"),
        DEATH_ATTRIBUTES,
    ),
    pin(
        "death_and_respawn",
        "death update_attributes/max_health @Bravo (full_inventory)",
        Is("Alpha max_health=20 []"),
        Is("<absent>"),
        DEATH_ATTRIBUTES,
    ),
    pin(
        "death_and_respawn",
        "(ticks) death update_attributes/max_health @Bravo (full_inventory)",
        Is("0"),
        Is("<absent>"),
        DEATH_ATTRIBUTES,
    ),
    pin(
        "death_and_respawn",
        "death level_particles @*",
        Is("minecraft:level_particles"),
        Is("<absent>"),
        LANDING_DUST,
    ),
    pin(
        "death_and_respawn",
        "(ticks) death level_particles @*",
        Is("0"),
        Is("<absent>"),
        LANDING_DUST,
    ),
    pin(
        "death_and_respawn",
        "death player_combat_kill @Alpha (fall)",
        Has("death.fell.accident.generic"),
        Has("death.attack.fall"),
        FALL_MESSAGE,
    ),
    pin(
        "death_and_respawn",
        "death system_chat @Alpha (fall)",
        Has("death.fell.accident.generic"),
        Has("death.attack.fall"),
        FALL_MESSAGE,
    ),
    pin(
        "death_and_respawn",
        "death system_chat @Bravo (fall)",
        Has("death.fell.accident.generic"),
        Has("death.attack.fall"),
        FALL_MESSAGE,
    ),
    pin(
        "death_and_respawn",
        "respawn sync @Alpha *",
        Has("- post_effects x1, - set_chunk_cache_radius x1, - set_simulation_distance x1"),
        Lacks("self set_entity_data/0"),
        "plank bug, reported: Paper's respawn sends post effects, the chunk and simulation radius, every attribute of the player and its full synched data (D32, S9), and two or three lone max-health snapshots; Plank sends only the changed attributes, the health value and one snapshot",
    ),
    pin(
        "death_and_respawn",
        "respawn sync @Bravo *",
        Has("Alpha update_attributes/armor x1"),
        Lacks("Alpha update_attributes/armor"),
        "plank bug, reported: an observer of Paper's respawned player receives all its attributes (armor, toughness, attack speed, max health included); Plank sends the non-default ones only",
    ),
    pin(
        "death_and_respawn",
        "respawn game_event @Alpha *",
        Has("game_event 1 0 | game_event 7 0 | game_event 8 0"),
        Lacks("game_event 1 0"),
        "plank bug, reported: Paper's respawn sends the weather game events 1, 7 and 8 (level info, D32); Plank does not",
    ),
    pin(
        "death_and_respawn",
        "(ticks) respawn game_event @Alpha *",
        Has(""),
        Has(""),
        "plank bug, reported: the missing weather game events (see the row above) change the count",
    ),
    pin(
        "death_and_respawn",
        "respawn order @Alpha *",
        Has("set_health > set_experience > add_entity"),
        Has("add_entity > set_health"),
        "plank bug, reported: Paper sends the respawned player's set_health and set_experience before the other players are paired again (D32, S9); Plank pairs them first",
    ),
    pin(
        "death_and_respawn",
        "respawn set_experience @Alpha (keep_inventory)",
        Is("set_experience progress 0 level 5 total 0 | set_experience progress 0 level 5 total 0"),
        Is("set_experience progress 0 level 5 total 0"),
        "plank bug, reported: with keep_inventory Paper sends the kept experience twice in the respawn (S11); Plank once",
    ),
    pin(
        "death_and_respawn",
        "(ticks) respawn set_experience @Alpha (keep_inventory)",
        Is("0 0"),
        Is("0"),
        "plank bug, reported: the second set_experience (see the row above)",
    ),
    pin(
        "death_and_respawn",
        "respawn set_entity_motion @Alpha (immediate)",
        Is("set_entity_motion self (0.0000, 0.0000, 0.0000)"),
        Is("set_entity_motion self (0.0000, -0.0784, 0.0000)"),
        IMMEDIATE,
    ),
    pin(
        "death_and_respawn",
        "respawn set_entity_motion @Bravo (immediate)",
        Is("set_entity_motion Alpha (0.0000, 0.0000, 0.0000)"),
        Is("set_entity_motion Alpha (0.0000, -0.0784, 0.0000)"),
        IMMEDIATE,
    ),
    pin(
        "death_and_respawn",
        "respawn set_health @Alpha (immediate)",
        Is("set_health 20 food 20 sat 5"),
        Is("set_health 0 food 20 sat 5 | set_health 20 food 20 sat 5"),
        IMMEDIATE,
    ),
    pin(
        "death_and_respawn",
        "(ticks) respawn set_health @Alpha (immediate)",
        Is("0"),
        Has("0 "),
        IMMEDIATE,
    ),
    // ---- effects_and_totems
    pin(
        "effects_and_totems",
        "give_speed_2 @Alpha operator feedback",
        Has(", Alpha, ]]"),
        Has(", Alpha]]"),
        EFFECT_FEEDBACK,
    ),
    pin(
        "effects_and_totems",
        "give operator feedback @Alpha *",
        Has(", Alpha, ]]"),
        Has(", Alpha]]"),
        EFFECT_FEEDBACK,
    ),
    pin(
        "effects_and_totems",
        "give set_entity_data/10 @*",
        Lacks("#fffdff84"),
        Has("#fffdff84"),
        "plank bug, reported: Paper leaves an effect given with hideParticles (jump boost, #fdff84) out of the particle list (living index 10); Plank lists it (the S14 note said otherwise; this run shows Paper's real behaviour)",
    ),
    pin(
        "effects_and_totems",
        "instant set_entity_data/10 @*",
        Has("10=[entity_effect #fff82423]"),
        Is("<absent>"),
        INSTANT_PARTICLES,
    ),
    pin(
        "effects_and_totems",
        "(ticks) instant set_entity_data/10 @*",
        Has("0 "),
        Is("<absent>"),
        INSTANT_PARTICLES,
    ),
    pin(
        "effects_and_totems",
        "totem system_chat @*",
        Has("advancements.adventure.totem_of_undying"),
        Is("<absent>"),
        ADVANCEMENTS,
    ),
    pin(
        "effects_and_totems",
        "(ticks) totem system_chat @*",
        Is("0"),
        Is("<absent>"),
        ADVANCEMENTS,
    ),
    pin(
        "effects_and_totems",
        "totem update_advancements @Alpha *",
        Is("minecraft:update_advancements"),
        Is("<absent>"),
        ADVANCEMENTS,
    ),
    pin(
        "effects_and_totems",
        "(ticks) totem update_advancements @Alpha *",
        Is("0"),
        Is("<absent>"),
        ADVANCEMENTS,
    ),
    pin(
        "effects_and_totems",
        "totem update_mob_effect @Alpha *",
        Lacks("flags 0110"),
        Has("flags 0110"),
        "plank bug, reported: Plank sends the totem's three effects twice (first without the blend flag, then again with it in the next tick); Paper sends each once with flags 1110 (D27, S14)",
    ),
    pin(
        "effects_and_totems",
        "(ticks) totem update_mob_effect @Alpha *",
        Is("0 0 0"),
        Is("0 0 0 0 0 0"),
        "plank bug, reported: the doubled totem effects (see the row above)",
    ),
    pin(
        "effects_and_totems",
        "totem set_entity_data/9 @*",
        Has("9=1f | "),
        Lacks("9=1f"),
        "plank bug, reported: Paper sends the totem's health 1 in the tracker pass of the totem tick, then 2 after the first regeneration; Plank sends 2 only",
    ),
    pin(
        "effects_and_totems",
        "(ticks) totem set_entity_data/9 @*",
        Has(""),
        Has(""),
        "plank bug, reported: the missing health 1 (see the row above) changes the count",
    ),
    pin(
        "effects_and_totems",
        "death update_attributes/max_health @Alpha (weaving)",
        Is("self max_health=20 [] | self max_health=20 []"),
        Is("self max_health=20 []"),
        DEATH_ATTRIBUTES,
    ),
    pin(
        "effects_and_totems",
        "(ticks) death update_attributes/max_health @Alpha (weaving)",
        Has("0 "),
        Is("0"),
        DEATH_ATTRIBUTES,
    ),
    pin(
        "effects_and_totems",
        "death update_attributes/max_health @Bravo (weaving)",
        Is("Alpha max_health=20 []"),
        Is("<absent>"),
        DEATH_ATTRIBUTES,
    ),
    pin(
        "effects_and_totems",
        "(ticks) death update_attributes/max_health @Bravo (weaving)",
        Is("0"),
        Is("<absent>"),
        DEATH_ATTRIBUTES,
    ),
    pin(
        "effects_and_totems",
        "(ticks) death entity_event @Alpha (weaving)",
        Has("0 "),
        Has("0 "),
        WEAVING_REMOVAL,
    ),
    pin(
        "effects_and_totems",
        "(ticks) death entity_event @Bravo (weaving)",
        Has("0 "),
        Has("0 "),
        WEAVING_REMOVAL,
    ),
    // ---- food_and_eating
    pin(
        "food_and_eating",
        "saturation_effect @Alpha set_entity_data/10",
        Is("self 10=[entity_effect #fff82423] | self 10=[]"),
        Is("<absent>"),
        INSTANT_PARTICLES,
    ),
    pin(
        "food_and_eating",
        "(ticks) saturation_effect @Alpha set_entity_data/10",
        Has("0 "),
        Is("<absent>"),
        INSTANT_PARTICLES,
    ),
    pin(
        "food_and_eating",
        "eat update_advancements @Alpha *",
        Is("minecraft:update_advancements"),
        Is("<absent>"),
        ADVANCEMENTS,
    ),
    pin(
        "food_and_eating",
        "(ticks) eat update_advancements @Alpha *",
        Is("0"),
        Is("<absent>"),
        ADVANCEMENTS,
    ),
    pin(
        "food_and_eating",
        "eat set_equipment @Bravo *",
        Has("set_equipment Alpha 0="),
        Has(""),
        USE_EQUIPMENT,
    ),
    pin(
        "food_and_eating",
        "(ticks) eat set_equipment @Bravo *",
        Has("0"),
        Has(""),
        USE_EQUIPMENT,
    ),
    pin(
        "food_and_eating",
        "eat player_position @Alpha (chorus_fruit)",
        OneOf(&["player_position", "player_position | player_position"]),
        OneOf(&["player_position", "player_position | player_position"]),
        "Paper sometimes follows chorus fruit's random teleport with a second position packet (a correction of the random destination); not a Plank difference",
    ),
    pin(
        "food_and_eating",
        "(ticks) eat player_position @Alpha (chorus_fruit)",
        Has("0"),
        Has("0"),
        "the optional second position packet (see the row above)",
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

const LANDING_DUST: &str = "plank bug, reported: Paper sends the landing's block dust (level_particles) before the fall damage (D31, S11); Plank sends none";
const DEATH_ATTRIBUTES: &str = "plank bug, reported: when a death clears attributes (armor dropped, effects removed) Paper syncs max_health again in the death tick's tracker pass, to the dead player and its trackers; Plank does not";
const FALL_MESSAGE: &str = "plank bug, reported: a fatal fall with no ladder or vine is death.fell.accident.generic in Paper (S11); Plank says death.attack.fall";
const IMMEDIATE: &str = "plank bug, reported: with immediate_respawn Paper respawns before the dead player's tick (no set_health 0, the body's motion zero); Plank sends set_health 0 and the hurt motion";
const EFFECT_FEEDBACK: &str = "plank bug, reported: Paper's commands.effect.give.success.single has a third, empty argument; Plank's has two";
const INSTANT_PARTICLES: &str = "plank bug, reported: Paper shows an instant or one-tick effect's particle colour for one tick (living index 10) and clears it; Plank never sends the particle list for it";
const WEAVING_REMOVAL: &str = "not a difference: the body removal after a weaving death arrived 19 to 24 ticks after event 3 on both servers across runs (the other deaths: 19 or 20), so only the order of events 3 and 60 is compared there";
const ADVANCEMENTS: &str = "recorded difference (D4): advancement hooks do nothing in Plank, so no update_advancements and no advancement chat";
const USE_EQUIPMENT: &str = "plank bug, reported: Paper resends the used stack to trackers (set_equipment) when the use starts and again in the completion tick (D29, S15); Plank sends it on the hotbar change and after the completion only";

// =============================================================================================
// Running and comparing
// =============================================================================================

/// Rows starting with this hold a property that must be `true` on both servers.
const CHECK: &str = "check: ";

/// Rows starting with this hold tick offsets, compared with [`ticks_close`].
const TICKS: &str = "(ticks) ";

/// The ticks two servers' timelines may differ by (plus 10 %).
const TICK_SLACK: i64 = 2;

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
    for mut row in rows(paper, plank) {
        if row.label.starts_with(TICKS)
            && row.paper != row.plank
            && ticks_close(&row.paper, &row.plank, TICK_SLACK)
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
    let (paper, plank) = both(script);
    let failures = problems(test, &paper, &plank);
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
/// orbs at random as they spawn, D15: only their total is compared) and the removal of
/// dropped entities from the dead player's client.
fn death_line(line: &LivingLine) -> bool {
    no_drop_motion(line)
        && !is_orb(line)
        && !(line.packet == "remove_entities" && line.text.starts_with("remove_entities [E"))
}

impl View {
    const ALL: Self = Self {
        packets: &[],
        skip: &[],
        limit: 0,
        map: str::to_owned,
        keep: any_line,
    };

    /// Only these packets, all of them.
    const fn only(packets: &'static [&'static str]) -> Self {
        Self {
            packets,
            skip: &[],
            limit: 0,
            map: str::to_owned,
            keep: any_line,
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
        })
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
        if view.limit > 0 {
            lines.truncate(view.limit);
        }
        Ok(lines)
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
            rows.push((label(case, name, "sync"), sync_summary(&mut lines)));
        }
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
            let ticks: Vec<String> = tick_offsets(&of_kind)
                .iter()
                .map(ToString::to_string)
                .collect();
            rows.push((label(case, name, kind), texts.join(" | ")));
            rows.push((
                format!("{TICKS}{}", label(case, name, kind)),
                ticks.join(" "),
            ));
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
            if !landmarks.contains(&kind) {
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
}

/// A row label: `<case> @<name> <kind>`, or `<group> <kind> @<name> (<case>)` for a case
/// named `<group>:<case>` (deaths and respawns), so one pin can cover a kind in every case of
/// its group.
fn label(case: &str, name: &str, kind: &str) -> String {
    match case.split_once(':') {
        Some((group, rest)) => format!("{group} {kind} @{name} ({rest})"),
        None => format!("{case} @{name} {kind}"),
    }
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

/// Removes the [`is_sync`] lines from `lines` and returns them as a sorted count:
/// `<who> <kind> ×<n>, …`.
fn sync_summary(lines: &mut Vec<LivingLine>) -> String {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    lines.retain(|line| {
        if !is_sync(line) {
            return true;
        }
        let who = if line.packet.contains('/') {
            line.text.split(' ').next().unwrap_or("?")
        } else {
            "-"
        };
        *counts.entry(format!("{who} {}", line.packet)).or_default() += 1;
        false
    });
    counts
        .iter()
        .map(|(k, n)| format!("{k} x{n}"))
        .collect::<Vec<_>>()
        .join(", ")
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
    l.rcons(&[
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
        ])
        .await?;
    // Max health 40, so the long falls are not lethal.
    l.rcon("effect give Alpha minecraft:health_boost infinite 4 true")
        .await?;
    l.pump(0.5).await?;
    let a = "Alpha";
    // (case, x, landing height, height)
    let falls: [(&str, f64, f64, f64); 11] = [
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
    ];
    for (case, x, land, height) in falls {
        l.heal(a).await?;
        let m = l.marks();
        l.crew
            .fall(a, x, -9.5, land + height, land, 1.0, false)
            .await?;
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
        ])
        .await?;
    let a = "Alpha";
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
    l.crew.player(a)?.input(0).await?;
    l.pump(0.4).await?;
    l.record("magma_released", &m, a, View::first(DAMAGE, 1))?;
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
    l.crew.teleport(a, 28.5, -60.0, 10.5).await?;
    l.pump(9.5).await?;
    let frozen = max_data(&l, &m, a, "7")?;
    l.put("powder_snow @Alpha frozen ticks max", frozen);
    l.record("powder_snow", &m, a, View::first(DAMAGE, 1))?;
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

    // Drowning: air down to 0, then -20 → bubbles and 2.0, every 20 ticks.
    let m = l.marks();
    l.crew.teleport(a, 36.5, -63.0, 10.5).await?;
    l.pump(17.5).await?;
    l.record(
        "drowning",
        &m,
        a,
        View::first(&["damage_event", "entity_event", "set_health"], 6),
    )?;
    l.crew.teleport(a, OUT.0, OUT.1, OUT.2).await?;
    l.pump(2.0).await?;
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

/// Eats the item in hotbar slot `slot` (selects it, uses it, waits `seconds`).
async fn eat(l: &mut Living, slot: i16, seconds: f64) -> Result<()> {
    l.crew.player("Alpha")?.select(slot).await?;
    l.pump(0.3).await?;
    l.crew
        .player("Alpha")?
        .use_item(InteractionHand::MainHand)
        .await?;
    l.pump(seconds).await
}

async fn food_script(server: &TickServer) -> Result<Report> {
    let mut l = Living::start(server, &["Alpha", "Bravo"]).await?;
    let a = "Alpha";
    let both = ["Alpha", "Bravo"];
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
    let m = l.marks();
    eat(&mut l, 0, 2.3).await?;
    l.case("eat:bread", &m, &both)?;
    let m = l.marks();
    eat(&mut l, 1, 2.3).await?;
    l.case("eat:golden_apple", &m, &both)?;
    let m = l.marks();
    l.crew.player(a)?.select(3).await?;
    l.pump(0.3).await?;
    l.crew
        .player(a)?
        .use_item_on(InteractionHand::MainHand, BlockPos::new(2, -60, 2))
        .await?;
    l.pump(1.0).await?;
    l.case("eat:cake_slice", &m, &both)?;
    let m = l.marks();
    eat(&mut l, 2, 2.8).await?;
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
    let m = l.marks();
    l.crew.player(a)?.select(0).await?;
    l.pump(0.3).await?;
    l.crew
        .player(a)?
        .use_item(InteractionHand::MainHand)
        .await?;
    l.crew.ticks(10).await?;
    l.crew.player(a)?.release_use().await?;
    l.pump(1.0).await?;
    l.case("eat:bread_released", &m, &both)?;
    let m = l.marks();
    eat(&mut l, 1, 2.3).await?;
    l.case("eat:suspicious_stew", &m, &both)?;

    // Chorus fruit: the random teleport (positions left out) and the 20-tick cooldown.
    let m = l.marks();
    eat(&mut l, 2, 3.0).await?;
    // Paper resends the blocks around the destination.
    let view = View {
        packets: &[],
        skip: &["block_update"],
        limit: 0,
        map: without_positions,
        keep: any_line,
    };
    for name in both {
        l.record("eat:chorus_fruit", &m, name, view)?;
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
    l.crew.teleport(a, 0.5, -60.0, 0.5).await?;

    // Milk clears the night vision.
    let m = l.marks();
    eat(&mut l, 3, 2.3).await?;
    l.case("eat:milk", &m, &both)?;
    Ok(l.finish())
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

    // The hidden chain: strength II for 5 s over strength I for 40 s.
    let m = l.marks();
    l.rcons(&[
        "effect give Alpha minecraft:strength 40 0",
        "effect give Alpha minecraft:strength 5 1",
    ])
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

    // Absorption removed in the tick it reaches zero.
    let m = l.marks();
    l.rcon("effect give Alpha minecraft:absorption 60 0")
        .await?;
    l.pump(1.0).await?;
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
    let m = l.marks();
    l.rcon("effect give Alpha minecraft:instant_health 1 0")
        .await?;
    l.pump(1.0).await?;
    l.rcon("effect give Alpha minecraft:instant_damage 1 0")
        .await?;
    l.pump(1.0).await?;
    l.case("instant:full_health_then_damage", &m, &both)?;
    l.heal(a).await?;
    l.pump(0.5).await?;

    // Totems: in the main hand, then in the off hand.
    l.rcon("give Alpha minecraft:totem_of_undying").await?;
    l.pump(0.5).await?;
    l.crew.player(a)?.select(0).await?;
    l.pump(0.3).await?;
    let m = l.marks();
    l.rcon("damage Alpha 100 minecraft:generic").await?;
    l.pump(1.5).await?;
    l.case("totem:main_hand", &m, &both)?;
    l.rcon("effect clear Alpha").await?;
    l.heal(a).await?;
    l.rcon("give Alpha minecraft:totem_of_undying").await?;
    l.pump(0.5).await?;
    l.crew.player(a)?.swap_hands().await?;
    l.pump(0.5).await?;
    let m = l.marks();
    l.rcon("damage Alpha 100 minecraft:generic").await?;
    l.pump(1.5).await?;
    l.case("totem:off_hand", &m, &both)?;
    l.rcon("effect clear Alpha").await?;
    l.heal(a).await?;

    // Weaving: cobwebs placed when the body is removed, 20 ticks after the death.
    let m = l.marks();
    l.rcons(&["effect give Alpha minecraft:weaving 60 0", "kill Alpha"])
        .await?;
    l.pump(2.0).await?;
    // The webs go to random free cells around the body: their level events and block changes
    // are counted, not compared.
    let view = View::except(&["level_event", "block_update", "section_blocks_update"]);
    for name in both {
        l.record("death:weaving", &m, name, view)?;
    }
    let webs =
        l.count(&m, "Bravo", "block_update")? + l.count(&m, "Bravo", "section_blocks_update")?;
    l.put(
        format!("{CHECK}death:weaving @Bravo cobwebs placed"),
        (webs > 0).to_string(),
    );
    Ok(l.finish())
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

/// Kills `name` with RCON and records the death (3 s: the body removal included).
async fn kill_case(l: &mut Living, case: &str, names: &[&str]) -> Result<()> {
    let m = l.marks();
    l.rcon("kill Alpha").await?;
    l.pump(3.0).await?;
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
    l.pump(0.5).await?;
    l.crew
        .player("Alpha")?
        .use_item_on(InteractionHand::MainHand, BlockPos::new(2, -60, 2))
        .await?;
    l.pump(0.8).await?;
    kill_case(&mut l, "death:full_inventory", &both).await?;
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
    let m = l.marks();
    l.rcon("gamerule immediate_respawn true").await?;
    l.pump(0.5).await?;
    l.rcon("kill Alpha").await?;
    l.pump(2.5).await?;
    l.rcon("gamerule immediate_respawn false").await?;
    l.pump(0.5).await?;
    for name in both {
        l.record("respawn:immediate", &m, name, RESPAWN_VIEW)?;
    }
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
    Ok(l.finish())
}
