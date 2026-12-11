//! M11d SD: pets against a throwaway Paper 26.3 (M11d plan section 4.3).
//!
//! The scenarios share the lab of [`crate::differential_mobs`]: each one is a script run on
//! Paper and, beside it, on an in-process Plank, producing the same kind of text (what Alpha
//! received, normalised), and the texts must be equal. Anything a random decides is masked.
//!
//! * [`summons`]: `/summon` of every pet kind, with NBT (no AI, values compared) and bare
//!   (`finalizeSpawn`: shapes only).
//! * [`pet_states`]: the tame/owner states: a sitting wolf stands and sits by an empty hand,
//!   its collar is dyed, food heals it, wolf armour equips; a cat sits; a parrot sits by an
//!   item; a tamed horse takes its armour.
//! * [`leash_fence`]: a lead on a wolf, then on a fence (the knot and the re-link).
//! * [`breeding_wolf`]: two owner-tagged wolves fed until a pup (variant masked).
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_pets::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear scripts.
#![allow(
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss
)]

use anyhow::{Result, ensure};
use plank_types::offline_uuid;

use crate::differential_mobs::{
    ALPHA, Lab, Style, clear_victims, differential, is_pickup, mask, shape_only, uuid_ints,
};

/// The pet kinds of the summon grid. The axolotl stands in a pool (it dries out on land).
const KINDS: [&str; 13] = [
    "wolf", "cat", "ocelot", "parrot", "fox", "rabbit", "horse", "donkey", "mule", "llama",
    "panda", "goat", "bee",
];

/// Where kind `i` of the grid stands (the axolotl's pool is at `z` 12.5).
fn cell(i: usize) -> [f64; 3] {
    [
        3.5 + 3.0 * (i % 8) as f64,
        -60.0,
        0.5 + 4.0 * (i / 8) as f64,
    ]
}

/// The owner tag of Alpha, as the tame data reads it (the vanilla UUID int array).
fn owner() -> String {
    uuid_ints(offline_uuid(ALPHA))
}

// =============================================================================================
// Summons
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn summons() {
    differential("pets_summons", |lab| Box::pin(summons_body(lab)));
}

async fn summons_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&[
        "gamemode creative Alpha",
        "tp Alpha 0.5 -60 0.5 0 0",
        "time set 18000",
        "difficulty normal",
    ])
    .await?;
    // A closed pool for the axolotl.
    lab.cmds(&[
        "fill 1 -60 10 19 -57 16 minecraft:glass",
        "fill 2 -60 11 18 -57 15 minecraft:water",
    ])
    .await?;
    lab.steps("pool", 5).await?;

    let nbt = "{Tags:[\"m\"],Rotation:[90f,0f],PersistenceRequired:1b,NoAI:1b,Silent:1b}";
    let from = lab.s.records().len();
    for (i, kind) in KINDS.iter().enumerate() {
        lab.summon(&format!("{kind} nbt"), kind, cell(i), nbt)
            .await?;
    }
    lab.summon(
        "axolotl nbt",
        "axolotl",
        [12.5, -59.0, 12.5],
        &format!("{nbt},Variant:3"),
    )
    .await?;
    lab.steps("nbt tick", 3).await?;
    lab.window("pet nbt summons (no AI)", from, Style::QUIET, &|l| {
        Some(l.replace(", 16=false", ""))
    });

    lab.cmd("kill @e[tag=m]").await?;
    lab.steps("clear", 22).await?;
    let from_bare = lab.s.records().len();
    for (i, kind) in KINDS.iter().enumerate() {
        lab.summon(&format!("{kind} bare"), kind, cell(i), "{}")
            .await?;
    }
    lab.summon("axolotl bare", "axolotl", [12.5, -59.0, 12.5], "{}")
        .await?;
    lab.steps("bare tick", 3).await?;
    lab.window(
        "pet bare summons (shape only)",
        from_bare,
        Style::SHAPE,
        &|l| shape_only(l),
    );
    Ok(())
}

// =============================================================================================
// Tame and owner states
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn pet_states() {
    differential("pets_states", |lab| Box::pin(states_body(lab)));
}

/// A tamed state tag: persistent, still, silent, owned by Alpha, sitting or not.
fn tamed(sitting: bool) -> String {
    format!(
        "{{Tags:[\"m\"],PersistenceRequired:1b,NoAI:1b,Silent:1b,Owner:{},Sitting:{}}}",
        owner(),
        if sitting { "1b" } else { "0b" }
    )
}

/// A line of an interaction: sounds lose their drawn pitch, spawns their drawn position.
fn pet_line(l: &str) -> Option<String> {
    if is_pickup(l) {
        return None;
    }
    if let Some(rest) = l.strip_prefix("sound ") {
        let (head, tail) = rest.split_once(" at ").unwrap_or((rest, ""));
        let volume = tail
            .split_once(" volume ")
            .map_or("", |(_, value)| value.split(' ').next().unwrap_or(""));
        return Some(format!("sound {head} volume {volume}"));
    }
    if l.starts_with("add_entity ") {
        return Some(mask(l, " at (", ") data"));
    }
    Some(l.to_owned())
}

async fn states_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&[
        "gamemode creative Alpha",
        "tp Alpha 0.5 -60 0.5 0 0",
        "time set 18000",
        "difficulty normal",
    ])
    .await?;

    // A sitting wolf stands on an empty-hand use, and sits on the next one.
    let wolf = lab
        .summon(
            "wolf",
            "wolf",
            [2.5, -60.0, 2.5],
            &format!(
                "{{Tags:[\"m\"],PersistenceRequired:1b,NoAI:1b,Silent:1b,Health:4.0f,Owner:{},Sitting:1b}}",
                owner()
            ),
        )
        .await?;
    lab.cmds(&["clear Alpha"]).await?;
    lab.steps("settle", 2).await?;
    let from = lab.s.records().len();
    lab.interact("stand", &wolf).await?;
    lab.steps("stand tick", 2).await?;
    lab.interact("sit", &wolf).await?;
    lab.steps("sit tick", 2).await?;
    // The collar: a dye changes the synched colour.
    lab.cmd("give Alpha minecraft:red_dye 1").await?;
    lab.interact("dye", &wolf).await?;
    lab.steps("dye tick", 2).await?;
    // Feeding heals a hurt wolf (its health attribute and data).
    lab.cmd("give Alpha minecraft:cooked_beef 1").await?;
    lab.interact("feed", &wolf).await?;
    lab.steps("feed tick", 2).await?;
    // Wolf armour equips in the empty body slot.
    lab.cmd("give Alpha minecraft:wolf_armor 1").await?;
    lab.interact("armor", &wolf).await?;
    lab.steps("armor tick", 2).await?;
    lab.section("wolf states", from, Style::QUIET, &pet_line);

    clear_victims(lab).await?;
    lab.steps("clear", 22).await?;

    // A sitting cat stands on an empty-hand use.
    let cat = lab
        .summon("cat", "cat", [2.5, -60.0, 2.5], &tamed(true))
        .await?;
    lab.cmds(&["clear Alpha"]).await?;
    lab.steps("settle", 2).await?;
    let from = lab.s.records().len();
    lab.interact("cat stand", &cat).await?;
    lab.steps("cat tick", 2).await?;
    lab.section("cat states", from, Style::QUIET, &pet_line);

    clear_victims(lab).await?;
    lab.steps("clear", 22).await?;

    // A tamed parrot toggles its sit pose with a carried item.
    let parrot = lab
        .summon("parrot", "parrot", [2.5, -60.0, 2.5], &tamed(false))
        .await?;
    lab.cmds(&["clear Alpha", "give Alpha minecraft:stick 1"])
        .await?;
    lab.steps("settle", 2).await?;
    let from = lab.s.records().len();
    lab.interact("parrot sit", &parrot).await?;
    lab.steps("parrot tick", 2).await?;
    lab.section("parrot states", from, Style::QUIET, &pet_line);

    clear_victims(lab).await?;
    lab.steps("clear", 22).await?;

    // A tamed horse takes its armour in the body slot (the saddle is already there).
    let mut horse_nbt = format!(
        "{{Tags:[\"m\"],PersistenceRequired:1b,NoAI:1b,Silent:1b,Tame:1b,Owner:{},Variant:257",
        owner()
    );
    horse_nbt.push_str(",equipment:{saddle:{id:\"minecraft:saddle\",count:1}}");
    horse_nbt.push('}');
    let horse = lab
        .summon("horse", "horse", [2.5, -60.0, 2.5], &horse_nbt)
        .await?;
    lab.cmds(&["clear Alpha", "give Alpha minecraft:iron_horse_armor 1"])
        .await?;
    lab.steps("settle", 2).await?;
    let from = lab.s.records().len();
    lab.interact("horse armor", &horse).await?;
    lab.steps("horse tick", 2).await?;
    lab.section("horse states", from, Style::QUIET, &pet_line);
    Ok(())
}

// =============================================================================================
// Leash on a fence
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn leash_fence() {
    differential("pets_leash_fence", |lab| Box::pin(leash_body(lab)));
}

async fn leash_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&[
        "gamemode creative Alpha",
        "tp Alpha 0.5 -60 0.5 0 0",
        "time set 18000",
        "difficulty normal",
        "setblock 4 -60 0 minecraft:oak_fence",
    ])
    .await?;
    let wolf = lab
        .summon(
            "wolf",
            "wolf",
            [2.5, -60.0, 2.5],
            "{Tags:[\"m\"],PersistenceRequired:1b,NoAI:1b,Silent:1b}",
        )
        .await?;
    lab.cmd("give Alpha minecraft:lead 1").await?;
    lab.steps("settle", 2).await?;
    let from = lab.s.records().len();
    lab.interact("lead wolf", &wolf).await?;
    lab.steps("leash tick", 2).await?;
    lab.s
        .use_on_step(
            "lead fence",
            ALPHA,
            plank_types::BlockPos::new(4, -60, 0),
            1,
        )
        .await?;
    lab.steps("knot tick", 2).await?;
    lab.window("a lead on a wolf and a fence", from, Style::QUIET, &|l| {
        pet_line(l).map(|l| mask(&l, " at (", ")"))
    });
    // The knot and the wolf are in the world.
    let saved = lab.s.saved_entity_list(&chunks()).await?;
    let knot = saved
        .iter()
        .filter(|e| e.string("id") == Some("minecraft:leash_knot"))
        .count();
    let leashed = saved
        .iter()
        .filter(|e| e.string("id") == Some("minecraft:wolf"))
        .count();
    lab.out.push(format!("knots {knot}"));
    lab.out.push(format!("wolves {leashed}"));
    Ok(())
}

/// The chunks around the origin.
fn chunks() -> Vec<plank_types::ChunkPos> {
    let mut out = Vec::new();
    for x in -1..=0 {
        for z in -1..=0 {
            out.push(plank_types::ChunkPos::new(x, z));
        }
    }
    out
}

// =============================================================================================
// Breeding
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn breeding_wolf() {
    differential("pets_breeding_wolf", |lab| Box::pin(breeding_body(lab)));
}

async fn breeding_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&[
        "gamemode creative Alpha",
        "tp Alpha 0.5 -60 0.5 0 0",
        "time set 18000",
        "difficulty normal",
    ])
    .await?;
    let a = lab
        .summon(
            "wolf a",
            "wolf",
            [2.5, -60.0, 2.5],
            "{Tags:[\"m\"],PersistenceRequired:1b,Silent:1b}",
        )
        .await?;
    let b = lab
        .summon(
            "wolf b",
            "wolf",
            [4.5, -60.0, 2.5],
            "{Tags:[\"m\"],PersistenceRequired:1b,Silent:1b}",
        )
        .await?;
    lab.steps("settle", 2).await?;
    // Meat is a wolf's love food.
    lab.cmds(&["clear Alpha", "give Alpha minecraft:cooked_beef 2"])
        .await?;
    let from = lab.s.records().len();
    lab.interact("feed a", &a).await?;
    lab.interact("feed b", &b).await?;
    let mut baby_tick = None;
    for i in 1..=400 {
        lab.steps(&format!("breed {i}"), 1).await?;
        let index = lab.s.records().len() - 1;
        if lab
            .record_lines(index, Style::QUIET)
            .iter()
            .any(|l| l.starts_with("add_entity") && l.contains("minecraft:wolf"))
        {
            baby_tick = Some(i);
            break;
        }
    }
    lab.steps("after", 5).await?;
    lab.section(
        "two wolves fed until the pup (positions, variant and hearts masked)",
        from,
        Style::QUIET,
        &|l| {
            if is_pickup(l) {
                return None;
            }
            if l.starts_with("add_entity") {
                return Some(mask(&mask(l, " at (", ")"), " data ", ""));
            }
            if l.contains("entity_data") && l.contains("[8=") {
                return Some(mask(l, "[8=", "]"));
            }
            if l.starts_with("entity_event") && l.ends_with(" 18") {
                return Some("entity_event <parent> 18".to_owned());
            }
            if l.starts_with("sound ") {
                return None;
            }
            Some(l.to_owned())
        },
    );
    ensure!(baby_tick.is_some(), "no pup was born");
    Ok(())
}
