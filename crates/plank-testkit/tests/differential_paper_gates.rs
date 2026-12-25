//! The rules Plank switches by game version because Paper's server differs from the official
//! one, measured on a throwaway Paper 26.3 and a throwaway Paper 26.4 beside an in-process
//! Plank of the same version.
//!
//! One scene per rule; every scene writes a fixed number of `name: value` rows, and both
//! servers' rows are printed, so a run is a measurement of the Paper server too. The 26.3 test
//! is the control: a scene that cannot see its rule there cannot see it on 26.4 either.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_paper_gates::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// The scripts are linear sequences of steps.
#![allow(clippy::too_many_lines)]

use anyhow::Result;
use plank_protocol::packets::play::{InteractionHand, UseItem};
use plank_protocol::types::VarInt;
use plank_testkit::inventory_cases::side_by_side;
use plank_testkit::tick_cases::Kind;
use plank_types::BlockPos;

use crate::differential_mobs::{ALPHA, Lab, Style, diff, run_with_names, setup, uuid_ints};

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn paper_gates_26_3() {
    run(plank_data::GameVersion::V26_3);
}

#[test]
#[ignore = "Docker: a throwaway Paper 26.4 beside an in-process Plank"]
fn paper_gates_26_4() {
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    run(plank_data::GameVersion::V26_4);
}

fn run(version: plank_data::GameVersion) {
    let mut setup = setup();
    setup.version = version;
    let (paper, plank) = side_by_side(
        |started| {
            run_with_names(
                &setup,
                Kind::Paper,
                |lab| Box::pin(scenes(lab)),
                Some(&|| started.now()),
                &[ALPHA],
            )
        },
        || {
            run_with_names(
                &setup,
                Kind::Plank,
                |lab| Box::pin(scenes(lab)),
                None,
                &[ALPHA],
            )
        },
    );
    for (server, rows) in [("Paper", &paper), ("Plank", &plank)] {
        for row in rows {
            println!("{version:?} {server} | {row}");
        }
    }
    let problems = diff(&paper, &plank);
    assert!(
        problems.is_empty(),
        "paper gates {version:?}: {} differences\n{}",
        problems.len(),
        problems.join("\n")
    );
}

async fn scenes(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&["difficulty normal", "time set 13000"]).await?;
    lab.s
        .rule_off("minecraft:overworld", "natural_health_regeneration")
        .await?;
    lab.cmds(&["gamerule players_sleeping_percentage 101"])
        .await?;
    knockback_full_resistance_mob(lab).await?;
    knockback_full_resistance_player(lab).await?;
    cooldown_with_helmet(lab).await?;
    freezing_in_cooldown(lab).await?;
    cooldown_behind_a_shield(lab).await?;
    stacked_armor_one_ulp(lab).await?;
    zero_damage_on_a_sleeper(lab).await?;
    zero_damage_snowball_on_a_player(lab).await?;
    zero_damage_on_a_mob(lab).await?;
    peaceful_on_a_sleeper(lab).await?;
    pearl_of_a_sleeper(lab).await?;
    shear_trader_equipment(lab).await
}

/// Writes the answer of `command` as the row `name`.
fn row(lab: &mut Lab<'_>, name: &str, command: &str) -> Result<()> {
    let answer = lab.s.query(command)?;
    let line = format!("{name}: {}", answer.trim());
    println!("{:?} {:?} row {line}", lab.s.version(), lab.s.kind());
    lab.out.push(line);
    Ok(())
}

/// A healed survival player with nothing on, standing at the origin, and no other entity.
async fn fresh(lab: &mut Lab<'_>, scene: &str) -> Result<()> {
    println!("{:?} {:?} scene {scene}", lab.s.version(), lab.s.kind());
    lab.out.push(format!("## {scene}"));
    lab.cmds(&[
        "difficulty normal",
        "kill @e[type=!minecraft:player]",
        "gamemode creative Alpha",
        "tp Alpha 0.5 -60 0.5 0 0",
        "clear Alpha",
        "effect clear Alpha",
        "attribute Alpha minecraft:knockback_resistance base set 0",
        "attribute Alpha minecraft:armor base set 0",
        "attribute Alpha minecraft:armor_toughness base set 0",
    ])
    .await?;
    lab.steps("reset", 2).await?;
    lab.cmds(&[
        "gamemode survival Alpha",
        "effect give Alpha minecraft:instant_health 1 10 true",
    ])
    .await?;
    lab.steps("healed", 25).await?;
    lab.cmds(&["kill @e[type=!minecraft:player]"]).await?;
    lab.steps("cleared", 2).await
}

/// The motion, damage and position lines Alpha received in the records from `from`, as one row.
fn received(lab: &mut Lab<'_>, name: &str, from: usize) {
    let lines: Vec<String> = (from..lab.s.records().len())
        .flat_map(|index| lab.record_lines(index, Style::FULL))
        .filter(|line| line.starts_with("motion @Alpha") || line.starts_with("damage_event @Alpha"))
        .map(|line| line.split(" at (").next().unwrap_or_default().to_owned())
        .collect();
    // Entity labels of the sources are spawn order, the same on both servers.
    let line = format!("{name}: {}", lines.join(" | "));
    println!("{:?} {:?} row {line}", lab.s.version(), lab.s.kind());
    lab.out.push(line);
}

/// A mob with knockback resistance 1 and a motion of its own takes a positioned hit: the motion
/// stays, or halves (the knockback guard entered at zero strength).
async fn knockback_full_resistance_mob(lab: &mut Lab<'_>) -> Result<()> {
    fresh(lab, "knockback at resistance 1, a mob").await?;
    lab.summon(
        "k",
        "cow",
        [4.5, -60.0, 4.5],
        "{Tags:[\"k\"],NoAI:1b,Silent:1b}",
    )
    .await?;
    lab.cmds(&[
        "attribute @e[tag=k,limit=1] minecraft:knockback_resistance base set 1",
        "data merge entity @e[tag=k,limit=1] {Motion:[0.4d,0.2d,-0.2d],OnGround:1b}",
    ])
    .await?;
    row(
        lab,
        "motion before",
        "data get entity @e[tag=k,limit=1] Motion",
    )?;
    lab.cmds(&["damage @e[tag=k,limit=1] 1 minecraft:mob_attack at 2.5 -60 4.5"])
        .await?;
    row(
        lab,
        "motion after",
        "data get entity @e[tag=k,limit=1] Motion",
    )
}

/// The same for a resting player: the motion the player is sent.
async fn knockback_full_resistance_player(lab: &mut Lab<'_>) -> Result<()> {
    fresh(lab, "knockback at resistance 1, a player").await?;
    lab.cmds(&["attribute Alpha minecraft:knockback_resistance base set 1"])
        .await?;
    lab.steps("settle", 2).await?;
    let from = lab.s.records().len();
    lab.s
        .command_step("hit", "damage Alpha 1 minecraft:mob_attack at 2.5 -60 0.5")
        .await?;
    lab.steps("after", 3).await?;
    received(lab, "received", from);
    Ok(())
}

/// A small hit, then an anvil and a third hit inside the hurt cooldown, on a carved pumpkin
/// wearer. Paper stores 8 as the last damage after the anvil (health 11); the official order
/// would store 7.5 (10.5), and the anvil's whole 10 would refuse the third hit (12).
async fn cooldown_with_helmet(lab: &mut Lab<'_>) -> Result<()> {
    fresh(lab, "cooldown with a helmet").await?;
    lab.cmds(&["item replace entity Alpha armor.head with minecraft:carved_pumpkin"])
        .await?;
    lab.steps("worn", 3).await?;
    lab.s
        .commands(&[
            "damage Alpha 2 minecraft:generic",
            "damage Alpha 10 minecraft:falling_anvil",
            "damage Alpha 9 minecraft:generic",
        ])
        .await?;
    row(
        lab,
        "health after three hits",
        "data get entity Alpha Health",
    )
}

/// Freezing damage inside the cooldown on a blaze (five times freezing damage): which amount
/// the cooldown gate compares, what it subtracts from and, with a third hit, what it stores
/// (Paper 7 after 2 and freeze 3; the factored 15 would refuse the third hit).
async fn freezing_in_cooldown(lab: &mut Lab<'_>) -> Result<()> {
    fresh(lab, "freezing in the cooldown").await?;
    for (tag, first, second, third) in [("f1", 2, 3, Some(10)), ("f2", 6, 2, None)] {
        lab.summon(
            tag,
            "blaze",
            [4.5, -60.0, 4.5],
            &format!("{{Tags:[\"{tag}\"],NoAI:1b,Silent:1b}}"),
        )
        .await?;
        lab.steps("settle", 2).await?;
        let target = format!("damage @e[tag={tag},limit=1]");
        let mut hits = vec![
            format!("{target} {first} minecraft:generic"),
            format!("{target} {second} minecraft:freeze"),
        ];
        hits.extend(third.map(|third| format!("{target} {third} minecraft:generic")));
        let hits: Vec<&str> = hits.iter().map(String::as_str).collect();
        lab.s.commands(&hits).await?;
        row(
            lab,
            &format!("health after {first}, freeze {second}, then {third:?}"),
            &format!("data get entity @e[tag={tag},limit=1] Health"),
        )?;
        lab.cmds(&[&format!("kill @e[tag={tag}]")]).await?;
    }
    Ok(())
}

/// A shield that blocks half of any damage from the front.
const HALF_SHIELD: &str = "minecraft:shield[minecraft:blocks_attacks={block_delay_seconds:0.25f,\
    damage_reductions:[{base:0.0f,factor:0.5f}]}]";

/// Two blocked hits and an unblocked third one inside one cooldown. Paper stores 6.5 as the
/// last damage after the second (the third of 6 is refused at health 13.5, the third of 7
/// deals 0.5); the official order would give 14 and 13.
async fn cooldown_behind_a_shield(lab: &mut Lab<'_>) -> Result<()> {
    for third in [6, 7] {
        fresh(lab, &format!("cooldown behind a shield, then {third}")).await?;
        lab.cmds(&[&format!(
            "item replace entity Alpha weapon.offhand with {HALF_SHIELD}"
        )])
        .await?;
        lab.steps("held", 3).await?;
        lab.s
            .session(ALPHA)?
            .send(&UseItem {
                hand: InteractionHand::OffHand,
                sequence: VarInt(100 + third),
                yaw: 0.0,
                pitch: 0.0,
            })
            .await?;
        lab.steps("raised", 10).await?;
        lab.s
            .commands(&[
                "damage Alpha 6 minecraft:mob_attack at 0.5 -60 3.5",
                "damage Alpha 10 minecraft:mob_attack at 0.5 -60 3.5",
                &format!("damage Alpha {third} minecraft:generic"),
            ])
            .await?;
        row(
            lab,
            "health after three hits",
            "data get entity Alpha Health",
        )?;
    }
    Ok(())
}

/// Helmet factor, armor, toughness, Resistance and Protection on one hit: the final damage as
/// the sequential float chain or as the double sum of the modifiers, one ulp apart.
async fn stacked_armor_one_ulp(lab: &mut Lab<'_>) -> Result<()> {
    fresh(lab, "stacked armor and enchantments").await?;
    for slot in ["head", "chest", "legs", "feet"] {
        lab.cmds(&[&format!(
            "item replace entity Alpha armor.{slot} with \
             minecraft:stick[enchantments={{\"minecraft:protection\":4}}]"
        )])
        .await?;
    }
    lab.cmds(&[
        "attribute Alpha minecraft:armor base set 28",
        "attribute Alpha minecraft:armor_toughness base set 11",
        "effect give Alpha minecraft:resistance 1000 0 true",
    ])
    .await?;
    lab.steps("worn", 25).await?;
    row(lab, "health before", "data get entity Alpha Health")?;
    lab.cmds(&["damage Alpha 30.02 minecraft:falling_block"])
        .await?;
    row(lab, "health after", "data get entity Alpha Health")
}

/// Puts Alpha into a bed beside the origin.
async fn lie_down(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&[
        "time set 13000",
        "setblock 2 -60 0 minecraft:red_bed[part=foot,facing=south]",
        "setblock 2 -60 1 minecraft:red_bed[part=head,facing=south]",
    ])
    .await?;
    lab.steps("bed", 2).await?;
    lab.s
        .use_on_step_handled("use bed", ALPHA, BlockPos::new(2, -60, 1), 1)
        .await?;
    lab.steps("lying", 5).await?;
    row(lab, "lying at", "data get entity Alpha Pos")
}

/// `/damage 0` on a sleeping player: it wakes, or nothing happens.
async fn zero_damage_on_a_sleeper(lab: &mut Lab<'_>) -> Result<()> {
    fresh(lab, "zero damage on a sleeping player").await?;
    lie_down(lab).await?;
    let from = lab.s.records().len();
    lab.s
        .command_step("hit", "damage Alpha 0 minecraft:generic")
        .await?;
    lab.steps("after", 3).await?;
    row(lab, "position after", "data get entity Alpha Pos")?;
    received(lab, "received", from);
    Ok(())
}

/// A zero-damage hit whose direct entity is a snowball (the only member of 26.4's
/// `#knocks_back_players_even_with_zero_damage`) on an awake player: hurt events and
/// knockback, or nothing.
async fn zero_damage_snowball_on_a_player(lab: &mut Lab<'_>) -> Result<()> {
    fresh(lab, "zero damage from a snowball on a player").await?;
    lab.summon(
        "ball",
        "snowball",
        [-2.5, -59.0, 0.5],
        "{Tags:[\"ball\"],NoGravity:1b,Motion:[0.5d,0.0d,0.0d]}",
    )
    .await?;
    let from = lab.s.records().len();
    lab.s
        .command_step(
            "hit",
            "damage Alpha 0 minecraft:thrown by @e[tag=ball,limit=1]",
        )
        .await?;
    lab.steps("after", 3).await?;
    received(lab, "received", from);
    Ok(())
}

/// A zero-damage hit on a mob three blocks from a sculk sensor: the `entity_damage` game event
/// reaches it, or not.
async fn zero_damage_on_a_mob(lab: &mut Lab<'_>) -> Result<()> {
    fresh(lab, "zero damage on a mob").await?;
    lab.cmds(&["tp Alpha 30.5 -60 30.5"]).await?;
    lab.summon(
        "z",
        "cow",
        [13.5, -60.0, 10.5],
        "{Tags:[\"z\"],NoAI:1b,Silent:1b}",
    )
    .await?;
    lab.cmds(&["setblock 10 -60 10 minecraft:sculk_sensor"])
        .await?;
    lab.steps("quiet", 60).await?;
    let active = "execute if block 10 -60 10 \
                  minecraft:sculk_sensor[sculk_sensor_phase=active]";
    row(lab, "sensor active before", active)?;
    lab.cmds(&["damage @e[tag=z,limit=1] 0 minecraft:thrown"])
        .await?;
    lab.steps("vibration", 8).await?;
    row(lab, "sensor active after", active)?;
    lab.cmds(&["setblock 10 -60 10 minecraft:air"]).await?;
    Ok(())
}

/// A golem's snowball (26.4's zero-damage tag) on a sleeper on peaceful: it wakes and is
/// knocked back, or nothing happens.
async fn peaceful_on_a_sleeper(lab: &mut Lab<'_>) -> Result<()> {
    fresh(lab, "peaceful, a golem's snowball on a sleeper").await?;
    lie_down(lab).await?;
    lab.cmds(&["difficulty peaceful"]).await?;
    lab.summon(
        "golem",
        "snow_golem",
        [6.5, -60.0, 6.5],
        "{Tags:[\"golem\"],NoAI:1b,Silent:1b}",
    )
    .await?;
    lab.summon(
        "ball",
        "snowball",
        [-2.5, -59.0, 0.5],
        "{Tags:[\"ball\"],NoGravity:1b}",
    )
    .await?;
    let from = lab.s.records().len();
    lab.s
        .command_step(
            "hit",
            "damage Alpha 3 minecraft:thrown by @e[tag=ball,limit=1] from @e[tag=golem,limit=1]",
        )
        .await?;
    lab.steps("after", 3).await?;
    row(lab, "position after", "data get entity Alpha Pos")?;
    row(lab, "health after", "data get entity Alpha Health")?;
    received(lab, "received", from);
    Ok(())
}

/// An ender pearl of Alpha lands while Alpha is awake (the control) and while it sleeps.
async fn pearl_of_a_sleeper(lab: &mut Lab<'_>) -> Result<()> {
    let owner = uuid_ints(plank_types::offline_uuid(ALPHA));
    for sleeping in [false, true] {
        fresh(lab, &format!("ender pearl, owner sleeping {sleeping}")).await?;
        if sleeping {
            lie_down(lab).await?;
        }
        lab.summon(
            "pearl",
            "ender_pearl",
            [10.5, -58.0, 0.5],
            &format!("{{Owner:{owner},Motion:[0.0d,-0.5d,0.0d]}}"),
        )
        .await?;
        lab.steps("flight", 10).await?;
        row(lab, "position after", "data get entity Alpha Pos")?;
        row(lab, "health after", "data get entity Alpha Health")?;
        row(
            lab,
            "pearl left",
            "execute if entity @e[type=minecraft:ender_pearl]",
        )?;
    }
    Ok(())
}

/// Shears on the shearable head item of a wandering trader, a villager and, as the positive
/// control, a zombie: Paper 26.3 refuses the villager only; the official 26.4 server
/// refuses the trader too.
async fn shear_trader_equipment(lab: &mut Lab<'_>) -> Result<()> {
    for kind in ["wandering_trader", "villager", "zombie"] {
        fresh(lab, &format!("shearing a {kind}'s equipment")).await?;
        lab.cmds(&["item replace entity Alpha weapon.mainhand with minecraft:shears"])
            .await?;
        let t = lab
            .summon(
                "t",
                kind,
                [0.5, -60.0, 2.5],
                "{Tags:[\"t\"],NoAI:1b,Silent:1b,equipment:{head:{id:\"minecraft:stick\",count:1,\
             components:{\"minecraft:equippable\":{slot:\"head\",can_be_sheared:1b}}}}}",
            )
            .await?;
        lab.steps("settle", 2).await?;
        lab.interact("shear", &t).await?;
        lab.steps("after", 3).await?;
        row(
            lab,
            "head item left",
            "execute if entity @e[tag=t,nbt={equipment:{head:{id:\"minecraft:stick\"}}}]",
        )?;
    }
    Ok(())
}
