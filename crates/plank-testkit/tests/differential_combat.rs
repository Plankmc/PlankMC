//! M10 W5-SC: melee combat on a throwaway Paper 26.3 and an in-process Plank, driven in real time
//! by two to five scripted operator clients (combat research §7.2 scenarios 1–10, 14–18 and 20;
//! M10 design D21, D35–D38, §4; spikes S16–S21).
//!
//! Players are never frozen, so every scenario runs at 20 TPS through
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
//!   whether a hit victim leaves combat within 7 s (`player_combat_end`).
//!
//! `player_combat_end` lines are compared only in that scenario: elsewhere they fall wherever
//! the 300-tick timeout of a victim's last hit happens to end in real time.
//!
//! Commands whose own packets differ on purpose stay out of the rows: `/give` (Paper spawns a
//! fake item for the pickup animation, Plank does not) and `/summon` (an armor stand does not
//! tick in Plank, M10 design §5). Kicking packets are sent alone: Paper still handles the
//! packets that follow a kicking one in the same write (the punch's swing reaches the
//! trackers), Plank drops them.
//!
//! Shields, the mace and spears (scenarios 11–13 and 19) are M10b.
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
use plank_testkit::combat_cases::{
    Act, CombatRecord, CombatScript, CombatServer, CombatSetup, Fix, Kind, KnownCombat,
    assert_combat, comparable_log, healths,
};
use plank_testkit::inventory_cases::{Report, rows, side_by_side};

const A: &str = "Attacker";
const V: &str = "Victim";
const O: &str = "Observer";
const W: &str = "Sweeper";
const X: &str = "Outsider";

/// Feet height of the flat world.
const GROUND: f64 = -60.0;

/// The scenario whose rows keep `player_combat_end` lines.
const COMBAT_END_CASE: &str = "hit then 7 s";

/// An entity id no server hands out in these scripts.
const MISSING: i32 = 999_999;

// =============================================================================================
// Known differences
// =============================================================================================

const HURT_YAW: &str = "plank bug, reported: `hurt_animation`'s yaw comes from an exact atan2     (90, 34.99202); Paper's from vanilla's table-based atan2 approximation (89.99999, 34.992096)";

const RESTORED_MOTION: &str = "plank bug, reported (FX4 is fixing it): after a hit without extra     knockback the victim's trackers get no `set_entity_motion` with its restored motion     (0, -0.0784, 0) at the next tracker pass (M10 design D37, S16)";

const SWEEP_MOTION: &str = "plank bug, reported: a player swept by a sword gets one     `set_entity_motion` to itself and its trackers in the hit's tick; Paper sends it once to the     victim and twice to its trackers at the next tracker pass (D37 amendment, S16)";

const SWEEP_STEP: &str = "plank bug, reported: Paper moves a player swept by a sword on the server     (its `block.grass.step` sound at (2.625, -60, 1.875) about 290 ms later); Plank leaves it     in place";

const JUMP_MOTION: &str = "plank bug, reported: the attacker's jump (an off-ground move 0.6 up)     sends no `set_entity_motion` (0, 0.42, 0) to its trackers; Paper does (S18)";

const DROP_HEIGHT: &str = "plank bug, reported: an item dropped by a player spawns at its eye     height minus 0.3 with the eye height 1.62 as a double (-58.68000001192093); Paper widens the     float 1.62 (-58.68000000715256)";

/// The pins of both tests: `(test, label or prefix*, fix, why)`; each must change at least one
/// row of its test.
const KNOWN_COMBAT: &[KnownCombat] = &[
    // combat_hits
    KnownCombat {
        test: "combat_hits",
        label: "*",
        fix: Fix::Swap {
            paper: "hurt_animation Victim yaw 89.99999",
            plank: "hurt_animation Victim yaw 90",
        },
        why: HURT_YAW,
    },
    KnownCombat {
        test: "combat_hits",
        label: "sweep three @*",
        fix: Fix::Swap {
            paper: "hurt_animation Sweeper yaw 34.992096",
            plank: "hurt_animation Sweeper yaw 34.99202",
        },
        why: HURT_YAW,
    },
    KnownCombat {
        test: "combat_hits",
        label: "*",
        fix: Fix::PaperOnly("motion Victim (0, -0.0783739241897089, 0)"),
        why: RESTORED_MOTION,
    },
    KnownCombat {
        test: "combat_hits",
        label: "sweep three @*",
        fix: Fix::PaperOnly(
            "motion Sweeper (0.5638161508881157, 0.39998779222364655, 0.11469205884148193)",
        ),
        why: SWEEP_MOTION,
    },
    KnownCombat {
        test: "combat_hits",
        label: "sweep three @*",
        fix: Fix::PaperOnly("sound block.grass.step player at (2.625, -60, 1.875) volume 0.15"),
        why: SWEEP_STEP,
    },
    KnownCombat {
        test: "combat_hits",
        label: "sword crit @*",
        fix: Fix::PaperOnly("motion Attacker (0, 0.42000854544344746, 0)"),
        why: JUMP_MOTION,
    },
    // combat_rules
    KnownCombat {
        test: "combat_rules",
        label: "*",
        fix: Fix::Swap {
            paper: "hurt_animation Victim yaw 89.99999",
            plank: "hurt_animation Victim yaw 90",
        },
        why: HURT_YAW,
    },
    KnownCombat {
        test: "combat_rules",
        label: "*",
        fix: Fix::PaperOnly("motion Victim (0, -0.0783739241897089, 0)"),
        why: RESTORED_MOTION,
    },
    KnownCombat {
        test: "combat_rules",
        label: "drop same write @*",
        fix: Fix::Swap {
            paper: "add_entity item at (0.5, -58.68000000715256, 0.5)",
            plank: "add_entity item at (0.5, -58.68000001192093, 0.5)",
        },
        why: DROP_HEIGHT,
    },
];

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
    let (paper, plank) = side_by_side(
        |started| run_on(Kind::Paper, setup, script, Some(&|| started.now())),
        || run_on(Kind::Plank, setup, script, None),
    );
    assert_combat(test, &rows(&paper, &plank), KNOWN_COMBAT);
}

/// Puts one row per player of `record` (`<label> @<player>`), plus a row with every player's
/// `set_health` values.
fn put(report: &mut Report, record: &CombatRecord) {
    let keep_combat_end = record.label.starts_with(COMBAT_END_CASE);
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

/// Attacker at (0.5, -60, 0.5) facing +x, Victim two blocks east facing west, Observer six
/// blocks south.
async fn arena(s: &mut CombatScript<'_>) -> Result<()> {
    s.place(A, [0.5, GROUND, 0.5], -90.0, 0.0).await?;
    s.place(V, [2.5, GROUND, 0.5], 90.0, 0.0).await?;
    s.place(O, [0.5, GROUND, 6.5], 180.0, 0.0).await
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
    act(s, r, "fist zero", &[Act::punch(A), Act::attack(A, v)]).await?;
    heal(s, &[V]).await?;

    // Scenario 3: a diamond sword at full strength (sweep conditions met, nobody to sweep), then
    // punch first (the punch resets the ticker).
    s.command("give Attacker minecraft:diamond_sword")?;
    heal(s, &[V]).await?;
    act(s, r, "sword full", &hit(v)).await?;
    heal(s, &[V]).await?;
    act(
        s,
        r,
        "sword punch then attack",
        &[Act::punch(A), Act::attack(A, v)],
    )
    .await?;
    heal(s, &[V]).await?;

    // Scenario 4: sprint knockback.
    act(
        s,
        r,
        "sword sprinting",
        &[
            Act::sprint(A, true),
            Act::wait_ms(150),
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
    act(
        s,
        r,
        "drop same write",
        &[Act::drop_one(A), Act::attack(A, v), Act::punch(A)],
    )
    .await?;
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

    // Leaving combat: a fist hit, then 7 s (140 ticks: past the 100-tick timeout of a victim not
    // in combat, short of the 300 ticks of one in combat).
    act(
        s,
        r,
        COMBAT_END_CASE,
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
