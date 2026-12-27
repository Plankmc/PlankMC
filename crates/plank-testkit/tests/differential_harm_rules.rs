//! The player-against-player rules (the game rule `pvp`, teams and their friendly fire) where
//! more than the damage pipeline asks them: the spear's jab and charge, a player's arrow and
//! trident, and a tamed wolf.
//!
//! Two scripted clients, Attacker and Victim, on a throwaway Paper and on an in-process
//! Plank, in both versions. In every setting: a jab and a charge at a standing and at a
//! mounted Victim, an arrow and a trident at Victim, an arrow falling on its own shooter, and
//! Attacker's wolf after Victim hurt Attacker. Compared: health, whether a push was sent, the
//! mount, and where the projectile ends.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_harm_rules::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use std::fmt::Write as _;

use anyhow::{Context, Result};
use plank_protocol::packets::play::InteractionHand;
use plank_testkit::combat_cases::{Act, CombatScript, CombatServer, CombatSetup, Kind};
use plank_testkit::inventory_cases::side_by_side;

use crate::differential_mobs::uuid_ints;

const A: &str = "Attacker";
const V: &str = "Victim";

/// Feet height of the flat world.
const GROUND: f64 = -60.0;

/// One setting of the two rules.
struct Setting {
    name: &'static str,
    pvp: bool,
    /// The commands that make the teams.
    teams: &'static [&'static str],
    /// A wolf is compared: not where the two players share a team with friendly fire, because
    /// there the official wolf refuses its owner's team mate as an ally and Plank's mob AI
    /// knows no teams (a known difference of its own).
    wolf: bool,
}

const SAME_TEAM: &[&str] = &[
    "team add red",
    "team modify red friendlyFire false",
    "team join red Attacker",
    "team join red Victim",
];

const SAME_TEAM_FIRE: &[&str] = &[
    "team add red",
    "team modify red friendlyFire true",
    "team join red Attacker",
    "team join red Victim",
];

const OTHER_TEAMS: &[&str] = &[
    "team add red",
    "team add blue",
    "team modify red friendlyFire false",
    "team modify blue friendlyFire false",
    "team join red Attacker",
    "team join blue Victim",
];

const SETTINGS: [Setting; 5] = [
    Setting {
        name: "pvp on",
        pvp: true,
        teams: &[],
        wolf: true,
    },
    Setting {
        name: "pvp off",
        pvp: false,
        teams: &[],
        wolf: true,
    },
    Setting {
        name: "same team",
        pvp: true,
        teams: SAME_TEAM,
        wolf: true,
    },
    Setting {
        name: "same team, friendly fire",
        pvp: true,
        teams: SAME_TEAM_FIRE,
        wolf: false,
    },
    Setting {
        name: "other teams",
        pvp: true,
        teams: OTHER_TEAMS,
        wolf: true,
    },
];

async fn apply(s: &mut CombatScript<'_>, setting: &Setting) -> Result<()> {
    s.command(&format!("gamerule pvp {}", setting.pvp))?;
    for command in setting.teams {
        s.command(command)?;
    }
    s.wait_ticks(2).await
}

/// No teams, pvp on, no mob or projectile, both players whole, Attacker with a spear at x 0.5
/// and Victim at `victim_x`.
async fn reset(s: &mut CombatScript<'_>, victim_x: f64) -> Result<()> {
    for command in [
        "team remove red",
        "team remove blue",
        "gamerule pvp true",
        "kill @e[type=!player]",
    ] {
        s.command(command)?;
    }
    s.wait_ticks(25).await?;
    for name in [A, V] {
        s.command(&format!("effect clear {name}"))?;
        s.command(&format!(
            "effect give {name} minecraft:instant_health 1 10 true"
        ))?;
    }
    s.command("item replace entity Attacker hotbar.0 with minecraft:iron_spear")?;
    s.place(A, [0.5, GROUND, 0.5], -90.0, 0.0).await?;
    s.place(V, [victim_x, GROUND, 0.5], 90.0, 0.0).await?;
    // The hurt cooldown over and the spear recharged.
    s.wait_ticks(35).await
}

fn health(s: &mut CombatScript<'_>, name: &str) -> Result<String> {
    let answer = s.command(&format!("data get entity {name} Health"))?;
    answer
        .split_once("data: ")
        .map(|(_, value)| value.trim().to_owned())
        .with_context(|| format!("{name}'s health: {answer:?}"))
}

/// Puts Victim on a horse where it stands.
async fn mount(s: &mut CombatScript<'_>, x: f64) -> Result<()> {
    s.command(&format!(
        "summon minecraft:horse {x} -60 0.5 {{NoAI:1b,Tame:1b,Tags:[\"mount\"]}}"
    ))?;
    s.command("ride Victim mount @e[tag=mount,limit=1]")?;
    s.wait_ticks(15).await
}

/// Runs a stab or a charge and reports what became of Victim.
async fn spear(
    s: &mut CombatScript<'_>,
    what: &str,
    steps: &[Act],
    mounted: bool,
) -> Result<String> {
    let record = s.act(what, steps).await?;
    s.wait_ticks(10).await?;
    // The velocities of Victim that either client was told: its own push, and the one the
    // attacker sees.
    let pushed = |name: &str| {
        record.players.iter().any(|log| {
            log.name == name
                && log.lines.iter().any(|(_, line)| {
                    line.strip_prefix("motion Victim (")
                        .is_some_and(|v| !v.starts_with("0,"))
                })
        })
    };
    let mut out = format!(
        "{what}: health {} pushed {} seen pushed {}",
        health(s, V)?,
        pushed(V),
        pushed(A)
    );
    if mounted {
        let riding = s.command("execute as Victim on vehicle if entity @s")?;
        write!(out, " riding {}", riding.contains("passed"))?;
    }
    Ok(out)
}

/// A charge of eight moves of 0.9 blocks, one a tick: fast enough to dismount.
fn charge() -> Vec<Act> {
    let mut acts = vec![
        Act::use_item(A, InteractionHand::MainHand, -90.0, 0.0),
        Act::wait_ticks(14),
        Act::NextTick,
    ];
    let mut x = 0.5;
    for _ in 0..8 {
        x += 0.9;
        acts.push(Act::move_to(A, [x, GROUND, 0.5], true));
        acts.push(Act::NextTick);
    }
    acts.push(Act::release(A));
    acts
}

/// Summons `kind` of Attacker's at `pos` with `motion` and reports where it ends and what
/// `target` kept.
async fn shot(
    s: &mut CombatScript<'_>,
    what: &str,
    kind: &str,
    pos: &str,
    motion: &str,
    target: &str,
) -> Result<String> {
    let owner = uuid_ints(plank_types::offline_uuid(A));
    s.command(&format!(
        "summon minecraft:{kind} {pos} {{Tags:[\"shot\"],Motion:{motion},Owner:{owner}}}"
    ))?;
    s.wait_ticks(60).await?;
    let ends = s.command("data get entity @e[tag=shot,limit=1] Pos")?;
    Ok(format!(
        "{what}: {target} health {} ends {}",
        health(s, target)?,
        ends.trim()
    ))
}

/// Victim hurts Attacker while the rules allow it, the setting follows before a tick runs, and
/// Attacker's wolf decides.
async fn wolf(s: &mut CombatScript<'_>, setting: &Setting) -> Result<String> {
    reset(s, 3.5).await?;
    let owner = uuid_ints(plank_types::offline_uuid(A));
    s.command(&format!(
        "summon minecraft:wolf 3.5 -60 3.5 {{Tame:1b,Owner:{owner},PersistenceRequired:1b}}"
    ))?;
    s.wait_ticks(15).await?;
    s.command("tick freeze")?;
    s.command("damage Attacker 1 minecraft:player_attack by Victim")?;
    s.command(&format!("gamerule pvp {}", setting.pvp))?;
    for command in setting.teams {
        s.command(command)?;
    }
    // A wolf's bites kill within a few seconds: Victim takes a fifth of them, and the look
    // comes after the first.
    s.command("effect give Victim minecraft:resistance infinite 3 true")?;
    let before = health(s, V)?;
    s.command("tick unfreeze")?;
    s.wait_ticks(30).await?;
    let targets = s.command("execute as @e[type=wolf] on target if entity @s[name=Victim]")?;
    Ok(format!(
        "wolf: targets Victim {} bitten {}",
        targets.contains("passed"),
        health(s, V)? != before
    ))
}

async fn script(s: &mut CombatScript<'_>, out: &mut Vec<String>) -> Result<()> {
    // A horse hit by a charge keeps its motion, so its record ends at the time limit.
    s.set_endless(true);
    for rule in [
        "gamerule natural_health_regeneration false",
        "gamerule spawn_mobs false",
        "gamerule mob_drops false",
        "gamemode survival Attacker",
        "gamemode survival Victim",
    ] {
        s.command(rule)?;
    }
    for setting in &SETTINGS {
        let mut lines = Vec::new();
        for mounted in [false, true] {
            let on = if mounted { " on a horse" } else { "" };
            reset(s, 3.5).await?;
            if mounted {
                mount(s, 3.5).await?;
            }
            apply(s, setting).await?;
            lines.push(spear(s, &format!("jab{on}"), &[Act::stab(A)], mounted).await?);
            reset(s, 8.5).await?;
            if mounted {
                mount(s, 8.5).await?;
            }
            apply(s, setting).await?;
            lines.push(spear(s, &format!("charge{on}"), &charge(), mounted).await?);
        }
        for kind in ["arrow", "trident"] {
            reset(s, 6.5).await?;
            apply(s, setting).await?;
            lines.push(shot(s, kind, kind, "2.5 -59 0.5", "[1.5d,0.0d,0.0d]", V).await?);
        }
        reset(s, 6.5).await?;
        apply(s, setting).await?;
        lines.push(
            shot(
                s,
                "own arrow",
                "arrow",
                "0.5 -54 0.5",
                "[0.0d,-1.0d,0.0d]",
                A,
            )
            .await?,
        );
        if setting.wolf {
            lines.push(wolf(s, setting).await?);
        }
        for line in lines {
            let line = format!("{}: {line}", setting.name);
            println!("{line}");
            out.push(line);
        }
    }
    Ok(())
}

fn run_on(kind: Kind, setup: &CombatSetup, started: Option<&dyn Fn()>) -> Vec<String> {
    let server = CombatServer::start(kind, setup)
        .with_context(|| format!("starting {kind:?}"))
        .unwrap();
    if let Some(started) = started {
        started();
    }
    let mut out = Vec::new();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let result = runtime.block_on(async {
        let mut s = CombatScript::start(&server).await?;
        let result = script(&mut s, &mut out).await;
        s.finish().await?;
        result
    });
    drop(server.stop());
    result.with_context(|| format!("on {kind:?}")).unwrap();
    out
}

fn differential(version: plank_data::GameVersion) {
    let mut setup = CombatSetup::default().with_players(&[A, V]);
    setup.version = version;
    let (paper, plank) = side_by_side(
        |started| run_on(Kind::Paper, &setup, Some(&|| started.now())),
        || run_on(Kind::Plank, &setup, None),
    );
    let differences: Vec<String> = paper
        .iter()
        .zip(&plank)
        .filter(|(paper, plank)| paper != plank)
        .map(|(paper, plank)| format!("Paper `{paper}`\n  Plank `{plank}`"))
        .collect();
    assert_eq!(paper.len(), plank.len(), "rows");
    assert!(
        differences.is_empty(),
        "{} differences:\n{}",
        differences.len(),
        differences.join("\n")
    );
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn harm_rules() {
    differential(plank_data::GameVersion::V26_3);
}

#[test]
#[ignore = "Docker: a throwaway Paper 26.4 beside an in-process Plank in 26.4 mode"]
fn harm_rules_26_4() {
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    differential(plank_data::GameVersion::V26_4);
}
