//! A creeper with its brain and the default fuse swelling at a player who gets away, against a
//! throwaway Paper, in both versions.
//!
//! Alpha stands next to a creeper, which takes him as its target and starts to swell. From that
//! tick on every game tick has exactly one client movement: the packet is sent while the game
//! is frozen, the server's answer to a later query shows it was handled, and then one tick is
//! stepped. Each row is one tick: Alpha's position, the creeper's position and motion as the
//! server holds them, their distance, the swell direction last sent to Alpha and whether the
//! creeper targets him. The rows must be equal on both servers for as long as the creeper
//! swells; once it chases again its path follows its own random draws, and only the direction,
//! the target and the outcome are compared.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_creeper::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear scripts.
#![allow(clippy::too_many_lines)]

use anyhow::{Context as _, Result};
use plank_protocol::packets::play::{
    ClientTickEnd, MovePlayerPos, PlayerCommand, player_command_action,
};
use plank_protocol::types::VarInt;
use plank_testkit::inventory_cases::Kind;

use crate::differential_mobs::{ALPHA, Lab, NOTE, Style, differential_with, setup};

/// Where Alpha runs after the swell starts, and what is expected of the official rules.
struct Case {
    /// Alpha's start and the creeper's (x, z).
    alpha: [f64; 2],
    creeper: [f64; 2],
    /// The points Alpha runs through, in order; he stays at the last.
    path: &'static [[f64; 2]],
    /// Blocks per tick.
    step: f64,
    /// The tick of one hit, if any, and whether Alpha sprints when he hits.
    hit: Option<(u32, bool)>,
    /// A wall two blocks past the creeper's side of Alpha's run.
    wall: bool,
    explodes: bool,
}

/// Straight away past 7 blocks.
const AWAY: Case = Case {
    alpha: [0.5, 0.5],
    creeper: [0.5, 3.0],
    path: &[[0.5, -8.5]],
    step: 0.35,
    hit: Some((2, false)),
    wall: false,
    explodes: false,
};
/// Past the creeper to its other side and on.
const PAST: Case = Case {
    alpha: [0.5, 0.5],
    creeper: [0.5, 2.0],
    path: &[[2.0, 2.0], [2.0, 16.0]],
    step: 0.5,
    hit: Some((2, false)),
    wall: false,
    explodes: false,
};
/// Behind a wall, inside 7 blocks.
const WALL: Case = Case {
    alpha: [1.5, 0.5],
    creeper: [1.5, 3.0],
    path: &[[-1.5, 0.5]],
    step: 0.35,
    hit: Some((2, false)),
    wall: true,
    explodes: false,
};
/// As [`AWAY`] without the hit.
const NO_HIT: Case = Case { hit: None, ..AWAY };
/// Out to about five blocks and stop there.
const NEAR: Case = Case {
    path: &[[0.5, -1.5]],
    explodes: true,
    ..AWAY
};
/// As [`AWAY`] with a sprinting hit.
const SPRINT_HIT: Case = Case {
    hit: Some((2, true)),
    ..AWAY
};

/// The ticks followed after the swell starts (the fuse is 30). When a creeper that lost its
/// swell starts to chase again is not a matter of the rows: the melee goal looks for a target
/// at most every twenty ticks of game time, counted from zero, so that moment follows the
/// world's age and the creeper's own summon, which differ between the servers. Alpha stays
/// within the follow range (16), beyond which the creeper would forget him.
const TICKS: u32 = 36;

fn point(case: &Case, tick: u32) -> [f64; 2] {
    let mut at = case.alpha;
    let mut left = case.step * f64::from(tick);
    for &next in case.path {
        let d = [next[0] - at[0], next[1] - at[1]];
        let length = d[0].hypot(d[1]);
        if left < length {
            return [at[0] + d[0] / length * left, at[1] + d[1] / length * left];
        }
        left -= length;
        at = next;
    }
    at
}

/// The three doubles of a `data get entity` answer; `None` when no entity was found.
fn vector(answer: &str) -> Option<[f64; 3]> {
    let list = answer.split_once('[')?.1.split_once(']')?.0;
    let mut values = list
        .split(',')
        .map(|v| v.trim().trim_end_matches('d').parse::<f64>());
    Some([
        values.next()?.ok()?,
        values.next()?.ok()?,
        values.next()?.ok()?,
    ])
}

/// The last swell direction of `victim` in the records from `from`, or `dir`.
fn direction(lab: &Lab<'_>, from: usize, victim: &str, dir: i32) -> i32 {
    let prefix = format!("entity_data {victim} ");
    (from..lab.s.records().len())
        .flat_map(|index| lab.record_lines(index, Style::QUIET))
        .filter(|l| l.starts_with(&prefix))
        .fold(dir, |dir, l| {
            if l.contains("[16=1") || l.contains(" 16=1") {
                1
            } else if l.contains("16=-1") {
                -1
            } else {
                dir
            }
        })
}

async fn get(lab: &mut Lab<'_>, who: &str, key: &str) -> Result<Option<[f64; 3]>> {
    Ok(vector(
        &lab.cmd(&format!("data get entity {who} {key}")).await?,
    ))
}

async fn move_to(lab: &mut Lab<'_>, at: [f64; 2]) -> Result<()> {
    let session = lab.s.session(ALPHA)?;
    session
        .send(&MovePlayerPos {
            x: at[0],
            y: -60.0,
            z: at[1],
            flags: 1,
        })
        .await?;
    session.send(&ClientTickEnd).await?;
    // The server answers a later query only after it handled the movement.
    lab.s.handled(ALPHA).await
}

async fn sprint(lab: &mut Lab<'_>) -> Result<()> {
    let id = lab.entity_id("@Alpha")?;
    lab.s
        .session(ALPHA)?
        .send(&PlayerCommand {
            entity_id: VarInt(id),
            action: VarInt(player_command_action::START_SPRINTING),
            data: VarInt(0),
        })
        .await?;
    lab.s.handled(ALPHA).await
}

async fn run(lab: &mut Lab<'_>, case: &'static Case) -> Result<()> {
    lab.s.set_movement_quiet(true);
    lab.cmds(&[
        "gamemode survival Alpha",
        &format!("tp Alpha {} -60 {} 0 0", case.alpha[0], case.alpha[1]),
        "time set 18000",
        "difficulty normal",
        "gamerule spawn_mobs false",
        "gamerule mob_griefing false",
        "effect give Alpha minecraft:resistance infinite 4 true",
    ])
    .await?;
    if case.wall {
        lab.cmd("fill -4 -60 1 0 -58 1 minecraft:stone").await?;
    }
    lab.steps("settle", 2).await?;
    // The target is drawn: step until the creeper swells; that tick is tick 0. Now and then
    // it strolls off before it has its target (its own random draw): another one is tried.
    let mut attempt = 0;
    let (victim, mut dir, waited, creeper, summoned) = loop {
        attempt += 1;
        anyhow::ensure!(attempt <= 6, "no creeper stayed put until it swelled");
        let from = lab.s.records().len();
        let victim = lab
            .summon(
                &format!("creeper {attempt}"),
                "creeper",
                [case.creeper[0], -60.0, case.creeper[1]],
                &format!("{{Tags:[\"m{attempt}\"],PersistenceRequired:1b,Rotation:[180f,0f]}}"),
            )
            .await?;
        // Nothing is stepped by the summon: the creeper's first tick is the next one.
        let summoned = lab.s.game_time()?;
        let mut dir = direction(lab, from, &victim, -1);
        let mut waited = 0;
        while dir != 1 {
            anyhow::ensure!(waited < 80, "waiting for the creeper to start swelling");
            let at = lab.s.records().len();
            lab.s.step("target").await?;
            waited += 1;
            dir = direction(lab, at, &victim, dir);
        }
        let creeper = format!("@e[tag=m{attempt},limit=1]");
        let pos = get(lab, &creeper, "Pos").await?.context("the creeper")?;
        if (pos[0] - case.creeper[0]).hypot(pos[2] - case.creeper[1]) < 0.001 {
            break (victim, dir, waited, creeper, summoned);
        }
        lab.cmd(&format!("tp {creeper} 40 -60 40")).await?;
        lab.cmd(&format!("kill {creeper}")).await?;
        lab.steps("retry", 2).await?;
    };
    let creeper = creeper.as_str();
    let mut chasing = false;
    let mut exploded = None;
    let mut before = get(lab, creeper, "Pos").await?.context("the creeper")?;
    for tick in 1..=TICKS {
        if let Some((at, sprinting)) = case.hit
            && at == tick
        {
            if sprinting {
                sprint(lab).await?;
            }
            let records = lab.s.records().len();
            lab.attack("hit", &victim).await?;
            let hurt = format!("damage_event {victim} ");
            lab.require_lines(records, "the creeper is hit", |l| l.starts_with(&hurt))?;
        }
        move_to(lab, point(case, tick)).await?;
        let alpha = get(lab, ALPHA, "Pos").await?.context("Alpha")?;
        let records = lab.s.records().len();
        lab.s.step("run").await?;
        dir = direction(lab, records, &victim, dir);
        // The melee goal's start and stop show as the mob's aggressive flag (data index 15):
        // noted beside the game ticks since the creeper was summoned.
        let prefix = format!("entity_data {victim} ");
        let flags: Vec<String> = (records..lab.s.records().len())
            .flat_map(|index| lab.record_lines(index, Style::QUIET))
            .filter(|l| l.starts_with(&prefix) && l.contains("15="))
            .collect();
        if !flags.is_empty() {
            let step = waited + tick;
            let time = lab.s.game_time()? - summoned;
            lab.out.push(format!(
                "{NOTE}t{tick:02} step {step} game ticks {time} {flags:?}"
            ));
        }
        let row = format!("t{tick:02} alpha ({:.3}, {:.3})", alpha[0], alpha[2]);
        let Some(pos) = get(lab, creeper, "Pos").await? else {
            exploded = Some(tick);
            lab.out.push(format!("{row} the creeper exploded"));
            break;
        };
        let motion = get(lab, creeper, "Motion").await?.context("the creeper")?;
        let targets = lab
            .cmd(&format!(
                "execute as {creeper} on target if entity @s[name=Alpha]"
            ))
            .await?;
        let targets = targets.to_ascii_lowercase().contains("passed");
        // What the goals of this tick measured: the creeper before it moved, Alpha after.
        let distance = (before[0] - alpha[0]).hypot(before[2] - alpha[2]);
        before = pos;
        let body = format!(
            "creeper ({:.3}, {:.3}, {:.3}) motion ({:.3}, {:.3}, {:.3}) distance {distance:.3}",
            pos[0], pos[1], pos[2], motion[0], motion[1], motion[2]
        );
        chasing |= dir != 1;
        if chasing {
            lab.out.push(format!("{row} dir {dir} target {targets}"));
            lab.out.push(format!("{NOTE}t{tick:02} {body}"));
        } else {
            lab.out
                .push(format!("{row} dir {dir} target {targets} {body}"));
            lab.out.push(format!("{NOTE}t{tick:02} dir {dir} {body}"));
        }
        anyhow::ensure!(
            lab.s.kind() != Kind::Paper || distance <= 7.0 || dir == -1,
            "tick {tick}: Paper swells at {distance:.3} blocks"
        );
    }
    lab.out.push(format!("exploded: {exploded:?}"));
    lab.out.push(format!(
        "{NOTE}creeper {attempt} summoned at game time {summoned}, {waited} ticks to the target, \
         exploded: {exploded:?}"
    ));
    anyhow::ensure!(
        lab.s.kind() != Kind::Paper || exploded.is_some() == case.explodes,
        "Paper's outcome is not the expected one: {exploded:?}\n{}",
        lab.out.join("\n")
    );
    Ok(())
}

fn scene(test: &str, version: plank_data::GameVersion, body: crate::differential_mobs::Body) {
    if version == plank_data::GameVersion::V26_4 {
        plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    }
    let mut setup = setup();
    setup.version = version;
    differential_with(&setup, test, body);
}

macro_rules! case {
    ($case:ident, $name_3:ident, $name_4:ident) => {
        #[test]
        #[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
        fn $name_3() {
            scene(stringify!($name_3), plank_data::GameVersion::V26_3, |lab| {
                Box::pin(run(lab, &$case))
            });
        }

        #[test]
        #[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
        fn $name_4() {
            scene(stringify!($name_4), plank_data::GameVersion::V26_4, |lab| {
                Box::pin(run(lab, &$case))
            });
        }
    };
}

case!(AWAY, creeper_hit_away_26_3, creeper_hit_away_26_4);
case!(PAST, creeper_hit_past_26_3, creeper_hit_past_26_4);
case!(WALL, creeper_hit_wall_26_3, creeper_hit_wall_26_4);
case!(NO_HIT, creeper_no_hit_away_26_3, creeper_no_hit_away_26_4);
case!(NEAR, creeper_hit_near_26_3, creeper_hit_near_26_4);
case!(SPRINT_HIT, creeper_sprint_hit_26_3, creeper_sprint_hit_26_4);
