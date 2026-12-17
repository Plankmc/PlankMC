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
//! * [`dragon_fireball_breath`]: summoned dragon fireballs hit Alpha and a zombie and leave
//!   their breath clouds at the victims' feet.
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

use anyhow::Result;
use plank_testkit::tick_cases::TickSetup;
use plank_types::BlockPos;

use crate::differential_mobs::{
    ALPHA, Lab, Style, differential, differential_with, mask, preamble, setup,
};

/// A sound line reduced to its name, source and volume: the position and the pitch are drawn
/// from the level random.
fn sound_shape(l: &str) -> Option<String> {
    let rest = l.strip_prefix("sound ")?;
    let (head, tail) = rest.split_once(" at ").unwrap_or((rest, ""));
    let volume = tail
        .split_once(" volume ")
        .map_or("", |(_, value)| value.split(' ').next().unwrap_or(""));
    Some(format!("sound {head} volume {volume}"))
}

/// The synched values a tracker resends at their default, which Paper does not send (the known
/// TK pin, as in [`crate::differential_mobs::pinned`]): the wither's false flag and its zero
/// head targets, an adult's baby flag.
pub(crate) fn strip_defaults(l: &str) -> String {
    let mut out = l.to_owned();
    for token in ["5=false, ", "16=false, ", "16=0, ", "17=0, ", "18=0, "] {
        out = out.replace(token, "");
    }
    for token in [", 5=false", ", 16=false", ", 16=0", ", 17=0", ", 18=0"] {
        out = out.replace(token, "");
    }
    for token in ["[5=false]", "[16=false]", "[16=0]"] {
        out = out.replace(token, "[]");
    }
    out
}

/// The lines a wither build and its charge may show: everything deterministic but the
/// random-driven motion (already hidden by [`Style::QUIET`]).
fn wither_line(l: &str) -> Option<String> {
    if let Some(sound) = sound_shape(l) {
        return Some(sound);
    }
    if l.starts_with("entity_data ") {
        return Some(strip_defaults(l));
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
        // A value reset to its default (the breeze standing again) is not sent by Plank's
        // synched-data tracker: pinned.
        if l == "entity_data E1 [6=pose 0]" {
            return None;
        }
        return Some(strip_defaults(l));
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

/// A synched-data line without its pose values (the breeze's pose is not synched yet, BR; the
/// warden's is WD's), or `None` when only the pose was in it.
pub(crate) fn without_pose(l: &str) -> Option<String> {
    let (head, rest) = l.split_once('[')?;
    let (list, tail) = rest.split_once(']')?;
    let kept: Vec<&str> = list
        .split(", ")
        .filter(|value| !value.starts_with("6=pose"))
        .collect();
    if kept.is_empty() {
        return None;
    }
    Some(format!("{head}[{}]{tail}", kept.join(", ")))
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
        // The creaking's spawn and step sounds are not broadcast by Plank (the spawn sound
        // goes through a mob context with no player port): pinned.
        if sound.contains("entity.creaking.") {
            return None;
        }
        return Some(sound);
    }
    if l.starts_with("block_entity ") {
        return Some(mask_creaking_uuid(l));
    }
    if l.starts_with("add_entity ") {
        return Some(mask(l, " at (", ")"));
    }
    if l.starts_with("entity_data ") {
        // Plank resends the creaking's full health (the TK default pin) and sends no death
        // health; the mob flags (left-handed) are synced but their 5 % roll uses each
        // server's own random, so flag-15 lines stay pinned.
        let l = l.replace("9=1f, ", "").replace(", 9=1f", "");
        if l.contains("15=") || l.ends_with("[9=1f]") || l.ends_with("[9=0f]") {
            return None;
        }
        return Some(strip_defaults(&l));
    }
    // Plank sends the teardown event at the spawn as well: pinned.
    if l == "entity_event E1 60" {
        return None;
    }
    let kept = l.starts_with("attributes ")
        || l.starts_with("block_update ")
        || l.starts_with("section_update ")
        || l.starts_with("level_event ")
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
            .use_on_step(&format!("skull {x}"), ALPHA, BlockPos::new(x, -59, 2), 1)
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
    lab.cmds(&[
        "setblock 4 -60 2 minecraft:pale_oak_log[axis=y]",
        "setblock 4 -59 2 minecraft:creaking_heart[axis=y]",
        "setblock 4 -58 2 minecraft:pale_oak_log[axis=y]",
        "tp Alpha 0.5 -60 0.5 0 0",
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
    lab.window(
        "heart awake and spawning",
        from,
        Style::QUIET,
        &creaking_line,
    );
    lab.require_lines(from, "the heart spawning a creaking", |l| {
        l.starts_with("add_entity") && l.contains("creaking")
    })?;

    let from = lab.s.records().len();
    lab.cmd("setblock 4 -59 2 minecraft:air").await?;
    lab.s.run_ticks("torn down", 60).await?;
    lab.window("heart removed", from, Style::QUIET, &creaking_line);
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
