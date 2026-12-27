//! M11d SD: pets against a throwaway Paper 26.3 (M11d plan section 4.3).
//!
//! The scenarios share the lab of [`crate::differential_mobs`]: each one is a script run on
//! Paper and, beside it, on an in-process Plank, producing the same kind of text (what Alpha
//! received, normalised), and the texts must be equal. Anything a random decides is masked.
//!
//! * [`summons`]: `/summon` of every pet kind, with NBT (no AI, values compared) and with an
//!   empty tag (shapes only). Neither runs `finalizeSpawn` (only a `/summon` without a tag
//!   does): the drawn set-ups of these kinds (variants, babies, held items, attributes)
//!   are not covered.
//! * [`pet_states`]: the tame/owner states: a sitting wolf stands and sits by an empty hand,
//!   its collar is dyed, food heals it, wolf armour equips; a cat sits; a parrot sits by an
//!   item; a tamed horse takes its armour.
//! * [`leash_fence`]: a lead on a wolf, then on a fence (the knot and the re-link).
//! * [`leash_sitting_camel`]: a lead pulls a sitting camel with AI.
//! * [`leash_holder_quit`]: a player leaves the server holding a cow on a leash.
//! * [`leash_four_points`]: a camel and a llama leashed to a happy ghast each: the camel is held
//!   at four points and the llama at one (26.3 and 26.4).
//! * [`breeding_wolf`]: two tamed wolves fed until a pup (variant masked).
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

use anyhow::{Context, Result, ensure};
use plank_types::offline_uuid;

use crate::differential_mobs::{
    ALPHA, BRAVO, Lab, Style, clear_victims, differential, differential_two_players,
    differential_with, mask, no_graze_floor, norm_labels, setup, shape_only, uuid_ints,
    without_pickup,
};
use plank_testkit::comparison_rules::{data_entries, data_line, sound_shape};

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
    lab.s.set_movement_quiet(true);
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
    // The horse family gets a floor that cannot be grazed, before the compared window.
    for (i, kind) in KINDS.iter().enumerate() {
        no_graze_floor(lab, kind, cell(i)).await?;
    }
    lab.steps("pool", 5).await?;

    let nbt = "{Tags:[\"m\"],Rotation:[90f,0f],PersistenceRequired:1b,NoAI:1b,Silent:1b";
    let from = lab.s.records().len();
    for (i, kind) in KINDS.iter().enumerate() {
        lab.summon(&format!("{kind} nbt"), kind, cell(i), &format!("{nbt}}}"))
            .await?;
    }
    lab.summon(
        "axolotl nbt",
        "axolotl",
        [12.5, -59.0, 12.5],
        &format!("{nbt},Variant:3}}"),
    )
    .await?;
    lab.steps("nbt tick", 3).await?;
    lab.window("pet nbt summons (no AI)", from, Style::QUIET, &|l| {
        Some(l.to_owned())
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

/// A line of an interaction: sounds lose their drawn pitch, spawns their drawn position.
fn pet_line_raw(l: &str) -> Option<String> {
    let l = &without_pickup(l)?;
    if let Some(sound) = sound_shape(l) {
        return Some(sound);
    }
    if l.starts_with("add_entity ") {
        return Some(mask(l, " at (", ") data"));
    }
    Some(l.to_owned())
}

/// Whether `l` is the tamable flags byte with the tamed bit set (`DATA_FLAGS_ID` index 18,
/// sitting 1, tamed 4).
fn is_tamed_line(l: &str) -> bool {
    let Some((_, rest)) = l.split_once('[') else {
        return false;
    };
    let Some(list) = rest.split(']').next() else {
        return false;
    };
    list.split(", ").any(|entry| {
        entry
            .strip_prefix("18=b")
            .and_then(|value| value.parse::<u8>().ok())
            .is_some_and(|flags| flags & 4 != 0)
    })
}

/// Feeds `item` to `target` until it tames (at most `max` times), then reports what happened.
async fn tame(lab: &mut Lab<'_>, target: &str, item: &str, max: usize) -> Result<()> {
    lab.cmd(&format!("give Alpha minecraft:{item} {max}"))
        .await?;
    for _ in 0..max {
        let before = lab.s.records().len();
        lab.interact("tame try", target).await?;
        lab.steps("tame tick", 1).await?;
        let mut tamed = false;
        for index in before..lab.s.records().len() {
            if lab
                .record_lines(index, Style::QUIET)
                .iter()
                // Only the target's own line: the other wolf's flags are resent while it
                // stands about, and counting them left the second wolf untamed.
                .any(|l| {
                    l.starts_with("entity_data ")
                        && l.split(' ').nth(1) == Some(target)
                        && is_tamed_line(l)
                })
            {
                tamed = true;
            }
        }
        if tamed {
            println!("{target}: tamed");
            return Ok(());
        }
    }
    anyhow::bail!("{target} never tamed with {item} in {max} tries")
}

async fn states_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    lab.cmds(&[
        "gamemode creative Alpha",
        "tp Alpha 0.5 -60 0.5 0 0",
        "time set 18000",
        "difficulty normal",
    ])
    .await?;

    // A wolf tamed by bones; then an empty hand stands it and sits it again, a dye changes
    // the collar, food heals it and wolf armour equips.
    let wolf = lab
        .summon(
            "wolf",
            "wolf",
            [1.5, -60.0, 0.5],
            "{Tags:[\"m\"],PersistenceRequired:1b,NoAI:1b,Silent:1b,Health:4.0f}",
        )
        .await?;
    lab.steps("settle", 2).await?;
    tame(lab, &wolf, "bone", 30).await?;
    lab.cmd("clear Alpha").await?;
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
    // Without AI no sit goal runs, so a toggle changes the order and not the shown pose.
    lab.section("wolf states", from, Style::QUIET, &pet_line);

    clear_victims(lab).await?;
    lab.steps("clear", 22).await?;

    // A cat tamed by cod stands on an empty-hand use.
    let cat = lab
        .summon(
            "cat",
            "cat",
            [1.5, -60.0, 0.5],
            "{Tags:[\"m\"],PersistenceRequired:1b,NoAI:1b,Silent:1b}",
        )
        .await?;
    lab.steps("settle", 2).await?;
    tame(lab, &cat, "cod", 30).await?;
    lab.cmd("clear Alpha").await?;
    let from = lab.s.records().len();
    lab.interact("cat toggle", &cat).await?;
    lab.steps("cat tick", 2).await?;
    lab.section("cat states", from, Style::QUIET, &pet_line);

    clear_victims(lab).await?;
    lab.steps("clear", 22).await?;

    // A parrot tamed by seeds toggles its sit pose with a carried item.
    let parrot = lab
        .summon(
            "parrot",
            "parrot",
            [1.5, -60.0, 0.5],
            "{Tags:[\"m\"],PersistenceRequired:1b,NoAI:1b,Silent:1b}",
        )
        .await?;
    lab.steps("settle", 2).await?;
    tame(lab, &parrot, "wheat_seeds", 120).await?;
    lab.cmds(&["clear Alpha", "give Alpha minecraft:stick 1"])
        .await?;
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
        .summon("horse", "horse", [1.5, -60.0, 0.5], &horse_nbt)
        .await?;
    lab.cmds(&["clear Alpha", "give Alpha minecraft:iron_horse_armor 1"])
        .await?;
    lab.steps("settle", 2).await?;
    let from = lab.s.records().len();
    lab.interact("horse armor", &horse).await?;
    lab.steps("horse tick", 2).await?;
    lab.section("horse states", from, Style::QUIET, &pet_line);

    clear_victims(lab).await?;
    lab.steps("clear", 22).await?;

    // A wolf with AI on the ground: there the sit goal shows the pose after the order. Only
    // the flags byte is compared, its wandering is drawn.
    let wolf = lab
        .summon(
            "walking wolf",
            "wolf",
            [1.5, -60.0, 0.5],
            &format!(
                "{{Tags:[\"m\"],PersistenceRequired:1b,Silent:1b,Owner:{}}}",
                owner()
            ),
        )
        .await?;
    lab.cmd("clear Alpha").await?;
    lab.steps("settle", 2).await?;
    // A goal starts or stops only on a full goal tick, which the entity id decides, and the
    // ids differ between the servers: the step a line arrives in is not compared, only
    // whether it came with the click or in the stepped ticks, within three of them.
    for action in ["sit", "stand"] {
        let click = lab.s.records().len();
        lab.interact(action, &wolf).await?;
        lab.steps(action, 3).await?;
        lab.require_lines(click, "the walking wolf's flags after the order", |l| {
            entry_of(l, &wolf, "18").is_some()
        })?;
        let flags = |lab: &Lab<'_>, from: usize, to: usize| -> Vec<String> {
            (from..to)
                .flat_map(|index| lab.record_lines(index, Style::QUIET))
                .filter_map(|l| entry_of(&l, &wolf, "18"))
                .map(|l| format!("  {}", crate::differential_mobs::norm_labels(&l, "<none>")))
                .collect()
        };
        let at_click = flags(lab, click, click + 1);
        let stepped = flags(lab, click + 1, lab.s.records().len());
        lab.out
            .push(format!("## walking wolf {action}, with the click"));
        lab.out.extend(at_click);
        lab.out
            .push(format!("## walking wolf {action}, in the ticks"));
        lab.out.extend(stepped);
    }
    Ok(())
}

/// `l` cut to the synched value `index` of `label`, `None` for any other line.
fn entry_of(l: &str, label: &str, index: &str) -> Option<String> {
    let (of, entries) = data_entries(l)?;
    let entry = entries.into_iter().find(|(i, _)| *i == index)?;
    (of == label).then(|| data_line(of, &[entry]))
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
    lab.s.set_movement_quiet(true);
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
            [1.5, -60.0, 0.5],
            "{Tags:[\"m\"],PersistenceRequired:1b,NoAI:1b,Silent:1b}",
        )
        .await?;
    lab.cmd("give Alpha minecraft:lead 1").await?;
    lab.steps("settle", 2).await?;
    let from = lab.s.records().len();
    lab.interact("lead wolf", &wolf).await?;
    lab.steps("leash tick", 2).await?;
    lab.s
        .use_on_step_handled(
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

/// Bravo holds a cow on a leash and leaves the server: at which step Alpha sees the link
/// cut and the lead item, and where the item appears.
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn leash_holder_quit() {
    differential_two_players("pets_leash_holder_quit", |lab| {
        Box::pin(holder_quit_body(lab))
    });
}

async fn holder_quit_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    lab.cmds(&[
        "gamemode creative Alpha",
        "gamemode creative Bravo",
        "tp Alpha 0.5 -60 0.5 0 0",
        "tp Bravo 2.5 -60 2.5 0 0",
        "time set 18000",
        "difficulty normal",
    ])
    .await?;
    let ints = uuid_ints(offline_uuid(BRAVO));
    let from_summon = lab.s.records().len();
    lab.summon(
        "cow",
        "cow",
        [3.5, -60.0, 0.5],
        &format!("{{PersistenceRequired:1b,NoAI:1b,Silent:1b,leash:{{UUID:{ints}}}}}"),
    )
    .await?;
    lab.steps("leashed", 3).await?;
    // The scene is only worth its name when the leash was on before the quit.
    lab.require_lines(from_summon, "the cow leashed to Bravo", |l| {
        l.starts_with("leash ") && !l.ends_with(" -> none")
    })?;
    let from = lab.s.records().len();
    lab.s.leave(BRAVO).await?;
    lab.steps("gone", 3).await?;
    let mut lines = Vec::new();
    for (step, index) in (from..lab.s.records().len()).enumerate() {
        for line in lab.record_lines_of(ALPHA, index, Style::QUIET) {
            if line.starts_with("leash ")
                || (line.starts_with("add_entity ") && line.contains(" item "))
            {
                // The item's drawn velocity and data differ; its position is the cow's.
                let line = line.split(" data ").next().unwrap_or_default();
                lines.push(format!("record {step}: {}", norm_labels(line, "<none>")));
            }
        }
    }
    ensure!(
        lines.iter().any(|line| line.contains("add_entity ")),
        "no lead item appeared: {lines:?}"
    );
    lab.out.push("## the holder quit".to_owned());
    lab.out.extend(lines);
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
// Leashes on four points
// =============================================================================================

/// A camel (four attachment points) and a llama (one) on a happy ghast each: the pull, the
/// turn and whether the ghast counts as holding a leash. All four are `NoAI`, so nothing
/// walks or draws a random: the leash tick still adds its pull to the motion and turns the
/// mob.
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn leash_four_points() {
    differential("pets_leash_four_points", |lab| {
        Box::pin(four_points_body(lab))
    });
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn leash_four_points_26_4() {
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    let mut tick_setup = setup();
    tick_setup.version = plank_data::GameVersion::V26_4;
    differential_with(&tick_setup, "pets_leash_four_points_26_4", |lab| {
        Box::pin(four_points_body(lab))
    });
}

async fn four_points_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    lab.cmds(&[
        "gamemode creative Alpha",
        "tp Alpha 0.5 -60 7.5 -90 0",
        "time set 18000",
        "difficulty normal",
    ])
    .await?;
    let still = "PersistenceRequired:1b,NoAI:1b,Silent:1b,Rotation:[0f,0f]";
    let mut ghasts = Vec::new();
    for (mob, z) in [("camel", 0.5), ("llama", 14.5)] {
        let ints = uuid_ints(offline_uuid(&format!("ghast of the {mob}")));
        let ghast = lab
            .summon(
                &format!("{mob} ghast"),
                "happy_ghast",
                [0.5, -56.0, z],
                &format!("{{Tags:[\"m\"],{still},UUID:{ints}}}"),
            )
            .await?;
        ghasts.push((mob, ghast, ints, z));
    }
    lab.steps("settle", 2).await?;
    let from = lab.s.records().len();
    for (mob, _, ints, z) in &ghasts {
        lab.summon(
            mob,
            mob,
            [7.5, -60.0, *z],
            &format!("{{Tags:[\"m\"],{still},leash:{{UUID:{ints}}}}}"),
        )
        .await?;
    }
    for step in 1..=8 {
        lab.steps(&format!("pull {step}"), 1).await?;
        for (mob, ..) in &ghasts {
            for path in ["Rotation", "Motion", "Pos"] {
                let answer = lab
                    .cmd(&format!(
                        "data get entity @e[type={mob},tag=m,limit=1] {path}"
                    ))
                    .await?;
                lab.out.push(format!("pull {step}: {answer}"));
            }
        }
    }
    // The leashes were on, or the figures above compare two mobs at rest.
    lab.require_lines(from, "a leash on a ghast", |l| {
        l.starts_with("leash ") && !l.ends_with(" -> none")
    })?;
    let labels: Vec<String> = ghasts
        .iter()
        .map(|(_, ghast, ..)| format!("entity_data {ghast} "))
        .collect();
    lab.window(
        "the leash links and the ghasts' data",
        from,
        Style::QUIET,
        &|l| {
            (l.starts_with("leash ") || labels.iter().any(|label| l.starts_with(label.as_str())))
                .then(|| l.to_owned())
        },
    );
    Ok(())
}

// =============================================================================================
// A sitting camel on a lead
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn leash_sitting_camel() {
    differential("pets_leash_sitting_camel", |lab| {
        Box::pin(sitting_camel_body(lab))
    });
}

/// A sitting camel with AI, 8 blocks from the player holding its lead: the elastic pull stands
/// it up. Compared are its pose, whether it still sits and where it is while it rises.
async fn sitting_camel_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    lab.cmds(&[
        "gamemode creative Alpha",
        "tp Alpha 0.5 -60 0.5 0 0",
        "time set 18000",
        "difficulty normal",
    ])
    .await?;
    // `LastPoseTick:-1` sat down at the world's first tick: wait out the 40-tick sit-down.
    lab.s.run_ticks("past the sit-down", 60).await?;
    let from = lab.s.records().len();
    let camel = lab
        .summon(
            "camel",
            "camel",
            [8.5, -60.0, 0.5],
            &format!(
                "{{Tags:[\"m\"],PersistenceRequired:1b,Silent:1b,LastPoseTick:-1L,leash:{{UUID:{}}}}}",
                owner()
            ),
        )
        .await?;
    lab.steps("pull", 5).await?;
    lab.require_lines(from, "a lead on the camel", |l| {
        l.starts_with("leash ") && !l.ends_with(" -> none")
    })?;
    let pose_tick = lab
        .cmd("data get entity @e[type=camel,tag=m,limit=1] LastPoseTick")
        .await?;
    let pose_tick: i64 = pose_tick
        .split_once("data: ")
        .and_then(|(_, value)| value.trim_end_matches('L').parse().ok())
        .with_context(|| format!("the camel's pose time: {pose_tick:?}"))?;
    lab.out.push(format!("camel sitting: {}", pose_tick < 0));
    let pos = lab
        .cmd("data get entity @e[type=camel,tag=m,limit=1] Pos")
        .await?;
    lab.out.push(pos);
    lab.section("the camel's pose", from, Style::QUIET, &|l| {
        entry_of(l, &camel, "6")
    });
    Ok(())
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
    lab.s.set_movement_quiet(true);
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
            [2.5, -60.0, 1.5],
            "{Tags:[\"m\"],PersistenceRequired:1b,Silent:1b}",
        )
        .await?;
    let b = lab
        .summon(
            "wolf b",
            "wolf",
            [2.5, -60.0, 2.5],
            "{Tags:[\"m\"],PersistenceRequired:1b,Silent:1b}",
        )
        .await?;
    lab.steps("settle", 2).await?;
    // Two tamed wolves (taming sets them sitting, so they are stood up again) can breed.
    tame(lab, &a, "bone", 30).await?;
    tame(lab, &b, "bone", 30).await?;
    // Both wolves on one spot, Alpha beside them: the sitting toggle needs the owner in
    // reach (a wandering wolf could be too far).
    lab.cmds(&[
        "tp @e[type=minecraft:wolf] 2.5 -60 2.5",
        "tp Alpha 2.5 -60 3.5",
        "clear Alpha",
    ])
    .await?;
    lab.interact("stand a", &a).await?;
    lab.interact("stand b", &b).await?;
    lab.steps("settle", 2).await?;
    // Meat is a wolf's love food.
    lab.cmds(&["clear Alpha", "give Alpha minecraft:cooked_beef 2"])
        .await?;
    let from = lab.s.records().len();
    lab.interact("feed a", &a).await?;
    lab.interact("feed b", &b).await?;
    // Away from the pair, so the player does not block their path.
    lab.cmd("tp Alpha 0.5 -60 6.5").await?;
    // What the feed did: the love timer of each wolf (0: the item was refused).
    lab.s.run_ticks("love", 5).await?;
    let saved = lab.s.saved_entity_list(&chunks()).await?;
    let mut loves: Vec<String> = saved
        .iter()
        .filter(|e| e.string("id") == Some("minecraft:wolf"))
        .map(|e| format!("wolf InLove {:?}", e.int("InLove")))
        .collect();
    loves.sort();
    lab.out.extend(loves.iter().cloned());
    let mut baby_tick = None;
    for i in 0..20 {
        lab.s.run_ticks(&format!("breed {i}"), 20).await?;
        let index = lab.s.records().len() - 1;
        for l in lab.record_lines(index, Style::QUIET) {
            if l.starts_with("add_entity") && l.split(' ').nth(2) == Some("wolf") {
                baby_tick = Some(i * 20);
            }
        }
        if baby_tick.is_some() {
            break;
        }
    }
    lab.steps("after", 5).await?;
    lab.window(
        "two wolves fed until the pup (positions, variant and hearts masked)",
        from,
        Style::QUIET,
        &|l| {
            let l = &without_pickup(l)?;
            let l = if l.starts_with("add_entity") {
                mask(&mask(l, " at (", ")"), " data ", "")
            } else if l.contains("entity_data") {
                // The wolf pup's sound variant is a random breeding draw on both servers
                // (`Wolf.getBreedOffspring`) and its slot is elided when the draw is the
                // default (`classic`), so the entry's value and presence both vary: drop the
                // entry and compare the rest of the line.
                let l = crate::differential_mobs::without_data_entry(l, "24");
                let l = crate::differential_mobs::without_data_entry(l.as_str(), "19");
                if l.contains("[8=") {
                    mask(&l, "[8=", "]")
                } else {
                    l
                }
            } else if l.starts_with("entity_event") && l.ends_with(" 18") {
                "entity_event <parent> 18".to_owned()
            } else {
                l.to_owned()
            };
            if l.starts_with("sound ") {
                return None;
            }
            Some(crate::differential_mobs::norm_labels(&l, "<none>"))
        },
    );
    ensure!(baby_tick.is_some(), "no pup was born; loves {loves:?}");
    Ok(())
}
// =============================================================================================
// The owner's wolf: it attacks what the owner attacks, and its kill credits the owner
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn owner_wolf() {
    differential("pets_owner_wolf", |lab| Box::pin(owner_wolf_body(lab)));
}

async fn owner_wolf_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    lab.cmds(&[
        "gamemode creative Alpha",
        "tp Alpha 0.5 -60 0.5 0 0",
        "time set 18000",
        "difficulty normal",
        "gamerule spawn_mobs false",
    ])
    .await?;
    let wolf_nbt = format!(
        "{{Tags:[\"m\"],PersistenceRequired:1b,Silent:1b,Tame:1b,Owner:{}}}",
        owner()
    );
    lab.summon("wolf", "wolf", [2.5, -60.0, 0.5], &wolf_nbt)
        .await?;
    let zombie = lab
        .summon(
            "zombie",
            "zombie",
            [3.5, -60.0, 0.5],
            "{Tags:[\"m\"],PersistenceRequired:1b,Silent:1b,NoAI:1b}",
        )
        .await?;
    lab.steps("settle", 3).await?;
    // Alpha hits the zombie: its own damage event, then the wolf's bites follow.
    let from = lab.s.records().len();
    lab.attack("alpha hits zombie", &zombie).await?;
    lab.steps("wolf engages", 80).await?;
    let mut damage_events = 0;
    for index in from..lab.s.records().len() {
        for l in lab.record_lines(index, Style::QUIET) {
            if l.starts_with("damage_event") && l.contains(&zombie) {
                damage_events += 1;
            }
        }
    }
    lab.out.push(format!("wolf bites: {}", damage_events >= 2));
    // The wolf finishes the zombie: experience orbs spawn (the owner's kill credit).
    lab.steps("wolf finishes it", 200).await?;
    let mut orbs = false;
    for index in from..lab.s.records().len() {
        for l in lab.record_lines(index, Style::QUIET) {
            if l.starts_with("add_entity") && l.split(' ').nth(2) == Some("experience_orb") {
                orbs = true;
            }
        }
    }
    lab.out.push(format!("xp orbs: {orbs}"));
    Ok(())
}

/// The line with every entity label normalised (spawn order differs per server).
fn pet_line(l: &str) -> Option<String> {
    pet_line_raw(l).map(|l| crate::differential_mobs::norm_labels(&l, "<none>"))
}

/// Alpha's main-hand stack as its client sees it (`<item> x<count>`): the hand
/// after an interaction, read from the traced menus (the first hotbar slot the
/// client holds something in; `give` does not always land in slot 36).
fn hand_row(lab: &mut Lab<'_>) -> Result<String> {
    let view = lab.s.session(ALPHA)?.menu_view()?;
    for slot in 36..=44 {
        let stack = view.slot(0, slot);
        if !stack.is_empty() {
            return Ok(format!("{} x{}", stack.item().name(), stack.count()));
        }
    }
    Ok("empty".to_owned())
}

/// The hand items of the pets: a survival wolf's sitting toggle keeps its beef, a
/// parrot's cookie is used up killing it, and a llama fed wheat caps its temper
/// at 30 (the saved row).
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn hand_items() {
    differential("pets_hand_items", |lab| Box::pin(hand_items_body(lab)));
}

/// The same lanes on the official 26.4 server.
#[test]
#[ignore = "Docker: a throwaway Paper 26.4 beside an in-process Plank"]
fn hand_items_26_4() {
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    let mut tick_setup = setup();
    tick_setup.version = plank_data::GameVersion::V26_4;
    differential_with(&tick_setup, "pets_hand_items_26_4", |lab| {
        Box::pin(hand_items_body(lab))
    });
}

async fn hand_items_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    lab.cmds(&[
        "gamemode survival Alpha",
        "tp Alpha 0.5 -60 0.5 0 0",
        "time set 18000",
        "difficulty normal",
    ])
    .await?;

    // A tame, full-health wolf on its breeding cooldown: beef toggles the sit and
    // stays in the hand (3 before and after).
    let wolf_nbt = format!(
        "{{Tags:[\"w\"],PersistenceRequired:1b,NoAI:1b,Silent:1b,Tame:1b,Owner:{},Age:6000}}",
        owner()
    );
    let wolf = lab
        .summon("wolf", "wolf", [1.5, -60.0, 0.5], &wolf_nbt)
        .await?;
    lab.cmd("give Alpha minecraft:beef 3").await?;
    lab.steps("settle", 2).await?;
    lab.interact("sit with beef", &wolf).await?;
    lab.steps("sit tick", 3).await?;
    {
        let row = hand_row(lab)?;
        lab.out.push(format!("wolf hand {row}"));
    }
    let saved = lab.s.saved_entity_list(&chunks()).await?;
    for row in saved
        .iter()
        .filter(|e| e.string("id") == Some("minecraft:wolf"))
        .map(|e| format!("wolf Sitting {:?}", e.boolean("Sitting")))
    {
        lab.out.push(row);
    }
    clear_victims(lab).await?;
    lab.cmd("clear Alpha").await?;
    lab.steps("clear", 22).await?;

    // A cookie kills the parrot and is used up (2 -> 1).
    let parrot = lab
        .summon(
            "parrot",
            "parrot",
            [1.5, -60.0, 0.5],
            "{Tags:[\"p\"],PersistenceRequired:1b,NoAI:1b,Silent:1b}",
        )
        .await?;
    lab.cmd("give Alpha minecraft:cookie 2").await?;
    lab.steps("settle", 2).await?;
    lab.interact("cookie", &parrot).await?;
    lab.steps("cookie tick", 3).await?;
    {
        let row = hand_row(lab)?;
        lab.out.push(format!("parrot hand {row}"));
    }
    lab.cmd("clear Alpha").await?;
    lab.steps("clear", 22).await?;

    // A llama at temper 28 fed wheat caps at 30 (and the wheat is used).
    let llama = lab
        .summon(
            "llama",
            "llama",
            [1.5, -60.0, 0.5],
            "{Tags:[\"l\"],PersistenceRequired:1b,NoAI:1b,Silent:1b,Temper:28}",
        )
        .await?;
    lab.cmds(&[
        "clear Alpha",
        "item replace entity Alpha weapon.mainhand with minecraft:wheat 3",
    ])
    .await?;
    lab.steps("settle", 2).await?;
    lab.interact("feed llama", &llama).await?;
    lab.steps("feed tick", 3).await?;
    {
        let row = hand_row(lab)?;
        lab.out.push(format!("llama hand {row}"));
    }
    let saved = lab.s.saved_entity_list(&chunks()).await?;
    for row in saved
        .iter()
        .filter(|e| e.string("id") == Some("minecraft:llama"))
        .map(|e| format!("llama Temper {:?}", e.int("Temper")))
    {
        lab.out.push(row);
    }
    Ok(())
}

// =============================================================================================
// Items used on mobs
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn item_use_on_mobs() {
    differential("pets_item_use", |lab| Box::pin(item_use_body(lab)));
}

#[test]
#[ignore = "Docker: a throwaway Paper 26.4 beside an in-process Plank"]
fn item_use_on_mobs_26_4() {
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    let mut tick_setup = setup();
    tick_setup.version = plank_data::GameVersion::V26_4;
    differential_with(&tick_setup, "pets_item_use_26_4", |lab| {
        Box::pin(item_use_26_4_body(lab))
    });
}

/// Alpha in survival beside one still mob with `extra` in its data.
async fn item_mob(lab: &mut Lab<'_>, label: &str, kind: &str, extra: &str) -> Result<String> {
    // A use may have mounted Alpha: off the mob and back to the start.
    lab.cmds(&[
        "kill @e[type=!minecraft:player]",
        "clear Alpha",
        "ride Alpha dismount",
        "tp Alpha 0.5 -60 0.5 -90 0",
    ])
    .await?;
    lab.steps("clear", 22).await?;
    lab.cmd("kill @e[type=minecraft:item]").await?;
    let nbt = format!("{{Tags:[\"m\"],PersistenceRequired:1b,NoAI:1b,Silent:1b{extra}}}");
    let mob = lab.summon(label, kind, [1.5, -60.0, 0.5], &nbt).await?;
    lab.steps("settle", 2).await?;
    Ok(mob)
}

async fn hold(lab: &mut Lab<'_>, item: &str) -> Result<()> {
    lab.cmd(&format!(
        "item replace entity Alpha weapon.mainhand with minecraft:{item}"
    ))
    .await?;
    lab.steps("hold", 2).await
}

/// What both servers report after `label`: the held item, the items on the ground, and each
/// of `checks` (NBT of the mob, or of Alpha for `SelectedItem`), which must hold. The checks
/// are `if data` tests because Paper cuts a long `data get` reply; a check starting with
/// `get ` is a short value both servers must report alike, one starting with `unless ` must
/// not hold.
async fn report(lab: &mut Lab<'_>, label: &str, checks: &[&str]) -> Result<()> {
    for query in [
        "data get entity Alpha SelectedItem.id",
        "data get entity Alpha SelectedItem.count",
        "execute if entity @e[type=minecraft:item]",
    ] {
        let answer = lab.cmd(query).await?;
        lab.out.push(format!("[{label}] {query} -> {answer}"));
    }
    for check in checks {
        if let Some(path) = check.strip_prefix("get ") {
            let query = format!("data get entity {path}");
            let answer = lab.cmd(&query).await?;
            lab.out.push(format!("[{label}] {query} -> {answer}"));
            continue;
        }
        let target = if check.starts_with("SelectedItem") {
            "Alpha"
        } else {
            "@e[tag=m,limit=1]"
        };
        let (condition, path) = match check.strip_prefix("unless ") {
            Some(path) => ("unless", path),
            None => ("if", *check),
        };
        let answer = lab
            .cmd(&format!("execute {condition} data entity {target} {path}"))
            .await?;
        ensure!(answer.contains("passed"), "{label}: {check}: {answer}");
        lab.out.push(format!("[{label}] {check} -> {answer}"));
    }
    Ok(())
}

async fn use_on(lab: &mut Lab<'_>, label: &str, mob: &str, checks: &[&str]) -> Result<()> {
    lab.interact(label, mob).await?;
    lab.steps("use tick", 2).await?;
    report(lab, label, checks).await
}

async fn item_use_start(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    lab.cmds(&[
        "gamemode survival Alpha",
        "tp Alpha 0.5 -60 0.5 -90 0",
        "time set 18000",
        "difficulty normal",
    ])
    .await
}

/// Air and health over 30 seconds: a glass basin of water under a glass lid with an iron
/// golem, a cow and a baby happy ghast, a dolphin in one closed block of water, and on land an axolotl, a nautilus, a
/// zombie nautilus and a dolphin short of breath.
async fn air_under_water(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&[
        "kill @e[type=!minecraft:player]",
        // Beside the basin: far mobs tick only now and then (the activation range).
        "gamemode creative Alpha",
        "tp Alpha 27.5 -54 7.5 180 45",
        "fill 18 -60 -5 32 -55 5 minecraft:glass hollow",
        "fill 19 -60 -4 31 -57 4 minecraft:water",
        // One block of water for the dolphin: its own swimming cannot leave it.
        "fill 35 -61 -1 37 -59 1 minecraft:glass",
        "setblock 36 -60 0 minecraft:water",
    ])
    .await?;
    lab.steps("basin", 22).await?;
    let still = "Tags:[\"air\"],PersistenceRequired:1b,Silent:1b,NoAI:1b";
    let free = "Tags:[\"air\"],PersistenceRequired:1b,Silent:1b";
    let under: [(&str, &str, String, [f64; 3]); 4] = [
        (
            "golem",
            "iron_golem",
            format!("{{{still}}}"),
            [21.5, -60.0, 0.5],
        ),
        ("cow", "cow", format!("{{{still}}}"), [24.5, -60.0, 0.5]),
        (
            "ghastling",
            "happy_ghast",
            format!("{{{still},Age:-24000}}"),
            [27.5, -59.0, 0.5],
        ),
        (
            "dolphin",
            "dolphin",
            format!("{{{free}}}"),
            [36.5, -60.0, 0.5],
        ),
    ];
    let land: [(&str, &str, String, [f64; 3]); 4] = [
        (
            "axolotl",
            "axolotl",
            format!("{{{free},Air:100s}}"),
            [21.5, -60.0, 10.5],
        ),
        (
            "nautilus",
            "nautilus",
            format!("{{{free},Air:100s}}"),
            [24.5, -60.0, 10.5],
        ),
        (
            "zombie_nautilus",
            "zombie_nautilus",
            format!("{{{free},Air:100s}}"),
            [27.5, -60.0, 10.5],
        ),
        (
            "breathless",
            "dolphin",
            format!("{{{free},Air:100s}}"),
            [30.5, -60.0, 10.5],
        ),
    ];
    let all: Vec<_> = under.into_iter().chain(land).collect();
    for (name, kind, nbt, at) in &all {
        let nbt = nbt.replacen("\"air\"", &format!("\"air\",\"{name}\""), 1);
        lab.summon(name, kind, *at, &nbt).await?;
    }
    let mut ticks = 0;
    for until in [60, 340, 600] {
        lab.s.run_ticks("under water", until - ticks).await?;
        ticks = until;
        lab.out.push(format!("## air after {until} ticks"));
        for (name, ..) in &all {
            for key in ["Air", "Health"] {
                let answer = lab
                    .cmd(&format!("data get entity @e[tag={name},limit=1] {key}"))
                    .await?;
                lab.out.push(format!("  {name} {key}: {answer}"));
            }
        }
    }
    Ok(())
}

async fn item_use_body(lab: &mut Lab<'_>) -> Result<()> {
    item_use_start(lab).await?;
    let tame = ",Tame:1b";
    let owned = format!(",Owner:{}", owner());

    let horse = item_mob(lab, "horse", "horse", tame).await?;
    hold(
        lab,
        "leather_horse_armor[custom_name=\"Mine\",enchantments={\"minecraft:protection\":2},\
         dyed_color=255]",
    )
    .await?;
    use_on(
        lab,
        "horse armor",
        &horse,
        &[
            "equipment.body{id:\"minecraft:leather_horse_armor\",components:\
           {\"minecraft:custom_name\":\"Mine\",\"minecraft:dyed_color\":255,\
           \"minecraft:enchantments\":{\"minecraft:protection\":2}}}",
        ],
    )
    .await?;

    let llama = item_mob(lab, "llama", "llama", tame).await?;
    hold(lab, "red_carpet[custom_name=\"Mine\"] 2").await?;
    use_on(
        lab,
        "llama carpet",
        &llama,
        &["equipment.body{id:\"minecraft:red_carpet\",components:{\"minecraft:custom_name\":\"Mine\"}}"],
    )
    .await?;

    let donkey = item_mob(lab, "donkey", "donkey", tame).await?;
    hold(lab, "chest 2").await?;
    use_on(lab, "donkey chest", &donkey, &["{ChestedHorse:1b}"]).await?;

    // The allay takes one item and gives it back, with an empty and with a full inventory.
    for (label, full) in [("allay", false), ("allay full", true)] {
        let allay = item_mob(lab, label, "allay", "").await?;
        if full {
            for slot in 0..27 {
                lab.cmd(&format!(
                    "item replace entity Alpha inventory.{slot} with minecraft:stone 64"
                ))
                .await?;
            }
            for slot in 1..9 {
                lab.cmd(&format!(
                    "item replace entity Alpha hotbar.{slot} with minecraft:stone 64"
                ))
                .await?;
            }
        }
        hold(lab, "diamond_sword[custom_name=\"Mine\",damage=7]").await?;
        let sword = "{id:\"minecraft:diamond_sword\",components:\
                     {\"minecraft:custom_name\":\"Mine\",\"minecraft:damage\":7}}";
        use_on(lab, label, &allay, &[&format!("equipment.mainhand{sword}")]).await?;
        use_on(lab, label, &allay, &[&format!("SelectedItem{sword}")]).await?;
    }

    let wolf = item_mob(lab, "wolf", "wolf", &owned).await?;
    hold(lab, "wolf_armor[custom_name=\"Mine\",damage=10]").await?;
    use_on(
        lab,
        "wolf armor",
        &wolf,
        &["equipment.body{components:{\"minecraft:custom_name\":\"Mine\",\"minecraft:damage\":10}}"],
    )
    .await?;

    let hurt = format!(
        "{owned},Sitting:1b,equipment:{{body:{{id:\"minecraft:wolf_armor\",count:1,\
         components:{{\"minecraft:damage\":20}}}}}}"
    );
    let wolf = item_mob(lab, "wolf repair", "wolf", &hurt).await?;
    hold(lab, "armadillo_scute 2").await?;
    use_on(
        lab,
        "wolf repair",
        &wolf,
        &["equipment.body{components:{\"minecraft:damage\":12}}"],
    )
    .await?;

    // Armour a wolf is not allowed to wear stays in the hand.
    let wolf = item_mob(lab, "wolf wrong armour", "wolf", &owned).await?;
    hold(lab, "diamond_horse_armor").await?;
    let equipment = "get @e[tag=m,limit=1] equipment";
    use_on(lab, "wolf wrong armour", &wolf, &[equipment]).await?;

    // The husk and the zombie horse have their own food.
    // Both kinds heal on their own now and then, so only the item count tells what they ate.
    for (label, kind, extra, item) in [
        ("husk cactus", "camel_husk", ",Health:2f", "cactus 2"),
        (
            "husk rabbit foot",
            "camel_husk",
            ",Health:2f",
            "rabbit_foot 2",
        ),
        (
            "zombie horse wheat",
            "zombie_horse",
            ",Tame:1b,Health:2f",
            "wheat 2",
        ),
        (
            "zombie horse mushroom",
            "zombie_horse",
            ",Tame:1b,Health:2f",
            "red_mushroom 2",
        ),
    ] {
        let mob = item_mob(lab, label, kind, extra).await?;
        hold(lab, item).await?;
        use_on(lab, label, &mob, &[]).await?;
    }

    // A dead mob takes nothing.
    for (label, kind, extra, item) in [
        (
            "dead horse",
            "horse",
            ",Tame:1b,Health:0f",
            "diamond_horse_armor",
        ),
        ("dead donkey", "donkey", ",Tame:1b,Health:0f", "chest 2"),
        (
            "dead cow",
            "cow",
            ",Health:0f",
            "name_tag[custom_name=\"Mine\"]",
        ),
    ] {
        let mob = item_mob(lab, label, kind, extra).await?;
        hold(lab, item).await?;
        use_on(lab, label, &mob, &[]).await?;
    }
    air_under_water(lab).await?;
    Ok(())
}

async fn item_use_26_4_body(lab: &mut Lab<'_>) -> Result<()> {
    item_use_start(lab).await?;
    let golem = item_mob(
        lab,
        "golem",
        "copper_golem",
        ",equipment:{saddle:{id:\"minecraft:poppy\",count:1}}",
    )
    .await?;
    // The unwaxed golem's weathering time is a random draw: only waxed or not is compared.
    let held = "get Alpha SelectedItem.components";
    let antenna = "get @e[tag=m,limit=1] equipment.saddle.id";
    hold(lab, "honeycomb 2").await?;
    let waxed = "{next_weather_age:-2L}";
    use_on(lab, "golem wax", &golem, &[held, waxed, antenna]).await?;
    hold(lab, "iron_axe").await?;
    let unwaxed = "unless {next_weather_age:-2L}";
    use_on(lab, "golem unwax", &golem, &[held, unwaxed, antenna]).await?;
    hold(lab, "shears").await?;
    use_on(lab, "golem shear", &golem, &[held, unwaxed, antenna]).await?;

    let owned = format!(",Owner:{}", owner());
    let nautilus = item_mob(lab, "nautilus", "nautilus", &owned).await?;
    hold(lab, "iron_nautilus_armor[custom_name=\"Mine\"]").await?;
    let armor = "equipment.body{id:\"minecraft:iron_nautilus_armor\",components:\
                 {\"minecraft:custom_name\":\"Mine\"}}";
    use_on(lab, "nautilus armor", &nautilus, &[armor]).await?;
    hold(lab, "saddle[custom_name=\"Mine\"]").await?;
    use_on(
        lab,
        "nautilus saddle",
        &nautilus,
        &[
            armor,
            "equipment.saddle{id:\"minecraft:saddle\",components:{\"minecraft:custom_name\":\"Mine\"}}",
        ],
    )
    .await?;
    air_under_water(lab).await?;
    Ok(())
}
