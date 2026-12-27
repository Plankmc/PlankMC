//! M11c2 SD: the bosses against a throwaway Paper 26.3 (M11c2 plan section 4.3).
//!
//! The scenarios share the lab of [`crate::differential_mobs`]: each one is a script run on
//! Paper and, beside it, on an in-process Plank, producing the same kind of text (what Alpha
//! received, normalised), and the texts must be equal. Anything a random decides is masked.
//!
//! * [`wither_build`]: Alpha places the three wither skulls on the soul sand T: the pattern
//!   blocks are cleared (block updates and level events), the wither spawns charging, its boss
//!   bar is added and its charge heals it every ten ticks; the pattern's block states are read
//!   back from the saved world.
//! * [`breeze_chamber`]: a breeze in a trial-chamber-like room charges, shoots a wind charge
//!   at Alpha and slides; positions and pitches are masked.
//! * [`creaking_heart`]: a creaking heart between pale oak logs at night links a spawned
//!   creaking, then the heart is broken and the creaking tears down.
//! * [`dragon_fight_start`]: Alpha enters the end (the nether and the end are loaded for this
//!   suite): the dragon fight's boss bar and the dragon's spawn packets.
//! * [`crystal_ticks`]: a crystal in the end puts fire in its own block.
//! * [`sitting_knockback`]: a hit on a sitting dragon does not push it.
//! * [`dragon_breath_flame`]: a sitting flaming dragon breathes its cloud.
//! * [`crystal_hurts_dragon`]: a killed crystal hurts the head of the dragon it heals.
//! * [`bottle_dragon_breath`]: a glass bottle drains the flaming dragon's breath cloud.
//! * [`dragon_fireball_breath`]: summoned dragon fireballs hit Alpha and a zombie and leave
//!   their breath clouds at the victims' feet.
//! * [`tnt_crystal_explosion`]: a primed TNT beside a summoned crystal in the end: the blast
//!   removes the crystal and there is no second explosion.
//! * [`bed_hurts_dragon`]: a bed used in the end beside a hovering dragon: its explosion and
//!   the dragon's health loss.
//! * [`player_crystal_hurts_dragon`]: a crystal destroyed by Alpha's hit beside the dragon it
//!   heals: the hurt and the damage source naming Alpha.
//! * [`strafe_needs_sight`]: a strafing dragon whose player is sealed in stone never
//!   charges its fireball.
//! * [`ritual_crystal_explosions`]: the respawn ritual's final explosions, one per crystal.
//! * [`shield_blocks_crystal_explosion`]: a raised shield facing a breaking crystal blocks
//!   its explosion.
//! * [`tnt_crystal_hurts_dragon`]: a crystal destroyed by a TNT blast beside the dragon it
//!   heals: the same total health loss on both servers.
//! * [`dragon_fight_start_26_4`]: the dragon fight's start on Paper 26.4.
//! * [`dragon_contact`]: Alpha first stands at a hovering dragon's head (the head hurt's
//!   `mob_attack` damage and health packets), then under its wing (the push's motion packets).
//! * [`dragon_contact_26_4`]: the same contact with a zombie victim on Paper 26.4.
//! * [`explosives_hurt_dragon`], [`explosives_hurt_dragon_26_4`]: a bed, a respawn anchor,
//!   a crystal Alpha hits, a primed TNT and two creepers (ignited by NBT and lit with flint
//!   and steel), each beside a fresh hovering dragon: its exact health loss, the damage
//!   source and the explosion.
//! * [`player_crystal_hurts_dragon_26_4`]: the healing crystal hit by Alpha on Paper 26.4.
//! * [`dragon_part_hits`], [`dragon_part_hits_26_4`]: a sword blow on the head and on the
//!   body of a hovering dragon and a spear jab at it: the dragon's health after each; then a
//!   Wind Burst mace from a fall onto its head: the burst, the smash and the dragon.
//! * [`dragon_shots`], [`dragon_shots_26_4`]: a bow shot, summoned arrows, a trident and a
//!   snowball at the head and the body of a flying and of a perched dragon: its health, what
//!   becomes of the projectile, the sounds.
//! * [`dragon_targeting`], [`dragon_targeting_26_4`]: a perched scanning dragon beside a
//!   creative, a survival, an invisible and a hidden Alpha, near and far: each phase and the
//!   tick it starts on, up to the takeoff or the charge.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_bosses::/)'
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

use std::fmt::Write as _;

use anyhow::{Context, Result, bail, ensure};
use plank_protocol::packets::play::{
    Attack, ClientTickEnd, InteractionHand, MovePlayerPos, PlayerAction, PlayerActionKind, Punch,
    UseItem,
};
use plank_protocol::types::VarInt;
use plank_testkit::comparison_rules::{sound_shape, without_mob_flags};
use plank_testkit::tick_cases::{TickSetup, command_coordinate};
use plank_types::BlockPos;

use crate::differential_mobs::{
    ALPHA, Lab, Style, differential, differential_with, mask, preamble, setup, uuid_ints,
};

/// The lines a wither build and its charge may show: everything deterministic but the
/// random-driven motion (already hidden by [`Style::QUIET`]).
fn wither_line(l: &str) -> Option<String> {
    if let Some(sound) = sound_shape(l) {
        return Some(sound);
    }
    if l.starts_with("entity_data ") {
        return Some(l.to_owned());
    }
    let kept = l.starts_with("add_entity ")
        || l.starts_with("attributes ")
        || l.starts_with("boss_event ")
        || l.starts_with("level_event ")
        || l.starts_with("block_update ")
        || l.starts_with("section_update ")
        || l.starts_with("entity_event ");
    kept.then(|| l.to_owned())
}

/// A breeze's lines: sounds with the breeze in their name (ambient rolls follow the tick
/// count, which started earlier on one server), spawns without their label or position (the
/// shot direction is drawn), synched data, and the hits' shape.
fn breeze_line(l: &str) -> Option<String> {
    if let Some(sound) = sound_shape(l) {
        if sound.contains("idle") || sound.contains("ambient") {
            return None;
        }
        return sound.contains("breeze").then_some(sound);
    }
    if l.starts_with("add_entity ") {
        let kind = l.split(' ').nth(2).unwrap_or("");
        let after = l.split_once(") ").map_or("", |(_, after)| after);
        return Some(format!("add_entity <e> {kind} {after}"));
    }
    if l.starts_with("entity_data E1 ") {
        return Some(l.to_owned());
    }
    if l.starts_with("attributes E1 ") || l.starts_with("entity_event E1 ") {
        return Some(l.to_owned());
    }
    if l.starts_with("remove ") {
        return Some("remove [<e>]".to_owned());
    }
    // The hits are left out: the shot direction is drawn, so whether the charge hits Alpha
    // (its damage and hurt animation) varies between runs.
    None
}

/// A block entity line with the creaking UUID masked (each server draws its own).
fn mask_creaking_uuid(l: &str) -> String {
    let Some(i) = l.find("creaking: ") else {
        return l.to_owned();
    };
    let rest = &l[i + "creaking: ".len()..];
    let Some(j) = rest.find(']') else {
        return l.to_owned();
    };
    format!("{}creaking: <uuid>{}", &l[..i], &rest[j..])
}

/// A creaking heart's lines: block entity data without its UUID, spawns without their drawn
/// position, block updates, sounds without position or pitch.
fn creaking_line(l: &str) -> Option<String> {
    if let Some(sound) = sound_shape(l) {
        return Some(sound);
    }
    if l.starts_with("block_entity ") {
        return Some(mask_creaking_uuid(l));
    }
    if l.starts_with("add_entity ") {
        // The heart's spawn draws the creaking's position and yaw.
        let l = l.split_once(" rot ").map_or(l, |(head, _)| head);
        return Some(mask(l, " at (", ")"));
    }
    if l.starts_with("entity_data ") {
        return without_mob_flags(l);
    }
    let kept = l.starts_with("attributes ")
        || l.starts_with("block_update ")
        || l.starts_with("section_update ")
        || l.starts_with("level_event ")
        || l.starts_with("entity_event ")
        || l.starts_with("remove ");
    kept.then(|| l.to_owned())
}

/// The dragon fight's first packets: the boss bar (fully decoded, without its UUID) and the
/// spawns of the arena (the dragon and its parts, the crystals), by type only (the dragon's
/// position follows its flight, which started at a different time on each server).
fn dragon_line(l: &str) -> Option<String> {
    if l.starts_with("boss_event ") {
        return Some(l.to_owned());
    }
    if l.starts_with("add_entity ") {
        let kind = l.split(' ').nth(2).unwrap_or("");
        if kind.contains("dragon") || kind == "end_crystal" {
            return Some(format!("add_entity <e> {kind}"));
        }
    }
    None
}

// =============================================================================================
// Wither
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn wither_build() {
    differential("bosses_wither_build", |lab| Box::pin(wither_body(lab)));
}

async fn wither_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    // The soul sand T: the bottom row at y -60, the three-block row at y -59 (the pattern's
    // bottom row must be air, so the build starts one block above the flat ground).
    lab.cmds(&[
        "setblock 4 -60 2 minecraft:soul_sand",
        "setblock 3 -59 2 minecraft:soul_sand",
        "setblock 4 -59 2 minecraft:soul_sand",
        "setblock 5 -59 2 minecraft:soul_sand",
        "tp Alpha 3.5 -60 3.5 0 0",
        "give Alpha minecraft:wither_skeleton_skull 3",
    ])
    .await?;
    lab.steps("base", 3).await?;
    let from = lab.s.records().len();
    // A skull is placed by a player (`setPlacedBy` is what checks the pattern; a `/setblock`
    // would not summon anything).
    for x in 3..=5 {
        lab.s
            .use_on_step_handled(&format!("skull {x}"), ALPHA, BlockPos::new(x, -59, 2), 1)
            .await?;
    }
    lab.steps("charge", 40).await?;
    lab.window(
        "wither built and charging",
        from,
        Style::QUIET,
        &wither_line,
    );

    let positions: Vec<BlockPos> = (3..=5)
        .flat_map(|x| (-60..=-58).map(move |y| BlockPos::new(x, y, 2)))
        .collect();
    let states = lab.s.saved_states(&positions).await?;
    let mut rows: Vec<String> = states
        .iter()
        .map(|(pos, state)| format!("{pos:?} {state}"))
        .collect();
    rows.sort();
    lab.out.push("## pattern blocks after the build".to_owned());
    lab.out
        .extend(rows.into_iter().map(|row| format!("  {row}")));

    lab.cmd("kill @e[type=minecraft:wither]").await?;
    Ok(())
}

// =============================================================================================
// Breeze
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn breeze_chamber() {
    differential("bosses_breeze_chamber", |lab| Box::pin(breeze_body(lab)));
}

async fn breeze_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    // A trial-chamber-like room: tuff bricks shelled around an air pocket, with copper grates
    // in the ceiling.
    lab.cmds(&[
        "fill 1 -61 4 9 -55 12 minecraft:tuff_bricks",
        "fill 2 -60 5 8 -56 11 minecraft:air",
        "fill 4 -55 7 6 -55 9 minecraft:copper_grate",
        "gamemode survival Alpha",
        "effect give Alpha minecraft:resistance infinite 4 true",
        "tp Alpha 5.5 -60 6.5 0 0",
    ])
    .await?;
    lab.steps("room", 3).await?;
    let from = lab.s.records().len();
    lab.summon(
        "breeze",
        "breeze",
        [5.5, -60.0, 10.5],
        "{Tags:[\"m\"],PersistenceRequired:1b}",
    )
    .await?;
    lab.s.run_ticks("fight", 80).await?;
    lab.window("breeze against Alpha", from, Style::QUIET, &breeze_line);
    Ok(())
}

// =============================================================================================
// Creaking heart
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn creaking_heart() {
    // Mushroom fields: natural monster spawning has nothing to spawn, so only the heart's
    // creaking appears while the spawn rules are on.
    differential_with(
        &setup().with_biome("mushroom_fields"),
        "bosses_creaking_heart",
        |lab| Box::pin(creaking_body(lab)),
    );
}

async fn creaking_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    // The spawn of a creaking needs the mob spawning rules on. `time set 18000` (the
    // preamble) makes `creaking_active` true. The area is left wide open so the spawn's
    // random positions find room (the world is mushroom fields: nothing else spawns).
    // The creaking's own sounds reach 16 blocks and its spawn place is drawn up to 16 blocks
    // from the heart on each axis. So the places are narrowed to a fenced pen of 8 blocks
    // around the heart, all within 13 blocks of Alpha: bottom slabs (not a place to spawn on,
    // nor are the fences) cover the rest of the heart's reach.
    lab.cmds(&[
        "fill -12 -60 -14 20 -60 18 minecraft:smooth_stone_slab",
        "fill -5 -60 -7 13 -60 11 minecraft:oak_fence",
        "fill -4 -60 -6 12 -60 10 minecraft:air",
        "setblock 4 -60 2 minecraft:pale_oak_log[axis=y]",
        "setblock 4 -59 2 minecraft:creaking_heart[axis=y]",
        "setblock 4 -58 2 minecraft:pale_oak_log[axis=y]",
        "tp Alpha 4.5 -60 0.5 0 0",
    ])
    .await?;
    // The rules on for a short window only: the heart's spawn attempt runs every tick.
    lab.cmds(&["gamerule spawn_monsters true", "gamerule spawn_mobs true"])
        .await?;
    let from = lab.s.records().len();
    lab.s.run_ticks("heart", 200).await?;
    lab.cmds(&["gamerule spawn_monsters false", "gamerule spawn_mobs false"])
        .await?;
    lab.s.run_ticks("settle", 30).await?;
    // The window covers the fixed ticks only. Whether and when the creaking walks is drawn, so
    // the step is left out of it and required by itself: the scene runs on until this side
    // heard one.
    lab.window("heart awake and spawning", from, Style::QUIET, &|l| {
        creaking_line(l).filter(|l| !l.starts_with("sound entity.creaking.step"))
    });
    lab.require_lines(from, "the heart spawning a creaking", |l| {
        l.starts_with("add_entity") && l.contains("creaking")
    })?;
    let heard = |lab: &Lab<'_>| {
        lab.require_lines(from, "the creaking walking", |l| {
            l.starts_with("sound entity.creaking.step")
        })
    };
    let mut waited = 0;
    while waited < 1200 && heard(lab).is_err() {
        lab.s.run_ticks("waiting for a step", 100).await?;
        waited += 100;
    }
    println!(
        "{:?}: {waited} further ticks until the creaking's step",
        lab.s.kind()
    );
    heard(lab)?;

    let from = lab.s.records().len();
    lab.cmd("setblock 4 -59 2 minecraft:air").await?;
    lab.s.run_ticks("torn down", 60).await?;
    // Removing the heart removes its creaking at once, so no step belongs to the ticks after
    // the command. The command's own record can still hold a step of the ticks before it,
    // and only there the step is left out.
    lab.window_by_record(ALPHA, "heart removed", from, Style::QUIET, &|index, l| {
        creaking_line(l).filter(|l| index != from || !l.starts_with("sound entity.creaking.step"))
    });
    lab.require_lines(from, "the creaking torn down with its heart", |l| {
        l.starts_with("remove ")
    })?;
    Ok(())
}

// =============================================================================================
// Dragon fight
// =============================================================================================

/// The settings of the dimension suites: the nether and the end loaded, all three flat.
fn end_setup() -> TickSetup {
    setup().with_dimensions("minecraft:flat_all_dimensions")
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn dragon_fight_start() {
    differential_with(&end_setup(), "bosses_dragon_fight_start", |lab| {
        Box::pin(dragon_body(lab))
    });
}

async fn dragon_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    // The rules the tick server sets in the overworld are per level on Paper.
    lab.cmds(&[
        "execute in minecraft:the_end run gamerule spawn_monsters false",
        "execute in minecraft:the_end run gamerule spawn_mobs false",
        "execute in minecraft:the_end run gamerule mob_drops false",
        "execute in minecraft:the_end run gamerule mob_griefing false",
        "execute in minecraft:the_end run gamerule respawn_radius 0",
    ])
    .await?;
    let from = lab.s.records().len();
    lab.s
        .command("execute in minecraft:the_end run tp Alpha 10.5 80.0 10.5 0 0")
        .await?;
    lab.steps("arrival", 20).await?;
    lab.s.run_ticks("fight", 60).await?;
    lab.window("dragon fight start", from, Style::QUIET, &dragon_line);
    Ok(())
}

// =============================================================================================
// Dragon fireball and breath cloud
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn dragon_fireball_breath() {
    differential("bosses_dragon_fireball_breath", |lab| {
        Box::pin(dragon_fireball_body(lab))
    });
}

/// A summoned dragon fireball shot down at a survival Alpha and one at a zombie: their
/// flight, the burst level event, the breath clouds they leave (position, radius, waiting
/// flag, dragon breath particle).
async fn dragon_fireball_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmd("gamemode survival Alpha").await?;
    lab.steps("settle", 1).await?;
    let from = lab.s.records().len();
    lab.cmds(&[
        "summon minecraft:zombie 10.5 -60 0.5 {Tags:[\"m\"],NoAI:1b,PersistenceRequired:1b}",
        "summon minecraft:dragon_fireball 0.5 -54 0.5 {Motion:[0.0,-1.0,0.0]}",
        "summon minecraft:dragon_fireball 10.5 -54 0.5 {Motion:[0.0,-1.0,0.0]}",
    ])
    .await?;
    lab.steps("flight", 14).await?;
    lab.window("dragon fireball breath", from, Style::QUIET, &|l| {
        (l != "~tick~").then(|| l.to_owned())
    });
    Ok(())
}

// =============================================================================================
// The end fight:
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn crystal_ticks() {
    differential_with(&end_setup(), "bosses_crystal_ticks", |lab| {
        Box::pin(crystal_body(lab))
    });
}

/// A summoned crystal in the end: its pairing data (beam target, bottom flag) and the fire it
/// puts in its own block.
async fn crystal_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmds(&[
        "execute in minecraft:the_end run gamerule mob_griefing false",
        "execute in minecraft:the_end run fill 90 77 0 110 77 10 minecraft:stone",
        "execute in minecraft:the_end run fill 90 78 0 110 81 10 minecraft:air",
        "execute in minecraft:the_end run tp Alpha 105.5 78 5.5 0 0",
    ])
    .await?;
    lab.steps("settle", 5).await?;
    let from = lab.s.records().len();
    // As a recorded action: what a set-up command sends is in no record.
    lab.s
        .command_step(
            "summon",
            "execute in minecraft:the_end run summon minecraft:end_crystal 100.5 78 5.5 \
             {ShowBottom:0b,beam_target:[0,128,0]}",
        )
        .await?;
    lab.steps("crystal", 3).await?;
    lab.require_lines(from, "the crystal spawned", |l| {
        l.starts_with("add_entity ") && l.contains("end_crystal")
    })?;
    lab.window("crystal", from, Style::QUIET, &|l| {
        let kept = l.starts_with("add_entity ")
            || l.starts_with("entity_data ")
            || l.starts_with("block_update ")
            || l.starts_with("section_update ")
            || l.starts_with("level_event ");
        // The two servers have spawned other entities before, so the labels differ.
        kept.then(|| crate::differential_mobs::norm_labels(l, "<none>"))
    });
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn sitting_knockback() {
    differential("bosses_sitting_knockback", |lab| {
        Box::pin(sitting_knockback_body(lab))
    });
}

/// Alpha hits a sitting (hovering) dragon: it takes the hit but its motion stays, so no motion
/// line appears. A non-sitting dragon's push is a unit test (its flight motion is random).
async fn sitting_knockback_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmds(&[
        "gamemode survival Alpha",
        "give Alpha minecraft:diamond_sword",
    ])
    .await?;
    let dragon = lab
        .summon(
            "m",
            "minecraft:ender_dragon",
            [0.5, -60.0, 2.5],
            "{Tags:[\"m\"],PersistenceRequired:1b,DragonPhase:10}",
        )
        .await?;
    lab.steps("settle", 3).await?;
    let from = lab.s.records().len();
    lab.attack("hit", &dragon).await?;
    lab.steps("after", 5).await?;
    lab.require_lines(from, "the dragon took the hit", |l| {
        l.starts_with("sound ") && l.contains("ender_dragon.hurt")
    })?;
    lab.window("sitting knockback", from, Style::FULL, &|l| {
        if l.starts_with("motion ") {
            return Some(l.to_owned());
        }
        if l.starts_with("sound ") {
            return l
                .contains("ender_dragon.hurt")
                .then(|| sound_shape(l))
                .flatten();
        }
        if l.starts_with("entity_data ") || l.starts_with("entity_event ") {
            let head = if l.starts_with("entity_data ") {
                "entity_data "
            } else {
                "entity_event "
            };
            return Some(mask(l, head, " "));
        }
        None
    });
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn dragon_breath_flame() {
    differential_with(&end_setup(), "bosses_dragon_breath_flame", |lab| {
        Box::pin(dragon_flame_body(lab))
    });
}

/// A sitting flaming dragon above Alpha's platform breathes its cloud where Alpha stands:
/// the cloud's spawn (position, radius 5, 200 ticks, the dragon breath particle, its instant
/// damage at the 0.25 scale). The dragon's flight motion is not compared, only the cloud.
async fn dragon_flame_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmds(&[
        "execute in minecraft:the_end run gamerule spawn_monsters false",
        "execute in minecraft:the_end run gamerule spawn_mobs false",
        "execute in minecraft:the_end run gamerule mob_drops false",
        "execute in minecraft:the_end run gamerule mob_griefing false",
        "execute in minecraft:the_end run fill 90 78 0 110 78 10 minecraft:stone",
        "execute in minecraft:the_end run tp Alpha 100.5 79 5.5 0 0",
        "gamemode survival Alpha",
    ])
    .await?;
    lab.steps("settle", 5).await?;
    let from = lab.s.records().len();
    // The head hangs 6.5 blocks in front (yaw 0 is -Z) and the cloud goes 2.5 further: the
    // dragon at z 14.5 breathes at z 5.5, where Alpha stands.
    lab.cmd(
        "execute in minecraft:the_end run summon minecraft:ender_dragon 100.5 90 14.5 \
         {Tags:[\"m\"],DragonPhase:5,PersistenceRequired:1b,Rotation:[0f,0f]}",
    )
    .await?;
    lab.steps("flame", 14).await?;
    // The data lines name the cloud by its label only, so take the label from its spawn.
    let label = (from..lab.s.records().len())
        .flat_map(|index| lab.record_lines(index, Style::QUIET))
        .find_map(|line| {
            let mut words = line.strip_prefix("add_entity ")?.split(' ');
            let label = words.next()?;
            (words.next()? == "area_effect_cloud").then(|| label.to_owned())
        })
        .context("flame: no breath cloud spawned on this server")?;
    let spawn = format!("add_entity {label} ");
    let data = format!("entity_data {label} ");
    lab.require_lines(from, "the breath cloud's data", |l| l.starts_with(&data))?;
    lab.window("dragon breath flame", from, Style::QUIET, &|l| {
        (l.starts_with(&spawn) || l.starts_with(&data)).then(|| l.to_owned())
    });
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn crystal_hurts_dragon() {
    differential_with(&end_setup(), "bosses_crystal_hurts_dragon", |lab| {
        Box::pin(crystal_hurt_body(lab))
    });
}

/// The fight's dragon is brought to Alpha and held hovering, a crystal is summoned beside it
/// and killed: the head takes 10 explosion damage with the hurt sound. The dragon's
/// nearest-crystal refresh draws from its own random (hence the long wait); the sorted window
/// hides the tick of the hurt.
async fn crystal_hurt_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmds(&[
        "execute in minecraft:the_end run gamerule spawn_monsters false",
        "execute in minecraft:the_end run gamerule spawn_mobs false",
        "execute in minecraft:the_end run gamerule mob_griefing false",
        "execute in minecraft:the_end run tp Alpha 10.5 80.0 10.5 0 0",
        "gamemode survival Alpha",
    ])
    .await?;
    lab.steps("arrival", 20).await?;
    // The dragon comes to Alpha, then stays: the hover phase does not move it.
    lab.cmd("execute in minecraft:the_end run tp @e[type=ender_dragon,limit=1] 10.5 80 10.5")
        .await?;
    lab.cmd("execute in minecraft:the_end run data merge entity @e[type=ender_dragon,limit=1] {DragonPhase:10}")
        .await?;
    lab.cmd(
        "execute in minecraft:the_end run summon minecraft:end_crystal 11.5 80 10.5 {Tags:[\"c\"]}",
    )
    .await?;
    lab.s.run_ticks("wait", 200).await?;
    let from = lab.s.records().len();
    // A command step, not a bare command: the packets it sends (the hurt) are recorded.
    lab.s
        .command_step("kill", "execute in minecraft:the_end run kill @e[tag=c]")
        .await?;
    lab.steps("after", 10).await?;
    lab.require_lines(from, "the dragon was hurt", |l| {
        l.starts_with("sound ") && l.contains("ender_dragon.hurt")
    })?;
    lab.window("crystal hurt", from, Style::QUIET, &|l| {
        if l.starts_with("sound ") {
            return l
                .contains("ender_dragon.hurt")
                .then(|| sound_shape(l))
                .flatten();
        }
        if l.starts_with("entity_data ") || l.starts_with("entity_event ") {
            let head = if l.starts_with("entity_data ") {
                "entity_data "
            } else {
                "entity_event "
            };
            return Some(mask(l, head, " "));
        }
        None
    });
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn bottle_dragon_breath() {
    differential_with(&end_setup(), "bosses_bottle_dragon_breath", |lab| {
        Box::pin(bottle_breath_body(lab))
    });
}

/// Alpha's glass bottle drains the flaming dragon's breath cloud around it: the cloud's
/// radius drops from 5 by 0.5 (its synched data) and the dragon breath sound plays. The
/// dragon's flight motion is not compared.
async fn bottle_breath_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmds(&[
        "execute in minecraft:the_end run gamerule spawn_monsters false",
        "execute in minecraft:the_end run gamerule spawn_mobs false",
        "execute in minecraft:the_end run gamerule mob_drops false",
        "execute in minecraft:the_end run gamerule mob_griefing false",
        "execute in minecraft:the_end run fill 90 78 0 110 78 10 minecraft:stone",
        "execute in minecraft:the_end run tp Alpha 100.5 79 5.5 0 90",
    ])
    .await?;
    lab.steps("settle", 5).await?;
    lab.cmd(
        "execute in minecraft:the_end run summon minecraft:ender_dragon 100.5 90 14.5 \
         {Tags:[\"m\"],DragonPhase:5,PersistenceRequired:1b,Rotation:[0f,0f]}",
    )
    .await?;
    lab.steps("flame", 12).await?;
    // Alpha goes to the flame cloud (the one nearest the dragon).
    lab.cmd(
        "execute in minecraft:the_end at @e[type=ender_dragon,limit=1] run tp Alpha @e[type=area_effect_cloud,sort=nearest,limit=1]",
    )
    .await?;
    lab.cmd("give Alpha minecraft:glass_bottle").await?;
    lab.steps("hold", 3).await?;
    let from = lab.s.records().len();
    let marks = lab.s.begin();
    lab.s
        .session(ALPHA)?
        .use_item(InteractionHand::MainHand, 0.0, 90.0)
        .await?;
    lab.s.end("bottle", &marks).await?;
    lab.steps("after", 2).await?;
    lab.require_lines(from, "the bottle drained the cloud", |l| {
        l.starts_with("sound ") && l.contains("bottle.fill_dragonbreath")
    })?;
    lab.window("bottle", from, Style::QUIET, &|l| {
        if l.starts_with("sound ") {
            return l.contains("bottle.fill").then(|| sound_shape(l)).flatten();
        }
        if l.starts_with("entity_data ") {
            return Some(mask(l, "entity_data ", " "));
        }
        None
    });
    Ok(())
}

// =============================================================================================
// End fight explosions
// =============================================================================================

/// The ids listed by a `remove [E1, E2]` line.
fn removed_labels(l: &str) -> Option<Vec<&str>> {
    let list = l.strip_prefix("remove [")?.strip_suffix(']')?;
    Some(list.split(", ").collect())
}

/// An explosion line reduced to what both servers must agree on: its centre and radius. The
/// block list follows the level random's rays and the particles are drawn from the broken
/// blocks, so neither is compared.
fn explosion_shape(l: &str) -> Option<String> {
    let rest = l.strip_prefix("explode ")?;
    Some(format!(
        "explode {}",
        rest.split_once(" blocks ").map_or(rest, |(head, _)| head)
    ))
}

/// Summons `entity` in `dimension` at `at` with `nbt` (the console source is in the overworld,
/// so the command needs the dimension prefix), recorded as `label`, and returns the label the
/// first player's `add_entity` line gave it.
async fn summon_in(
    lab: &mut Lab<'_>,
    label: &str,
    dimension: &str,
    entity: &str,
    at: [f64; 3],
    nbt: &str,
) -> Result<String> {
    let command = format!(
        "execute in {dimension} run summon minecraft:{entity} {} {} {} {nbt}",
        command_coordinate(at[0]),
        command_coordinate(at[1]),
        command_coordinate(at[2])
    );
    let answer = lab.s.command_step(label, &command).await?;
    if !answer.to_ascii_lowercase().contains("summoned") {
        bail!("`{command}` answered {answer:?}");
    }
    let record = lab.s.records().last().context("summon recorded nothing")?;
    let step = record
        .players
        .first()
        .context("summon recorded no player")?;
    step.lines
        .iter()
        .find_map(|l| {
            let mut words = l.split(' ');
            let kind = words.next()?;
            let spawn = words.next()?;
            let type_name = words.next()?;
            (kind == "add_entity" && type_name == entity).then(|| spawn.to_owned())
        })
        .with_context(|| format!("{label}: no add_entity for {entity}"))
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn tnt_crystal_explosion() {
    differential_with(&end_setup(), "bosses_tnt_crystal_explosion", |lab| {
        Box::pin(tnt_crystal_body(lab))
    });
}

/// A primed TNT next to a summoned crystal in the end, away from the fight's spikes: the blast
/// removes the crystal and there is no second explosion. Each server must show the explosion,
/// its block damage and the crystal's removal (two empty traces would be equal but prove
/// nothing), and exactly one explosion. The block list of the explosion is drawn from the
/// level random, so the explosion line is compared by its centre and radius only.
async fn tnt_crystal_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmds(&[
        "execute in minecraft:the_end run gamerule spawn_monsters false",
        "execute in minecraft:the_end run gamerule spawn_mobs false",
        "execute in minecraft:the_end run gamerule mob_griefing false",
        // On the flat end ground first, so the chunks around the platform are loaded.
        "execute in minecraft:the_end run tp Alpha 106.5 -60 5.5 0 0",
    ])
    .await?;
    lab.steps("arrival", 20).await?;
    lab.cmds(&[
        "execute in minecraft:the_end run fill 90 77 0 110 77 10 minecraft:stone",
        "execute in minecraft:the_end run fill 90 78 0 110 81 10 minecraft:air",
        "execute in minecraft:the_end run tp Alpha 106.5 78 5.5 0 0",
    ])
    .await?;
    lab.steps("settle", 5).await?;
    // Both stand exactly on the stone (no motion, so the TNT neither falls nor drifts).
    let tnt = summon_in(
        lab,
        "tnt",
        "minecraft:the_end",
        "tnt",
        [100.5, 78.0, 5.5],
        "{fuse:8s,Motion:[0.0d,0.0d,0.0d]}",
    )
    .await?;
    let crystal = summon_in(
        lab,
        "crystal",
        "minecraft:the_end",
        "end_crystal",
        [102.5, 78.0, 5.5],
        "{Tags:[\"c\"],ShowBottom:0b}",
    )
    .await?;
    let from = lab.s.records().len();
    lab.steps("fuse", 20).await?;
    lab.require_lines(from, "the TNT exploded", |l| l.starts_with("explode "))?;
    lab.require_lines(from, "the blast reached blocks", |l| {
        l.split_once(" blocks ")
            .map(|(_, rest)| rest)
            .and_then(|rest| rest.split(' ').next())
            .and_then(|count| count.parse::<u32>().ok())
            .is_some_and(|count| count > 0)
    })?;
    lab.require_lines(from, "the crystal was removed", |l| {
        removed_labels(l).is_some_and(|ids| ids.contains(&crystal.as_str()))
    })?;
    let explosions = (from..lab.s.records().len())
        .flat_map(|index| lab.record_lines(index, Style::QUIET))
        .filter(|l| l.starts_with("explode "))
        .count();
    ensure!(
        explosions == 1,
        "{explosions} explosions, expected only the TNT's"
    );
    let map = move |l: &str| {
        if let Some(shape) = explosion_shape(l) {
            return Some(shape);
        }
        let ids = removed_labels(l)?;
        if ids.contains(&crystal.as_str()) {
            return Some("remove [crystal]".to_owned());
        }
        if ids.contains(&tnt.as_str()) {
            return Some("remove [tnt]".to_owned());
        }
        None
    };
    lab.window("the TNT blast", from, Style::QUIET, &map);
    Ok(())
}

/// The health of the entity tagged `tag`, read with `data get` in the end. Paper answers
/// `Ender Dragon has the following entity data: 200.0f` (Plank the same message), so only the
/// number is used.
async fn health(lab: &mut Lab<'_>, tag: &str) -> Result<f32> {
    let answer = lab
        .cmd(&format!(
            "execute in minecraft:the_end run data get entity @e[tag={tag},limit=1] Health"
        ))
        .await?;
    answer
        .rsplit(|c: char| !matches!(c, '0'..='9' | '.' | '-'))
        .find(|token| !token.is_empty())
        .with_context(|| format!("no health number in {answer:?}"))?
        .parse()
        .with_context(|| format!("no health number in {answer:?}"))
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn bed_hurts_dragon() {
    differential_with(&end_setup(), "bosses_bed_hurts_dragon", |lab| {
        Box::pin(bed_hurts_body(lab))
    });
}

/// A bed used in the end next to a hovering dragon: the bed explodes and the dragon's health,
/// read with `data get` before and after, drops by the same amount on both servers. The
/// explosion's own line is required on each server (the blocks it breaks are random).
async fn bed_hurts_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmds(&[
        "execute in minecraft:the_end run gamerule spawn_monsters false",
        "execute in minecraft:the_end run gamerule spawn_mobs false",
        "execute in minecraft:the_end run gamerule mob_griefing false",
        "execute in minecraft:the_end run fill 90 77 0 110 77 10 minecraft:stone",
        "execute in minecraft:the_end run fill 90 78 0 110 81 10 minecraft:air",
        "execute in minecraft:the_end run tp Alpha 100.5 78 7.5 0 0",
    ])
    .await?;
    lab.steps("settle", 3).await?;
    // The hover phase (10) is a sitting phase that keeps the dragon where it is.
    lab.cmd(
        "execute in minecraft:the_end run summon minecraft:ender_dragon 103.5 78 5.5 \
         {Tags:[\"d\"],PersistenceRequired:1b,DragonPhase:10}",
    )
    .await?;
    lab.cmds(&[
        "execute in minecraft:the_end run setblock 100 78 4 minecraft:red_bed[facing=south,part=foot]",
        "execute in minecraft:the_end run setblock 100 78 5 minecraft:red_bed[facing=south,part=head]",
    ])
    .await?;
    lab.steps("settle", 3).await?;
    let before = health(lab, "d").await?;
    let from = lab.s.records().len();
    lab.s
        .use_on_step_handled("bed", ALPHA, BlockPos::new(100, 78, 5), 1)
        .await?;
    lab.steps("after", 5).await?;
    let after = health(lab, "d").await?;
    lab.require_lines(from, "the bed exploded", |l| l.starts_with("explode "))?;
    ensure!(
        after < before,
        "the dragon took no damage: {before} -> {after}"
    );
    lab.out.push("## bed explosion".to_owned());
    lab.out.push(format!("  dragon health before {before}"));
    lab.out.push(format!("  dragon health after {after}"));
    lab.out.push(format!("  dragon lost {}", before - after));
    Ok(())
}

/// A `damage_event` reduced to its damage type and cause: the victim and direct entity are
/// labels of each server's spawn order, and the source position is where the blast was.
fn damage_line(l: &str) -> Option<String> {
    let rest = l.strip_prefix("damage_event ")?;
    let mut tokens = rest.splitn(5, ' ');
    let _victim = tokens.next()?;
    let kind = tokens.next()?;
    let keyword = tokens.next()?;
    let cause = tokens.next()?;
    Some(format!("damage_event <victim> {kind} {keyword} {cause}"))
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn player_crystal_hurts_dragon() {
    differential_with(&end_setup(), "bosses_player_crystal_hurts_dragon", |lab| {
        Box::pin(player_crystal_body(lab))
    });
}

/// The fight's dragon is brought to Alpha and held hovering (as in [`crystal_hurts_dragon`]),
/// a crystal is summoned beside it and Alpha hits the crystal: the dragon is hurt and a
/// damage event names Alpha. The dragon's nearest-crystal refresh draws from its own random,
/// hence the long wait; the sorted window hides the tick of the hurt. The dragon's synched
/// health is not compared: its parts follow its flight history, which is drawn from its own
/// random, so the explosion's damage to each part differs between the two runs.
async fn player_crystal_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmds(&[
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
    let crystal = summon_in(
        lab,
        "crystal",
        "minecraft:the_end",
        "end_crystal",
        [11.5, 80.0, 10.5],
        "{Tags:[\"c\"]}",
    )
    .await?;
    lab.s.run_ticks("wait", 200).await?;
    let from = lab.s.records().len();
    lab.attack("hit", &crystal).await?;
    lab.steps("after", 10).await?;
    lab.require_lines(from, "the dragon was hurt", |l| {
        l.starts_with("sound ") && l.contains("ender_dragon.hurt")
    })?;
    lab.require_lines(from, "the damage source names Alpha", |l| {
        l.starts_with("damage_event ") && l.contains("@Alpha")
    })?;
    lab.window("player crystal hurt", from, Style::QUIET, &|l| {
        if l.starts_with("sound ") {
            return l
                .contains("ender_dragon.hurt")
                .then(|| sound_shape(l))
                .flatten();
        }
        if l.starts_with("damage_event ") {
            return damage_line(l);
        }
        None
    });
    Ok(())
}

// ======================================================================================

// End fight review rows
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn strafe_needs_sight() {
    differential_with(&end_setup(), "bosses_strafe_needs_sight", |lab| {
        Box::pin(strafe_sight_body(lab))
    });
}

/// The fight's dragon (in its spawn holding pattern) links a crystal beside it; Alpha
/// seals himself in a stone box (his eye can never be seen from outside it — the dragon's
/// eye rides 6.8 above its feet, above the pocket) and the crystal is killed, which turns
/// the dragon to strafing Alpha. Officially the fireball charge only rises with line of
/// sight, so no dragon fireball is ever shot at the sealed player.
async fn strafe_sight_body(lab: &mut Lab<'_>) -> Result<()> {
    // Only spawns and saved values are read, and the dragon moves all the time.
    lab.s.set_movement_quiet(true);
    preamble(lab).await?;
    lab.cmds(&[
        "execute in minecraft:the_end run gamerule spawn_monsters false",
        "execute in minecraft:the_end run gamerule spawn_mobs false",
        "execute in minecraft:the_end run gamerule mob_griefing false",
        "execute in minecraft:the_end run tp Alpha 10.5 80.0 10.5 0 0",
        "gamemode survival Alpha",
        // The open box leaves him under the dragon's fire for as long as it takes; nothing of
        // his is compared here.
        "effect give Alpha minecraft:resistance infinite 4 true",
    ])
    .await?;
    lab.steps("arrival", 20).await?;
    lab.cmds(&[
        "execute in minecraft:the_end run tp @e[type=ender_dragon,limit=1] 30.5 80 10.5",
        "execute in minecraft:the_end run fill 8 86 8 13 92 13 minecraft:stone",
        "execute in minecraft:the_end run fill 10 88 10 11 89 11 minecraft:air",
        "execute in minecraft:the_end run tp Alpha 10.5 88 10.5 0 0",
    ])
    .await?;
    lab.cmd(
        "execute in minecraft:the_end run summon minecraft:end_crystal 31.5 80 10.5 {Tags:[\"c\"]}",
    )
    .await?;
    lab.cmd("execute in minecraft:the_end run tag @e[type=ender_dragon,limit=1] add d")
        .await?;
    // The dragon stays in its spawn holding pattern; keep teleporting it beside the
    // crystal so the healing link forms and stays (a /data merge would reset it), then
    // the crystal breaks: the dragon strafes at Alpha.
    for _ in 0..30 {
        lab.cmd("execute in minecraft:the_end run tp @e[type=ender_dragon,limit=1] 30.5 80 10.5")
            .await?;
        lab.s.run_ticks("wait", 10).await?;
    }
    let phase_before = dragon_phase(lab).await?;
    let before = health(lab, "d").await?;
    let from = lab.s.records().len();
    lab.s
        .command_step("kill", "execute in minecraft:the_end run kill @e[tag=c]")
        .await?;
    lab.steps("hurt", 10).await?;
    let after = health(lab, "d").await?;
    ensure!(
        (before - after - 10.0).abs() < 0.001,
        "the crystal's head hit: {before} -> {after}"
    );
    lab.require_lines(from, "the dragon was hurt by the crystal", |l| {
        l.starts_with("sound ") && l.contains("ender_dragon.hurt")
    })?;
    // Without this the lack of a fireball says nothing: phase 1 is the strafe.
    let phase = dragon_phase(lab).await?;
    ensure!(
        phase == 1,
        "after the crystal: phase {phase}, not the strafe (before it: {phase_before})"
    );
    let from = lab.s.records().len();
    lab.steps("strafe", 300).await?;
    let fireballs = dragon_fireballs(lab, from);
    ensure!(
        fireballs == 0,
        "{fireballs} dragon fireballs shot at a player with no line of sight"
    );
    let phase = dragon_phase(lab).await?;
    ensure!(phase == 1, "the sealed strafe ended: phase {phase}");
    lab.out.push("sealed: strafing, no fireball".to_owned());
    // The control: walls and roof gone, the floor kept, the same strafe must shoot.
    lab.cmd("execute in minecraft:the_end run fill 8 88 8 13 92 13 minecraft:air")
        .await?;
    let from = lab.s.records().len();
    for stretch in 0..60 {
        lab.s
            .run_ticks(&format!("open strafe {stretch}"), 20)
            .await?;
        if dragon_fireballs(lab, from) > 0 {
            lab.out.push("open: a fireball".to_owned());
            return Ok(());
        }
    }
    anyhow::bail!("open strafe: no dragon fireball within 1200 ticks of opening the box")
}

/// The dragon fireballs Alpha saw spawn in the records from `from`.
fn dragon_fireballs(lab: &Lab<'_>, from: usize) -> usize {
    (from..lab.s.records().len())
        .flat_map(|index| lab.record_lines(index, Style::QUIET))
        .filter(|l| l.starts_with("add_entity ") && l.contains("dragon_fireball"))
        .count()
}

/// The `DragonPhase` of the dragon tagged `d`.
async fn dragon_phase(lab: &mut Lab<'_>) -> Result<i32> {
    let answer = lab
        .cmd("execute in minecraft:the_end run data get entity @e[tag=d,limit=1] DragonPhase")
        .await?;
    answer
        .split_once("data: ")
        .and_then(|(_, value)| value.parse().ok())
        .with_context(|| format!("the dragon's phase: {answer:?}"))
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn ritual_crystal_explosions() {
    differential_with(&end_setup(), "bosses_ritual_crystal_explosions", |lab| {
        Box::pin(ritual_body(lab))
    });
}

/// The dragon is killed, Alpha places a crystal by hand on the bedrock at each side of
/// the portal (the flat world's rim block), and the respawn ritual runs: its final step
/// explodes every ritual crystal at its own position.
async fn ritual_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmds(&[
        "execute in minecraft:the_end run gamerule spawn_monsters false",
        "execute in minecraft:the_end run gamerule spawn_mobs false",
        "execute in minecraft:the_end run gamerule mob_griefing false",
        "execute in minecraft:the_end run tp Alpha 10.5 80.0 10.5 0 0",
        "give Alpha minecraft:end_crystal 64",
    ])
    .await?;
    lab.steps("arrival", 20).await?;
    lab.cmd("execute in minecraft:the_end run kill @e[type=ender_dragon,limit=1]")
        .await?;
    lab.steps("death", 260).await?;
    lab.cmd("execute in minecraft:the_end run forceload add -1 -1 1 1")
        .await?;
    lab.steps("loaded", 20).await?;
    let from = lab.s.records().len();
    // Alpha stands beside each bedrock (the item refuses a placement whose box contains
    // an entity, Alpha included). The flat end's surface block is at y 3 (the end
    // dimension builds from y 0), so the rim bedrock sits there; y 2 is tried first and
    // refused (its top face is covered), y 3 places.
    let mut placed = 0;
    for (dx, dz, ax, az) in [(3, 0, 5, 0), (0, 3, 0, 5), (-3, 0, -5, 0), (0, -3, 0, -5)] {
        for y in [2, 3] {
            lab.cmd(&format!(
                "execute in minecraft:the_end run setblock {dx} {y} {dz} minecraft:bedrock"
            ))
            .await?;
            lab.cmd(&format!(
                "execute in minecraft:the_end run tp Alpha {}.5 {} {}.5 0 0",
                ax,
                y + 1,
                az
            ))
            .await?;
            lab.s
                .use_on_step_handled(
                    &format!("crystal {dx} {y} {dz}"),
                    ALPHA,
                    BlockPos::new(dx, y, dz),
                    1,
                )
                .await?;
            placed += 1;
        }
    }
    ensure!(placed == 8, "placed {placed}");
    let count_explosions = |lab: &Lab<'_>| {
        (from..lab.s.records().len())
            .flat_map(|index| lab.record_lines(index, Style::QUIET))
            .filter(|l| l.starts_with("explode ") && l.contains(" r 6 "))
            .count()
    };
    let mut explosions = 0;
    for chunk in 0..16 {
        lab.steps(&format!("ritual {chunk}"), 50).await?;
        explosions = count_explosions(lab);
        if explosions >= 4 {
            break;
        }
    }
    ensure!(
        explosions >= 4,
        "{explosions} ritual explosions, expected at least one per side"
    );
    lab.window("the ritual explosions", from, Style::QUIET, &|l| {
        (l.starts_with("explode ") && l.contains(" r 6 "))
            .then(|| explosion_shape(l))
            .flatten()
    });
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn shield_blocks_crystal_explosion() {
    differential_with(&end_setup(), "bosses_shield_blocks_crystal", |lab| {
        Box::pin(shield_crystal_body(lab))
    });
}

/// Alpha raises a shield facing a crystal two blocks east and the crystal is broken by a
/// `/damage` naming Alpha: the explosion's damage event carries the crystal as its source
/// position (the direct entity, removed), which is what the shield's blocking angle reads,
/// and Alpha's health lines show the blocked blast. Alpha stays creative until the last
/// moment (a survival player idling through the settles would be kicked for floating).
async fn shield_crystal_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmds(&[
        "execute in minecraft:the_end run gamerule spawn_monsters false",
        "execute in minecraft:the_end run gamerule spawn_mobs false",
        "execute in minecraft:the_end run gamerule mob_griefing false",
        "execute in minecraft:the_end run fill 90 77 0 110 77 10 minecraft:stone",
        "execute in minecraft:the_end run fill 90 78 0 110 81 10 minecraft:air",
        "execute in minecraft:the_end run tp Alpha 100.5 78 5.5 -90 0",
        "execute in minecraft:the_end run item replace entity Alpha weapon.offhand \
         with minecraft:shield",
        "execute in minecraft:the_end run effect give Alpha minecraft:resistance 60 4 true",
    ])
    .await?;
    lab.steps("settle", 5).await?;
    summon_in(
        lab,
        "crystal",
        "minecraft:the_end",
        "end_crystal",
        [102.5, 78.0, 5.5],
        "{Tags:[\"c\"]}",
    )
    .await?;
    lab.steps("crystal settle", 3).await?;
    lab.cmd("gamemode survival Alpha").await?;
    lab.s
        .session(ALPHA)?
        .use_item(InteractionHand::OffHand, -90.0, 0.0)
        .await?;
    lab.steps("raised", 10).await?;
    let from = lab.s.records().len();
    lab.s
        .command_step(
            "damage",
            "execute in minecraft:the_end run damage @e[tag=c,limit=1] 1 \
             minecraft:player_attack by Alpha",
        )
        .await?;
    lab.steps("blast", 10).await?;
    lab.require_lines(from, "the crystal exploded", |l| l.starts_with("explode "))?;
    lab.window(
        "crystal blast on a raised shield",
        from,
        Style::QUIET,
        &|l| {
            if let Some(rest) = l.strip_prefix("damage_event ") {
                let mut tokens = rest.splitn(4, ' ');
                let _victim = tokens.next()?;
                let kind = tokens.next()?;
                let _cause_word = tokens.next()?;
                let tail = tokens.next()?;
                return Some(format!("damage_event <victim> {kind} cause {tail}"));
            }
            if l.starts_with("set_health ") {
                return Some(mask(l, "set_health ", " "));
            }
            None
        },
    );
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn tnt_crystal_hurts_dragon() {
    differential_with(&end_setup(), "bosses_tnt_crystal_hurts_dragon", |lab| {
        Box::pin(tnt_crystal_dragon_body(lab))
    });
}

/// The fight's hovering dragon heals from a crystal behind it; primed TNT beyond the
/// crystal destroys it in the blast. The dragon is hurt by the blast (body) and by the
/// crystal's head hit, told inside the crystal's hurt as officially: on both servers the
/// loss exceeds the crystal's 10 alone.
async fn tnt_crystal_dragon_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmds(&[
        "execute in minecraft:the_end run gamerule spawn_monsters false",
        "execute in minecraft:the_end run gamerule spawn_mobs false",
        "execute in minecraft:the_end run gamerule mob_griefing false",
        "execute in minecraft:the_end run tp Alpha 20.5 80.0 20.5 0 0",
        "execute in minecraft:the_end run fill 8 79 0 14 79 12 minecraft:stone",
        "execute in minecraft:the_end run fill 18 79 18 22 79 22 minecraft:stone",
        "gamemode survival Alpha",
    ])
    .await?;
    lab.steps("arrival", 20).await?;
    // The dragon faces +z (yaw 180) with its head away from the crystal end, so the TNT
    // blast reaches its body but not its head: the head takes only the crystal's hit.
    lab.cmds(&[
        "execute in minecraft:the_end run tp @e[type=ender_dragon,limit=1] 10.5 80 5.5 180 0",
        "execute in minecraft:the_end run data merge entity @e[type=ender_dragon,limit=1] \
         {DragonPhase:10}",
        "execute in minecraft:the_end run tag @e[type=ender_dragon,limit=1] add d",
    ])
    .await?;
    lab.steps("settle", 20).await?;
    lab.cmd(
        "execute in minecraft:the_end run summon minecraft:end_crystal 10.5 80 3.5 {Tags:[\"c\"]}",
    )
    .await?;
    lab.s.run_ticks("wait", 200).await?;
    lab.cmd(
        "execute in minecraft:the_end run summon minecraft:tnt 10.5 80 1.5 \
         {fuse:8s,Motion:[0.0d,0.0d,0.0d]}",
    )
    .await?;
    let before = health(lab, "d").await?;
    let from = lab.s.records().len();
    lab.steps("fuse", 30).await?;
    let after = health(lab, "d").await?;
    lab.require_lines(from, "the dragon was hurt", |l| {
        l.starts_with("sound ") && l.contains("ender_dragon.hurt")
    })?;
    ensure!(
        after < before,
        "the dragon took no damage: {before} -> {after}"
    );
    // The blast reaches the body (a few health through the body rule) but not the head,
    // so losing more than the crystal's 10 head damage proves the head hit landed on top
    // of the blast damage, on both servers.
    lab.out.push("## TNT crystal blast".to_owned());
    lab.out.push(format!(
        "  dragon lost over 10 health: {}",
        before - after > 10.0
    ));
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper 26.4 beside an in-process Plank in 26.4 mode"]
fn dragon_fight_start_26_4() {
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    let mut setup = end_setup();
    setup.version = plank_data::GameVersion::V26_4;
    differential_with(&setup, "bosses_dragon_fight_start_26_4", |lab| {
        Box::pin(dragon_body_26_4(lab))
    });
}

/// [`dragon_body`] on 26.4, stepping one tick at a time after the dimension change: the
/// `ticking_step` delimiter must arrive in the end too. The fight itself then runs in bulk
/// ticks.
async fn dragon_body_26_4(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmds(&[
        "execute in minecraft:the_end run gamerule spawn_monsters false",
        "execute in minecraft:the_end run gamerule spawn_mobs false",
        "execute in minecraft:the_end run gamerule mob_drops false",
        "execute in minecraft:the_end run gamerule mob_griefing false",
        "execute in minecraft:the_end run gamerule respawn_radius 0",
    ])
    .await?;
    let from = lab.s.records().len();
    lab.s
        .commands(&[
            "execute in minecraft:the_end run forceload add -8 -8 8 8",
            "execute in minecraft:the_end run tp Alpha 10.5 80.0 10.5 0 0",
        ])
        .await?;
    lab.steps("arrival", 20).await?;
    lab.s.run_ticks("fight", 60).await?;
    lab.window("dragon fight start", from, Style::QUIET, &dragon_line);
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn dragon_contact() {
    differential_with(&end_setup(), "bosses_dragon_contact", |lab| {
        Box::pin(dragon_contact_body(lab))
    });
}

/// A motion packet with its horizontal components exact and the vertical one hidden: the
/// scripted client's fall timing between the teleport and the tick differs between the
/// servers (measured: the y velocity after the same head knockback), while the pushes being
/// compared here are horizontal. The entity label is hidden (the servers number their
/// entities differently).
fn dragon_contact_motion_line(l: &str) -> Option<String> {
    let rest = l.strip_prefix("motion ")?;
    let (_label, coords) = rest.split_once(' ')?;
    let inner = coords.strip_prefix('(')?.strip_suffix(')')?;
    let mut parts = inner.split(", ");
    let x = parts.next()?;
    let _y = parts.next()?;
    let z = parts.next()?;
    Some(format!("motion <e> ({x}, *, {z})"))
}

/// The position of the entity tagged `tag`, read with `data get` in the end (the wing push's
/// displacement, which no packet to the watcher records).
async fn dragon_contact_pos(lab: &mut Lab<'_>, tag: &str) -> Result<[f64; 3]> {
    let answer = lab
        .cmd(&format!(
            "execute in minecraft:the_end run data get entity @{tag} Pos"
        ))
        .await?;
    let list = answer
        .split('[')
        .nth(1)
        .with_context(|| format!("no position list in {answer:?}"))?;
    let mut pos = [0.0; 3];
    for (slot, value) in pos.iter_mut().zip(list.split(", ").take(3)) {
        *slot = value
            .trim_end_matches(['d', ']'])
            .parse()
            .with_context(|| format!("no position number in {answer:?}"))?;
    }
    Ok(pos)
}

/// A zombie victim's contact lines: the `mob_attack` damage event (labels hidden), its exact
/// synced health, its hurt animation shape, and its motion.
fn dragon_contact_zombie_line(l: &str) -> Option<String> {
    if l.starts_with("damage_event ") && l.contains(" mob_attack ") {
        return Some("damage_event <victim> mob_attack".to_owned());
    }
    if l.starts_with("hurt_animation ") {
        return Some(mask(l, "hurt_animation ", " "));
    }
    if let Some(line) = dragon_contact_motion_line(l) {
        return Some(line);
    }
    if l.starts_with("entity_data ") {
        for token in l.split(", ") {
            let token = token.trim_matches(|c| c == '[' || c == ']');
            if let Some(health) = token.strip_prefix("9=") {
                return Some(format!("entity_data <e> [9={health}]"));
            }
        }
    }
    None
}

/// The contact lines of [`dragon_contact_body`]: the head hurt's damage event (the dragon's
/// cause hidden), Alpha's exact health and hurt animation after it, and its motion.
fn dragon_contact_health_line(l: &str) -> Option<String> {
    if l.starts_with("damage_event @Alpha mob_attack") {
        return Some("damage_event @Alpha mob_attack".to_owned());
    }
    if l.starts_with("set_health ") || l.starts_with("hurt_animation @Alpha") {
        return Some(l.to_owned());
    }
    dragon_contact_motion_line(l)
}

/// Alpha's saved health, exhaustion and saturation, also printed with `when`.
async fn exhaustion(lab: &mut Lab<'_>, when: &str) -> Result<String> {
    let mut values = Vec::new();
    for field in ["Health", "foodExhaustionLevel", "foodSaturationLevel"] {
        let answer = lab.cmd(&format!("data get entity Alpha {field}")).await?;
        let value = answer.rsplit_once(": ").map(|(_, value)| value.to_owned());
        let value = value.with_context(|| format!("no {field} in {answer:?}"))?;
        values.push(format!("{field} {value}"));
    }
    let values = values.join(", ");
    println!("{:?}: {when}: {values}", lab.s.kind());
    Ok(values)
}

/// Alpha stands at a hovering dragon's head, then under its wing. The dragon hovers at
/// (100.5, 79, 12) facing -Z, so its head hangs at (100.5, 78, 5.5) with Alpha's platform
/// under it, and wing1's inflated box covers (104.5, 78, 12.5). The head phase compares the
/// head hurt's packets (the contact tick only: the end level's difficulty scaling is the
/// same on both servers; the second tick's cooldown outcome is not part of the contact);
/// the wing phase (the dragon sits, so no wing damage) compares the push's
/// motion packets on a zombie under the wing.
async fn dragon_contact_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    exhaustion(lab, "at the start").await?;
    // Players heal in wall time while the game is frozen, which would add heal lines.
    lab.s
        .rule_off("minecraft:the_end", "natural_health_regeneration")
        .await?;
    lab.cmds(&[
        "execute in minecraft:the_end run gamerule spawn_monsters false",
        "execute in minecraft:the_end run gamerule spawn_mobs false",
        "execute in minecraft:the_end run gamerule mob_griefing false",
        "execute in minecraft:the_end run fill 90 77 0 110 77 18 minecraft:stone",
        "execute in minecraft:the_end run fill 90 78 0 110 86 18 minecraft:air",
        "execute in minecraft:the_end run tp Alpha 95.5 78 2.5 0 0",
        "gamemode survival Alpha",
    ])
    .await?;
    // The level change restarts the client-load timer (60 ticks): wait it out (or the
    // client's own player_loaded, whichever lands first) so the head hurt is not
    // refused as not-yet-loaded under load.
    lab.steps("arrival", 80).await?;
    exhaustion(lab, "after the arrival").await?;
    lab.cmd(
        "execute in minecraft:the_end run summon minecraft:ender_dragon 100.5 79 12 \
         {Tags:[\"d\"],DragonPhase:10,PersistenceRequired:1b,Rotation:[0f,0f]}",
    )
    .await?;
    // Let the parts settle: the head contact reads the previous tick's head box.
    lab.steps("settle", 3).await?;
    lab.cmd("execute in minecraft:the_end run tp Alpha 100.5 78 5.5 0 0")
        .await?;
    // The head hurt's exhaustion can take the last of a saturation point, so both players
    // must reach it with the same food data. The earlier readings are printed to say when a
    // difference arose.
    let before = exhaustion(lab, "before the head contact").await?;
    lab.out
        .push(format!("food data before the head contact: {before}"));
    // The window is the contact tick only (the teleport's own record is not part of the
    // contact).
    let from = lab.s.records().len();
    lab.steps("head", 1).await?;
    lab.require_lines(from, "the head hurt Alpha", |l| {
        l.starts_with("damage_event @Alpha mob_attack")
    })?;
    lab.window(
        "dragon head contact",
        from,
        Style::FULL,
        &dragon_contact_health_line,
    );
    // The wing phase pushes a zombie under wing1: a push to the scripted Alpha sends no
    // packet on either server (its client-reported position is authoritative and a bare
    // push carries no velocity sync), while a mob's push shows in its tracker motion.
    lab.cmd("gamemode spectator Alpha").await?;
    lab.cmd("execute in minecraft:the_end run tp Alpha 95.5 78 2.5 0 0")
        .await?;
    let from = lab.s.records().len();
    lab.cmd(
        "execute in minecraft:the_end run summon minecraft:zombie 104.5 78 12.5 \
         {Tags:[\"z\"],PersistenceRequired:1b}",
    )
    .await?;
    lab.steps("wing", 2).await?;
    let pos = dragon_contact_pos(lab, "e[tag=z,limit=1]").await?;
    lab.out.push(format!(
        "zombie east displacement over 1: {}",
        pos[0] - 104.5 > 1.0
    ));
    lab.window(
        "dragon wing push",
        from,
        Style::FULL,
        &dragon_contact_zombie_line,
    );
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper 26.4 beside an in-process Plank in 26.4 mode"]
fn dragon_contact_26_4() {
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    let mut setup = end_setup();
    setup.version = plank_data::GameVersion::V26_4;
    differential_with(&setup, "bosses_dragon_contact_26_4", |lab| {
        Box::pin(dragon_contact_body_26_4(lab))
    });
}

/// The 26.4 lane of [`dragon_contact_body`]: bulk ticks instead of per-tick steps, whose
/// delimiter the 26.4 client session does not surface after the dimension change.
async fn dragon_contact_body_26_4(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmds(&[
        "execute in minecraft:the_end run gamerule spawn_monsters false",
        "execute in minecraft:the_end run gamerule spawn_mobs false",
        "execute in minecraft:the_end run gamerule mob_griefing false",
        "gamemode spectator Alpha",
    ])
    .await?;
    lab.s
        .commands(&[
            "execute in minecraft:the_end run forceload add 5 0 6 1",
            "execute in minecraft:the_end run tp Alpha 95.5 78 2.5 0 0",
        ])
        .await?;
    lab.s
        .settle_chunks(std::time::Duration::from_secs(1))
        .await?;
    lab.s.wait(std::time::Duration::from_secs(10)).await?;
    lab.s.run_ticks("arrival", 80).await?;
    // The platform fills run only once the chunks are loaded (before that a fill into an
    // unloaded chunk places nothing, and the zombie would fall through the head's box).
    for fill in [
        "execute in minecraft:the_end run fill 90 77 0 110 77 18 minecraft:stone",
        "execute in minecraft:the_end run fill 90 78 0 110 86 18 minecraft:air",
    ] {
        let answer = lab.cmd(fill).await?;
        ensure!(answer.contains("filled"), "the fill failed: {answer}");
    }
    lab.s
        .commands(&["execute in minecraft:the_end run tp Alpha 95.5 78 2.5 0 0"])
        .await?;
    lab.s.run_ticks("platform settle", 5).await?;
    lab.s
        .commands(&["execute in minecraft:the_end run summon minecraft:ender_dragon 100.5 79 12 {Tags:[\"d\"],DragonPhase:10,PersistenceRequired:1b,Rotation:[0f,0f]}"])
        .await?;
    lab.s.run_ticks("settle", 10).await?;
    // The head phase hurts a zombie standing at the head (the 26.4 lane's bulk ticks give
    // the scripted client no per-tick move packets around a knockback). The window starts
    // at the summon: the contact begins on the first tick, before any settle could run.
    let from = lab.s.records().len();
    lab.s.commands(&["execute in minecraft:the_end run summon minecraft:zombie 100.5 78 5.5 {Tags:[\"z\"],PersistenceRequired:1b}"])
        .await?;
    lab.s.run_ticks("head", 2).await?;
    // The spectator watcher receives no entity packets in this lane, so the hurt is read
    // back from the zombie itself: its exact health (the head's 10 at the end level's
    // difficulty scaling) and its knockback displacement away from the dragon.
    let health = health(lab, "z").await?;
    lab.out
        .push(format!("zombie health after the head contact: {health}"));
    let pos = dragon_contact_pos(lab, "e[tag=z,limit=1]").await?;
    lab.out.push(format!(
        "zombie displaced from the dragon: {}",
        pos[2] < 5.4
    ));
    lab.window(
        "dragon head contact",
        from,
        Style::FULL,
        &dragon_contact_zombie_line,
    );
    // The wing phase pushes the same zombie under wing1 (the dragon sits: push only).
    let from = lab.s.records().len();
    lab.s
        .commands(&["execute in minecraft:the_end run tp @e[tag=z,limit=1] 104.5 78 12.5"])
        .await?;
    lab.s.run_ticks("wing", 2).await?;
    let pos = dragon_contact_pos(lab, "e[tag=z,limit=1]").await?;
    lab.out.push(format!(
        "zombie east displacement over 1: {}",
        pos[0] - 104.5 > 1.0
    ));
    lab.window(
        "dragon wing push",
        from,
        Style::FULL,
        &dragon_contact_zombie_line,
    );
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn explosives_hurt_dragon() {
    differential_with(&end_setup(), "bosses_explosives_hurt_dragon", |lab| {
        Box::pin(explosives_dragon_body(lab))
    });
}

#[test]
#[ignore = "Docker: a throwaway Paper 26.4 beside an in-process Plank in 26.4 mode"]
fn explosives_hurt_dragon_26_4() {
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    let mut setup = end_setup();
    setup.version = plank_data::GameVersion::V26_4;
    differential_with(&setup, "bosses_explosives_hurt_dragon_26_4", |lab| {
        Box::pin(explosives_dragon_body(lab))
    });
}

#[test]
#[ignore = "Docker: a throwaway Paper 26.4 beside an in-process Plank in 26.4 mode"]
fn player_crystal_hurts_dragon_26_4() {
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    let mut setup = end_setup();
    setup.version = plank_data::GameVersion::V26_4;
    differential_with(&setup, "bosses_player_crystal_hurts_dragon_26_4", |lab| {
        Box::pin(player_crystal_body(lab))
    });
}

/// Where the explosive of each [`explosives_dragon_body`] case stands, beside the dragon.
const EXPLOSIVE_AT: [f64; 3] = [100.5, 78.0, 5.5];

/// Each explosive against its own fresh hovering dragon (so neither the last hit's
/// invulnerable time nor its push reaches the next case): a bed and a charged respawn anchor
/// used in the end, a crystal Alpha hits before the dragon ticks again (so it cannot have
/// linked it as its healing crystal), a primed TNT, a creeper ignited by NBT and one lit
/// with flint and steel. Ticks run in bulk, which both versions' client sessions can follow.
async fn explosives_dragon_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmds(&[
        "execute in minecraft:the_end run gamerule spawn_monsters false",
        "execute in minecraft:the_end run gamerule spawn_mobs false",
        "execute in minecraft:the_end run gamerule mob_griefing false",
    ])
    .await?;
    lab.s
        .commands(&[
            "execute in minecraft:the_end run forceload add 80 -16 127 31",
            "execute in minecraft:the_end run tp Alpha 100.5 78 7.5 0 0",
        ])
        .await?;
    lab.s
        .settle_chunks(std::time::Duration::from_secs(1))
        .await?;
    lab.s.run_ticks("arrival", 80).await?;
    let block = BlockPos::new(100, 78, 5);

    let (before, from) = fresh_dragon(lab).await?;
    lab.cmds(&[
        "execute in minecraft:the_end run setblock 100 78 4 minecraft:red_bed[facing=south,part=foot]",
        "execute in minecraft:the_end run setblock 100 78 5 minecraft:red_bed[facing=south,part=head]",
    ])
    .await?;
    lab.s.use_on_step_handled("bed", ALPHA, block, 1).await?;
    lab.s.run_ticks("bed after", 5).await?;
    blast_result(lab, "bed", before, from, None).await?;

    let (before, from) = fresh_dragon(lab).await?;
    lab.cmd(
        "execute in minecraft:the_end run setblock 100 78 5 minecraft:respawn_anchor[charges=1]",
    )
    .await?;
    lab.s.use_on_step_handled("anchor", ALPHA, block, 1).await?;
    lab.s.run_ticks("anchor after", 5).await?;
    blast_result(lab, "respawn anchor", before, from, None).await?;

    let (before, from) = fresh_dragon(lab).await?;
    let crystal = summon_in(
        lab,
        "crystal",
        "minecraft:the_end",
        "end_crystal",
        EXPLOSIVE_AT,
        "{ShowBottom:0b}",
    )
    .await?;
    lab.attack("hit", &crystal).await?;
    lab.s.run_ticks("crystal after", 5).await?;
    blast_result(lab, "crystal", before, from, Some(&crystal)).await?;

    let (before, from) = fresh_dragon(lab).await?;
    let tnt = summon_in(
        lab,
        "tnt",
        "minecraft:the_end",
        "tnt",
        EXPLOSIVE_AT,
        "{fuse:2s,Motion:[0.0d,0.0d,0.0d]}",
    )
    .await?;
    lab.s.run_ticks("tnt after", 6).await?;
    blast_result(lab, "tnt", before, from, Some(&tnt)).await?;

    let (before, from) = fresh_dragon(lab).await?;
    let creeper = summon_in(
        lab,
        "creeper",
        "minecraft:the_end",
        "creeper",
        EXPLOSIVE_AT,
        "{NoAI:1b,PersistenceRequired:1b,ignited:1b,Fuse:8s}",
    )
    .await?;
    lab.s.run_ticks("creeper after", 12).await?;
    blast_result(lab, "creeper ignited by NBT", before, from, Some(&creeper)).await?;

    lab.cmd("item replace entity Alpha weapon.mainhand with minecraft:flint_and_steel")
        .await?;
    let (before, from) = fresh_dragon(lab).await?;
    let creeper = summon_in(
        lab,
        "lit creeper",
        "minecraft:the_end",
        "creeper",
        EXPLOSIVE_AT,
        "{NoAI:1b,PersistenceRequired:1b,Fuse:8s}",
    )
    .await?;
    // Without AI and without the NBT flag it explodes only if this lights it (the sound of
    // the lighting goes to everyone but the player who lit it).
    lab.interact("light", &creeper).await?;
    lab.s.run_ticks("lit creeper after", 12).await?;
    blast_result(
        lab,
        "creeper lit with flint and steel",
        before,
        from,
        Some(&creeper),
    )
    .await
}

/// Restores the platform of [`explosives_dragon_body`], replaces the last case's dragon by a
/// new hovering one (tag `d`) and lets its parts settle. Returns its health and the record
/// the case starts at.
async fn fresh_dragon(lab: &mut Lab<'_>) -> Result<(f32, usize)> {
    lab.cmd("execute in minecraft:the_end run kill @e[tag=d]")
        .await?;
    let answer = lab
        .cmd("execute in minecraft:the_end run fill 90 77 0 110 77 10 minecraft:stone replace")
        .await?;
    // The first fill places the platform; later ones may find nothing to repair.
    ensure!(
        answer.contains("filled") || answer.contains("No blocks"),
        "the fill failed: {answer}"
    );
    lab.cmd("execute in minecraft:the_end run fill 90 78 0 110 81 10 minecraft:air")
        .await?;
    lab.cmd(
        "execute in minecraft:the_end run summon minecraft:ender_dragon 103.5 78 5.5 \
         {Tags:[\"d\"],PersistenceRequired:1b,DragonPhase:10}",
    )
    .await?;
    lab.s.run_ticks("dragon settle", 5).await?;
    let before = health(lab, "d").await?;
    ensure!(
        (before - 200.0).abs() < f32::EPSILON,
        "not a fresh dragon: {before}"
    );
    Ok((before, lab.s.records().len()))
}

/// Writes what the explosion since record `from` did to the dragon: its exact health loss,
/// the explosion's centre and radius, the hurt sound and the damage event (type, cause and
/// direct entity, the explosive `source` named by that word). Each server must show all of
/// them.
async fn blast_result(
    lab: &mut Lab<'_>,
    case: &str,
    before: f32,
    from: usize,
    source: Option<&str>,
) -> Result<()> {
    let after = health(lab, "d").await?;
    lab.require_lines(from, "the explosive exploded", |l| {
        l.starts_with("explode ")
    })?;
    lab.require_lines(from, "the dragon's hurt sound", |l| {
        l.starts_with("sound ") && l.contains("ender_dragon.hurt")
    })?;
    lab.require_lines(from, "the explosion's damage event", |l| {
        blast_damage_line(l, source).is_some()
    })?;
    ensure!(
        after < before,
        "{case}: the dragon took no damage: {before} -> {after}"
    );
    lab.out.push(format!("## {case}"));
    lab.out.push(format!("  dragon lost {}", before - after));
    lab.window(case, from, Style::QUIET, &|l| {
        if l.starts_with("sound ") {
            return l
                .contains("ender_dragon.hurt")
                .then(|| sound_shape(l))
                .flatten();
        }
        explosion_shape(l).or_else(|| blast_damage_line(l, source))
    });
    Ok(())
}

/// An explosion's `damage_event` with its type, cause and direct entity; the victim label is
/// left out and the explosive's own label (spawn order differs) reads `source`. Damage that
/// is not an explosion's (the dragon's own contact hits) gives nothing.
fn blast_damage_line(l: &str, source: Option<&str>) -> Option<String> {
    let mut words = l.strip_prefix("damage_event ")?.split(' ');
    let _victim = words.next()?;
    let kind = words.next()?;
    if !kind.contains("explosion") && !kind.contains("bad_respawn_point") {
        return None;
    }
    let _cause = words.next()?;
    let cause = words.next()?;
    let _direct = words.next()?;
    let direct = words.next()?;
    let name = |label| {
        if source == Some(label) {
            "source"
        } else {
            label
        }
    };
    Some(format!(
        "damage_event <victim> {kind} cause {} direct {}",
        name(cause),
        name(direct)
    ))
}

// =============================================================================================
// The perched dragon's choice of targets
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn dragon_targeting() {
    differential_with(&end_setup(), "bosses_dragon_targeting", |lab| {
        Box::pin(dragon_targeting_body(lab))
    });
}

#[test]
#[ignore = "Docker: a throwaway Paper 26.4 beside an in-process Plank in 26.4 mode"]
fn dragon_targeting_26_4() {
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    let mut setup = end_setup();
    setup.version = plank_data::GameVersion::V26_4;
    differential_with(&setup, "bosses_dragon_targeting_26_4", |lab| {
        Box::pin(dragon_targeting_body(lab))
    });
}

/// `DragonPhase` ids that end a case: takeoff and charging.
const TAKEOFF: i32 = 4;
const CHARGING: i32 = 8;

/// One player beside the perched dragon.
struct TargetingCase {
    name: &'static str,
    mode: &'static str,
    /// Alpha's distance from the dragon along x.
    distance: u32,
    invisible: bool,
    /// A wall between the dragon and Alpha until this tick (0: no wall).
    wall_until: u32,
}

const fn targeting_case(name: &'static str, mode: &'static str, distance: u32) -> TargetingCase {
    TargetingCase {
        name,
        mode,
        distance,
        invisible: false,
        wall_until: 0,
    }
}

async fn dragon_targeting_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    preamble(lab).await?;
    lab.cmds(&[
        "execute in minecraft:the_end run gamerule spawn_monsters false",
        "execute in minecraft:the_end run gamerule spawn_mobs false",
        "execute in minecraft:the_end run gamerule mob_drops false",
        "execute in minecraft:the_end run gamerule mob_griefing false",
    ])
    .await?;
    lab.s
        .commands(&[
            "execute in minecraft:the_end run forceload add 80 -16 159 31",
            "execute in minecraft:the_end run tp Alpha 110.5 80.0 5.5 0 0",
        ])
        .await?;
    lab.steps("arrival", 20).await?;
    lab.cmds(&[
        "execute in minecraft:the_end run fill 90 77 0 155 77 10 minecraft:stone",
        "execute in minecraft:the_end run kill @e[type=ender_dragon]",
        // The breath of the survival case must not kill him.
        "effect give Alpha minecraft:resistance infinite 4 true",
    ])
    .await?;
    let cases = [
        targeting_case("creative near", "creative", 10),
        targeting_case("survival near", "survival", 10),
        TargetingCase {
            invisible: true,
            ..targeting_case("invisible near", "survival", 10)
        },
        // The wall goes at tick 50: the dragon's sensing keeps its first answer.
        TargetingCase {
            wall_until: 50,
            ..targeting_case("hidden near", "survival", 10)
        },
        targeting_case("creative far", "creative", 50),
        targeting_case("survival far", "survival", 50),
    ];
    for case in &cases {
        let line = perched_case(lab, case)
            .await
            .with_context(|| case.name.to_owned())?;
        println!("{line}");
        lab.out.push(line);
    }
    Ok(())
}

/// Puts a fresh scanning dragon beside Alpha and steps until it takes off or charges: every
/// phase with the tick it began on.
async fn perched_case(lab: &mut Lab<'_>, case: &TargetingCase) -> Result<String> {
    lab.cmd("execute in minecraft:the_end run kill @e[type=ender_dragon]")
        .await?;
    lab.cmd(&format!("gamemode {} Alpha", case.mode)).await?;
    let x = 100.5 + f64::from(case.distance);
    lab.cmd(&format!(
        "execute in minecraft:the_end run tp Alpha {x} 78 5.5 0 0"
    ))
    .await?;
    if case.invisible {
        lab.cmd("effect give Alpha minecraft:invisibility infinite 0 true")
            .await?;
    } else {
        lab.cmd("effect clear Alpha minecraft:invisibility").await?;
    }
    if case.wall_until > 0 {
        lab.cmd("execute in minecraft:the_end run fill 105 78 2 105 88 8 minecraft:stone")
            .await?;
    }
    lab.s.run_ticks("case settle", 5).await?;
    let from = lab.s.records().len();
    lab.s
        .command_step(
            "summon",
            "execute in minecraft:the_end run summon minecraft:ender_dragon 100.5 78 5.5 \
             {DragonPhase:6,PersistenceRequired:1b,Rotation:[0f,0f]}",
        )
        .await?;
    let label = lab
        .record_lines(from, Style::QUIET)
        .iter()
        .find_map(|line| {
            let mut words = line.strip_prefix("add_entity ")?.split(' ');
            let label = words.next()?;
            (words.next()? == "ender_dragon").then(|| label.to_owned())
        })
        .context("Alpha saw no dragon spawn")?;
    let data = format!("entity_data {label} [");
    // The `DragonPhase` (metadata 16) of the newest record, if it sent one.
    let sent_phase = |lab: &Lab<'_>| {
        lab.record_lines(lab.s.records().len() - 1, Style::QUIET)
            .iter()
            .filter_map(|line| line.strip_prefix(&data))
            .flat_map(|entries| entries.trim_end_matches(']').split(", "))
            .filter_map(|entry| entry.strip_prefix("16=")?.parse::<i32>().ok())
            .last()
    };
    let mut phase = 6;
    let mut phases = vec![format!("{phase}@0")];
    // Which way the scan turns: the saved rotation, exact, tick by tick through each scan's
    // opening and then every tenth tick.
    let mut turns = Vec::new();
    let mut entered = 0;
    let mut tick = 0;
    while tick < 1200 {
        tick += 1;
        if tick == case.wall_until {
            lab.cmd("execute in minecraft:the_end run fill 105 78 2 105 88 8 minecraft:air")
                .await?;
        }
        lab.s.step(&format!("{} {tick}", case.name)).await?;
        let new = sent_phase(lab).filter(|new| *new != phase);
        if phase == 6 && (tick - entered <= 30 || tick % 10 == 0) {
            turns.push(format!("{tick}:{}", dragon_rotation(lab).await?));
        }
        let Some(new) = new else {
            continue;
        };
        phase = new;
        entered = tick;
        phases.push(format!("{phase}@{tick}"));
        if phase == TAKEOFF || phase == CHARGING {
            return Ok(format!(
                "{}: {}\n  turns {}",
                case.name,
                phases.join(" "),
                turns.join(" ")
            ));
        }
        // The roar (7) and the breath (5) have no choice to make: run to a few ticks before
        // their end at once, and step over the change again.
        let skip = match phase {
            7 => 36,
            5 => 195,
            _ => continue,
        };
        lab.s
            .run_ticks(&format!("{} {phase} from {tick}", case.name), skip)
            .await?;
        tick += skip;
        if let Some(early) = sent_phase(lab).filter(|early| *early != phase) {
            bail!("phase {phase} ended early, to {early}, before tick {tick}: {phases:?}");
        }
    }
    bail!("neither takeoff nor charge within 1200 ticks: {phases:?}")
}

/// The saved `Rotation` of the only dragon in the end, as the server words it.
async fn dragon_rotation(lab: &mut Lab<'_>) -> Result<String> {
    let answer = lab
        .cmd("execute in minecraft:the_end run data get entity @e[type=ender_dragon,limit=1] Rotation")
        .await?;
    answer
        .split_once("data: ")
        .map(|(_, value)| value.to_owned())
        .with_context(|| format!("the dragon's rotation: {answer:?}"))
}

// =============================================================================================
// Hits on the dragon's parts
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn dragon_part_hits() {
    differential_with(&end_setup(), "bosses_dragon_part_hits", |lab| {
        Box::pin(dragon_part_hits_body(lab))
    });
}

#[test]
#[ignore = "Docker: a throwaway Paper 26.4 beside an in-process Plank in 26.4 mode"]
fn dragon_part_hits_26_4() {
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    let mut setup = end_setup();
    setup.version = plank_data::GameVersion::V26_4;
    differential_with(&setup, "bosses_dragon_part_hits_26_4", |lab| {
        Box::pin(dragon_part_hits_body(lab))
    });
}

/// Alpha strikes the parts the way a client does, by their own entity ids (the dragon's plus
/// one for the head, plus three for the body), then jabs the neck with a spear.
async fn dragon_part_hits_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    preamble(lab).await?;
    lab.s
        .commands(&[
            "execute in minecraft:the_end run forceload add 80 -16 127 31",
            "execute in minecraft:the_end run tp Alpha 100.5 80.0 0.5 0 0",
        ])
        .await?;
    lab.steps("arrival", 20).await?;
    lab.cmds(&[
        "execute in minecraft:the_end run fill 90 77 -10 110 77 15 minecraft:stone",
        "execute in minecraft:the_end run kill @e[type=ender_dragon]",
        "gamemode survival Alpha",
        "effect give Alpha minecraft:resistance infinite 4 true",
        "item replace entity Alpha hotbar.0 with minecraft:iron_sword",
        "execute in minecraft:the_end run tp Alpha 100.5 78 0.5 0 0",
    ])
    .await?;
    let from = lab.s.records().len();
    lab.s
        .command_step(
            "summon",
            "execute in minecraft:the_end run summon minecraft:ender_dragon 100.5 79 5.5 \
             {Tags:[\"d\"],DragonPhase:10,PersistenceRequired:1b,Rotation:[0f,0f]}",
        )
        .await?;
    let dragon = lab
        .record_lines(from, Style::QUIET)
        .iter()
        .find_map(|line| {
            let mut words = line.strip_prefix("add_entity ")?.split(' ');
            let label = words.next()?;
            (words.next()? == "ender_dragon").then(|| label.to_owned())
        })
        .context("Alpha saw no dragon spawn")?;
    let dragon = lab.entity_id(&dragon)?;
    lab.steps("settle", 40).await?;
    for (what, part) in [("head", 1), ("body", 3)] {
        let marks = lab.s.begin();
        let session = lab.s.session(ALPHA)?;
        session
            .send(&Attack {
                entity_id: VarInt(dragon + part),
            })
            .await?;
        session.send(&Punch).await?;
        lab.s.end(what, &marks).await?;
        lab.steps("after", 30).await?;
        let left = health(lab, "d").await?;
        lab.out.push(format!("sword on the {what}: health {left}"));
    }
    lab.cmd("item replace entity Alpha hotbar.0 with minecraft:iron_spear")
        .await?;
    lab.steps("spear", 40).await?;
    let marks = lab.s.begin();
    lab.s
        .session(ALPHA)?
        .send(&PlayerAction {
            action: PlayerActionKind::Stab,
            pos: BlockPos::new(0, 0, 0),
            face: 0,
            sequence: VarInt(0),
        })
        .await?;
    lab.s.end("jab", &marks).await?;
    lab.steps("after", 5).await?;
    let left = health(lab, "d").await?;
    ensure!(left < 200.0, "nothing reached the dragon");
    lab.out.push(format!("spear jab: health {left}"));
    mace_on_the_head(lab, dragon).await
}

/// An `explode` line without its count of blocks: the burst's rays draw their strength from the
/// level's random, which the two servers do not share.
fn without_block_count(l: &str) -> String {
    let Some((before, rest)) = l.split_once(" blocks ") else {
        return l.to_owned();
    };
    let after = rest.trim_start_matches(|c: char| c.is_ascii_digit());
    format!("{before} blocks <random>{after}")
}

/// Alpha falls three blocks beside the head and strikes it with a Wind Burst mace: what it
/// and the level were told (its own motion, the smash's event, the burst), and the dragon's
/// motion and health.
async fn mace_on_the_head(lab: &mut Lab<'_>, dragon: i32) -> Result<()> {
    lab.cmd(
        "item replace entity Alpha hotbar.0 with minecraft:mace[minecraft:enchantments=\
         {\"minecraft:wind_burst\":1}]",
    )
    .await?;
    // Charged on the ground; a hovering client is soon kicked for flying.
    lab.steps("mace ready", 40).await?;
    lab.cmd("execute in minecraft:the_end run tp Alpha 100.5 83 0.5 0 0")
        .await?;
    lab.steps("up", 2).await?;
    for y in [82.0, 81.0, 80.0] {
        let session = lab.s.session(ALPHA)?;
        session
            .send(&MovePlayerPos {
                x: 100.5,
                y,
                z: 0.5,
                flags: 0,
            })
            .await?;
        session.send(&ClientTickEnd).await?;
        lab.steps("fall", 1).await?;
    }
    let from = lab.s.records().len();
    let marks = lab.s.begin();
    let session = lab.s.session(ALPHA)?;
    session
        .send(&Attack {
            entity_id: VarInt(dragon + 1),
        })
        .await?;
    session.send(&Punch).await?;
    lab.s.end("mace", &marks).await?;
    lab.steps("after the mace", 3).await?;
    let burst = |l: &str| {
        l.starts_with("motion @Alpha") || l.starts_with("level_event ") || l.contains("explode")
    };
    lab.require_lines(from, "the mace's smash", |l| l.starts_with("level_event "))?;
    lab.window("mace on the head", from, Style::FULL, &|l| {
        burst(l).then(|| without_block_count(l))
    });
    let left = health(lab, "d").await?;
    let motion = lab
        .cmd("execute in minecraft:the_end run data get entity @e[tag=d,limit=1] Motion")
        .await?;
    let motion = motion.split_once("data: ").map_or("", |(_, value)| value);
    lab.out.push(format!("mace: health {left} motion {motion}"));
    Ok(())
}

// =============================================================================================
// Projectiles at the dragon's parts
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn dragon_shots() {
    differential_with(&end_setup(), "bosses_dragon_shots", |lab| {
        Box::pin(dragon_shots_body(lab))
    });
}

#[test]
#[ignore = "Docker: a throwaway Paper 26.4 beside an in-process Plank in 26.4 mode"]
fn dragon_shots_26_4() {
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    let mut setup = end_setup();
    setup.version = plank_data::GameVersion::V26_4;
    differential_with(&setup, "bosses_dragon_shots_26_4", |lab| {
        Box::pin(dragon_shots_body(lab))
    });
}

/// Where Alpha stands and looks for a shot at a part of a dragon summoned at z 12.5, and
/// where a summoned projectile starts with its motion.
struct Aim {
    part: &'static str,
    /// Alpha's position and rotation for the bow.
    stand: &'static str,
    yaw: f32,
    /// The height the dragon is summoned at.
    dragon_y: u32,
    start: &'static str,
    motion: &'static str,
}

/// A flying dragon (the holding pattern, a fresh one per shot so it has hardly moved) and a
/// perched one (hovering). The head hangs 6.5 in front of the dragon toward -Z; the body is
/// struck from the side, clear of the neck and under the wings.
const fn head(dragon_y: u32) -> Aim {
    Aim {
        part: "head",
        stand: "100.5 78 1.5",
        yaw: 0.0,
        dragon_y,
        start: "100.5 79.5 3.5",
        motion: "[0.0d,0.0d,1.5d]",
    }
}

const BODY: Aim = Aim {
    part: "body",
    stand: "110.5 78 12.5",
    yaw: 90.0,
    dragon_y: 79,
    start: "105.5 80.5 12.5",
    motion: "[-1.5d,0.0d,0.0d]",
};

async fn dragon_shots_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    preamble(lab).await?;
    lab.s
        .commands(&[
            "execute in minecraft:the_end run forceload add 80 -16 127 31",
            "execute in minecraft:the_end run tp Alpha 100.5 80.0 0.5 0 0",
        ])
        .await?;
    lab.steps("arrival", 20).await?;
    lab.cmds(&[
        "execute in minecraft:the_end run fill 90 77 -6 118 77 20 minecraft:stone",
        "gamemode survival Alpha",
        "effect give Alpha minecraft:resistance infinite 4 true",
        "item replace entity Alpha hotbar.0 with minecraft:bow",
        "give Alpha minecraft:arrow 64",
    ])
    .await?;
    // Phase 0 flies, phase 10 sits. The head of a sitting dragon hangs a block lower.
    for (state, phase, head_y) in [("flying", 0, 79), ("perched", 10, 80)] {
        for aim in [head(head_y), BODY] {
            bow_shot(lab, state, phase, &aim).await?;
        }
        for (kind, aim) in [
            ("arrow", head(head_y)),
            ("arrow", BODY),
            ("trident", BODY),
            ("snowball", BODY),
        ] {
            summoned_shot(lab, state, phase, kind, &aim).await?;
        }
    }
    Ok(())
}

/// A fresh dragon in `phase` (tag `d`), nothing else flying.
async fn shot_dragon(lab: &mut Lab<'_>, phase: u32, y: u32) -> Result<()> {
    lab.cmd(&format!(
        "execute in minecraft:the_end run summon minecraft:ender_dragon 100.5 {y} 12.5 \
         {{Tags:[\"d\"],DragonPhase:{phase},PersistenceRequired:1b,Rotation:[0f,0f]}}"
    ))
    .await?;
    Ok(())
}

async fn clear_shots(lab: &mut Lab<'_>) -> Result<()> {
    for kind in ["ender_dragon", "arrow", "trident", "snowball", "item"] {
        lab.cmd(&format!(
            "execute in minecraft:the_end run kill @e[type={kind}]"
        ))
        .await?;
    }
    Ok(())
}

/// The sounds since record `from` that a hit makes: the arrow's, the trident's and the
/// dragon's hurt, without where and how high.
fn hit_sounds(lab: &Lab<'_>, from: usize) -> Vec<String> {
    let mut sounds: Vec<String> = (from..lab.s.records().len())
        .flat_map(|index| lab.record_lines(index, Style::QUIET))
        .filter_map(|line| sound_shape(&line))
        .filter(|sound| {
            ["arrow.hit", "trident.hit", "ender_dragon.hurt"]
                .iter()
                .any(|name| sound.contains(name))
        })
        .collect();
    sounds.sort();
    sounds.dedup();
    sounds
}

/// A full draw at the part: a critical arrow with the bow's spread, so whether it took
/// health, whether it is spent and the sounds.
async fn bow_shot(lab: &mut Lab<'_>, state: &str, phase: u32, aim: &Aim) -> Result<()> {
    clear_shots(lab).await?;
    lab.cmd(&format!(
        "execute in minecraft:the_end run tp Alpha {} {} 0",
        aim.stand, aim.yaw
    ))
    .await?;
    lab.s
        .session(ALPHA)?
        .send(&UseItem {
            hand: InteractionHand::MainHand,
            sequence: VarInt(1),
            yaw: aim.yaw,
            pitch: 0.0,
        })
        .await?;
    // The draw counts the player's own ticks, which run in real time.
    lab.steps("draw", 30).await?;
    shot_dragon(lab, phase, aim.dragon_y).await?;
    let from = lab.s.records().len();
    let marks = lab.s.begin();
    lab.s
        .session(ALPHA)?
        .send(&PlayerAction {
            action: PlayerActionKind::ReleaseUseItem,
            pos: BlockPos::new(0, 0, 0),
            face: 0,
            sequence: VarInt(0),
        })
        .await?;
    lab.s.end("release", &marks).await?;
    lab.steps("flight", 4).await?;
    let hurt = health(lab, "d").await? < 200.0;
    let left = lab
        .cmd("execute in minecraft:the_end if entity @e[type=arrow,nbt={inGround:0b}]")
        .await?
        .contains("passed");
    let sounds = hit_sounds(lab, from);
    lab.out.push(format!(
        "{state} bow at the {}: hurt {hurt} arrow in the air {left} {sounds:?}",
        aim.part
    ));
    Ok(())
}

/// A summoned projectile of Alpha's with an exact motion: the health, whether it is still
/// there, its motion and fire, and the sounds.
async fn summoned_shot(
    lab: &mut Lab<'_>,
    state: &str,
    phase: u32,
    kind: &str,
    aim: &Aim,
) -> Result<()> {
    clear_shots(lab).await?;
    shot_dragon(lab, phase, aim.dragon_y).await?;
    lab.steps("dragon", 2).await?;
    let owner = uuid_ints(plank_types::offline_uuid(ALPHA));
    let from = lab.s.records().len();
    lab.s
        .command_step(
            "summon",
            &format!(
                "execute in minecraft:the_end run summon minecraft:{kind} {} \
                 {{Tags:[\"s\"],Motion:{},Owner:{owner}}}",
                aim.start, aim.motion
            ),
        )
        .await?;
    lab.steps("flight", 4).await?;
    let health = health(lab, "d").await?;
    let mut left = String::from("gone");
    if lab
        .cmd("execute in minecraft:the_end if entity @e[tag=s]")
        .await?
        .contains("passed")
    {
        left.clear();
        for key in ["Motion", "Fire"] {
            let answer = lab
                .cmd(&format!(
                    "execute in minecraft:the_end run data get entity @e[tag=s,limit=1] {key}"
                ))
                .await?;
            let value = answer.split_once("data: ").map_or("-", |(_, value)| value);
            write!(left, "{key} {value} ")?;
        }
    }
    let sounds = hit_sounds(lab, from);
    lab.out.push(format!(
        "{state} {kind} at the {}: health {health} {left} {sounds:?}",
        aim.part
    ));
    Ok(())
}
