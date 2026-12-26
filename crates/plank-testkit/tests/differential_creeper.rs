//! A creeper with its brain and the default fuse swelling at a player who gets away, against a
//! throwaway Paper, in both versions.
//!
//! Alpha stands next to a creeper, which takes him as its target and starts to swell. From that
//! tick on every game tick has exactly one client movement: the packet is sent while the game
//! is frozen, the server's answer to a later query shows it was handled, and then one tick is
//! stepped. Each row is one tick: Alpha's position, the swell direction last sent to Alpha,
//! whether the ignited flag (data index 18) was sent and whether the creeper targets him. Up to
//! each case's [`Case::compared`] tick the row also has the creeper's position and motion as
//! the server holds them and its distance to Alpha in three dimensions, as the goals measure
//! it. Later the creeper may chase again, along a path of its own random draws.
//!
//! Until that tick the creeper must not move under its own power either. The one thing that
//! may do so by chance, once the swell goal has let go of it, is a random stroll: the run is
//! then repeated with a new creeper, so a creeper that always walks on fails.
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
    /// The last tick whose position, motion and distance are compared. The melee goal cannot
    /// start again before it: see [`WAITED`] for its twenty-tick check, and while the swell
    /// goal still runs (up to the first full tick after the swell reverses, even ticks here)
    /// it cannot start at all.
    compared: u32,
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
    compared: 15,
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
    // The swell reverses at tick 22 and its goal stops at tick 24.
    compared: 23,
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
    compared: 15,
};
/// As [`AWAY`] without the hit.
const NO_HIT: Case = Case { hit: None, ..AWAY };
/// Out to about five blocks and stop there.
const NEAR: Case = Case {
    path: &[[0.5, -1.5]],
    explodes: true,
    // The swell never reverses.
    compared: TICKS,
    ..AWAY
};
/// As [`AWAY`] with a sprinting hit.
const SPRINT_HIT: Case = Case {
    hit: Some((2, true)),
    ..AWAY
};

/// The ticks followed after the swell starts (the fuse is 30). Alpha stays within the follow
/// range (16), beyond which the creeper would forget him.
const TICKS: u32 = 36;

/// How many ticks after its summon a creeper may take to see Alpha. The melee goal looks for
/// a target at most every twenty game ticks, counted from its own last check (only the first
/// check of all is counted from game time zero), and a check that fails, as one in the air
/// does, costs another twenty. In a world older than that, a creeper that sees Alpha in its
/// second tick or later has checked in its first one, so it cannot chase before its
/// twenty-first tick: tick 16 of the rows at the earliest. One that sees him in its first
/// tick has not checked yet and could chase as soon as the swell goal stops.
const WAITED: std::ops::RangeInclusive<u32> = 2..=5;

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

/// Whether a speed along one axis can follow `old` in a creeper that does not walk: friction
/// only shrinks a push, so the speed lies between nothing and what the lightest friction (in
/// the air) leaves of it. A walk shows here even where friction slows faster than it speeds up.
fn coasts(old: f64, new: f64) -> bool {
    let left = old * 0.92;
    (left.min(0.0) - 0.005..=left.max(0.0) + 0.005).contains(&new)
}

/// Sends the player command `action` of Alpha and waits until it is handled.
async fn command(lab: &mut Lab<'_>, action: i32) -> Result<()> {
    let id = lab.entity_id("@Alpha")?;
    lab.s
        .session(ALPHA)?
        .send(&PlayerCommand {
            entity_id: VarInt(id),
            action: VarInt(action),
            data: VarInt(0),
        })
        .await?;
    lab.s.handled(ALPHA).await
}

/// Takes the creeper `creeper` out of the scene.
async fn remove(lab: &mut Lab<'_>, creeper: &str) -> Result<()> {
    lab.cmd(&format!("tp {creeper} 40 -60 40")).await?;
    lab.cmd(&format!("kill {creeper}")).await?;
    lab.steps("removed", 2).await
}

/// A creeper that has just started to swell at Alpha, where it was summoned.
struct Swelling {
    /// Its label in the records.
    label: String,
    /// The command selector that names it.
    selector: String,
    /// The game time of its summon.
    summoned: i64,
    /// Its ticks until it saw Alpha.
    waited: u32,
}

/// Summons creepers until one sees Alpha within [`WAITED`] ticks without having strolled off
/// first (both its own random draws).
async fn swelling(lab: &mut Lab<'_>, case: &Case, count: &mut u32) -> Result<Swelling> {
    for _ in 0..40 {
        *count += 1;
        let from = lab.s.records().len();
        let label = lab
            .summon(
                &format!("creeper {count}"),
                "creeper",
                [case.creeper[0], -60.0, case.creeper[1]],
                &format!("{{Tags:[\"m{count}\"],PersistenceRequired:1b,Rotation:[180f,0f]}}"),
            )
            .await?;
        // Nothing is stepped by the summon: the creeper's first tick is the next one.
        let summoned = lab.s.game_time()?;
        let selector = format!("@e[tag=m{count},limit=1]");
        let mut dir = direction(lab, from, &label, -1);
        let mut waited = 0;
        while dir != 1 && waited < *WAITED.end() {
            let at = lab.s.records().len();
            lab.s.step("target").await?;
            waited += 1;
            dir = direction(lab, at, &label, dir);
        }
        let pos = get(lab, &selector, "Pos").await?.context("the creeper")?;
        let stayed = (pos[0] - case.creeper[0]).hypot(pos[2] - case.creeper[1]) < 0.001;
        if dir == 1 && stayed && WAITED.contains(&waited) {
            return Ok(Swelling {
                label,
                selector,
                summoned,
                waited,
            });
        }
        remove(lab, &selector).await?;
    }
    anyhow::bail!("no creeper stayed put and saw Alpha within {WAITED:?} ticks")
}

/// Alpha's run from the first tick of `creeper`'s swell: the rows, or `None` when the creeper
/// walked on its own before [`Case::compared`].
async fn follow(lab: &mut Lab<'_>, case: &Case, creeper: &Swelling) -> Result<Option<Vec<String>>> {
    let Swelling {
        label: victim,
        selector,
        summoned,
        waited,
    } = creeper;
    let prefix = format!("entity_data {victim} ");
    let mut rows = Vec::new();
    let mut dir = 1;
    let mut exploded = None;
    let mut before = get(lab, selector, "Pos").await?.context("the creeper")?;
    let mut pushed = [0.0; 2];
    for tick in 1..=TICKS {
        let mut hit_now = false;
        if let Some((at, sprinting)) = case.hit
            && at == tick
        {
            if sprinting {
                command(lab, player_command_action::START_SPRINTING).await?;
            }
            let records = lab.s.records().len();
            lab.attack("hit", victim).await?;
            let hurt = format!("damage_event {victim} ");
            lab.require_lines(records, "the creeper is hit", |l| l.starts_with(&hurt))?;
            hit_now = true;
        }
        let to = point(case, tick);
        move_to(lab, to).await?;
        let alpha = get(lab, ALPHA, "Pos").await?.context("Alpha")?;
        anyhow::ensure!(
            (alpha[0] - to[0]).hypot(alpha[2] - to[1]) < 1e-6,
            "tick {tick}: Alpha stands at {alpha:?}, not at {to:?}"
        );
        let records = lab.s.records().len();
        lab.s.step("run").await?;
        dir = direction(lab, records, victim, dir);
        let data: Vec<String> = (records..lab.s.records().len())
            .flat_map(|index| lab.record_lines(index, Style::QUIET))
            .filter(|l| l.starts_with(&prefix))
            .collect();
        let ignited = data
            .iter()
            .any(|l| l.contains("[18=") || l.contains(" 18="));
        // The melee goal's start and stop show as the mob's aggressive flag (data index 15).
        let flags: Vec<&String> = data.iter().filter(|l| l.contains("15=")).collect();
        if !flags.is_empty() {
            anyhow::ensure!(
                tick > case.compared,
                "tick {tick}: the melee goal started within the compared ticks: {flags:?}"
            );
            let time = lab.s.game_time()? - summoned;
            rows.push(format!(
                "{NOTE}t{tick:02} step {} game ticks {time} {flags:?}",
                waited + tick
            ));
        }
        let mut row = format!(
            "t{tick:02} alpha ({:.3}, {:.3}) dir {dir} ignited {ignited}",
            alpha[0], alpha[2]
        );
        let Some(pos) = get(lab, selector, "Pos").await? else {
            exploded = Some(tick);
            rows.push(format!("{row} the creeper exploded"));
            break;
        };
        let motion = get(lab, selector, "Motion").await?.context("the creeper")?;
        let targets = lab
            .cmd(&format!(
                "execute as {selector} on target if entity @s[name=Alpha]"
            ))
            .await?;
        let targets = targets.to_ascii_lowercase().contains("passed");
        row = format!("{row} target {targets}");
        // What the goals of this tick measured: the creeper before it moved, Alpha after.
        let distance = (before[0] - alpha[0])
            .hypot(before[1] - alpha[1])
            .hypot(before[2] - alpha[2]);
        before = pos;
        let body = format!(
            "creeper ({:.3}, {:.3}, {:.3}) motion ({:.3}, {:.3}, {:.3}) distance {distance:.3}",
            pos[0], pos[1], pos[2], motion[0], motion[1], motion[2]
        );
        if tick <= case.compared {
            rows.push(format!("{row} {body}"));
            rows.push(format!("{NOTE}t{tick:02} dir {dir} {body}"));
            let speed = [motion[0], motion[2]];
            if !hit_now && (0..2).any(|axis| !coasts(pushed[axis], speed[axis])) {
                return Ok(None);
            }
            pushed = speed;
        } else {
            rows.push(row);
            rows.push(format!("{NOTE}t{tick:02} {body}"));
        }
        if hit_now && case.hit.is_some_and(|(_, sprinting)| sprinting) {
            anyhow::ensure!(
                motion[2] > 0.3,
                "tick {tick}: no sprint push, the creeper moves at {motion:?}"
            );
        }
        anyhow::ensure!(
            lab.s.kind() != Kind::Paper || distance <= 7.0 || dir == -1,
            "tick {tick}: Paper swells at {distance:.3} blocks"
        );
    }
    anyhow::ensure!(
        lab.s.kind() != Kind::Paper || exploded.is_some() == case.explodes,
        "Paper's outcome is not the expected one: {exploded:?}\n{}",
        rows.join("\n")
    );
    rows.push(format!("exploded: {exploded:?}"));
    rows.push(format!(
        "{NOTE}summoned at game time {summoned}, {waited} ticks to the target, \
         exploded: {exploded:?}"
    ));
    Ok(Some(rows))
}

async fn run(lab: &mut Lab<'_>, case: &'static Case) -> Result<()> {
    lab.s.set_movement_quiet(true);
    lab.cmds(&[
        "gamemode survival Alpha",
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
    // Older than the melee goal's twenty ticks (see [`WAITED`]).
    lab.s.run_ticks("age", 30).await?;
    let mut count = 0;
    for _ in 0..6 {
        command(lab, player_command_action::STOP_SPRINTING).await?;
        lab.cmd(&format!(
            "tp Alpha {} -60 {} 0 0",
            case.alpha[0], case.alpha[1]
        ))
        .await?;
        lab.steps("settle", 2).await?;
        let creeper = swelling(lab, case, &mut count).await?;
        if let Some(rows) = follow(lab, case, &creeper).await? {
            lab.out.extend(rows);
            return Ok(());
        }
        remove(lab, &creeper.selector).await?;
    }
    anyhow::bail!("every creeper walked on its own within the compared ticks")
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
