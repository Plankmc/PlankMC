//! What projectiles hit that is neither a player nor a mob, against a throwaway Paper 26.3 and
//! 26.4: arrows, tridents and snowballs on an end crystal, a boat, a minecart, an armor stand,
//! an item frame and a painting, and an arrow of Alpha's on a crystal beside the dragon.
//!
//! The lab is that of [`crate::differential_mobs`]. Each shot is one lane: the target is
//! summoned, a projectile without owner flies at it from two blocks away, and the trace keeps
//! what Alpha received (the movement left out), what is left of the target and what was
//! dropped. The lanes share one place, cleared between them.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_projectile_targets::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use anyhow::{Result, bail};
use plank_testkit::comparison_rules::sound_shape;
use plank_testkit::harness::ensure_paper_26_4;
use plank_testkit::tick_cases::{Kind, TickSetup};

use crate::differential_mobs::{
    ALPHA, Body, Lab, Style, diff, differential_with, mask, run_with_names, setup, uuid_ints,
    without_pickup,
};

/// The targets: the entity, where its lane puts it and its saved keys. The stone behind the
/// lane carries the frame and the painting.
const TARGETS: [(&str, [f64; 3], &str); 7] = [
    ("end_crystal", [12.5, -40.0, 8.5], "{Tags:[\"t\"]}"),
    ("oak_boat", [12.5, -40.0, 8.5], "{Tags:[\"t\"]}"),
    ("minecart", [12.5, -40.0, 8.5], "{Tags:[\"t\"]}"),
    ("armor_stand", [12.5, -40.0, 8.5], "{Tags:[\"t\"]}"),
    (
        "item_frame",
        [12.96875, -39.5, 8.5],
        "{Tags:[\"t\"],Facing:4b,Item:{id:\"minecraft:apple\",count:1}}",
    ),
    (
        "painting",
        [12.96875, -39.5, 8.5],
        "{Tags:[\"t\"],facing:1b,variant:\"minecraft:kebab\"}",
    ),
    (
        "armor_stand",
        [12.5, -40.0, 8.5],
        "{Tags:[\"t\"],equipment:{head:{id:\"minecraft:iron_helmet\",count:1},\
         mainhand:{id:\"minecraft:stick\",count:1}}}",
    ),
];

/// The line that shows that `projectile` really hit `target`: each lane requires it, on both
/// servers, so that two misses never pass as equal.
fn hit_sign(projectile: &str, target: &str, label: &str, shot: &str) -> String {
    match (projectile, target) {
        // The stack leaves the frame and drops.
        (_, "item_frame") => "add_entity ".to_owned(),
        // A trident breaks a vehicle at once; the others make it wobble.
        ("arrow" | "snowball", "oak_boat" | "minecart") => format!("entity_data {label} [8="),
        // A snowball does not hurt a stand: it breaks on it.
        ("snowball", "armor_stand") => format!("entity_event {shot} 3"),
        _ => format!("remove [{label}]"),
    }
}

/// A line of the trace: sounds lose their drawn pitch, spawns their drawn position and the
/// movement, which the drops draw at random, is left out.
fn line(l: &str) -> Option<String> {
    let l = &without_pickup(l)?;
    if let Some(sound) = sound_shape(l) {
        return Some(sound);
    }
    if l.starts_with("motion ") || l.starts_with("sync ") || l.starts_with("move ") {
        return None;
    }
    let l = if l.starts_with("add_entity ") && l.contains(" item ") {
        mask(l, " at (", ") data")
    } else {
        l.to_owned()
    };
    Some(match l.find(" (owner ") {
        Some(at) => l[..at].to_owned(),
        None => l,
    })
}

async fn shots(lab: &mut Lab<'_>, projectile: &str) -> Result<()> {
    lab.s.set_movement_quiet(true);
    lab.cmds(&[
        "gamemode creative Alpha",
        "difficulty peaceful",
        "gamerule spawn_mobs false",
        "time set 18000",
        // Obsidian stands the crystal's explosion: a floor, and a wall behind the target.
        "fill 6 -41 5 14 -41 11 minecraft:obsidian",
        "fill 13 -40 7 13 -39 9 minecraft:obsidian",
        "tp Alpha 9.5 -40 14.5 180 0",
    ])
    .await?;
    lab.steps("arrival", 10).await?;
    for (index, (target, at, nbt)) in TARGETS.iter().enumerate() {
        let from = lab.s.records().len();
        let label = lab
            .summon(&format!("target{index}"), target, *at, nbt)
            .await?;
        lab.steps("settle", 3).await?;
        let y = if target.ends_with("frame") || *target == "painting" {
            -39.5
        } else {
            -39.6
        };
        let flight = lab.s.records().len();
        let shot = lab
            .summon(
                &format!("shot{index}"),
                projectile,
                [10.2, y, 8.5],
                "{Motion:[1.0d,0.0d,0.0d],NoGravity:1b,Tags:[\"p\"]}",
            )
            .await?;
        lab.steps("flight", 6).await?;
        let sign = hit_sign(projectile, target, &label, &shot);
        lab.require_lines(flight, &format!("{projectile} at {target}"), |l| {
            l.starts_with(&sign) && (*target != "item_frame" || l.contains(" item "))
        })?;
        let left = lab.cmd("execute if entity @e[tag=t]").await?;
        let invulnerable = lab
            .cmd("data get entity @e[tag=t,limit=1] Invulnerable")
            .await?;
        let projectiles = lab.cmd("execute if entity @e[tag=p]").await?;
        let drops = lab.cmd("execute if entity @e[type=item]").await?;
        let title = format!("{projectile} at {target}");
        lab.window(&title, from, Style::QUIET, &line);
        lab.out.push(format!(
            "  target: {left} / {invulnerable} / projectile: {projectiles} / drops: {drops}"
        ));
        for item in [
            "apple",
            "item_frame",
            "painting",
            "oak_boat",
            "minecart",
            "armor_stand",
            "iron_helmet",
            "stick",
        ] {
            let found = lab
                .cmd(&format!(
                    "execute if entity @e[type=item,nbt={{Item:{{id:\"minecraft:{item}\"}}}}]"
                ))
                .await?;
            lab.out.push(format!("  drop {item}: {found}"));
        }
        lab.cmd("kill @e[type=!player]").await?;
        lab.steps("clear", 25).await?;
    }
    Ok(())
}

/// A creative player's hit discards a container vehicle without its item: what it carries
/// stays behind, every stack once.
async fn creative_hits(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    lab.cmds(&[
        "gamemode creative Alpha",
        "difficulty peaceful",
        "gamerule spawn_mobs false",
        "time set 18000",
        "fill 6 -41 5 14 -41 14 minecraft:stone",
        // Within the creative reach, and out of the way of the drops (no pickup delay).
        "tp Alpha 12.5 -40 13.0 180 0",
    ])
    .await?;
    lab.steps("arrival", 10).await?;
    for (index, target) in ["chest_minecart", "hopper_minecart", "oak_chest_boat"]
        .into_iter()
        .enumerate()
    {
        let from = lab.s.records().len();
        let label = lab
            .summon(
                &format!("vehicle{index}"),
                target,
                [12.5, -40.0, 8.5],
                "{Tags:[\"t\"],Items:[{Slot:0b,id:\"minecraft:diamond\",count:7},\
                 {Slot:3b,id:\"minecraft:stick\",count:2}]}",
            )
            .await?;
        lab.steps("settle", 3).await?;
        lab.attack("hit", &label).await?;
        lab.steps("after", 5).await?;
        let gone = format!("remove [{label}]");
        lab.require_lines(from, target, |l| l.starts_with(&gone))?;
        lab.window(
            &format!("creative hit on {target}"),
            from,
            Style::QUIET,
            &line,
        );
        let left = lab.cmd("execute if entity @e[tag=t]").await?;
        lab.out.push(format!("  vehicle: {left}"));
        for item in ["diamond", "stick", target] {
            let found = lab
                .cmd(&format!(
                    "execute if entity @e[type=item,nbt={{Item:{{id:\"minecraft:{item}\"}}}}]"
                ))
                .await?;
            lab.out.push(format!("  drop {item}: {found}"));
        }
        for item in ["diamond", "stick"] {
            let count = lab
                .cmd(&format!(
                    "data get entity @e[type=item,nbt={{Item:{{id:\"minecraft:{item}\"}}}},\
                     limit=1] Item.count"
                ))
                .await?;
            lab.out.push(format!("  count {item}: {count}"));
        }
        lab.cmd("kill @e[type=!player]").await?;
        lab.steps("clear", 25).await?;
    }
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn creative_hit_on_containers() {
    differential_with(&setup(), "projectile_targets_creative", |lab| {
        Box::pin(creative_hits(lab))
    });
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn creative_hit_on_containers_26_4() {
    let setup = versioned(setup(), plank_data::GameVersion::V26_4);
    differential_with(&setup, "projectile_targets_creative_26_4", |lab| {
        Box::pin(creative_hits(lab))
    });
}

/// The setup of `version`, its reference server present.
fn versioned(mut setup: TickSetup, version: plank_data::GameVersion) -> TickSetup {
    setup.version = version;
    if version == plank_data::GameVersion::V26_4 {
        ensure_paper_26_4().expect("Paper 26.4 reference server");
    }
    setup
}

/// Two differences that predate what this file compares, each an Open row of
/// `docs/known-differences.md`. Both are pinned exactly: a run fails when either side changes.
///
/// * Paper sends a summoned armor stand's `movement_speed` after its first tick, Plank does
///   not.
/// * `data get` of a key a summoned boat or minecart was not given: Paper answers the
///   default, Plank finds nothing.
fn apply_pins(paper: &mut Vec<String>, plank: &mut [String], vehicles_left: usize) {
    let stand_speed = |line: &String| {
        line.starts_with("  attributes E") && line.ends_with(" [movement_speed=0.7 []]")
    };
    // One line a stand lane.
    assert_eq!(
        paper.iter().filter(|l| stand_speed(l)).count(),
        2,
        "Paper's stand"
    );
    assert_eq!(
        plank.iter().filter(|l| stand_speed(l)).count(),
        0,
        "Plank's stand"
    );
    paper.retain(|line| !stand_speed(line));

    // The boat's lane comes before the minecart's.
    let mut names = ["Oak Boat", "Minecart"].into_iter().take(vehicles_left);
    let missing = "Found no elements matching Invulnerable";
    for line in plank.iter_mut().filter(|l| l.contains(missing)) {
        let name = names.next().expect("a third vehicle");
        *line = line.replace(
            missing,
            &format!("{name} has the following entity data: 0b"),
        );
    }
    assert_eq!(names.next(), None, "Plank's boat and minecart");
}

/// [`differential_with`] with [`apply_pins`] between the two traces and their comparison.
fn run(test: &str, version: plank_data::GameVersion, body: Body) {
    let setup = versioned(setup(), version);
    let (mut paper, mut plank) = std::thread::scope(|scope| {
        let plank = scope.spawn(|| run_with_names(&setup, Kind::Plank, body, None, &[ALPHA]));
        let paper = run_with_names(&setup, Kind::Paper, body, None, &[ALPHA]);
        (
            paper,
            plank
                .join()
                .unwrap_or_else(|p| std::panic::resume_unwind(p)),
        )
    });
    // A trident breaks a boat or a minecart at once, an arrow or a snowball leaves them.
    let vehicles_left = if test.contains("trident") { 0 } else { 2 };
    apply_pins(&mut paper, &mut plank, vehicles_left);
    let problems = diff(&paper, &plank);
    println!(
        "{test}: Paper {} lines, Plank {} lines",
        paper.len(),
        plank.len()
    );
    assert!(
        problems.is_empty(),
        "{test}: {} differences (first 40)\n{}",
        problems.len(),
        problems
            .iter()
            .take(40)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n"),
    );
}

/// The fight's dragon held hovering with a crystal beside it, and an arrow of Alpha's at the
/// crystal: the explosion's damage names Alpha and the dragon is hurt. The dragon's health is
/// not compared (its parts follow a flight drawn from its own random).
async fn shot_crystal_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    lab.cmds(&[
        "gamemode creative Alpha",
        "difficulty peaceful",
        "execute in minecraft:the_end run gamerule spawn_monsters false",
        "execute in minecraft:the_end run gamerule spawn_mobs false",
        "execute in minecraft:the_end run gamerule mob_griefing false",
        "execute in minecraft:the_end run tp Alpha 10.5 80.0 10.5 0 0",
    ])
    .await?;
    lab.steps("arrival", 20).await?;
    lab.cmd("execute in minecraft:the_end run tp @e[type=ender_dragon,limit=1] 10.5 80 10.5")
        .await?;
    lab.cmd(
        "execute in minecraft:the_end run data merge entity @e[type=ender_dragon,limit=1] \
         {DragonPhase:10}",
    )
    .await?;
    lab.cmd("execute in minecraft:the_end run summon end_crystal 11.5 80.0 10.5 {Tags:[\"c\"]}")
        .await?;
    lab.s.run_ticks("wait", 200).await?;
    // From below, where no part of the dragon is in the way.
    let from = lab.s.records().len();
    let answer = lab
        .cmd(&format!(
            "execute in minecraft:the_end run summon arrow 11.5 77.0 10.5 \
             {{Motion:[0.0d,1.5d,0.0d],Owner:{}}}",
            uuid_ints(plank_types::offline_uuid("Alpha"))
        ))
        .await?;
    if !answer.to_ascii_lowercase().contains("summoned") {
        bail!("the arrow: {answer:?}");
    }
    lab.steps("after", 10).await?;
    lab.require_lines(from, "the dragon was hurt", |l| {
        l.starts_with("sound ") && l.contains("ender_dragon.hurt")
    })?;
    lab.window("shot crystal", from, Style::QUIET, &|l| {
        if l.starts_with("sound ") {
            return l
                .contains("ender_dragon.hurt")
                .then(|| sound_shape(l))
                .flatten();
        }
        let rest = l.strip_prefix("damage_event ")?;
        // Without the victim.
        let (_, source) = rest.split_once(' ')?;
        Some(format!("damage_event {source}"))
    });
    let left = lab
        .cmd("execute in minecraft:the_end if entity @e[type=end_crystal,tag=c]")
        .await?;
    lab.out.push(format!("crystal: {left}"));
    Ok(())
}

macro_rules! scenes {
    ($($name:ident, $version:ident, $body:expr;)*) => {$(
        #[test]
        #[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
        fn $name() {
            run(
                concat!("projectile_targets_", stringify!($name)),
                plank_data::GameVersion::$version,
                $body,
            );
        }
    )*};
}

scenes! {
    arrow, V26_3, |lab| Box::pin(shots(lab, "arrow"));
    arrow_26_4, V26_4, |lab| Box::pin(shots(lab, "arrow"));
    trident, V26_3, |lab| Box::pin(shots(lab, "trident"));
    trident_26_4, V26_4, |lab| Box::pin(shots(lab, "trident"));
    snowball, V26_3, |lab| Box::pin(shots(lab, "snowball"));
    snowball_26_4, V26_4, |lab| Box::pin(shots(lab, "snowball"));
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn shot_crystal_hurts_dragon() {
    let setup = setup().with_dimensions("minecraft:flat_all_dimensions");
    differential_with(&setup, "projectile_targets_shot_crystal", |lab| {
        Box::pin(shot_crystal_body(lab))
    });
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn shot_crystal_hurts_dragon_26_4() {
    let setup = versioned(
        setup().with_dimensions("minecraft:flat_all_dimensions"),
        plank_data::GameVersion::V26_4,
    );
    differential_with(&setup, "projectile_targets_shot_crystal_26_4", |lab| {
        Box::pin(shot_crystal_body(lab))
    });
}
