//! Whom a mob takes as its target when its species has a rule of its own (`canAttack`):
//! a golem and the player who built it, a golem and a creeper, a tamed wolf and its owner, an
//! illager and a baby villager, a breeze and another mob nearer than the player.
//!
//! Each scene runs on Paper and on an in-process Plank, in both versions. While the ticks run
//! `execute ... on target` marks whom each hunter has as its target; the marks are compared,
//! not when or how the hunter walks. Every scene also has a hunter that must find a target, so
//! two empty results cannot pass.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_species_targets::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used)]
// A linear script.
#![allow(clippy::too_many_lines)]

use anyhow::{Result, ensure};
use plank_types::offline_uuid;

use crate::differential_mobs::{ALPHA, Lab, Style, differential_with, preamble, setup, uuid_ints};

/// Ticks between two looks at the hunters' targets.
const LOOK: u32 = 5;

/// Runs `ticks` ticks and marks with `by_<hunter>` everyone a mob tagged `hunter` targets.
async fn watch(lab: &mut Lab<'_>, hunters: &[&str], ticks: u32) -> Result<()> {
    for _ in 0..ticks / LOOK {
        lab.steps("watch", LOOK).await?;
        for hunter in hunters {
            lab.cmd(&format!(
                "execute as @e[tag={hunter}] on target run tag @s add by_{hunter}"
            ))
            .await?;
        }
    }
    Ok(())
}

/// Whether `prey` (a selector's arguments) was a target of `hunter`; the answer is compared.
async fn hunted(lab: &mut Lab<'_>, hunter: &str, prey: &str) -> Result<bool> {
    let answer = lab
        .cmd(&format!("execute if entity @e[{prey},tag=by_{hunter}]"))
        .await?;
    let hunted = answer.contains("passed");
    lab.out.push(format!("{hunter} hunts [{prey}]: {hunted}"));
    Ok(hunted)
}

/// Removes the mobs and Alpha's marks.
async fn clear(lab: &mut Lab<'_>, hunters: &[&str]) -> Result<()> {
    for hunter in hunters {
        lab.cmd(&format!("tag Alpha remove by_{hunter}")).await?;
    }
    lab.cmd("kill @e[tag=m]").await?;
    lab.steps("clear", 25).await
}

async fn species_targets_body(lab: &mut Lab<'_>) -> Result<()> {
    // What must happen on each server: checked at the end, so one fault hides no other.
    let mut missing = Vec::new();
    let mut must = |happened: bool, what: &'static str| {
        if !happened {
            missing.push(what);
        }
    };
    lab.s.set_movement_quiet(true);
    preamble(lab).await?;
    lab.cmds(&[
        "gamerule spawn_mobs false",
        "gamerule mob_griefing false",
        "effect give Alpha minecraft:resistance infinite 4 true",
        "gamemode survival Alpha",
    ])
    .await?;

    // A golem hit by a player: the one built by a player does not strike back, the other does.
    let common = "PersistenceRequired:1b,Silent:1b";
    lab.summon(
        "built golem",
        "iron_golem",
        [6.5, -60.0, 0.5],
        &format!("{{Tags:[\"m\",\"built\"],PlayerCreated:1b,{common}}}"),
    )
    .await?;
    lab.summon(
        "village golem",
        "iron_golem",
        [-5.5, -60.0, 0.5],
        &format!("{{Tags:[\"m\",\"village\"],PlayerCreated:0b,{common}}}"),
    )
    .await?;
    lab.steps("golems", 3).await?;
    for golem in ["built", "village"] {
        lab.cmd(&format!(
            "damage @e[tag={golem},limit=1] 1 minecraft:player_attack by Alpha"
        ))
        .await?;
    }
    watch(lab, &["built", "village"], 40).await?;
    let struck_back = hunted(lab, "village", "type=player").await?;
    hunted(lab, "built", "type=player").await?;
    must(struck_back, "the village's golem never took its attacker");
    clear(lab, &["built", "village"]).await?;

    // A golem between a creeper and a zombie farther away.
    lab.cmd("gamemode creative Alpha").await?;
    let still = "NoAI:1b";
    lab.summon(
        "creeper",
        "creeper",
        [9.5, -60.0, 0.5],
        &format!("{{Tags:[\"m\"],{still},{common}}}"),
    )
    .await?;
    lab.summon(
        "zombie",
        "zombie",
        [14.5, -60.0, 0.5],
        &format!("{{Tags:[\"m\"],{still},{common}}}"),
    )
    .await?;
    lab.cmd("effect give @e[type=!player] minecraft:resistance infinite 4 true")
        .await?;
    lab.summon(
        "golem",
        "iron_golem",
        [6.5, -60.0, 0.5],
        &format!("{{Tags:[\"m\",\"golem\"],PlayerCreated:1b,{common}}}"),
    )
    .await?;
    watch(lab, &["golem"], 60).await?;
    let zombie = hunted(lab, "golem", "type=zombie").await?;
    hunted(lab, "golem", "type=creeper").await?;
    must(zombie, "the golem never took the zombie");
    clear(lab, &["golem"]).await?;

    // Wolves: Alpha hits an own one, with another own one and a wild one beside; then the wild
    // one, which calls the others.
    lab.cmd("gamemode survival Alpha").await?;
    let owner = uuid_ints(offline_uuid(ALPHA));
    for (tag, z) in [("own", 2.5), ("second", 4.5)] {
        lab.summon(
            tag,
            "wolf",
            [5.5, -60.0, z],
            &format!("{{Tags:[\"m\",\"{tag}\"],Tame:1b,Owner:{owner},{common}}}"),
        )
        .await?;
    }
    lab.summon(
        "wild",
        "wolf",
        [5.5, -60.0, 6.5],
        &format!("{{Tags:[\"m\",\"wild\"],{common}}}"),
    )
    .await?;
    lab.steps("wolves", 3).await?;
    let wolves = ["own", "second", "wild"];
    lab.cmd("damage @e[tag=own,limit=1] 1 minecraft:player_attack by Alpha")
        .await?;
    watch(lab, &wolves, 40).await?;
    lab.out.push("own wolf hit".to_owned());
    for wolf in wolves {
        hunted(lab, wolf, "type=player").await?;
    }
    lab.cmd("damage @e[tag=wild,limit=1] 1 minecraft:player_attack by Alpha")
        .await?;
    watch(lab, &wolves, 40).await?;
    lab.out.push("wild wolf hit".to_owned());
    let mut wild = false;
    for wolf in wolves {
        wild = hunted(lab, wolf, "type=player").await?;
    }
    must(wild, "the wild wolf never took its attacker");
    clear(lab, &wolves).await?;

    // A vindicator before a baby villager with an adult behind it.
    lab.cmd("gamemode creative Alpha").await?;
    lab.summon(
        "baby",
        "villager",
        [8.5, -60.0, 0.5],
        &format!("{{Tags:[\"m\",\"baby\"],Age:-24000,{still},{common}}}"),
    )
    .await?;
    lab.summon(
        "adult",
        "villager",
        [12.5, -60.0, 0.5],
        &format!("{{Tags:[\"m\",\"adult\"],{still},{common}}}"),
    )
    .await?;
    lab.cmd("effect give @e[type=villager] minecraft:resistance infinite 4 true")
        .await?;
    lab.summon(
        "vindicator",
        "vindicator",
        [5.5, -60.0, 0.5],
        &format!("{{Tags:[\"m\",\"vindicator\"],{common}}}"),
    )
    .await?;
    watch(lab, &["vindicator"], 80).await?;
    let adult = hunted(lab, "vindicator", "tag=adult").await?;
    hunted(lab, "vindicator", "tag=baby").await?;
    must(adult, "the vindicator never took the adult villager");
    clear(lab, &["vindicator"]).await?;

    // A breeze with a cow nearer to it than Alpha: it still shoots at Alpha.
    lab.cmd("gamemode survival Alpha").await?;
    lab.summon(
        "cow",
        "cow",
        [2.5, -60.0, 10.5],
        &format!("{{Tags:[\"m\"],{still},{common}}}"),
    )
    .await?;
    let from = lab.s.records().len();
    lab.summon(
        "breeze",
        "breeze",
        [0.5, -60.0, 10.5],
        "{Tags:[\"m\"],PersistenceRequired:1b}",
    )
    .await?;
    lab.steps("breeze", 120).await?;
    let shot = (from..lab.s.records().len())
        .flat_map(|index| lab.record_lines(index, Style::QUIET))
        .any(|line| line.contains("entity.breeze.shoot"));
    lab.out
        .push(format!("the breeze shoots past the cow: {shot}"));
    must(shot, "the breeze never shot");
    ensure!(missing.is_empty(), "{missing:?} in {:#?}", lab.out);
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn species_targets() {
    differential_with(&setup(), "species_targets", |lab| {
        Box::pin(species_targets_body(lab))
    });
}

/// The same scenes on the official 26.4 server.
#[test]
#[ignore = "Docker: a throwaway Paper 26.4 beside an in-process Plank"]
fn species_targets_26_4() {
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    let mut setup = setup();
    setup.version = plank_data::GameVersion::V26_4;
    differential_with(&setup, "species_targets_26_4", |lab| {
        Box::pin(species_targets_body(lab))
    });
}
