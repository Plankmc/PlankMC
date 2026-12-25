//! M11d SD: the hatching blocks, hives, buckets, golems, snow and mooshrooms against a
//! throwaway Paper 26.3 (M11d plan section 4.3).
//!
//! The scenarios share the lab of [`crate::differential_mobs`]: each one is a script run on
//! Paper and, beside it, on an in-process Plank, producing the same kind of text (what Alpha
//! received, normalised), and the texts must be equal. Anything a random decides is masked.
//!
//! * [`hatching`]: turtle eggs (random ticks at night, chance 1), then a sniffer egg, frogspawn
//!   and a waterlogged dried ghast on their scheduled ticks.
//! * [`hive_harvest`]: shears and a bottle on a full beehive.
//! * [`mob_buckets`]: an axolotl into its bucket and back into water.
//! * [`golem_build`]: the iron, snow and copper golem patterns.
//! * [`snow_trail`]: a snow golem leaves snow wherever it walks.
//! * [`frog_magma_cube_loot`]: a frog's kill of a magma cube drops the variant froglight only
//!   with mob drops on.
//! * [`mooshroom`]: shearing and the bowl.
//! * [`loot_interactions`]: the items that carving, harvesting, tilling, shearing and a charged
//!   creeper's kill give, counted in Alpha's inventory.
//! * [`loot_sources`]: `/loot` with and without a source entity, an inline predicate, 26.4's
//!   param set check, and the death roll with the killer's luck.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_animals::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear scripts.
#![allow(
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]

use anyhow::Result;
use plank_testkit::comparison_rules::sound_shape;
use plank_testkit::tick_cases::{chunks_of, saved_tick_entries};
use plank_types::BlockPos;

use crate::differential_mobs::{
    ALPHA, Lab, Style, differential, differential_with, mask, setup, without_pickup,
};

/// A spawn reduced to its kind (the position, yaw and motion are drawn).
fn spawn_shape(l: &str) -> Option<String> {
    let rest = l.strip_prefix("add_entity ")?;
    let kind = rest.split(' ').nth(1)?;
    Some(format!("add_entity {kind}"))
}

// =============================================================================================
// Hatching
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn hatching() {
    // Random ticks on for the turtle egg, in the night window where the timeline raises its
    // hatch chance to 1 (around 21500 ticks).
    differential_with(
        &setup().with_random_tick_speed(4096),
        "animals_hatching",
        |lab| Box::pin(hatching_body(lab)),
    );
}

async fn hatching_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    lab.cmds(&[
        "gamemode creative Alpha",
        "tp Alpha 0.5 -60 0.5 0 0",
        "time set 21500",
        "difficulty normal",
        "gamerule advance_time false",
        // Sand under the egg, the egg at its last stage with two eggs.
        "setblock 4 -61 2 minecraft:sand",
        "setblock 4 -60 2 minecraft:turtle_egg[hatch=2,eggs=2]",
    ])
    .await?;
    let from = lab.s.records().len();
    // Random ticks select the egg by chance: step until a turtle spawned, not a fixed count.
    let mut hatched = false;
    for step in 1..=100 {
        lab.steps(&format!("turtle {step}"), 1).await?;
        let record = lab.s.records().len() - 1;
        let lines = lab.record_lines(record, Style::QUIET);
        if lines
            .iter()
            .any(|line| line.starts_with("add_entity ") && line.split(' ').nth(2) == Some("turtle"))
        {
            hatched = true;
            break;
        }
    }
    anyhow::ensure!(hatched, "the turtle eggs did not hatch in 100 ticks");
    lab.cmd("gamerule random_tick_speed 0").await?;
    lab.cmd("kill @e[type=minecraft:turtle]").await?;
    // The window below is a set of lines: the number of turtles is counted before it.
    let turtles = (from..lab.s.records().len())
        .flat_map(|record| lab.record_lines(record, Style::QUIET))
        .filter(|line| line.starts_with("add_entity ") && line.split(' ').nth(2) == Some("turtle"))
        .count();
    lab.window("turtle eggs hatch at night", from, Style::QUIET, &|l| {
        if l.starts_with("block_update") || l.starts_with("section_update") {
            return l.contains("turtle").then(|| l.to_owned());
        }
        if l.starts_with("level_event") {
            return Some(l.to_owned());
        }
        sound_shape(l)
            .filter(|s| s.contains("turtle"))
            .or_else(|| spawn_shape(l))
    });

    lab.out.push(format!("## turtles hatched: {turtles}"));

    // The scheduled hatchers: a sniffer egg on dirt, frogspawn on water and a waterlogged
    // dried ghast at full hydration. Their delays are drawn from the level random, so the
    // saved block ticks are compared by block, position and priority (the delay only as
    // "positive"); the hatch bodies themselves are unit tests of `growth/eggs.rs`, a
    // 12000-tick differential running minutes per server.
    lab.cmds(&[
        "setblock 6 -61 2 minecraft:dirt",
        "setblock 6 -60 2 minecraft:sniffer_egg[hatch=2]",
        "setblock 8 -61 2 minecraft:water",
        "setblock 8 -60 2 minecraft:frogspawn",
        "setblock 10 -60 2 minecraft:dried_ghast[hydration=3,waterlogged=true]",
        "gamerule random_tick_speed 4096",
    ])
    .await?;
    let positions = [
        BlockPos::new(6, -60, 2),
        BlockPos::new(8, -60, 2),
        BlockPos::new(10, -60, 2),
    ];
    // The sniffer egg and frogspawn schedule on placement; the waterlogged dried ghast needs a
    // random tick. Step until all three scheduled ticks are saved instead of a fixed count.
    let mut rows = Vec::new();
    for step in 1..=60 {
        lab.steps(&format!("schedule {step}"), 1).await?;
        let records = lab.s.saved(&chunks_of(&positions)).await?;
        rows = saved_tick_entries(&records, "block_ticks")
            .iter()
            .filter(|t| positions.contains(&t.pos))
            .map(|t| {
                format!(
                    "{} {:?} priority {} delay positive {}",
                    t.id,
                    t.pos,
                    t.priority,
                    t.delay > 0
                )
            })
            .collect();
        if rows.len() == positions.len() {
            break;
        }
    }
    anyhow::ensure!(
        rows.len() == positions.len(),
        "saved {} of {} hatch ticks within 60 ticks",
        rows.len(),
        positions.len()
    );
    lab.cmd("gamerule random_tick_speed 0").await?;
    rows.sort();
    lab.out
        .push("## scheduled hatch ticks (delay masked)".to_owned());
    lab.out.extend(rows);
    Ok(())
}

// =============================================================================================
// Hive
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn hive_harvest() {
    differential("animals_hive_harvest", |lab| Box::pin(hive_body(lab)));
}

async fn hive_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    lab.cmds(&[
        "gamemode creative Alpha",
        "tp Alpha 0.5 -60 0.5 0 0",
        "time set 21500",
        "difficulty normal",
    ])
    .await?;
    // Shears on a full hive: honeycomb and an empty hive.
    lab.cmds(&[
        "setblock 3 -60 2 minecraft:beehive[honey_level=5]",
        "give Alpha minecraft:shears 1",
    ])
    .await?;
    lab.steps("settle", 2).await?;
    let from = lab.s.records().len();
    lab.s
        .use_on_step_handled("shear", ALPHA, BlockPos::new(3, -60, 2), 1)
        .await?;
    lab.steps("after", 3).await?;
    lab.window("shears on a full hive", from, Style::QUIET, &|l| {
        let l = &without_pickup(l)?;
        if l.starts_with("add_entity ") {
            return spawn_shape(l);
        }
        sound_shape(l).or_else(|| Some(pin_animal_line(l)))
    });
    lab.require_lines(from, "the shears emptying the hive", |l| {
        l.starts_with("block_update")
    })?;

    // A glass bottle on another full hive: a honey bottle.
    lab.cmds(&[
        "setblock 5 -60 2 minecraft:beehive[honey_level=5]",
        "give Alpha minecraft:glass_bottle 1",
    ])
    .await?;
    lab.steps("settle", 2).await?;
    let from = lab.s.records().len();
    lab.s
        .use_on_step_handled("bottle", ALPHA, BlockPos::new(5, -60, 2), 1)
        .await?;
    lab.steps("after", 3).await?;
    lab.window("a bottle on a full hive", from, Style::QUIET, &|l| {
        let l = &without_pickup(l)?;
        if l.starts_with("add_entity ") {
            return spawn_shape(l);
        }
        sound_shape(l).or_else(|| Some(pin_animal_line(l)))
    });
    lab.require_lines(from, "the bottle emptying the hive", |l| {
        l.starts_with("block_update")
    })?;

    // Two bottles in hand: the filled bottle goes into the inventory and only the
    // remaining bottle stays in the hand (no item entity while there is room).
    lab.cmds(&[
        "setblock 5 -60 2 minecraft:beehive[honey_level=5]",
        "item replace entity Alpha hotbar.0 with minecraft:glass_bottle 2",
    ])
    .await?;
    lab.steps("settle", 2).await?;
    let from = lab.s.records().len();
    lab.s
        .use_on_step_handled("bottle2", ALPHA, BlockPos::new(5, -60, 2), 1)
        .await?;
    lab.steps("after", 3).await?;
    lab.window("stacked bottles on a full hive", from, Style::QUIET, &|l| {
        let l = &without_pickup(l)?;
        if l.starts_with("add_entity ") {
            return spawn_shape(l);
        }
        sound_shape(l).or_else(|| Some(pin_animal_line(l)))
    });
    lab.require_lines(from, "the stacked bottle emptying the hive", |l| {
        l.starts_with("block_update")
    })?;
    Ok(())
}

// =============================================================================================
// Mob buckets
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn mob_buckets() {
    differential("animals_mob_buckets", |lab| Box::pin(bucket_body(lab)));
}

async fn bucket_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    lab.cmds(&[
        "gamemode creative Alpha",
        "tp Alpha 4.5 -60 4.5 0 0",
        "time set 18000",
        "difficulty normal",
        "fill 2 -61 2 7 -60 7 minecraft:water",
    ])
    .await?;
    lab.steps("pool", 3).await?;
    let axolotl = lab
        .summon(
            "axolotl",
            "axolotl",
            [4.5, -60.0, 4.5],
            "{Tags:[\"m\"],PersistenceRequired:1b,NoAI:1b,Silent:1b,Variant:3,Age:-24000}",
        )
        .await?;
    lab.cmd("give Alpha minecraft:bucket 1").await?;
    lab.steps("settle", 3).await?;
    let from = lab.s.records().len();
    // The bucket on the mob: the mob leaves and the bucket item is filled.
    lab.interact("bucket the axolotl", &axolotl).await?;
    lab.steps("after", 3).await?;
    lab.window("an axolotl bucketed", from, Style::QUIET, &|l| {
        if l.starts_with("add_entity ") {
            return spawn_shape(l);
        }
        Some(l.to_owned())
    });
    // Pouring it back: a new axolotl with the bucket's data.
    let from = lab.s.records().len();
    lab.s
        .use_on_step_handled("pour", ALPHA, BlockPos::new(3, -61, 3), 1)
        .await?;
    lab.steps("after", 3).await?;
    lab.window("the bucket poured back", from, Style::QUIET, &|l| {
        if l.starts_with("add_entity ") {
            return Some(mask(&mask(l, " at (", ")"), " data ", " data "));
        }
        Some(l.to_owned())
    });
    Ok(())
}

// =============================================================================================
// Golem building
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn golem_build() {
    differential("animals_golem_build", |lab| Box::pin(golem_body(lab)));
}

async fn golem_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    lab.cmds(&[
        "gamemode creative Alpha",
        "tp Alpha 0.5 -60 0.5 0 0",
        "time set 21500",
        "difficulty normal",
    ])
    .await?;
    lab.steps("settle", 2).await?;

    // Iron: the T of four iron blocks, the pumpkin placed last, by the player: a pumpkin set
    // by `/setblock` never checks the golem pattern (its `setPlacedBy` does).
    let from = lab.s.records().len();
    lab.cmds(&[
        "setblock 3 -59 2 minecraft:iron_block",
        "setblock 4 -59 2 minecraft:iron_block",
        "setblock 5 -59 2 minecraft:iron_block",
        "setblock 4 -60 2 minecraft:iron_block",
        "tp Alpha 5.5 -60 2.5 0 0",
        "item replace entity Alpha weapon.mainhand with minecraft:carved_pumpkin",
    ])
    .await?;
    lab.s
        .use_on_step_handled("pumpkin", ALPHA, BlockPos::new(4, -59, 2), 1)
        .await?;
    lab.steps("iron after", 3).await?;
    lab.window("an iron golem built", from, Style::QUIET, &|l| {
        let l = &without_pickup(l)?;
        if l.starts_with("add_entity ") {
            return spawn_shape(l);
        }
        sound_shape(l).or_else(|| Some(pin_animal_line(l)))
    });
    lab.require_lines(from, "the iron golem spawning", |l| {
        l.starts_with("add_entity") && l.contains("iron_golem")
    })?;
    lab.cmd("kill @e[type=minecraft:iron_golem]").await?;
    lab.steps("clear", 22).await?;

    // Snow: a pumpkin over two snow blocks.
    let from = lab.s.records().len();
    lab.cmds(&[
        "setblock 8 -60 2 minecraft:snow_block",
        "setblock 8 -59 2 minecraft:snow_block",
        "tp Alpha 9.5 -60 2.5 0 0",
        "item replace entity Alpha weapon.mainhand with minecraft:carved_pumpkin",
    ])
    .await?;
    lab.s
        .use_on_step_handled("pumpkin", ALPHA, BlockPos::new(8, -59, 2), 1)
        .await?;
    lab.steps("snow after", 3).await?;
    lab.window("a snow golem built", from, Style::QUIET, &|l| {
        let l = &without_pickup(l)?;
        if l.starts_with("add_entity ") {
            return spawn_shape(l);
        }
        sound_shape(l).or_else(|| Some(pin_animal_line(l)))
    });
    lab.require_lines(from, "the snow golem spawning", |l| {
        l.starts_with("add_entity") && l.contains("snow_golem")
    })?;
    lab.cmd("kill @e[type=minecraft:snow_golem]").await?;
    lab.steps("clear", 22).await?;

    // Copper: a pumpkin over a copper block; the block becomes a chest.
    let from = lab.s.records().len();
    lab.cmds(&[
        "setblock 12 -60 2 minecraft:copper_block",
        "tp Alpha 13.5 -60 2.5 0 0",
        "item replace entity Alpha weapon.mainhand with minecraft:carved_pumpkin",
    ])
    .await?;
    lab.s
        .use_on_step_handled("pumpkin", ALPHA, BlockPos::new(12, -60, 2), 1)
        .await?;
    lab.steps("copper after", 8).await?;
    lab.window("a copper golem built", from, Style::QUIET, &|l| {
        let l = &without_pickup(l)?;
        if l.starts_with("add_entity ") {
            return spawn_shape(l);
        }
        sound_shape(l).or_else(|| Some(pin_animal_line(l)))
    });
    lab.require_lines(from, "the copper golem spawning", |l| {
        l.starts_with("add_entity") && l.contains("copper_golem")
    })?;
    Ok(())
}

// =============================================================================================
// Snow trail
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn snow_trail() {
    // A snowy biome: a golem only leaves snow where the biome is cold enough for it.
    differential_with(
        &setup().with_biome("snowy_plains"),
        "animals_snow_trail",
        |lab| Box::pin(snow_body(lab)),
    );
}

async fn snow_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    lab.cmds(&[
        "gamemode creative Alpha",
        "tp Alpha 0.5 -60 0.5 0 0",
        "time set 21500",
        "difficulty normal",
    ])
    .await?;
    lab.summon(
        "golem",
        "snow_golem",
        [4.5, -60.0, 4.5],
        "{Tags:[\"m\"],PersistenceRequired:1b}",
    )
    .await?;
    // A snow golem only leaves its trail when mob griefing is on (the lab turns it off).
    let rule = lab.cmd("gamerule mob_griefing true").await?;
    lab.out.push(format!("mob_griefing: {rule}"));
    let from = lab.s.records().len();
    // The golem walks at random: step until a snow layer appears, so the compared row is not
    // `false` on both sides.
    let mut snow = false;
    for step in 1..=10 {
        lab.s.run_ticks(&format!("walk {step}"), 100).await?;
        snow = (from..lab.s.records().len())
            .flat_map(|index| lab.record_lines(index, Style::QUIET))
            // A tick's four layers land in one section packet, not four block updates.
            .any(|l| {
                (l.starts_with("block_update") || l.starts_with("section_update"))
                    && l.contains("snow")
            });
        if snow {
            break;
        }
    }
    lab.cmd("gamerule mob_griefing false").await?;
    let states = lab.s.saved_states(&[BlockPos::new(4, -60, 4)]).await?;
    for (pos, state) in states {
        lab.out
            .push(format!("saved under the golem {pos:?} {state}"));
    }
    anyhow::ensure!(
        snow,
        "the snow golem left no snow layer in 1000 ticks ({rule})"
    );
    lab.out.push(format!("snow appeared {snow}"));
    Ok(())
}

// =============================================================================================
// Frog and magma cube
// =============================================================================================

/// A frog's kill of a magma cube drops the variant froglight as death loot: none with
/// `doMobLoot` off, the matching color for each frog variant with it on. The cube is hurt by
/// the frog through `/damage ... by`, so the loot condition's source entity is the frog.
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn frog_magma_cube_loot() {
    differential("animals_frog_magma_cube", |lab| Box::pin(frog_body(lab)));
}

async fn frog_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&[
        "gamemode creative Alpha",
        "tp Alpha 0.5 -60 10.5 0 0",
        "difficulty normal",
    ])
    .await?;
    let cases = [
        (false, "temperate"),
        (true, "temperate"),
        (true, "cold"),
        (true, "warm"),
    ];
    for (index, (drops, variant)) in cases.into_iter().enumerate() {
        let rule = lab.cmd(&format!("gamerule mob_drops {drops}")).await?;
        lab.out.push(format!("{index} mob_drops {drops}: {rule}"));
        lab.summon(
            &format!("cube{index}"),
            "magma_cube",
            [3.5, -60.0, 0.5],
            &format!("{{Tags:[\"m\",\"c{index}\"],Size:0,NoAI:1b,PersistenceRequired:1b}}"),
        )
        .await?;
        lab.summon(
            &format!("frog{index}"),
            "frog",
            [2.5, -60.0, 0.5],
            &format!(
                "{{Tags:[\"m\",\"f{index}\"],NoAI:1b,PersistenceRequired:1b,variant:\"minecraft:{variant}\"}}"
            ),
        )
        .await?;
        let reply = lab
            .cmd(&format!(
                "damage @e[tag=c{index},limit=1] 100 minecraft:player_attack by @e[tag=f{index},limit=1]"
            ))
            .await?;
        lab.out.push(format!("{index} damage: {reply}"));
        lab.steps(&format!("settle {index}"), 10).await?;
        let item = lab
            .cmd("data get entity @e[type=minecraft:item,limit=1] Item")
            .await?;
        if drops {
            anyhow::ensure!(
                item.contains("froglight"),
                "{variant}: the kill dropped no froglight ({item}; damage {reply})"
            );
        } else {
            anyhow::ensure!(
                !item.contains("froglight"),
                "mob drops off but a froglight dropped ({item}; damage {reply})"
            );
        }
        lab.out.push(format!("{index} item: {item}"));
        lab.cmds(&["kill @e[tag=m]", "kill @e[type=minecraft:item]"])
            .await?;
        // The death animation keeps a killed mob in the level for 20 ticks.
        lab.steps(&format!("clear {index}"), 25).await?;
    }
    Ok(())
}

// =============================================================================================
// Mooshroom
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn mooshroom() {
    differential("animals_mooshroom", |lab| Box::pin(mooshroom_body(lab)));
}

async fn mooshroom_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    lab.cmds(&[
        "gamemode creative Alpha",
        "tp Alpha 2.5 -60 0.5 0 0",
        "time set 18000",
        "difficulty normal",
    ])
    .await?;
    let mooshroom = lab
        .summon(
            "mooshroom",
            "mooshroom",
            [2.5, -60.0, 2.5],
            "{Tags:[\"m\"],PersistenceRequired:1b,NoAI:1b,Silent:1b}",
        )
        .await?;
    lab.cmd("give Alpha minecraft:shears 1").await?;
    lab.steps("settle", 2).await?;
    let from = lab.s.records().len();
    lab.interact("shear", &mooshroom).await?;
    lab.steps("after", 5).await?;
    lab.window("a mooshroom sheared", from, Style::QUIET, &|l| {
        let l = &without_pickup(l)?;
        if l.starts_with("add_entity ") {
            return spawn_shape(l);
        }
        sound_shape(l).or_else(|| Some(pin_animal_line(l)))
    });
    lab.cmd("kill @e[tag=m]").await?;
    lab.steps("clear", 22).await?;

    // A bowl on a mooshroom gives mushroom stew.
    let mooshroom = lab
        .summon(
            "mooshroom",
            "mooshroom",
            [2.5, -60.0, 2.5],
            "{Tags:[\"m\"],PersistenceRequired:1b,NoAI:1b,Silent:1b}",
        )
        .await?;
    // The shears are still in hand, and in creative the stew would not take the bowl's place.
    lab.cmds(&["gamemode survival Alpha", "clear Alpha"])
        .await?;
    lab.cmd("give Alpha minecraft:bowl 1").await?;
    lab.steps("settle", 2).await?;
    let from = lab.s.records().len();
    lab.interact("stew", &mooshroom).await?;
    lab.steps("after", 3).await?;
    lab.window("a bowl on a mooshroom", from, Style::QUIET, &|l| {
        let l = &without_pickup(l)?;
        if l.starts_with("add_entity ") {
            return spawn_shape(l);
        }
        sound_shape(l).or_else(|| Some(pin_animal_line(l)))
    });
    holding(lab, "stew", Some("mushroom_stew")).await?;
    Ok(())
}

/// Alpha's main-hand stack as its client sees it (`<item> x<count>`): the hand
/// after an interaction, read from the traced menus.
fn hand_row(lab: &mut Lab<'_>) -> Result<String> {
    let stack = lab.s.session(ALPHA)?.menu_view()?.slot(0, 36);
    Ok(format!("{} x{}", stack.item().name(), stack.count()))
}

/// Milking in survival: a goat's bucket fills with milk, and so does a mooshroom's
/// (whose bowl already gives stew in [`mooshroom`]).
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn milking() {
    differential("animals_milking", |lab| Box::pin(milking_body(lab)));
}

/// The same lanes on the official 26.4 server.
#[test]
#[ignore = "Docker: a throwaway Paper 26.4 beside an in-process Plank"]
fn milking_26_4() {
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    let mut tick_setup = setup();
    tick_setup.version = plank_data::GameVersion::V26_4;
    differential_with(&tick_setup, "animals_milking_26_4", |lab| {
        Box::pin(milking_body(lab))
    });
}

async fn milking_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    lab.cmds(&[
        "gamemode survival Alpha",
        "tp Alpha 2.5 -60 0.5 0 0",
        "time set 18000",
        "difficulty normal",
    ])
    .await?;
    let goat = lab
        .summon(
            "goat",
            "goat",
            [2.5, -60.0, 2.5],
            "{Tags:[\"g\"],PersistenceRequired:1b,NoAI:1b,Silent:1b}",
        )
        .await?;
    lab.cmd("give Alpha minecraft:bucket 1").await?;
    lab.steps("settle", 2).await?;
    lab.interact("milk goat", &goat).await?;
    lab.steps("after", 3).await?;
    {
        let row = hand_row(lab)?;
        lab.out.push(format!("goat hand {row}"));
    }
    lab.cmd("kill @e[tag=g]").await?;
    lab.cmd("clear Alpha").await?;
    lab.steps("clear", 22).await?;

    let mooshroom = lab
        .summon(
            "mooshroom",
            "mooshroom",
            [2.5, -60.0, 2.5],
            "{Tags:[\"m\"],PersistenceRequired:1b,NoAI:1b,Silent:1b}",
        )
        .await?;
    lab.cmd("give Alpha minecraft:bucket 1").await?;
    lab.steps("settle", 2).await?;
    lab.interact("milk mooshroom", &mooshroom).await?;
    lab.steps("after", 3).await?;
    {
        let row = hand_row(lab)?;
        lab.out.push(format!("mooshroom hand {row}"));
    }
    Ok(())
}

/// Replaces every `#<digits>` entity id (an entity that never spawned in view) with `#<e>`:
/// the raw ids depend on how many entities each server allocated before.
fn hash_ids(l: &str) -> String {
    let mut out = String::new();
    let mut rest = l;
    while let Some(i) = rest.find('#') {
        out.push_str(&rest[..=i]);
        let digits: String = rest[i + 1..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        if digits.is_empty() {
            rest = &rest[i + 1..];
            continue;
        }
        out.push_str("<e>");
        rest = &rest[i + 1 + digits.len()..];
    }
    out.push_str(rest);
    out
}

/// Entity labels and raw entity ids normalised (spawn order and id allocation differ per
/// server); everything else is compared as it arrives.
fn pin_animal_line(l: &str) -> String {
    hash_ids(&crate::differential_mobs::norm_labels(l, "<none>"))
}

// =============================================================================================
// Loot
// =============================================================================================

/// Brings every loose item to Alpha, writes how many of each of `ids` Alpha then holds and
/// empties the inventory.
async fn collect(lab: &mut Lab<'_>, label: &str, ids: &[&str]) -> Result<()> {
    lab.steps(&format!("{label} drops"), 3).await?;
    lab.cmd("tp @e[type=minecraft:item] Alpha").await?;
    lab.steps(&format!("{label} pickup"), 15).await?;
    for id in ids {
        let answer = lab.cmd(&format!("clear Alpha minecraft:{id} 0")).await?;
        lab.out.push(format!("{label} {id}: {answer}"));
    }
    lab.cmds(&["clear Alpha", "kill @e[type=minecraft:item]"])
        .await
}

/// Asserts what Alpha's selected slot holds before a click, on whichever server runs: a
/// stray item in it must not read as lost drops. `None` for an empty hand.
async fn holding(lab: &mut Lab<'_>, label: &str, item: Option<&str>) -> Result<()> {
    let answer = lab.cmd("data get entity Alpha SelectedItem").await?;
    anyhow::ensure!(
        answers_holding(&answer, item),
        "{label}: expected {item:?} in hand, got: {answer}"
    );
    Ok(())
}

/// Whether the answer to `data get entity Alpha SelectedItem` says that `item` is held. An
/// empty hand has no such tag: a command that failed for another reason says nothing of it.
fn answers_holding(answer: &str, item: Option<&str>) -> bool {
    match item {
        Some(item) => answer.contains(&format!("\"minecraft:{item}\"")),
        None => answer.contains("Found no elements matching SelectedItem"),
    }
}

#[test]
fn a_failed_command_is_not_an_empty_hand() {
    assert!(answers_holding(
        "Found no elements matching SelectedItem",
        None
    ));
    assert!(!answers_holding("No entity was found", None));
    assert!(!answers_holding("", None));
}

/// Summons a still mob of `kind` tagged `tag` with the further `nbt` beside Alpha.
async fn still(lab: &mut Lab<'_>, label: &str, kind: &str, nbt: &str) -> Result<String> {
    lab.summon(
        label,
        kind,
        [2.5, -60.0, 2.5],
        &format!("{{Tags:[\"m\"],PersistenceRequired:1b,NoAI:1b,Silent:1b{nbt}}}"),
    )
    .await
}

async fn loot_preamble(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    lab.cmds(&[
        "gamemode survival Alpha",
        "tp Alpha 0.5 -60 0.5 0 0",
        "time set 18000",
        "difficulty normal",
        "gamerule advance_time false",
        "gamerule spawn_mobs false",
    ])
    .await
}

fn run_both_loot(test: &str, body: crate::differential_mobs::Body) {
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    let mut tick_setup = setup();
    tick_setup.version = plank_data::GameVersion::V26_4;
    differential_with(&tick_setup, test, body);
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn loot_interactions() {
    differential("animals_loot_interactions", |lab| {
        Box::pin(loot_interactions_body(lab))
    });
}

#[test]
#[ignore = "Docker: a throwaway Paper 26.4 beside an in-process Plank"]
fn loot_interactions_26_4() {
    run_both_loot("animals_loot_interactions_26_4", |lab| {
        Box::pin(loot_interactions_body(lab))
    });
}

async fn loot_interactions_body(lab: &mut Lab<'_>) -> Result<()> {
    loot_preamble(lab).await?;
    let at = BlockPos::new(2, -60, 2);
    // A pumpkin carved with shears.
    lab.cmds(&[
        "setblock 2 -60 2 minecraft:pumpkin",
        "give Alpha minecraft:shears",
    ])
    .await?;
    holding(lab, "carve", Some("shears")).await?;
    lab.s.use_on_step_handled("carve", ALPHA, at, 1).await?;
    collect(lab, "carve", &["pumpkin_seeds"]).await?;
    // Sweet berries, several times over: one or two from the table's sequence each time.
    lab.cmd("setblock 2 -61 2 minecraft:grass_block").await?;
    for round in 0..6 {
        lab.cmd("setblock 2 -60 2 minecraft:sweet_berry_bush[age=3]")
            .await?;
        holding(lab, &format!("berries {round}"), None).await?;
        lab.s
            .use_on_step_handled(&format!("berries {round}"), ALPHA, at, 1)
            .await?;
        collect(lab, &format!("berries {round}"), &["sweet_berries"]).await?;
    }
    // Glow berries.
    lab.cmds(&[
        "setblock 2 -58 2 minecraft:stone",
        "setblock 2 -59 2 minecraft:cave_vines[berries=true]",
    ])
    .await?;
    holding(lab, "glow berries", None).await?;
    lab.s
        .use_on_step_handled("glow berries", ALPHA, BlockPos::new(2, -59, 2), 2)
        .await?;
    collect(lab, "glow berries", &["glow_berries"]).await?;
    lab.cmds(&[
        "setblock 2 -59 2 minecraft:air",
        "setblock 2 -58 2 minecraft:air",
    ])
    .await?;
    // Honeycomb.
    lab.cmds(&[
        "setblock 2 -60 2 minecraft:beehive[honey_level=5]",
        "give Alpha minecraft:shears",
    ])
    .await?;
    holding(lab, "hive", Some("shears")).await?;
    lab.s.use_on_step_handled("hive", ALPHA, at, 1).await?;
    collect(lab, "hive", &["honeycomb"]).await?;
    lab.cmd("kill @e[type=minecraft:bee]").await?;
    // Hanging roots, and none with block drops off.
    for (label, rule) in [("till", "true"), ("till without drops", "false")] {
        lab.cmds(&[
            &format!("gamerule block_drops {rule}"),
            "setblock 2 -60 2 minecraft:rooted_dirt",
            "give Alpha minecraft:iron_hoe",
        ])
        .await?;
        holding(lab, label, Some("iron_hoe")).await?;
        lab.s.use_on_step_handled(label, ALPHA, at, 1).await?;
        collect(lab, label, &["hanging_roots"]).await?;
    }
    lab.cmds(&[
        "gamerule block_drops true",
        "setblock 2 -60 2 minecraft:air",
    ])
    .await?;
    // Sheared animals, the counted ones several times over.
    let shorn: [(&str, &str, &str, &[&str]); 9] = [
        ("white 1", "sheep", "", &["white_wool"]),
        ("white 2", "sheep", "", &["white_wool"]),
        ("red", "sheep", ",Color:14b", &["red_wool"]),
        ("black", "sheep", ",Color:15b", &["black_wool"]),
        ("mooshroom", "mooshroom", "", &["red_mushroom"]),
        (
            "brown mooshroom",
            "mooshroom",
            ",Type:\"brown\"",
            &["brown_mushroom"],
        ),
        ("snow golem", "snow_golem", "", &["carved_pumpkin"]),
        (
            "bogged 1",
            "bogged",
            "",
            &["brown_mushroom", "red_mushroom"],
        ),
        (
            "bogged 2",
            "bogged",
            "",
            &["brown_mushroom", "red_mushroom"],
        ),
    ];
    for (label, kind, nbt, ids) in shorn {
        let mob = still(lab, label, kind, nbt).await?;
        // The last animal's death loot may be in the hand: empty it, so that the shears
        // land in the selected slot.
        lab.cmds(&["clear Alpha", "give Alpha minecraft:shears"])
            .await?;
        lab.steps(&format!("{label} settle"), 2).await?;
        holding(lab, label, Some("shears")).await?;
        lab.interact(label, &mob).await?;
        collect(lab, label, ids).await?;
        lab.cmd("kill @e[tag=m]").await?;
        lab.cmd("kill @e[type=minecraft:cow]").await?;
        lab.steps(&format!("{label} clear"), 22).await?;
        lab.cmd("kill @e[type=minecraft:item]").await?;
    }
    // Sheared by a dispenser: the same tables, without a player.
    for (label, kind, ids) in [
        ("dispensed sheep", "sheep", ["white_wool"]),
        ("dispensed mooshroom", "mooshroom", ["red_mushroom"]),
        ("dispensed golem", "snow_golem", ["carved_pumpkin"]),
    ] {
        still(lab, label, kind, "").await?;
        lab.cmd("setblock 3 -60 2 minecraft:dispenser[facing=west]{Items:[{Slot:0b,id:\"minecraft:shears\",count:1}]}")
            .await?;
        lab.steps(&format!("{label} settle"), 2).await?;
        lab.cmd("setblock 4 -60 2 minecraft:redstone_block").await?;
        lab.steps(&format!("{label} fire"), 6).await?;
        collect(lab, label, &ids).await?;
        let dispenser = lab
            .cmd("data get block 3 -60 2 Items[0].components")
            .await?;
        lab.out.push(format!("{label} shears: {dispenser}"));
        lab.cmds(&[
            "setblock 4 -60 2 minecraft:air",
            "setblock 3 -60 2 minecraft:air",
            "kill @e[tag=m]",
            "kill @e[type=minecraft:cow]",
        ])
        .await?;
        lab.steps(&format!("{label} clear"), 22).await?;
        lab.cmd("kill @e[type=minecraft:item]").await?;
    }
    // A charged creeper's kill gives the head, once.
    lab.cmd(
        "summon minecraft:creeper 4.5 -60 4.5 {Tags:[\"c\"],powered:1b,NoAI:1b,Silent:1b,PersistenceRequired:1b}",
    )
    .await?;
    for (label, victim) in [("first kill", "zombie"), ("second kill", "skeleton")] {
        still(lab, label, victim, "").await?;
        lab.cmd("damage @e[tag=m,limit=1] 100 minecraft:mob_attack by @e[tag=c,limit=1]")
            .await?;
        lab.steps(&format!("{label} death"), 22).await?;
        collect(lab, label, &["zombie_head", "skeleton_skull"]).await?;
    }
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn loot_sources() {
    differential("animals_loot_sources", |lab| {
        Box::pin(loot_sources_body(lab))
    });
}

#[test]
#[ignore = "Docker: a throwaway Paper 26.4 beside an in-process Plank"]
fn loot_sources_26_4() {
    run_both_loot("animals_loot_sources_26_4", |lab| {
        Box::pin(loot_sources_body(lab))
    });
}

async fn loot_sources_body(lab: &mut Lab<'_>) -> Result<()> {
    loot_preamble(lab).await?;
    still(lab, "chicken", "chicken", "").await?;
    lab.summon(
        "sheep",
        "sheep",
        [4.5, -60.0, 2.5],
        "{Tags:[\"s\"],PersistenceRequired:1b,NoAI:1b,Silent:1b,Color:14b}",
    )
    .await?;
    let inline = "{pools:[{rolls:1,entries:[{type:\"minecraft:item\",name:\"minecraft:stone\",condition:\"minecraft:tool/can_shear\"}]}]}";
    let rows: [(&str, String); 8] = [
        (
            "console egg",
            "loot spawn 0.5 -60 0.5 loot minecraft:gameplay/chicken_lay".to_owned(),
        ),
        (
            "chicken egg",
            "execute as @e[tag=m,limit=1] run loot spawn 0.5 -60 0.5 loot minecraft:gameplay/chicken_lay"
                .to_owned(),
        ),
        (
            "kill wool",
            "loot spawn 0.5 -60 0.5 kill @e[tag=s,limit=1]".to_owned(),
        ),
        (
            "shearing by the sheep",
            "execute as @e[tag=s,limit=1] run loot spawn 0.5 -60 0.5 loot minecraft:shearing/sheep"
                .to_owned(),
        ),
        (
            "predicate without shears",
            format!("loot spawn 0.5 -60 0.5 fish {inline} 0 -60 0 minecraft:stick"),
        ),
        (
            "predicate with shears",
            format!("loot spawn 0.5 -60 0.5 fish {inline} 0 -60 0 minecraft:shears"),
        ),
        (
            "block table as chest",
            "loot spawn 0.5 -60 0.5 loot minecraft:blocks/coal_ore".to_owned(),
        ),
        (
            "stone as chest",
            "loot spawn 0.5 -60 0.5 loot minecraft:blocks/stone".to_owned(),
        ),
    ];
    for (label, command) in rows {
        let answer = lab.cmd(&command).await?;
        lab.out.push(format!("{label}: {answer}"));
        lab.cmd("kill @e[type=minecraft:item]").await?;
    }
    lab.cmd("kill @e[tag=m]").await?;
    lab.cmd("kill @e[tag=s]").await?;
    lab.steps("clear", 22).await?;
    lab.cmd("kill @e[type=minecraft:item]").await?;
    // The death roll with the killer's luck, from fixed table seeds.
    lab.cmd("attribute Alpha minecraft:luck base set 5").await?;
    for seed in [1_000_003_000_007_i64, 2_000_006_000_014, 77_000_000_077] {
        for round in 0..3 {
            let label = format!("lucky kill {seed} {round}");
            let nbt = format!(
                ",DeathLootTable:\"minecraft:gameplay/fishing\",DeathLootTableSeed:{}L",
                seed + round * 7_000_000_001
            );
            still(lab, &label, "zombie", &nbt).await?;
            lab.cmd("damage @e[tag=m,limit=1] 100 minecraft:player_attack by Alpha")
                .await?;
            lab.steps(&format!("{label} death"), 22).await?;
            collect(
                lab,
                &label,
                &[
                    "cod",
                    "salmon",
                    "tropical_fish",
                    "pufferfish",
                    "stick",
                    "string",
                    "bowl",
                    "leather_boots",
                ],
            )
            .await?;
        }
    }
    Ok(())
}

// =============================================================================================
// Golem chests, camel fences, trusting ocelots
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn golem_chest_stays_open() {
    differential("animals_golem_chest", |lab| Box::pin(golem_chest_body(lab)));
}

#[test]
#[ignore = "Docker: a throwaway Paper 26.4 beside an in-process Plank"]
fn golem_chest_stays_open_26_4() {
    run_both_loot("animals_golem_chest_26_4", |lab| {
        Box::pin(golem_chest_body(lab))
    });
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn camel_over_fence() {
    differential("animals_camel_fence", |lab| Box::pin(camel_fence_body(lab)));
}

#[test]
#[ignore = "Docker: a throwaway Paper 26.4 beside an in-process Plank"]
fn camel_over_fence_26_4() {
    run_both_loot("animals_camel_fence_26_4", |lab| {
        Box::pin(camel_fence_body(lab))
    });
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn trusting_ocelot_tempted() {
    differential("animals_ocelot_tempt", |lab| {
        Box::pin(ocelot_tempt_body(lab))
    });
}

#[test]
#[ignore = "Docker: a throwaway Paper 26.4 beside an in-process Plank"]
fn trusting_ocelot_tempted_26_4() {
    run_both_loot("animals_ocelot_tempt_26_4", |lab| {
        Box::pin(ocelot_tempt_body(lab))
    });
}

/// Writes the answer of `execute if <condition>` and fails on either server unless it passed:
/// two equal failures would prove nothing.
async fn require(lab: &mut Lab<'_>, label: &str, condition: &str) -> Result<()> {
    let answer = lab.cmd(&format!("execute if {condition}")).await?;
    anyhow::ensure!(answer.contains("Test passed"), "{label}: {answer}");
    lab.out.push(format!("{label}: {answer}"));
    Ok(())
}

/// A copper golem carries an ingot to a double trapped chest: the signal of both halves holds
/// for as long as the golem has the chest open, past the first opener recheck, and the two
/// halves are one container, the right one first. The second golem is refused for the
/// cobblestone in the half it does not walk to.
async fn golem_chest_body(lab: &mut Lab<'_>) -> Result<()> {
    loot_preamble(lab).await?;
    lab.cmds(&[
        "tp Alpha 4.5 -60 9.5 180 0",
        "setblock 3 -60 4 minecraft:redstone_wire",
        "setblock 6 -60 4 minecraft:redstone_wire",
        // A pen beside the chest, so that the golem stays in reach while it rests.
        "setblock 4 -59 4 minecraft:glass",
        "setblock 5 -59 4 minecraft:glass",
        "fill 3 -60 3 3 -59 3 minecraft:glass",
        "fill 5 -60 3 5 -59 3 minecraft:glass",
        "fill 4 -60 2 4 -59 2 minecraft:glass",
    ])
    .await?;
    golem_visit(lab, "into an empty chest", "").await?;
    golem_visit(
        lab,
        "beside cobblestone",
        "{Items:[{Slot:0b,id:\"minecraft:cobblestone\",count:3}]}",
    )
    .await
}

/// One golem with an ingot visits the double chest whose right half holds `right`.
async fn golem_visit(lab: &mut Lab<'_>, visit: &str, right: &str) -> Result<()> {
    let right = format!("setblock 5 -60 4 minecraft:trapped_chest[facing=north,type=right]{right}");
    lab.cmds(&[
        "setblock 4 -60 4 minecraft:air",
        "setblock 5 -60 4 minecraft:air",
        &right,
        "setblock 4 -60 4 minecraft:trapped_chest[facing=north,type=left]",
    ])
    .await?;
    lab.steps(&format!("{visit} settle"), 2).await?;
    lab.summon(
        visit,
        "copper_golem",
        [4.5, -60.0, 3.4],
        "{Tags:[\"m\"],PersistenceRequired:1b,Silent:1b,\
         equipment:{mainhand:{id:\"minecraft:iron_ingot\",count:1}}}",
    )
    .await?;
    // A new golem rests 60 to 100 ticks, drawn at random, before it first looks for a chest.
    let open = "execute if block 3 -60 4 minecraft:redstone_wire[power=1]";
    for _ in 0..80 {
        if lab.cmd(open).await?.contains("Test passed") {
            break;
        }
        lab.steps(&format!("{visit} resting"), 2).await?;
    }
    lab.steps(&format!("{visit} opened"), 20).await?;
    for (half, x) in [("left", 3), ("right", 6)] {
        let wire = format!("block {x} -60 4 minecraft:redstone_wire[power=1]");
        require(lab, &format!("{visit} {half} open"), &wire).await?;
    }
    lab.steps(&format!("{visit} closed"), 70).await?;
    for (half, x) in [("left", 3), ("right", 6)] {
        let wire = format!("block {x} -60 4 minecraft:redstone_wire[power=0]");
        require(lab, &format!("{visit} {half} closed"), &wire).await?;
    }
    for query in [
        "data get block 4 -60 4 Items",
        "data get block 5 -60 4 Items",
        "data get entity @e[tag=m,limit=1] equipment",
        "execute if entity @e[tag=m,x=4,y=-60,z=3,dx=0,dy=0,dz=0]",
    ] {
        compare(lab, visit, query).await?;
    }
    lab.cmd("kill @e[tag=m]").await?;
    lab.steps(&format!("{visit} clear"), 22).await
}

/// Writes the answer of `query`, for the two servers to agree on.
async fn compare(lab: &mut Lab<'_>, label: &str, query: &str) -> Result<()> {
    let answer = lab.cmd(query).await?;
    lab.out.push(format!("{label} {query}: {answer}"));
    Ok(())
}

/// A camel tempted with cactus from behind a long fence line gets over it.
async fn camel_fence_body(lab: &mut Lab<'_>) -> Result<()> {
    loot_preamble(lab).await?;
    lab.cmds(&[
        "fill -30 -60 4 30 -60 4 minecraft:oak_fence",
        "tp Alpha 2.5 -60 10.5 180 0",
        "item replace entity Alpha weapon.mainhand with minecraft:cactus",
    ])
    .await?;
    lab.steps("settle", 2).await?;
    lab.summon(
        "camel",
        "camel",
        [2.5, -60.0, 1.5],
        "{Tags:[\"m\"],PersistenceRequired:1b,Silent:1b}",
    )
    .await?;
    lab.steps("walk", 300).await?;
    for side in ["z=-10,dz=12", "z=6,dz=8"] {
        let query = format!("execute if entity @e[tag=m,x=-30,y=-61,dx=60,dy=6,{side}]");
        compare(lab, "camel", &query).await?;
    }
    require(
        lab,
        "camel over the fence",
        "entity @e[tag=m,x=-30,y=-61,z=6,dx=60,dy=6,dz=8]",
    )
    .await
}

/// A trusting ocelot goes on following cod while its holder moves about beside it.
async fn ocelot_tempt_body(lab: &mut Lab<'_>) -> Result<()> {
    loot_preamble(lab).await?;
    lab.cmds(&[
        "tp Alpha 2.5 -60 0.5 0 0",
        "item replace entity Alpha weapon.mainhand with minecraft:cod",
    ])
    .await?;
    lab.steps("settle", 2).await?;
    lab.summon(
        "ocelot",
        "ocelot",
        [2.5, -60.0, 5.5],
        "{Tags:[\"m\"],PersistenceRequired:1b,Silent:1b,Trusting:1b}",
    )
    .await?;
    lab.steps("tempted", 10).await?;
    for x in [3, 2, 3, 2] {
        lab.cmd(&format!("tp Alpha {x}.5 -60 0.5")).await?;
        lab.steps("moved", 4).await?;
    }
    lab.cmd("tp Alpha 10.5 -60 0.5").await?;
    lab.steps("led away", 60).await?;
    for distance in ["..2", "..4", "..6"] {
        let query = format!("execute at @e[tag=m] if entity Alpha[distance={distance}]");
        compare(lab, "ocelot", &query).await?;
    }
    require(
        lab,
        "ocelot followed",
        "entity @e[tag=m,x=6,y=-61,z=-4,dx=8,dy=4,dz=9]",
    )
    .await
}
