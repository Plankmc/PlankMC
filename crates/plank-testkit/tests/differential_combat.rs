//! M10 W5-SC: melee combat on a throwaway Paper 26.3 and an in-process Plank, driven in real time
//! by two to five scripted operator clients (combat research §7.2 scenarios 1–10, 14–18 and 20;
//! M10 design D21, D35–D38, §4; spikes S16–S21).
//!
//! Players are never frozen, so every scenario runs at 20 TPS (slower only around the packets
//! of the rows that need one tick, `in_one_tick`) through
//! `plank_testkit::combat_cases`: the clients stand at exact positions and rotations, send
//! `attack`, `punch`, `interact`, hotbar, sprint, drop and move packets, and every client's
//! combat packets are recorded until the servers go quiet. Each action becomes one row per
//! player, made comparable (`combat_cases::comparable_log`: sound pitches dropped, non-player
//! entity ids dropped, `update_attributes` entries sorted since Paper's order inside the packet
//! is a hash order). The event lines (damage events, hurt animations, motion, sounds, particles,
//! swings, equipment, entity events, kicks) are compared in arrival order; the re-sent values
//! (`set_health`, entity data, `update_attributes`, own slots) in order per value but not
//! interleaved, since they leave at the next player tick or tracker pass and which of two such
//! passes a packet catches depends on when it arrived (the one-tick tolerance of M10 design §4).
//! Health, damage, motion and attribute values are compared exactly, as they decode from the
//! wire.
//!
//! * [`combat_hits`] (Attacker, Victim, Observer, Sweeper, Outsider): fist at full and zero
//!   strength; diamond sword at full strength (the sweep sound and particle replace the strong
//!   sound), punch-then-attack (zero strength), sprint knockback (its sound first, the sprint
//!   flag and modifier cleared), a falling critical hit, a sweep with three players in line (the
//!   Outsider in the inflated box but beyond 3 blocks), a pickaxe hit (durability 2), Sharpness V
//!   (the magic `animate`), Knockback II and a sword breaking on its last point (the break event
//!   and sound). Every weapon change is a recorded hotbar action, so the held items' attributes
//!   (`attack_speed` with `minecraft:base_attack_speed`, scenario 20) are compared too.
//! * [`combat_rules`] (Attacker, Victim, Observer): a sword selected (scenario 20); attack
//!   strength resets (a different item in the same write as the attack resets, the same item with
//!   other damage does not, a drop in the same write resets: scenario 17); `pvp false` and a
//!   creative victim (`attack.nodamage`); attack ranges at eye-to-box 5.9 / 6.1 in survival and
//!   7.9 / 8.1 in creative; interact's sneak flag on the victim and on a missing id, an attack on
//!   a missing id; an armor stand attacked (entity event 32 and the attack sound, D38) and
//!   interacted with; an item entity interacted with (silent) and attacked (the
//!   `invalid_entity_attacked` kick); Paper's self-interaction kick for attack and interact; and
//!   that a hit victim is still in combat after 7 s.
//!
//! `player_combat_end` lines are compared only there and in `combat ends` of [`combat_spears`],
//! where the victim's combat must end on both servers: elsewhere they fall wherever the 300-tick
//! timeout of a victim's last hit happens to end.
//!
//! Commands whose own packets differ on purpose stay out of the rows: `/give` (Paper spawns a
//! fake item for the pickup animation, Plank does not) and `/summon` (an armor stand does not
//! tick in Plank, M10 design §5). Kicking packets are sent alone: Paper still handles the
//! packets that follow a kicking one in the same write (the punch's swing reaches the
//! trackers), Plank drops them.
//!
//! M10b W3-SQ2 adds shields, the mace and spears (combat research §7.2 scenarios 11–13 and 19;
//! M10b design B40–B47; spikes X2 S5, S7, S11–S15), each scenario a replay of its X2 spike:
//!
//! * [`combat_shields`] (Attacker, Victim, Observer): a shield put in the off hand and raised, a
//!   sword blocked in full and again 700 ms later (Paper's "not hurt": no invulnerability), a
//!   fist below the durability threshold, the axe disable (the `cooldown` packet first, the
//!   break sound, the use stopped), a raise during the cooldown, the cooldown's end, an axe on an
//!   unraised shield, a hit 2 ticks after raising (block delay 5), a hit from behind; the damage
//!   cooldown after a block (a blocked hit, the shield lowered, a second hit within 10 ticks);
//!   a raised main-hand shield disabled; the partial block of a custom `blocks_attacks` (half of
//!   any damage: health only, the defender pushed away to trackers only), the axe on it, and a
//!   `/damage … by Attacker` that disables it through the attacker's main hand.
//! * [`combat_shield_sources`] (Attacker, Victim, Observer; the victim has 1000 maximum health):
//!   positioned `/damage` at 90° (blocked) and 91° (not), without a position, of a bypassing
//!   type, `by` an empty-handed attacker; durability for 2.9, 3 and 10.5; a shield breaking on
//!   the block (event 48 then a `damage_event` without health loss); TNT in front (blocked, its
//!   knockback kept in `explode`) and behind; a summoned arrow on the raised shield (deflected)
//!   and on the lowered one (then the `damage_blocked_by_shield` statistic read off a
//!   custom-stat scoreboard objective: Paper awards it twice per fully blocked hit); and
//!   the arrow-in-invulnerability micro-case of open item Q3 (an arrow worth 2 or 12 within
//!   the 10 hurt-cooldown ticks of a positioned `/damage 10`, and one after).
//!   The floor around the arena is obsidian, so the explosions break nothing.
//! * [`combat_mace`] (Attacker, Victim, Observer 2 blocks from the victim, Witness 4 blocks):
//!   a mace on the ground; falls of 1.5 (crit only), 1.6, 3 and 5.5 (heavy, area push doubled),
//!   a 5-block fall without a hit (fall damage) for contrast; Density V; Breach IV and a plain
//!   mace against a diamond chestplate; Wind Burst I (the attacker's `explode` inside the attack);
//!   a smash on an airborne victim (`smash_air`).
//! * [`combat_spears`] (Attacker, Victim, Observer; 1000 maximum health): STAB at victims whose
//!   box is 1.8 / 2.0 / 4.6 / 4.7 blocks from the eye (and in the middle); `punch` before and
//!   after STAB, `attack` with a spear, a STAB not recharged and two at once; two players in
//!   line; wooden, netherite and Sharpness V spears; Lunge II on a hit and into the air; a jab
//!   on a raised shield; the creative reach; the kinetic charge held still and at 6 and
//!   10 blocks per second.
//!
//! Health, damage, motion and explosion knockback are compared exactly as they decode from the
//! wire (the shortest text that reads back as the same float or double). The answers of the
//! RCON commands run inside an action are compared as a row of their own (`<label> rcon`).
//!
//! Known differences are pinned in [`KNOWN_COMBAT`] with the reason, each as a narrow fix of the
//! rows it covers (`combat_cases::Fix`: a swapped text, a line only one side has, a line whose
//! place may differ); everything else in those rows, and every other row, must be equal.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_combat::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// The scripts are linear sequences of steps.
#![allow(clippy::too_many_lines)]

use std::future::Future;
use std::pin::Pin;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_protocol::packets::play::InteractionHand;
use plank_testkit::combat_cases::{
    Act, COMBAT_QUIET_TICKS, CombatRecord, CombatScript, CombatServer, CombatSetup, Fix, Kind,
    KnownCombat, assert_combat, comparable_log, compare_combat, healths,
};
use plank_testkit::inventory_cases::{Report, rows, side_by_side};

const A: &str = "Attacker";
const V: &str = "Victim";
const O: &str = "Observer";
const W: &str = "Sweeper";
const X: &str = "Outsider";
/// The mace's second bystander (4 blocks from the victim, out of the area push).
const T: &str = "Witness";

/// The maximum health given to victims of large hits (every number stays visible).
const TANK: f32 = 1000.0;

/// Feet height of the flat world.
const GROUND: f64 = -60.0;

/// The scenario in which a hit victim must still be in combat 7 s later.
const STILL_IN_COMBAT_CASE: &str = "hit then 7 s";

/// The action in which the victim's combat ends.
const COMBAT_ENDS_CASE: &str = "combat ends";

/// An entity id no server hands out in these scripts.
const MISSING: i32 = 999_999;

// =============================================================================================
// Known differences
// =============================================================================================

/// The pins of both tests: `(test, label or prefix*, fix, why)`; each must change at least one
/// row of its test.
const KNOWN_COMBAT: &[KnownCombat] = &[
    // combat_hits
    // combat_shields
    // combat_shield_sources
    KnownCombat {
        test: "combat_shield_sources",
        label: "no position*",
        fix: Fix::Varies("motion Victim ("),
        why: RANDOM_KNOCKBACK,
    },
    KnownCombat {
        test: "combat_shield_sources",
        label: "no position*",
        fix: Fix::Varies("0.36080083012879194,"),
        why: RANDOM_KNOCKBACK,
    },
    KnownCombat {
        test: "combat_shield_sources",
        label: "no position*",
        fix: Fix::MayVary(&Fix::PaperOnlyContaining("sound block.stone.step")),
        why: RANDOM_STEP,
    },
    KnownCombat {
        test: "combat_shield_sources",
        label: "no position*",
        fix: Fix::MayVary(&Fix::PlankOnlyContaining("sound block.stone.step")),
        why: RANDOM_STEP,
    },
    // combat_mace
    KnownCombat {
        test: "combat_mace",
        label: "fall 5 no hit*",
        fix: Fix::Varies("motion Attacker (0,"),
        why: FALL_TICKS,
    },
    KnownCombat {
        test: "combat_mace",
        label: "wind burst 1 smash 3*",
        fix: Fix::Varies("r 3.5 blocks"),
        why: WIND_BURST_BLOCKS,
    },
    KnownCombat {
        test: "combat_mace",
        label: "wind burst smash on*",
        fix: Fix::Varies("r 3.5 blocks"),
        why: WIND_BURST_BLOCKS,
    },
    // No smash on a boat: the attacker keeps the motion it fell with.
    KnownCombat {
        test: "combat_mace",
        label: "wind burst smash on oak_boat*",
        fix: Fix::Varies("motion Attacker (0,"),
        why: FALL_TICKS,
    },
    KnownCombat {
        test: "combat_mace",
        label: "wind burst smash on armor_stand*",
        fix: Fix::Path {
            of: "motion armor_stand (",
            path: &STAND_PATH,
            every: 3,
        },
        why: STAND_SLOT,
    },
    KnownCombat {
        test: "combat_mace",
        label: "wind burst smash on armor_stand*",
        fix: Fix::MayVary(&Fix::PaperOnlyContaining("sound block.grass.step neutral")),
        why: STAND_STEPS,
    },
    // combat_spears
    KnownCombat {
        test: "combat_spears",
        label: "charge 0.3*",
        fix: Fix::MayVary(&Fix::Unordered("sound block.grass.step player at (6.375,")),
        why: CHARGE_STEP_RACE,
    },
    // combat_spear_mob
    KnownCombat {
        test: "combat_spear_mob",
        label: "*",
        fix: Fix::Unordered("entity_event #? 13"),
        why: MOB_HURT_ORDER,
    },
    // combat_shield_sources (Q3)
    KnownCombat {
        test: "combat_shield_sources",
        label: "q3 *",
        fix: Fix::MayVary(&Fix::PaperOnlyContaining("motion arrow (")),
        why: Q3_ARROW_SYNCS,
    },
    KnownCombat {
        test: "combat_shield_sources",
        label: "q3 *",
        fix: Fix::MayVary(&Fix::PlankOnlyContaining("motion arrow (")),
        why: Q3_ARROW_SYNCS,
    },
];

/// A bounced arrow's motion syncs inside a real-time window: how many the window catches varies.
const Q3_ARROW_SYNCS: &str = "real time (not a bug): a bounced summoned arrow's motion goes to trackers at wall-clock tracker passes; the 300 ms window catches one or two of them on either server";
const CHARGE_STEP_RACE: &str = "varies between runs on both servers: the last step sound of the 0.3 charge lands before or after the kinetic hit it shares a tick with (real-time ticks); the sound itself is still compared";

const RANDOM_KNOCKBACK: &str = "varies between runs: a hurt whose source has neither an entity nor a position is pushed in a random direction (the entity random), so the x and z of its motion and the step sounds of the travel that follows differ (the `/damage` without a position); the motion's lines and its upward part are still compared";
const RANDOM_STEP: &str = "varies between runs: the step sound of the travel after a random knockback (`RANDOM_KNOCKBACK`) is sent at a position rounded to 1/8 block, so two different random pushes often end in the same eighth and give the same line (both sides played it at (2.375, -60, 0.25) in one run)";
const MOB_HURT_ORDER: &str = "order only (reported): for a mob victim Paper sends the hurt entity event (13) before the `damage_event`, Plank after it; both are compared once the line is taken out of the order";
const FALL_TICKS: &str = "varies between runs: the server-side falling motion of a player hanging in the air counts the real-time ticks since its last move (one tick apart here)";
const STAND_STEPS: &str = "plank bug, known differences: a pushed armor stand makes a step sound on Paper, Plank's stand makes none";
const STAND_SLOT: &str = "varies between runs: the stand's velocity goes out at the push and then every third tick, and which ticks those are depends on when the live server started to track it; every sample of both servers is on the one path of the push (stone friction, then air drag, landing and rest)";
/// The wire value of the pushed stand's velocity at every tick from the push to rest.
const STAND_PATH: [&str; 19] = [
    "motion armor_stand (0.3772202893242995, 0.36861380699505575, -0.5029603857657328)",
    "motion armor_stand (0.20594518708417264, 0.2828541781114571, -0.27461392907281934)",
    "motion armor_stand (0.18745040590856377, 0.19880363791735345, -0.24989318195690657)",
    "motion armor_stand (0.1705426356589148, 0.11640114753097719, -0.22743087346639812)",
    "motion armor_stand (0.15522187633522555, 0.035707745834096416, -0.20692180919245562)",
    "motion armor_stand (0.14124397241042552, -0.04345968381859244, -0.1883049502533114)",
    "motion armor_stand (0.12854788500274683, -0.12097906366355371, -0.17139718000366233)",
    "motion armor_stand (0.11695049746688646, -0.19697247146432273, -0.15595434291643773)",
    "motion armor_stand (0.10645180980284441, -0.27137886833913205, -0.14191540010987003)",
    "motion armor_stand (0.09686870536531766, -0.34438137093328447, -0.12915827382042366)",
    "motion armor_stand (0.08814014527253855, -0.41591894036501253, -0.11749984740279562)",
    "motion armor_stand (0.0802050906427394, -0.0783739241897089, -0.1069401208569859)",
    "motion armor_stand (0.043764878227430914, -0.0783739241897089, -0.05841420985167556)",
    "motion armor_stand (0.02392724165293303, -0.0783739241897089, -0.03186229628273207)",
    "motion armor_stand (0.013062320698284724, -0.0783739241897089, -0.017396081303790556)",
    "motion armor_stand (0.007141549166819194, -0.0783739241897089, -0.009522065555759074)",
    "motion armor_stand (0.003906488433131905, -0.0783739241897089, -0.005188304950253353)",
    "motion armor_stand (0.002136360861868969, -0.0783739241897089, -0.0028077885613135845)",
    "motion armor_stand (0, -0.0783739241897089, 0)",
];
const WIND_BURST_BLOCKS: &str = "varies between runs: the block count of a Wind Burst's `explode` comes from random ray intensities (Paper gave 290 in X2 S11 and 282 in W3)";

// =============================================================================================
// Running both servers
// =============================================================================================

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

type Script = for<'s, 'a> fn(
    &'s mut CombatScript<'a>,
    &'s mut Report,
) -> Pin<Box<dyn Future<Output = Result<()>> + 's>>;

/// Runs `script` on one server of `kind` and returns its report (every record is printed).
fn run_on(kind: Kind, setup: &CombatSetup, script: Script, started: Option<&dyn Fn()>) -> Report {
    let server = CombatServer::start(kind, setup)
        .with_context(|| format!("starting {kind:?}"))
        .unwrap();
    if let Some(started) = started {
        started();
    }
    let at = Instant::now();
    let mut report = Report::default();
    let result = runtime().block_on(async {
        let mut s = CombatScript::start(&server).await?;
        let out = script(&mut s, &mut report).await;
        let records = s.finish().await?;
        for record in &records {
            println!("--- {kind:?}\n{}", record.text());
        }
        out
    });
    println!("{kind:?} script took {:.1} s", at.elapsed().as_secs_f64());
    drop(server.stop());
    result.with_context(|| format!("on {kind:?}")).unwrap();
    report
}

/// Runs `script` on a throwaway Paper and on an in-process Plank at the same time and compares
/// the rows (pins of [`KNOWN_COMBAT`] for `test`).
fn differential(test: &str, setup: &CombatSetup, script: Script) {
    differential_with(test, setup, KNOWN_COMBAT, script);
}

/// [`differential`] with the pins `known`.
fn differential_with(test: &str, setup: &CombatSetup, known: &[KnownCombat], script: Script) {
    let (paper, plank) = side_by_side(
        |started| run_on(Kind::Paper, setup, script, Some(&|| started.now())),
        || run_on(Kind::Plank, setup, script, None),
    );
    assert_combat(test, &rows(&paper, &plank), known);
}

/// Puts one row per player of `record` (`<label> @<player>`), plus a row with every player's
/// `set_health` values.
fn put(report: &mut Report, record: &CombatRecord) {
    let keep_combat_end = [STILL_IN_COMBAT_CASE, COMBAT_ENDS_CASE]
        .iter()
        .any(|case| record.label.starts_with(case));
    for log in &record.players {
        let mut log = log.clone();
        if !keep_combat_end {
            log.lines
                .retain(|(_, line)| !line.starts_with("minecraft:player_combat_end"));
        }
        report.put(
            format!("{} @{}", record.label, log.name),
            comparable_log(&log),
        );
    }
    let healths: Vec<String> = record
        .players
        .iter()
        .filter_map(|log| {
            let values = healths(log);
            (!values.is_empty()).then(|| format!("{} {values:?}", log.name))
        })
        .collect();
    if !healths.is_empty() {
        report.put(format!("{} healths", record.label), healths.join(", "));
    }
    let answers: Vec<&str> = record
        .steps
        .iter()
        .map(|(_, step)| step.as_str())
        .filter(|step| step.starts_with("rcon "))
        .collect();
    if !answers.is_empty() {
        report.put(format!("{} rcon", record.label), answers.join(" | "));
    }
}

/// Fails unless some row of `label` recorded at least one line: an action that produced
/// nothing on this server would compare equal to nothing on the other.
fn require_lines(report: &Report, label: &str) -> Result<()> {
    let prefix = format!("{label} @");
    let recorded = report
        .rows
        .iter()
        .any(|(l, v)| l.starts_with(&prefix) && !v.is_empty() && v != "-");
    anyhow::ensure!(recorded, "{label}: nothing recorded on this server");
    Ok(())
}

/// Fails unless the Victim was told once, in `combat ends`, that its combat ended.
fn require_one_combat_end(report: &Report) -> Result<()> {
    let label = format!("{COMBAT_ENDS_CASE} @{V}");
    let ends = report
        .rows
        .iter()
        .filter(|(l, _)| *l == label)
        .map(|(_, v)| v.matches("minecraft:player_combat_end").count())
        .sum::<usize>();
    anyhow::ensure!(ends == 1, "{label}: {ends} player_combat_end, expected 1");
    Ok(())
}

/// Runs `steps` as `label` and puts its rows.
async fn act(
    s: &mut CombatScript<'_>,
    report: &mut Report,
    label: &str,
    steps: &[Act],
) -> Result<()> {
    let record = s.act(label, steps).await?;
    put(report, &record);
    Ok(())
}

/// Runs an RCON command outside any record and reports its answer as a row (both servers must
/// accept it alike).
async fn command(s: &mut CombatScript<'_>, report: &mut Report, command: &str) -> Result<()> {
    let answer = s.command(command)?;
    report.put(format!("rcon {command}"), answer.trim().to_owned());
    s.settle().await
}

/// Heals `names` to full and lets 1.2 s pass (the 10 invulnerability ticks over, every weapon of
/// the scripts recharged).
async fn heal(s: &mut CombatScript<'_>, names: &[&str]) -> Result<()> {
    for name in names {
        s.command(&format!(
            "effect give {name} minecraft:instant_health 1 5 true"
        ))?;
    }
    s.wait(Duration::from_millis(1200)).await
}

/// Heals `names` to full and lets `ms` pass (more than 500 ms: the invulnerability is over).
async fn heal_for(s: &mut CombatScript<'_>, names: &[&str], ms: u64) -> Result<()> {
    for name in names {
        s.command(&format!(
            "effect give {name} minecraft:instant_health 1 10 true"
        ))?;
    }
    s.wait(Duration::from_millis(ms)).await
}

/// Gives `name` [`TANK`] maximum health and heals it.
async fn tank(s: &mut CombatScript<'_>, name: &str) -> Result<()> {
    s.command(&format!(
        "attribute {name} minecraft:max_health base set {TANK}"
    ))?;
    heal_for(s, &[name], 600).await
}

/// Runs `commands` outside any record (`give`: Paper's pickup animation is not compared) and
/// lets `ms` pass.
async fn setup(s: &mut CombatScript<'_>, commands: &[&str], ms: u64) -> Result<()> {
    for command in commands {
        s.command(command)?;
    }
    s.wait(Duration::from_millis(ms)).await
}

/// Heals `names` and waits `ticks` server ticks: the damage cooldown and the mace's attack
/// recovery are tick counts, not wall time.
async fn heal_ticks(s: &mut CombatScript<'_>, names: &[&str], ticks: u32) -> Result<()> {
    for name in names {
        s.command(&format!(
            "effect give {name} minecraft:instant_health 1 10 true"
        ))?;
    }
    s.wait_ticks(ticks).await
}

/// Gives `name` [`TANK`] maximum health, heals it and waits `ticks` server ticks.
async fn tank_ticks(s: &mut CombatScript<'_>, name: &str, ticks: u32) -> Result<()> {
    s.command(&format!(
        "attribute {name} minecraft:max_health base set {TANK}"
    ))?;
    heal_ticks(s, &[name], ticks).await
}

/// Runs `commands` outside any record, then waits `ticks` server ticks.
async fn setup_ticks(s: &mut CombatScript<'_>, commands: &[&str], ticks: u32) -> Result<()> {
    for command in commands {
        s.command(command)?;
    }
    s.wait_ticks(ticks).await
}

/// The ticks waited after a raise: a shield blocks after 5.
const RAISE_TICKS: u32 = 8;

/// Raises the item in `hand` facing `yaw` and waits [`RAISE_TICKS`] server ticks.
fn raise(who: &str, hand: InteractionHand, yaw: f32) -> Vec<Act> {
    vec![
        Act::use_item(who, hand, yaw, 0.0),
        Act::wait_ticks(RAISE_TICKS),
    ]
}

/// Attacker at (0.5, -60, 0.5) facing +x, Victim two blocks east facing west, Observer six
/// blocks south.
async fn arena(s: &mut CombatScript<'_>) -> Result<()> {
    s.place(A, [0.5, GROUND, 0.5], -90.0, 0.0).await?;
    s.place(V, [2.5, GROUND, 0.5], 90.0, 0.0).await?;
    s.place(O, [0.5, GROUND, 6.5], 180.0, 0.0).await
}

/// The tick rate of [`in_one_tick`]: ticks 500 ms apart, so the server waits nearly all of
/// each.
const ONE_TICK_RATE: u32 = 2;

/// `steps`, sent right after a server tick ended while ticks are far apart, so that no tick
/// falls between them: for the rows that read the attack strength 0 ticks after a reset. The
/// rate returns to 20 once the attacker saw the damage, and the steps end when a tick has run
/// again.
fn in_one_tick(steps: &[Act]) -> Vec<Act> {
    let mut all = vec![Act::TickRate(ONE_TICK_RATE), Act::NextTick];
    all.extend_from_slice(steps);
    all.extend([
        Act::until_seen(A, "damage_event Victim", 1),
        Act::TickRate(20),
        // The tick already scheduled at the slow rate.
        Act::NextTick,
    ]);
    all
}

/// A full hit: attack then punch, as the client sends them.
fn hit(target: i32) -> [Act; 2] {
    [Act::attack(A, target), Act::punch(A)]
}

// =============================================================================================
// combat_hits
// =============================================================================================

#[test]
#[ignore = "Docker: throwaway Paper; run with --run-ignored"]
fn combat_hits() {
    let setup = CombatSetup::default().with_players(&[A, V, O, W, X]);
    differential("combat_hits", &setup, |s, r| Box::pin(hits(s, r)));
}

async fn hits(s: &mut CombatScript<'_>, r: &mut Report) -> Result<()> {
    arena(s).await?;
    s.place(W, [-6.5, GROUND, -6.5], 0.0, 0.0).await?;
    s.place(X, [-8.5, GROUND, -6.5], 0.0, 0.0).await?;
    s.command(&format!("clear {A}"))?;
    heal(s, &[V]).await?;
    let v = s.id(V)?;

    // Scenarios 1 and 2: the fist at full and at zero strength.
    act(s, r, "fist full", &hit(v)).await?;
    heal(s, &[V]).await?;
    let zero = in_one_tick(&[Act::punch(A), Act::attack(A, v)]);
    act(s, r, "fist zero", &zero).await?;
    heal(s, &[V]).await?;

    // Scenario 3: a diamond sword at full strength (sweep conditions met, nobody to sweep), then
    // punch first (the punch resets the ticker).
    s.command("give Attacker minecraft:diamond_sword")?;
    heal(s, &[V]).await?;
    act(s, r, "sword full", &hit(v)).await?;
    heal(s, &[V]).await?;
    let zero = in_one_tick(&[Act::punch(A), Act::attack(A, v)]);
    act(s, r, "sword punch then attack", &zero).await?;
    heal(s, &[V]).await?;

    // Scenario 4: sprint knockback.
    act(
        s,
        r,
        "sword sprinting",
        &[
            Act::sprint(A, true),
            // The tracker pass that shows the sprint.
            Act::until_seen(V, "data Attacker 0=Byte(8)", 1),
            Act::attack(A, v),
            Act::punch(A),
        ],
    )
    .await?;
    heal(s, &[V]).await?;
    s.place(A, [0.5, GROUND, 0.5], -90.0, 0.0).await?;
    heal(s, &[V]).await?;

    // Scenario 5: a falling critical hit (up 0.6, down 0.1 while off the ground, land).
    act(
        s,
        r,
        "sword crit",
        &[
            Act::move_to(A, [0.5, GROUND + 0.6, 0.5], false),
            Act::wait_ms(100),
            Act::move_to(A, [0.5, GROUND + 0.5, 0.5], false),
            Act::attack(A, v),
            Act::punch(A),
            Act::wait_ms(100),
            Act::move_to(A, [0.5, GROUND, 0.5], true),
        ],
    )
    .await?;
    heal(s, &[V]).await?;
    s.place(A, [0.5, GROUND, 0.5], -90.0, 0.0).await?;
    heal(s, &[V]).await?;

    // Scenario 8: the sweep with three players in line. The Sweeper is inside the Victim's box
    // inflated by (1, 0.25, 1) and 2.44 blocks from the Attacker; the Outsider is inside the
    // box but 3.31 blocks away.
    s.place(W, [2.5, GROUND, 1.9], 180.0, 0.0).await?;
    s.place(X, [3.5, GROUND, -0.9], 0.0, 0.0).await?;
    heal(s, &[V, W, X]).await?;
    act(s, r, "sweep three", &hit(v)).await?;
    heal(s, &[V, W, X]).await?;
    s.place(W, [-6.5, GROUND, -6.5], 0.0, 0.0).await?;
    s.place(X, [-8.5, GROUND, -6.5], 0.0, 0.0).await?;
    heal(s, &[V, W, X]).await?;

    // Scenario 14: a pickaxe loses two points per hit.
    s.command("give Attacker minecraft:diamond_pickaxe")?;
    s.command("give Attacker minecraft:diamond_sword[minecraft:enchantments={sharpness:5}]")?;
    s.command("give Attacker minecraft:diamond_sword[minecraft:enchantments={knockback:2}]")?;
    s.command("give Attacker minecraft:diamond_sword[minecraft:damage=1560]")?;
    s.settle().await?;
    act(s, r, "hold the pickaxe", &[Act::hotbar(A, 1)]).await?;
    heal(s, &[V]).await?;
    act(s, r, "pickaxe full", &hit(v)).await?;
    heal(s, &[V]).await?;

    // Scenario 6: Sharpness V (magic boost 3, `animate` 2).
    act(s, r, "hold sharpness v", &[Act::hotbar(A, 2)]).await?;
    heal(s, &[V]).await?;
    act(s, r, "sharpness v full", &hit(v)).await?;
    heal(s, &[V]).await?;

    // Scenario 7: Knockback II (extra knockback 1.0).
    act(s, r, "hold knockback ii", &[Act::hotbar(A, 3)]).await?;
    heal(s, &[V]).await?;
    act(s, r, "knockback ii full", &hit(v)).await?;
    heal(s, &[V]).await?;

    // Scenario 14: a sword on its last point breaks (entity event 47, the break sound).
    act(s, r, "hold the worn sword", &[Act::hotbar(A, 4)]).await?;
    heal(s, &[V]).await?;
    act(s, r, "worn sword breaks", &hit(v)).await?;
    heal(s, &[V]).await
}

// =============================================================================================
// combat_rules
// =============================================================================================

#[test]
#[ignore = "Docker: throwaway Paper; run with --run-ignored"]
fn combat_rules() {
    differential("combat_rules", &CombatSetup::default(), |s, r| {
        Box::pin(rules(s, r))
    });
}

async fn rules(s: &mut CombatScript<'_>, r: &mut Report) -> Result<()> {
    arena(s).await?;
    s.command(&format!("clear {A}"))?;
    s.settle().await?;
    act(s, r, "hold nothing", &[Act::hotbar(A, 4)]).await?;
    s.command("give Attacker minecraft:diamond_sword")?;
    s.command("give Attacker minecraft:iron_sword")?;
    s.command("give Attacker minecraft:diamond_sword[minecraft:damage=100]")?;
    s.command("give Attacker minecraft:stick 64")?;
    heal(s, &[V]).await?;
    let v = s.id(V)?;

    // Scenario 20: selecting a sword (attributes to self and trackers at the tracker pass).
    act(s, r, "hold the sword", &[Act::hotbar(A, 0)]).await?;
    heal(s, &[V]).await?;

    // Scenario 17: a different item in the same write as the attack resets the ticker (and
    // swaps the damage at packet time); the same item with other damage does not; a drop in the
    // same write resets.
    act(
        s,
        r,
        "other item same write",
        &[Act::hotbar(A, 1), Act::attack(A, v), Act::punch(A)],
    )
    .await?;
    heal(s, &[V]).await?;
    act(s, r, "back to the sword", &[Act::hotbar(A, 0)]).await?;
    heal(s, &[V]).await?;
    act(
        s,
        r,
        "same item other damage same write",
        &[Act::hotbar(A, 2), Act::attack(A, v), Act::punch(A)],
    )
    .await?;
    heal(s, &[V]).await?;
    act(s, r, "hold the stick", &[Act::hotbar(A, 3)]).await?;
    heal(s, &[V]).await?;
    // The stick is killed before it lands (about 9 ticks after the drop, close to the 8 quiet
    // ticks): its landing motion carries the drop's random spread and would race the record's
    // end.
    let mut steps = in_one_tick(&[Act::drop_one(A), Act::attack(A, v), Act::punch(A)]);
    steps.extend([
        Act::wait_ticks(2),
        Act::command("kill @e[type=minecraft:item]"),
    ]);
    act(s, r, "drop same write", &steps).await?;
    // The dropped stick would come back to the Attacker during a later record.
    s.command("kill @e[type=minecraft:item]")?;
    heal(s, &[V]).await?;

    // Scenario 9: `pvp false`.
    act(s, r, "back to the sword", &[Act::hotbar(A, 0)]).await?;
    command(s, r, "gamerule pvp false").await?;
    heal(s, &[V]).await?;
    act(s, r, "pvp off", &hit(v)).await?;
    command(s, r, "gamerule pvp true").await?;
    heal(s, &[V]).await?;

    // Scenario 10: a creative victim.
    act(
        s,
        r,
        "victim creative",
        &[Act::command("gamemode creative Victim")],
    )
    .await?;
    heal(s, &[V]).await?;
    act(s, r, "creative victim", &hit(v)).await?;
    act(
        s,
        r,
        "victim survival",
        &[Act::command("gamemode survival Victim")],
    )
    .await?;
    heal(s, &[V]).await?;

    // Scenario 15: ranges, with the fist (the Attacker's eye at y -58.38 is inside the Victim's
    // box height, so the eye-to-box distance is the lateral gap).
    // The Victim's combat ends 300 ticks after the last hit on it, and the steps since then take
    // about that long: let it end on both servers, so the next hit starts a combat on both.
    s.wait_ticks(320).await?;
    act(s, r, "hold nothing again", &[Act::hotbar(A, 4)]).await?;
    for (x, label) in [(6.7, "range 5.9 survival"), (6.9, "range 6.1 survival")] {
        s.place(V, [x, GROUND, 0.5], 90.0, 0.0).await?;
        heal(s, &[V]).await?;
        act(s, r, label, &hit(v)).await?;
    }
    act(
        s,
        r,
        "attacker creative",
        &[Act::command("gamemode creative Attacker")],
    )
    .await?;
    for (x, label) in [(8.7, "range 7.9 creative"), (8.9, "range 8.1 creative")] {
        s.place(V, [x, GROUND, 0.5], 90.0, 0.0).await?;
        heal(s, &[V]).await?;
        act(s, r, label, &hit(v)).await?;
    }
    act(
        s,
        r,
        "attacker survival",
        &[Act::command("gamemode survival Attacker")],
    )
    .await?;
    s.place(V, [2.5, GROUND, 0.5], 90.0, 0.0).await?;
    heal(s, &[V]).await?;

    // Staying in combat: a fist hit, then 7 s (140 ticks: past the 100-tick timeout of a victim
    // not in combat, short of the 300 ticks of one in combat).
    act(
        s,
        r,
        STILL_IN_COMBAT_CASE,
        &[Act::attack(A, v), Act::punch(A), Act::wait_ms(7000)],
    )
    .await?;
    heal(s, &[V]).await?;

    // Scenario 18: interact's sneak flag (on the victim and on a missing id), and an attack on a
    // missing id (silent).
    act(
        s,
        r,
        "interact victim sneaking",
        &[Act::interact(A, v, [0.0, 1.0, 0.0], true)],
    )
    .await?;
    act(
        s,
        r,
        "interact missing not sneaking",
        &[Act::interact(A, MISSING, [0.0, 1.0, 0.0], false)],
    )
    .await?;
    act(s, r, "attack missing", &hit(MISSING)).await?;
    heal(s, &[V]).await?;

    // D38: an armor stand (entity event 32 and the attack sound; interact does nothing on an
    // empty stand). The summon's own packets are not compared (the stand does not tick in
    // Plank).
    s.act(
        "summon an armor stand",
        &[Act::command("summon minecraft:armor_stand 0.5 -60 3.5")],
    )
    .await?;
    let stand = s
        .find_entity("armor_stand")
        .context("no client saw the armor stand")?;
    heal(s, &[V]).await?;
    act(s, r, "attack the armor stand", &hit(stand)).await?;
    heal(s, &[V]).await?;
    act(
        s,
        r,
        "interact with the armor stand",
        &[Act::interact(A, stand, [0.0, 1.8, 0.0], false)],
    )
    .await?;
    s.command("kill @e[type=minecraft:armor_stand]")?;
    s.settle().await?;

    // Scenario 16: an item entity (silent interact, kicking attack), then Paper's self kick.
    // The kicking packets are sent alone.
    s.act(
        "summon an item",
        &[Act::command(
            "summon minecraft:item 0.5 -60 3.5 {Item:{id:\"minecraft:stick\",count:1},PickupDelay:32767}",
        )],
    )
    .await?;
    let item = s.find_entity("item").context("no client saw the item")?;
    act(
        s,
        r,
        "interact with the item",
        &[Act::interact(A, item, [0.0, 0.1, 0.0], false)],
    )
    .await?;
    act(s, r, "attack the item", &[Act::attack(A, item)]).await?;
    s.command("kill @e[type=minecraft:item]")?;
    s.rejoin(A).await?;
    s.place(A, [0.5, GROUND, 0.5], -90.0, 0.0).await?;
    let me = s.id(A)?;
    act(s, r, "attack self", &[Act::attack(A, me)]).await?;
    s.rejoin(A).await?;
    s.place(A, [0.5, GROUND, 0.5], -90.0, 0.0).await?;
    let me = s.id(A)?;
    act(
        s,
        r,
        "interact self",
        &[Act::interact(A, me, [0.0, 1.0, 0.0], false)],
    )
    .await?;
    s.rejoin(A).await
}

// =============================================================================================
// combat_shields
// =============================================================================================

/// A shield whose only reduction blocks half of any damage within 90 degrees (X2 S7).
const HALF_SHIELD: &str = "minecraft:shield[minecraft:blocks_attacks={block_delay_seconds:0.25f,\
    damage_reductions:[{base:0.0f,factor:0.5f}],\
    item_damage:{threshold:3.0f,base:1.0f,factor:1.0f},\
    block_sound:\"minecraft:item.shield.block\",disabled_sound:\"minecraft:item.shield.break\"}]";

#[test]
#[ignore = "Docker: throwaway Paper; run with --run-ignored"]
fn combat_shields() {
    differential("combat_shields", &CombatSetup::default(), |s, r| {
        Box::pin(shields(s, r))
    });
}

async fn shields(s: &mut CombatScript<'_>, r: &mut Report) -> Result<()> {
    arena(s).await?;
    setup(
        s,
        &[
            "clear Attacker",
            "clear Victim",
            "give Attacker minecraft:diamond_sword",
            "give Attacker minecraft:iron_axe",
            "give Victim minecraft:shield",
        ],
        1500,
    )
    .await?;
    let v = s.id(V)?;
    let off = InteractionHand::OffHand;

    // Scenario 11 (X2 S5): the shield to the off hand, raised, a sword blocked in full, again
    // 700 ms later (a full block leaves no invulnerability), a fist (1, under the durability
    // threshold).
    act(s, r, "shield to the off hand", &[Act::swap_hands(V)]).await?;
    act(s, r, "raise", &raise(V, off, 90.0)).await?;
    act(s, r, "sword blocked", &hit(v)).await?;
    s.wait(Duration::from_millis(700)).await?;
    act(s, r, "sword blocked again", &hit(v)).await?;
    act(
        s,
        r,
        "select empty",
        &[Act::hotbar(A, 2), Act::wait_ms(1000)],
    )
    .await?;
    act(s, r, "fist blocked", &hit(v)).await?;

    // The axe disables it: `cooldown` 100 first, the break sound, the use stopped; a raise
    // during the cooldown sends nothing; the server ends the cooldown.
    act(s, r, "select axe", &[Act::hotbar(A, 1), Act::wait_ms(1600)]).await?;
    act(s, r, "axe disable", &hit(v)).await?;
    act(s, r, "raise during cooldown", &raise(V, off, 90.0)).await?;
    act(s, r, "release during cooldown", &[Act::release(V)]).await?;
    act(s, r, "cooldown end", &[Act::wait_ticks(100)]).await?;
    heal_for(s, &[V], 300).await?;

    // An axe on an unraised shield: an ordinary hit.
    act(s, r, "axe unraised", &hit(v)).await?;
    heal_for(s, &[V], 1600).await?;

    // The block delay: once the client has seen the raised shield, the hit is one tick
    // later, well under the 5-tick block delay, and is not blocked.
    let mut steps = vec![
        Act::use_item(V, off, 90.0, 0.0),
        Act::wait_entity_data(O, v, 8, 0x01, 1000),
    ];
    steps.extend(hit(v));
    act(s, r, "block delay 2 ticks", &steps).await?;
    act(s, r, "release", &[Act::release(V)]).await?;
    heal_for(s, &[V], 1600).await?;

    // Scenario 12: from behind (the victim faces away).
    s.place(V, [2.5, GROUND, 0.5], -90.0, 0.0).await?;
    let mut steps = raise(V, off, -90.0);
    steps.extend(hit(v));
    steps.push(Act::release(V));
    act(s, r, "from behind", &steps).await?;
    s.place(V, [2.5, GROUND, 0.5], 90.0, 0.0).await?;
    heal_for(s, &[V], 1600).await?;

    // The damage cooldown after a block: a blocked hit, the shield lowered, a second hit within
    // the 10 cooldown ticks (Paper's "not hurt" leaves none).
    let mut steps = raise(V, off, 90.0);
    steps.extend([
        Act::command("damage Victim 5 minecraft:mob_attack at 0.5 -60 0.5"),
        Act::release(V),
        Act::wait_ms(150),
        Act::command("damage Victim 5 minecraft:mob_attack at 0.5 -60 0.5"),
    ]);
    act(s, r, "damage blocked then lowered", &steps).await?;
    heal_for(s, &[V], 1600).await?;
    act(
        s,
        r,
        "select empty again",
        &[Act::hotbar(A, 2), Act::wait_ms(1000)],
    )
    .await?;
    // The release waits a tick. Sent right after the attack (two sockets, microseconds apart),
    // Paper handled the release first in two runs of three and Plank always the attack first:
    // both servers take packets in arrival order (Paper's one `PacketProcessor` queue), so the
    // order is Paper's netty threads racing, not a rule Plank could copy.
    let mut steps = raise(V, off, 90.0);
    steps.extend(hit(v));
    // The second hit comes at least 5 ticks after the first (a fist at full strength again) and
    // under 10 (inside the cooldown the blocked hit left).
    steps.extend([Act::wait_ticks(1), Act::release(V), Act::wait_ticks(5)]);
    steps.extend(hit(v));
    act(s, r, "fist blocked then lowered", &steps).await?;
    heal_for(s, &[V], 1600).await?;

    // A raised main-hand shield disabled by the axe (flags 8=1 then 8=0, own slot 36).
    setup(s, &["clear Victim", "give Victim minecraft:shield"], 600).await?;
    act(
        s,
        r,
        "select axe again",
        &[Act::hotbar(A, 1), Act::wait_ms(1600)],
    )
    .await?;
    let mut steps = raise(V, InteractionHand::MainHand, 90.0);
    steps.extend(hit(v));
    act(s, r, "main hand axe disable", &steps).await?;
    act(
        s,
        r,
        "main hand release and cooldown end",
        &[Act::release(V), Act::wait_ticks(104)],
    )
    .await?;
    heal_for(s, &[V], 300).await?;

    // X2 S7: a partial block (half of any damage) applies the rest to health only and pushes
    // the defender away from the attacker, to trackers only.
    let give_half = format!("give Victim {HALF_SHIELD}");
    setup(s, &["clear Victim", &give_half], 600).await?;
    act(s, r, "half shield to the off hand", &[Act::swap_hands(V)]).await?;
    act(
        s,
        r,
        "select sword",
        &[Act::hotbar(A, 0), Act::wait_ms(1000)],
    )
    .await?;
    // The Victim's last hurt is near the 300 ticks at which its combat ends: let it end on both
    // servers, so this hit starts a combat on both.
    s.wait_ticks(320).await?;
    let mut steps = raise(V, off, 90.0);
    steps.extend(hit(v));
    act(s, r, "sword half", &steps).await?;
    heal_for(s, &[V], 1300).await?;
    act(s, r, "sword half again", &hit(v)).await?;
    heal_for(s, &[V], 300).await?;
    act(
        s,
        r,
        "select axe half",
        &[Act::hotbar(A, 1), Act::wait_ms(1600)],
    )
    .await?;
    act(s, r, "axe half", &hit(v)).await?;
    act(
        s,
        r,
        "release and half cooldown end",
        &[Act::release(V), Act::wait_ticks(110)],
    )
    .await?;
    heal_for(s, &[V], 300).await?;

    // `/damage … by Attacker`: blocked by half, and disabled through the attacker's main hand
    // (the axe); then the disabled shield does not block.
    let mut steps = raise(V, off, 90.0);
    steps.push(Act::command(
        "damage Victim 6 minecraft:player_attack by Attacker",
    ));
    act(s, r, "damage by attacker disables", &steps).await?;
    heal_for(s, &[V], 700).await?;
    act(
        s,
        r,
        "damage at front while disabled",
        &[Act::command(
            "damage Victim 6 minecraft:mob_attack at 0.5 -60 0.5",
        )],
    )
    .await
}

// =============================================================================================
// combat_shield_sources
// =============================================================================================

#[test]
#[ignore = "Docker: throwaway Paper; run with --run-ignored"]
fn combat_shield_sources() {
    differential("combat_shield_sources", &CombatSetup::default(), |s, r| {
        Box::pin(shield_sources(s, r))
    });
}

/// Raises the victim's off-hand shield (facing -x), runs `command`, waits, lowers it.
fn shielded(command: &str) -> Vec<Act> {
    let mut steps = raise(V, InteractionHand::OffHand, 90.0);
    steps.extend([
        Act::command(command),
        Act::wait_ms(600),
        Act::release(V),
        Act::until_lowered(V),
    ]);
    steps
}

/// A source position at `angle` degrees from the facing of a player at (`x`, `z`) whose yaw is
/// 90 (facing -x), `radius` blocks away, at feet height.
fn around(x: f64, z: f64, angle: f64, radius: f64) -> [f64; 3] {
    let a = angle.to_radians();
    [x - radius * a.cos(), GROUND, z + radius * a.sin()]
}

/// A straight ownerless arrow summoned at x 1.5 at the victim's chest height, flying east at
/// `speed` blocks per tick (worth `ceil(2 × speed)`), hitting in its first tick.
fn arrow_at_victim(speed: f64) -> String {
    format!(
        "summon minecraft:arrow 1.5 -58.6 0.5 {{Motion:[{speed:.1}d,0.0d,0.0d],NoGravity:1b,crit:0b,pickup:0b}}"
    )
}

async fn shield_sources(s: &mut CombatScript<'_>, r: &mut Report) -> Result<()> {
    s.also_record(&[cb::EXPLODE, cb::LEVEL_EVENT]);
    // Obsidian under the arena: the explosions below break no block (no drops, no craters).
    setup(
        s,
        &[
            "fill -9 -61 -9 10 -61 10 minecraft:obsidian",
            "clear Attacker",
            "clear Victim",
            "give Victim minecraft:shield",
            "scoreboard objectives add blockedstat minecraft.custom:minecraft.damage_blocked_by_shield",
        ],
        600,
    )
    .await?;
    arena(s).await?;
    tank(s, V).await?;
    act(s, r, "shield to the off hand", &[Act::swap_hands(V)]).await?;

    // The blocked angle: 90 degrees blocks (inclusive), 91 does not.
    for angle in [90.0, 91.0] {
        let [px, py, pz] = around(2.5, 0.5, angle, 2.0);
        let command = format!("damage Victim 5 minecraft:mob_attack at {px} {py} {pz}");
        act(s, r, &format!("angle {angle}"), &shielded(&command)).await?;
        heal_for(s, &[V], 700).await?;
    }

    // No source position (never blocked), a type in `#bypasses_shield`, `by` the empty-handed
    // attacker in front (blocked, no disable).
    for (label, command) in [
        ("no position", "damage Victim 5 minecraft:mob_attack"),
        (
            "generic at front",
            "damage Victim 5 minecraft:generic at 0.5 -60 0.5",
        ),
        (
            "by attacker",
            "damage Victim 5 minecraft:player_attack by Attacker",
        ),
    ] {
        act(s, r, label, &shielded(command)).await?;
        heal_for(s, &[V], 700).await?;
    }

    // Durability `floor(1 + blocked)` from the threshold 3 on.
    for amount in ["2.9", "3", "10.5"] {
        let command = format!("damage Victim {amount} minecraft:mob_attack at 0.5 -60 0.5");
        act(s, r, &format!("durability {amount}"), &shielded(&command)).await?;
        heal_for(s, &[V], 700).await?;
    }

    // A shield 6 uses from breaking blocks 10: event 48, then a `damage_event` without health
    // loss.
    setup(
        s,
        &[
            "clear Victim",
            "give Victim minecraft:shield[minecraft:damage=330]",
        ],
        600,
    )
    .await?;
    act(s, r, "worn shield to the off hand", &[Act::swap_hands(V)]).await?;
    act(
        s,
        r,
        "shield breaks",
        &shielded("damage Victim 10 minecraft:mob_attack at 0.5 -60 0.5"),
    )
    .await?;
    heal_for(s, &[V], 700).await?;
    setup(s, &["clear Victim", "give Victim minecraft:shield"], 600).await?;
    act(s, r, "new shield to the off hand", &[Act::swap_hands(V)]).await?;

    // TNT two blocks in front (blocked, its knockback kept in `explode`), then behind.
    s.place(A, [0.5, GROUND, 14.5], 180.0, 0.0).await?;
    s.place(O, [-12.5, GROUND, 0.5], -90.0, 0.0).await?;
    heal_for(s, &[V], 500).await?;
    act(
        s,
        r,
        "tnt in front",
        &shielded("summon minecraft:tnt 0.5 -60 0.5 {fuse:1}"),
    )
    .await?;
    heal_for(s, &[V], 700).await?;
    s.place(V, [2.5, GROUND, 0.5], -90.0, 0.0).await?;
    let mut steps = raise(V, InteractionHand::OffHand, -90.0);
    steps.extend([
        Act::command("summon minecraft:tnt 0.5 -60 0.5 {fuse:1}"),
        Act::wait_ms(600),
        Act::release(V),
        Act::until_lowered(V),
    ]);
    act(s, r, "tnt behind", &steps).await?;
    s.place(V, [2.5, GROUND, 0.5], 90.0, 0.0).await?;
    heal_for(s, &[V], 700).await?;

    // X2 S15: a summoned arrow on the raised shield is deflected (no hurt, block sound,
    // durability on its 3 damage) and lands; then one on the lowered shield. The blocked
    // statistic is reset first, then read: Paper awards it twice for the one fully
    // blocked hit (inside `actuallyHurt` and at hurtServer's tail), so the entry is 60.
    setup(s, &["scoreboard players reset Victim blockedstat"], 300).await?;
    act(
        s,
        r,
        "arrow on the shield",
        &shielded("summon minecraft:arrow -1.5 -58.6 0.5 {Motion:[1.5d,0.0d,0.0d]}"),
    )
    .await?;
    act(
        s,
        r,
        "blocked statistic",
        &[Act::command("scoreboard players get Victim blockedstat")],
    )
    .await?;
    setup(s, &["kill @e[type=minecraft:arrow]"], 300).await?;
    heal_for(s, &[V], 700).await?;
    act(
        s,
        r,
        "arrow unshielded",
        &[
            Act::command("summon minecraft:arrow -1.5 -58.6 0.5 {Motion:[1.5d,0.0d,0.0d]}"),
            Act::wait_ms(600),
        ],
    )
    .await?;
    heal_for(s, &[V], 1200).await?;

    // Open item Q3: arrows within the 10 hurt-cooldown ticks of `/damage 10` (the arrow hits in
    // its first tick): worth 2 and worth 12 (more than the last hurt) once the Victim's step
    // sound came (the 6th tick), and worth 2 after 14 ticks (the cooldown over). The first two
    // arrows hit about 2 ticks inside the 10: a client that is 3 ticks late with its summon
    // misses that. The `/damage` comes from a position west of the Victim,
    // so its knockback (now dealt, M10b FX2) is not the random one. Never sooner: whether two
    // RCON commands share a tick is up to the wall clock, no single command does both, and
    // within the first few ticks the Victim's step sound falls before or after the arrow. The
    // same-tick order (the arrow's spawn, then the victim's motion) is Plank's unit test
    // `a_summon_in_the_tick_of_a_hit_spawns_before_the_victims_motion`; the health of a
    // `/damage` whose arrow lands in its tick is not compared.
    let step_seen = Act::until_seen(O, "sound block.stone.step", 1);
    for (label, wait, speed) in [
        (
            "q3 arrow 2 after the step of damage 10",
            step_seen.clone(),
            1.0,
        ),
        ("q3 arrow 12 after the step of damage 10", step_seen, 6.0),
        (
            "q3 arrow 2 14 ticks after damage 10",
            Act::wait_ticks(14),
            1.0,
        ),
    ] {
        let steps = vec![
            Act::command("damage Victim 10 minecraft:mob_attack at 0.5 -60 0.5"),
            wait,
            Act::command(&arrow_at_victim(speed)),
            Act::wait_ms(600),
        ];
        act(s, r, label, &steps).await?;
        // A refused arrow bounces back and keeps flying (no gravity).
        setup(s, &["kill @e[type=minecraft:arrow]"], 300).await?;
        heal_for(s, &[V], 1200).await?;
    }
    Ok(())
}

// =============================================================================================
// combat_mace
// =============================================================================================

#[test]
#[ignore = "Docker: throwaway Paper; run with --run-ignored"]
fn combat_mace() {
    let setup = CombatSetup::default().with_players(&[A, V, O, T]);
    differential("combat_mace", &setup, |s, r| {
        Box::pin(mace(s, r, &["oak_boat", "armor_stand"]))
    });
}

/// [`combat_mace`] in 26.4 with the same pins, without its armor stand: 26.4 sends the pushed
/// stand's velocity first one tick later, so no sample is the push that the pinned path
/// starts with.
#[test]
#[ignore = "Docker: Paper 26.4 beside an in-process Plank in 26.4 mode"]
fn combat_mace_26_4() {
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    let mut setup = CombatSetup::default().with_players(&[A, V, O, T]);
    setup.version = plank_data::GameVersion::V26_4;
    let known: Vec<KnownCombat> = KNOWN_COMBAT
        .iter()
        .filter(|pin| !pin.label.contains("armor_stand"))
        .copied()
        .collect();
    differential_with("combat_mace", &setup, &known, |s, r| {
        Box::pin(mace(s, r, &["oak_boat"]))
    });
}

/// Moves `who` straight down from `top` to `bottom` in steps of at most one block, never on
/// the ground (the server adds each step to the fall distance).
fn fall_steps(who: &str, x: f64, z: f64, top: f64, bottom: f64) -> Vec<Act> {
    let mut steps = Vec::new();
    let mut y = top;
    while y > bottom {
        y = (y - 1.0).max(bottom);
        steps.push(Act::move_to(who, [x, y, z], false));
    }
    steps
}

/// Whether a server tick can put the attacker on the ground before it attacks. The official
/// server, and Plank, run each player's own tick between its packets: the motion moves the
/// player from the last packet's position, and a collision sets the one `onGround` field the
/// critical and the sweep read. How many ticks fall between the last step of a fall and the
/// attack is a matter of real time, so the scene removes that question in both directions.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ticks {
    /// The attacker has no gravity, set while it rests on the floor so that its server motion
    /// is zero: no tick moves it vertically, however many run.
    CannotGround,
    /// The server has handled the last step, at the floor's height, and at least this many of
    /// its ticks pass after that: the fall of one of the first two meets the floor, and every
    /// later one does too.
    HaveGrounded,
}

/// The server ticks of [`Ticks::HaveGrounded`].
const GROUNDING_TICKS: u32 = 10;

/// One smash: the attacker teleported `height` blocks up falls in one-block steps to the
/// floor's height (never claiming the ground), attacks, punches, then lands. `ticks` says
/// what its server ticks do there.
async fn smash_over(
    s: &mut CombatScript<'_>,
    r: &mut Report,
    label: &str,
    target: i32,
    height: f64,
    ticks: Ticks,
) -> Result<()> {
    if ticks == Ticks::CannotGround {
        setup_ticks(s, &["attribute Attacker minecraft:gravity base set 0"], 5).await?;
    }
    s.place(A, [0.5, GROUND + height, 0.5], -90.0, 0.0).await?;
    let mut steps = fall_steps(A, 0.5, 0.5, GROUND + height, GROUND);
    if ticks == Ticks::HaveGrounded {
        steps.push(Act::until_at(A, [0.5, GROUND, 0.5]));
        steps.push(Act::wait_ticks(GROUNDING_TICKS));
    }
    steps.extend(hit(target));
    steps.extend([
        Act::wait_ticks(3),
        Act::move_to(A, [0.5, GROUND, 0.5], true),
    ]);
    act(s, r, label, &steps).await?;
    if ticks == Ticks::CannotGround {
        setup_ticks(s, &["attribute Attacker minecraft:gravity base reset"], 5).await?;
    }
    require_lines(r, label)
}

/// [`smash_over`] without gravity: no server tick can have grounded the attacker.
async fn smash(
    s: &mut CombatScript<'_>,
    r: &mut Report,
    label: &str,
    target: i32,
    height: f64,
) -> Result<()> {
    smash_over(s, r, label, target, height, Ticks::CannotGround).await
}

/// Fails unless some row of `label` has `sound` exactly when `expected`: both servers must
/// give that answer, not merely the same one.
fn require_sound(report: &Report, label: &str, sound: &str, expected: bool) -> Result<()> {
    let prefix = format!("{label} @");
    let line = format!("sound {sound} ");
    let heard = report
        .rows
        .iter()
        .any(|(l, v)| l.starts_with(&prefix) && v.contains(&line));
    anyhow::ensure!(
        heard == expected,
        "{label}: {sound} heard: {heard}, expected: {expected}"
    );
    Ok(())
}

/// The official server still owes the Attacker the dust of an earlier smash on the ground at
/// its next landing with a fall, where no smash of that fall set it anew; Plank has no such
/// dust (known differences). Lands once outside the record.
async fn land_owed_dust(s: &mut CombatScript<'_>) -> Result<()> {
    s.place(A, [0.5, GROUND + 2.0, 0.5], -90.0, 0.0).await?;
    let mut steps = fall_steps(A, 0.5, 0.5, GROUND + 2.0, GROUND);
    steps.push(Act::move_to(A, [0.5, GROUND, 0.5], true));
    s.act("land the owed dust", &steps).await?;
    heal_ticks(s, &[A], 40).await
}

const CRIT: &str = "entity.player.attack.crit";
const SWEEP: &str = "entity.player.attack.sweep";

/// The quiet period of the Wind Burst's record (see where it is used).
const WIND_BURST_QUIET_TICKS: u32 = 30;

/// The mace script; `bystanders` are the entities its last Wind Bursts hit.
async fn mace(s: &mut CombatScript<'_>, r: &mut Report, bystanders: &[&str]) -> Result<()> {
    s.also_record(&[cb::LEVEL_EVENT, cb::EXPLODE]);
    arena(s).await?;
    // The Observer 2 blocks from the victim (pushed), the Witness 4 blocks away (not).
    s.place(O, [2.5, GROUND, 2.5], 180.0, 0.0).await?;
    s.place(T, [2.5, GROUND, 4.5], 180.0, 0.0).await?;
    tank_ticks(s, V, 40).await?;
    setup_ticks(
        s,
        &[
            "clear Attacker",
            "clear Victim",
            "give Attacker minecraft:mace",
            "give Attacker minecraft:mace[minecraft:enchantments={\"minecraft:density\":5}]",
            "give Attacker minecraft:mace[minecraft:enchantments={\"minecraft:breach\":4}]",
            "give Attacker minecraft:mace[minecraft:enchantments={\"minecraft:wind_burst\":1}]",
            "give Attacker minecraft:iron_sword",
            "give Victim minecraft:diamond_chestplate",
        ],
        40,
    )
    .await?;
    let v = s.id(V)?;

    // On the ground: no smash.
    act(s, r, "mace on the ground", &hit(v)).await?;
    heal_ticks(s, &[V], 40).await?;

    // A 5-block fall without a hit: the attacker's own fall damage.
    s.place(A, [0.5, GROUND + 5.0, 0.5], -90.0, 0.0).await?;
    let mut steps = fall_steps(A, 0.5, 0.5, GROUND + 5.0, GROUND);
    steps.push(Act::move_to(A, [0.5, GROUND, 0.5], true));
    act(s, r, "fall 5 no hit", &steps).await?;
    heal_ticks(s, &[A], 40).await?;

    // Scenario 13: smashes by fall height (1.5 is a crit only, 5.5 is heavy with the push
    // doubled); the landing deals no fall damage.
    // Each height twice: where no server tick can ground the attacker (critical), and once its
    // server ticks have found the floor (no critical; the smash, which reads the fall distance, stays).
    for height in [1.5, 1.6, 3.0, 5.5] {
        for (label, ticks, critical) in [
            (format!("smash {height}"), Ticks::CannotGround, true),
            (
                format!("grounded smash {height}"),
                Ticks::HaveGrounded,
                false,
            ),
        ] {
            smash_over(s, r, &label, v, height, ticks).await?;
            require_sound(r, &label, CRIT, critical)?;
            heal_ticks(s, &[A, V, O], 40).await?;
        }
    }

    // Density V at 3 blocks.
    act(
        s,
        r,
        "select density",
        &[Act::hotbar(A, 1), Act::wait_ticks(40)],
    )
    .await?;
    smash(s, r, "density 5 smash 3", v, 3.0).await?;
    heal_ticks(s, &[A, V, O], 40).await?;

    // Breach IV against a diamond chestplate (the armor ignored), then the plain mace.
    act(s, r, "victim wears a chestplate", &[Act::quick_move(V, 36)]).await?;
    act(
        s,
        r,
        "select breach",
        &[Act::hotbar(A, 2), Act::wait_ticks(40)],
    )
    .await?;
    smash(s, r, "breach 4 smash 3 armor", v, 3.0).await?;
    heal_ticks(s, &[A, V, O], 6).await?;
    act(
        s,
        r,
        "select plain",
        &[Act::hotbar(A, 0), Act::wait_ticks(40)],
    )
    .await?;
    smash(s, r, "plain smash 3 armor", v, 3.0).await?;
    setup_ticks(s, &["clear Victim"], 6).await?;
    heal_ticks(s, &[A, V, O], 6).await?;

    // Wind Burst I: the attacker's `explode` (radius 3.5, launched 1.2 up), inside the attack.
    act(
        s,
        r,
        "select wind burst",
        &[Act::hotbar(A, 3), Act::wait_ticks(40)],
    )
    .await?;
    // The pushed players step as their server travel comes down, about half a second after the
    // burst: that can be more than the 8 quiet ticks after the last packet. The window is one
    // for all clients, so an earlier step of another player may hold it open, but where the
    // players land differs from hit to hit and none is sure to come: this action waits longer.
    s.set_quiet(WIND_BURST_QUIET_TICKS);
    smash(s, r, "wind burst 1 smash 3", v, 3.0).await?;
    s.set_quiet(COMBAT_QUIET_TICKS);
    heal_ticks(s, &[A, V, O], 40).await?;

    // The same mace on what is neither player nor mob: the burst on both, and on the armor
    // stand, which is living, the smash too. No drops: theirs fly off at random.
    command(s, r, "gamerule entity_drops false").await?;
    land_owed_dust(s).await?;
    for &kind in bystanders {
        s.act(
            &format!("summon {kind}"),
            &[Act::command(&format!(
                "summon minecraft:{kind} 2.0 -60 -1.5"
            ))],
        )
        .await?;
        let target = s
            .find_entity(kind)
            .with_context(|| format!("no client saw the {kind}"))?;
        heal_ticks(s, &[A, V, O], 40).await?;
        s.set_quiet(WIND_BURST_QUIET_TICKS);
        smash(s, r, &format!("wind burst smash on {kind}"), target, 3.0).await?;
        s.set_quiet(COMBAT_QUIET_TICKS);
        s.command(&format!("kill @e[type=minecraft:{kind}]"))?;
        heal_ticks(s, &[A, V, O], 40).await?;
    }
    command(s, r, "gamerule entity_drops true").await?;

    // A plain sword, the same two cases: critical and no sweep, or sweep and no critical.
    // Two blocks: a fall that deals no damage when the attacker lands.
    act(
        s,
        r,
        "select sword",
        &[Act::hotbar(A, 4), Act::wait_ticks(40)],
    )
    .await?;
    land_owed_dust(s).await?;
    for (label, ticks, critical) in [
        ("sword fall", Ticks::CannotGround, true),
        ("grounded sword fall", Ticks::HaveGrounded, false),
    ] {
        smash_over(s, r, label, v, 2.0, ticks).await?;
        require_sound(r, label, CRIT, critical)?;
        require_sound(r, label, SWEEP, !critical)?;
        heal_ticks(s, &[A, V, O], 40).await?;
    }

    // A smash on a victim off the ground (`smash_air`). Without gravity no server tick moves
    // it, so none can find the floor under it; it rests on that floor first, which leaves
    // its server motion at zero.
    act(
        s,
        r,
        "select plain again",
        &[Act::hotbar(A, 0), Act::wait_ticks(40)],
    )
    .await?;
    setup_ticks(s, &["attribute Victim minecraft:gravity base set 0"], 5).await?;
    s.place(V, [2.5, GROUND + 1.0, 0.5], 90.0, 0.0).await?;
    s.act(
        "victim airborne",
        &[Act::move_to(V, [2.5, GROUND + 0.5, 0.5], false)],
    )
    .await?;
    smash(s, r, "smash 3 victim in the air", v, 3.0).await
}

// =============================================================================================
// combat_spears
// =============================================================================================

#[test]
#[ignore = "Docker: throwaway Paper; run with --run-ignored"]
fn combat_spears() {
    differential("combat_spears", &CombatSetup::default(), |s, r| {
        Box::pin(spears(s, r))
    });
}

/// Holds use on the spear, waits `delay` server ticks, then moves `steps` client ticks of
/// `speed` blocks east (one a server tick), then releases.
fn charge(delay: u32, speed: f64, steps: usize) -> Vec<Act> {
    let mut acts = vec![
        Act::use_item(A, InteractionHand::MainHand, -90.0, 0.0),
        Act::wait_ticks(delay),
        // Each move leaves right after a tick ended.
        Act::NextTick,
    ];
    let mut x = 0.5;
    for _ in 0..steps {
        x += speed;
        acts.push(Act::move_to(A, [x, GROUND, 0.5], true));
        acts.push(Act::NextTick);
    }
    acts.push(Act::release(A));
    acts
}

async fn spears(s: &mut CombatScript<'_>, r: &mut Report) -> Result<()> {
    arena(s).await?;
    tank(s, V).await?;
    tank(s, O).await?;
    setup(
        s,
        &[
            "clear Attacker",
            "clear Victim",
            "give Attacker minecraft:iron_spear",
            "give Attacker minecraft:wooden_spear",
            "give Attacker minecraft:netherite_spear",
            "give Attacker minecraft:iron_spear[minecraft:enchantments={\"minecraft:lunge\":2}]",
            "give Attacker minecraft:iron_spear[minecraft:enchantments={\"minecraft:sharpness\":5}]",
            "give Victim minecraft:shield",
        ],
        1500,
    )
    .await?;
    let v = s.id(V)?;

    // Scenario 19: the reach [2, 4.5] with the 0.125 margin, by the victim's feet x (the
    // attacker's eye at x 0.5): far face 1.8 misses, 2.0 hits, near face 4.6 hits, 4.7 misses.
    for x in [2.0, 2.2, 3.5, 5.4, 5.5] {
        s.place(V, [x, GROUND, 0.5], 90.0, 0.0).await?;
        act(s, r, &format!("stab at {x}"), &[Act::stab(A)]).await?;
        heal_for(s, &[V], 1300).await?;
    }
    s.place(V, [3.5, GROUND, 0.5], 90.0, 0.0).await?;
    heal_for(s, &[V], 300).await?;

    // What a client may send around it: a punch before cancels the jab, after it is a second
    // swing; `attack` with a spear does nothing; a STAB not recharged is ignored.
    act(s, r, "stab then punch", &[Act::stab(A), Act::punch(A)]).await?;
    heal_for(s, &[V], 1300).await?;
    act(s, r, "punch then stab", &[Act::punch(A), Act::stab(A)]).await?;
    heal_for(s, &[V], 1300).await?;
    act(s, r, "attack with a spear", &hit(v)).await?;
    heal_for(s, &[V], 1300).await?;
    act(
        s,
        r,
        "stab recharging",
        &[Act::stab(A), Act::wait_ms(300), Act::stab(A)],
    )
    .await?;
    heal_for(s, &[V], 1300).await?;
    act(s, r, "two stabs at once", &[Act::stab(A), Act::stab(A)]).await?;
    heal_for(s, &[V], 1300).await?;

    // Two players on the ray: both hit.
    s.place(O, [4.6, GROUND, 0.5], 90.0, 0.0).await?;
    act(s, r, "two in line", &[Act::stab(A)]).await?;
    s.place(O, [0.5, GROUND, 6.5], 180.0, 0.0).await?;
    heal_for(s, &[V, O], 1300).await?;

    // Damage per spear: wooden 1, netherite 5, Sharpness V 6 (magic `animate`).
    for (slot, name) in [(1, "wooden"), (2, "netherite"), (4, "iron sharpness 5")] {
        act(
            s,
            r,
            &format!("select {name}"),
            &[Act::hotbar(A, slot), Act::wait_ms(1600)],
        )
        .await?;
        act(s, r, &format!("stab {name}"), &[Act::stab(A)]).await?;
        heal_for(s, &[V], 1300).await?;
    }

    // Lunge II: on a hit and into the air (the attacker's impulse at once, the lunge sound,
    // one more point of durability).
    act(
        s,
        r,
        "select lunge",
        &[Act::hotbar(A, 3), Act::wait_ms(1600)],
    )
    .await?;
    act(s, r, "lunge hit", &[Act::stab(A)]).await?;
    s.place(A, [0.5, GROUND, 0.5], -90.0, 0.0).await?;
    heal_for(s, &[V], 1300).await?;
    s.place(V, [12.5, GROUND, 0.5], 90.0, 0.0).await?;
    act(s, r, "lunge into the air", &[Act::stab(A)]).await?;
    s.place(A, [0.5, GROUND, 0.5], -90.0, 0.0).await?;
    s.place(V, [3.5, GROUND, 0.5], 90.0, 0.0).await?;
    heal_for(s, &[V], 1300).await?;

    // A jab on a raised shield: blocked in full, the 0.4 knockback kept.
    act(s, r, "shield to the off hand", &[Act::swap_hands(V)]).await?;
    act(
        s,
        r,
        "select iron",
        &[Act::hotbar(A, 0), Act::wait_ms(1600)],
    )
    .await?;
    let mut steps = raise(V, InteractionHand::OffHand, 90.0);
    steps.extend([Act::stab(A), Act::wait_ms(300), Act::release(V)]);
    act(s, r, "stab on a raised shield", &steps).await?;
    heal_for(s, &[V], 1300).await?;

    // The Victim's last hurt is near the 300 ticks at which its combat ends: let it end on both
    // servers before the creative stab, which then starts a combat on both.
    s.wait_ticks(320).await?;

    // The creative reach (2 to 6.5): near face 6.1.
    act(
        s,
        r,
        "attacker creative",
        &[Act::command("gamemode creative Attacker")],
    )
    .await?;
    s.place(V, [6.9, GROUND, 0.5], 90.0, 0.0).await?;
    heal_for(s, &[V], 1300).await?;
    act(s, r, "creative stab at 6.9", &[Act::stab(A)]).await?;
    act(
        s,
        r,
        "attacker survival",
        &[Act::command("gamemode survival Attacker")],
    )
    .await?;
    heal_for(s, &[V], 1300).await?;

    // The kinetic charge (X2 S13): held still, then at 6 and 10 blocks per second from 8
    // blocks (two hits of 6 about 10 ticks apart; one hit of 10).
    // The Victim's combat ends 300 ticks after the last hit on it, the creative stab, and the
    // steps up to the first charge's hit take about that long: let it end on both servers, so
    // that hit starts a combat on both. The end is recorded and compared.
    act(s, r, COMBAT_ENDS_CASE, &[Act::wait_ticks(320)]).await?;
    require_one_combat_end(r)?;
    s.place(V, [4.5, GROUND, 0.5], 90.0, 0.0).await?;
    heal_for(s, &[V], 1300).await?;
    act(s, r, "charge held still", &charge(30, 0.0, 0)).await?;
    heal_for(s, &[V], 1300).await?;
    for (speed, steps) in [(0.3, 22), (0.5, 13)] {
        s.place(A, [0.5, GROUND, 0.5], -90.0, 0.0).await?;
        s.place(V, [8.5, GROUND, 0.5], 90.0, 0.0).await?;
        heal_for(s, &[V], 1300).await?;
        act(s, r, &format!("charge {speed}"), &charge(14, speed, steps)).await?;
        heal_for(s, &[V], 1300).await?;
    }
    Ok(())
}

// =============================================================================================
// combat_spear_mob
// =============================================================================================

#[test]
#[ignore = "Docker: throwaway Paper; run with --run-ignored"]
fn combat_spear_mob() {
    differential("combat_spear_mob", &CombatSetup::default(), |s, r| {
        Box::pin(spear_mob(s, r))
    });
}

/// A spear's jab on a villager without AI (a cow is lower than the
/// attacker's eyes): the attacker's and the bystanders' packets (hurt events, hit sound,
/// health data). A second villager with `Invulnerable:1b` stands on the same ray: the jab
/// skips it (no hurt, no knockback, no hit sound), as the piercing weapon's target filter
/// does in both versions.
async fn spear_mob(s: &mut CombatScript<'_>, r: &mut Report) -> Result<()> {
    arena(s).await?;
    s.place(V, [10.5, GROUND, 8.5], 90.0, 0.0).await?;
    setup(
        s,
        &[
            "clear Attacker",
            "give Attacker minecraft:iron_spear",
            "summon minecraft:villager 4.5 -60 0.5 {NoAI:1b,Silent:1b}",
            "summon minecraft:villager 3.5 -60 0.5 {NoAI:1b,Silent:1b,Invulnerable:1b}",
        ],
        1500,
    )
    .await?;
    act(s, r, "stab a villager", &[Act::stab(A)]).await?;
    s.wait(Duration::from_millis(1500)).await?;

    Ok(())
}

// =============================================================================================
// combat_ghast_return
// =============================================================================================

#[test]
#[ignore = "Docker: throwaway Paper; run with --run-ignored"]
fn combat_ghast_return() {
    differential("combat_ghast_return", &CombatSetup::default(), |s, r| {
        Box::pin(ghast_return(s, r))
    });
}

/// The attacker hits a stationary fireball toward a ghast: the fireball becomes the attacker's
/// and kills the ghast whatever its health ("return to sender").
async fn ghast_return(s: &mut CombatScript<'_>, r: &mut Report) -> Result<()> {
    arena(s).await?;
    s.place(V, [10.5, GROUND, 8.5], 90.0, 0.0).await?;
    setup(
        s,
        &["summon minecraft:ghast 6.5 -59 0.5 {NoAI:1b,Silent:1b,Tags:[\"target\"]}"],
        1500,
    )
    .await?;
    act(
        s,
        r,
        "summon a fireball",
        &[Act::command(
            "summon minecraft:fireball 2.5 -58.4 0.5 {Motion:[0.0d,0.0d,0.0d],ExplosionPower:1b}",
        )],
    )
    .await?;
    let ball = s
        .names()
        .id_of_type("fireball")
        .context("the fireball was not announced")?;
    // The record ends with the tick of the kill, by ticks: the game is frozen and stepped, so
    // that the ghast's death, 20 ticks later, and the drops' own movement stay outside it on a
    // server that runs late or catches up as on one that keeps time.
    s.command("tick freeze")?;
    s.settle().await?;
    let [attack, punch] = hit(ball);
    act(
        s,
        r,
        "hit the fireball",
        &[
            attack,
            punch,
            // The server handled both packets: nothing is stepped before (the step is an RCON
            // command on a connection of its own).
            Act::until_seen(V, "swing Attacker", 1),
            Act::until_seen(V, "motion fireball", 1),
            // The ball flies in the first tick and kills in the second. The tracker sends its
            // new velocity every 10 server ticks, frozen or not, and whether such a pass falls
            // right after the first step is chance: wait for it, so both records hold it.
            Act::step_ticks(1),
            Act::until_seen(V, "motion fireball", 2),
            Act::step_ticks(1),
        ],
    )
    .await?;
    require_lines(r, "hit the fireball")?;
    for (label, value) in &mut r.rows {
        if label.starts_with("hit the fireball @") {
            *value = two_orbs_of_the_three(value);
        }
    }
    // 50 ticks (2.5 s at 20 TPS): the kill, the ghast's experience orbs and their merges are
    // tick counts, so wait ticks and not wall time (a loaded Paper ticks slower than Plank).
    // The orbs are thrown several blocks at random, and an orb follows and is taken by any
    // player within 8 blocks: the other two stop taking part before one can reach them (6 and
    // more blocks away), so that all of the orbs' worth goes to the attacker.
    for name in [V, O] {
        s.command(&format!("gamemode spectator {name}"))?;
    }
    s.command("tick unfreeze")?;
    s.wait_ticks(50).await?;
    collect_orbs(s).await?;
    // What the orbs were worth, the count of a merged one included: the advancements' own
    // experience and the ghast's 5 points.
    for unit in ["levels", "points"] {
        command(s, r, &format!("experience query {A} {unit}")).await?;
    }
    Ok(())
}

/// Brings the attacker to one experience orb after another until it has taken them all.
async fn collect_orbs(s: &mut CombatScript<'_>) -> Result<()> {
    for _ in 0..100 {
        let answer = s.command("execute if entity @e[type=minecraft:experience_orb]")?;
        if answer.starts_with("Test failed") {
            return Ok(());
        }
        s.command(&format!(
            "execute at @e[type=minecraft:experience_orb,limit=1] run tp {A} ~ ~ ~"
        ))?;
        s.wait_ticks(5).await?;
    }
    anyhow::bail!("{A} did not take every experience orb")
}

/// The ghast's 5 points are orbs of 3, 1 and 1, and the second orb of 1 joins the first in 1
/// kill of 40, on either server: `tryMergeToExisting` draws `nextInt(40)` of the level random
/// and a merged orb only counts twice on the server. A row that shows the three orbs (three
/// spawns, and the two orbs of 1 one after the other in both of their value's two sends)
/// reads here as the row of the merged pair; any other row is left as it is.
fn two_orbs_of_the_three(row: &str) -> String {
    const SPAWN: &str = "add_entity experience_orb ";
    const SMALL: &str = "data experience_orb 8=Int(1)";
    let mut parts: Vec<&str> = row.split(" | ").collect();
    let spawns: Vec<usize> = (0..parts.len())
        .filter(|&i| parts[i].starts_with(SPAWN))
        .collect();
    let small: Vec<usize> = (0..parts.len()).filter(|&i| parts[i] == SMALL).collect();
    let [first, second, third, fourth] = small[..] else {
        return row.to_owned();
    };
    if spawns.len() != 3 || second != first + 1 || fourth != third + 1 {
        return row.to_owned();
    }
    // A third orb that appears anywhere else is no orb of the pair.
    if parts[spawns[2]] != parts[spawns[1]] {
        return row.to_owned();
    }
    for index in [fourth, second, spawns[2]] {
        parts.remove(index);
    }
    parts.join(" | ")
}

#[test]
fn only_the_three_orbs_of_a_ghast_read_as_two() {
    let spawn = "add_entity experience_orb at (6.5, -59, 0.5)";
    let (three, one) = (
        "data experience_orb 8=Int(3)",
        "data experience_orb 8=Int(1)",
    );
    let apart = [spawn, spawn, spawn, three, one, one, three, one, one].join(" | ");
    let merged = [spawn, spawn, three, one, three, one].join(" | ");
    assert_eq!(two_orbs_of_the_three(&apart), merged);
    assert_eq!(two_orbs_of_the_three(&merged), merged);
    // A lost resend, or an orb too many or too few, stays as it is and shows.
    let lost = [spawn, spawn, spawn, three, one, one, three, one].join(" | ");
    assert_eq!(two_orbs_of_the_three(&lost), lost);
    let short = [spawn, spawn, three, one, one, three, one, one].join(" | ");
    assert_eq!(two_orbs_of_the_three(&short), short);
    let elsewhere = "add_entity experience_orb at (7.5, -59, 0.5)";
    let moved = [spawn, spawn, elsewhere, three, one, one, three, one, one].join(" | ");
    assert_eq!(two_orbs_of_the_three(&moved), moved);
}

#[test]
fn no_position_still_compares_the_push() {
    let line = |x: &str, y: &str, z: &str| format!("motion Victim ({x}, {y}, {z})");
    let up = "0.36080083012879194";
    let row = |paper: &str, plank: &str| plank_testkit::inventory_cases::Row {
        label: "no position @Victim".to_owned(),
        paper: paper.to_owned(),
        plank: plank.to_owned(),
    };
    let pins: Vec<KnownCombat> = KNOWN_COMBAT
        .iter()
        .filter(|pin| pin.label == "no position*" && matches!(pin.fix, Fix::Varies(_)))
        .copied()
        .collect();
    let compare = |paper: &str, plank: &str| {
        compare_combat("combat_shield_sources", &[row(paper, plank)], &pins)
    };
    let paper = line("-0.16", up, "-0.36");
    assert!(compare(&paper, &line("-0.3", up, "0.26")).is_empty());
    // A missing push, a second one and another upward part all show.
    assert!(!compare(&paper, "-").is_empty());
    let twice = format!("{paper} | {paper}");
    assert!(!compare(&paper, &twice).is_empty());
    assert!(!compare(&paper, &line("-0.3", "0.2", "0.26")).is_empty());
}
