//! M11c2 SD: the sculk family against a throwaway Paper 26.3 (M11c2 plan section 4.3).
//!
//! The scenarios share the lab of [`crate::differential_mobs`]: each one is a script run on
//! Paper and, beside it, on an in-process Plank, producing the same kind of text (what Alpha
//! received, normalised), and the texts must be equal. Anything a random decides is masked.
//!
//! * [`sensor_vibrations`]: scripted `block_place` / `block_destroy` vibrations beside a sculk
//!   sensor: the phase and power block updates, the tendrils game event and click sound, the
//!   cooldown and the return to inactive.
//! * [`sensor_resting_item`]: an item dropped without motion on top of a sculk sensor: the
//!   activation when it lands and the next one after the cooldown, tick by tick.
//! * [`shrieker_warden`]: Alpha places blocks beside a sculk sensor next to a `can_summon`
//!   shrieker four times (the warning cooldown between them): the shrieking state, the
//!   warning reply sounds and, at warning 4, the warden that digs out.
//! * [`catalyst_spread`]: a zombie killed by Alpha next to a sculk catalyst: the bloom pulse
//!   and the sculk the spreader grows from the consumed experience.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_sculk::/)'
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
use plank_protocol::packets::play::{self, move_flags};
use plank_testkit::comparison_rules::{sound_shape, without_mob_flags};
use plank_testkit::tick_cases::Kind;
use plank_types::{BlockPos, Vec3};

use crate::differential_mobs::{ALPHA, Lab, Style, differential, mask, preamble};

/// The lines every sculk scenario may show: block updates of the sculk blocks, sounds without
/// their drawn position and pitch ([`sound_shape`]), level events, game events, block entity
/// data and the entities' synched data.
fn sculk_line(l: &str) -> Option<String> {
    if let Some(sound) = sound_shape(l) {
        return Some(sound);
    }
    if l.starts_with("add_entity ") {
        return Some(mask(l, " at (", ")"));
    }
    if l.starts_with("entity_data ") {
        return without_mob_flags(&mask(l, " at (", ")"));
    }
    if l.starts_with("attributes ") {
        return Some(mask(l, " at (", ")"));
    }
    let kept = l.starts_with("block_update ")
        || l.starts_with("section_update ")
        || l.starts_with("level_event ")
        || l.starts_with("game_event ")
        || l.starts_with("block_entity ")
        || l.starts_with("entity_event ")
        || l.starts_with("update_mob_effect ")
        || l.starts_with("remove_effect ")
        || l.starts_with("remove ");
    kept.then(|| l.to_owned())
}

/// The shrieker chain's lines: the sensor's updates and sounds, the shrieker's state and
/// level event, the warden's spawn by type only (a mob's add data is its owner, only resolved
/// for players, M10b B10), its sounds (the step sound follows its wandering) and synched data
/// without the drawn mob flags.
fn shrieker_line(l: &str) -> Option<String> {
    if let Some(sound) = sound_shape(l) {
        return (!sound.contains("warden.step")).then_some(sound);
    }
    if l.starts_with("add_entity ") {
        let kind = l.split(' ').nth(2).unwrap_or("");
        return Some(format!("add_entity <e> {kind}"));
    }
    sculk_line(l)
}

// =============================================================================================
// Sensor
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn sensor_vibrations() {
    differential("sculk_sensor_vibrations", |lab| Box::pin(sensor_body(lab)));
}

async fn sensor_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmd("setblock 3 -60 2 minecraft:sculk_sensor").await?;
    lab.steps("registered", 3).await?;
    let from = lab.s.records().len();
    // A destroyed block one block beside the sensor is the one vibration: `setblock` emits no
    // game event. Without drops: the destroyed block's item is thrown at random, and one
    // that comes to rest on the sensor steps on it again after the cooldown
    // (`SculkSensorBlock.stepOn`), a second activation that only some runs have.
    lab.cmd("gamerule block_drops false").await?;
    lab.cmd("setblock 4 -60 2 minecraft:stone").await?;
    lab.s.run_ticks("place", 12).await?;
    lab.cmd("setblock 4 -60 2 minecraft:air destroy").await?;
    lab.s.run_ticks("destroy", 50).await?;
    lab.window(
        "sensor on scripted vibrations",
        from,
        Style::QUIET,
        &sculk_line,
    );
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn sensor_resting_item() {
    differential("sculk_sensor_resting_item", |lab| {
        Box::pin(resting_item_body(lab))
    });
}

/// An item summoned without motion just above an inactive sensor. It lands and steps on the
/// sensor, and while it lies there it steps on it again once the cooldown is over
/// (`Entity.applyEffectsFromBlocks`, `SculkSensorBlock.stepOn`): two activations in the window.
/// Each tick is compared on its own, so the ticks of the activations count.
async fn resting_item_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmd("setblock 3 -60 2 minecraft:sculk_sensor").await?;
    lab.steps("registered", 3).await?;
    let from = lab.s.records().len();
    lab.summon(
        "item",
        "item",
        [3.5, -59.4, 2.5],
        "{Item:{id:\"minecraft:stone\",count:1},Motion:[0.0d,0.0d,0.0d],PickupDelay:32767}",
    )
    .await?;
    for tick in 1..=80 {
        let before = lab.s.records().len();
        lab.s.run_ticks(&format!("t{tick}"), 1).await?;
        lab.window(&format!("tick {tick}"), before, Style::QUIET, &sculk_line);
    }
    let activations = (from..lab.s.records().len())
        .flat_map(|index| lab.record_lines(index, Style::QUIET))
        .filter(|l| l.starts_with("block_update ") && l.contains("sculk_sensor_phase=active"))
        .count();
    println!("{:?}: {activations} activations", lab.s.kind());
    anyhow::ensure!(
        lab.s.kind() != Kind::Paper || activations >= 2,
        "Paper's sensor activated {activations} times under a resting item"
    );
    Ok(())
}

// =============================================================================================
// Walking
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn player_walking() {
    differential("sculk_sensor_player_walking", |lab| {
        Box::pin(walking_body(lab))
    });
}

/// Alpha walks six blocks past a sculk sensor on the floor: the `step` events its moves post
/// activate the sensor, whose power follows the distance.
async fn walking_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmds(&[
        "setblock 3 -60 2 minecraft:sculk_sensor",
        "tp Alpha 0.5 -60 0.5 0 0",
    ])
    .await?;
    lab.steps("registered", 3).await?;
    let from = lab.s.records().len();
    let start = Vec3::new(0.5, -60.0, 0.5);
    let end = Vec3::new(6.5, -60.0, 0.5);
    let steps = 60_u32;
    for i in 1..=steps {
        let t = f64::from(i) / f64::from(steps);
        let at = Vec3::new(
            start.x + (end.x - start.x) * t,
            start.y + (end.y - start.y) * t,
            start.z + (end.z - start.z) * t,
        );
        let session = lab.s.session(ALPHA)?;
        session
            .send(&play::MovePlayerPos {
                x: at.x,
                y: at.y,
                z: at.z,
                flags: move_flags::ON_GROUND,
            })
            .await?;
        session.send(&play::ClientTickEnd).await?;
        lab.s.run_ticks("walk", 1).await?;
    }
    lab.s.run_ticks("settle", 40).await?;
    lab.window("the sensor on walking", from, Style::QUIET, &sculk_line);
    assert!(
        lab.out.iter().any(|line| line.contains("power=")),
        "the sensor heard the walk"
    );
    Ok(())
}

// =============================================================================================
// Shrieker and warden
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn shrieker_warden() {
    differential("sculk_shrieker_warden", |lab| Box::pin(shrieker_body(lab)));
}

async fn shrieker_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    // A sensor beside the shrieker; Alpha places a block next to the sensor, whose tendrils
    // click carries the player on to the shrieker.
    lab.cmds(&[
        "setblock 4 -60 2 minecraft:sculk_sensor",
        "setblock 4 -60 4 minecraft:sculk_shrieker[can_summon=true]",
        "tp Alpha 4.5 -60 1.5 0 0",
        "give Alpha minecraft:dirt 8",
    ])
    .await?;
    lab.steps("settle", 3).await?;
    let from = lab.s.records().len();
    // Four placements, 210 ticks apart (a warning's cooldown is 200 ticks).
    for i in 0..4 {
        lab.s
            .use_on_step_handled(
                &format!("place {i}"),
                ALPHA,
                BlockPos::new(2 + i, -61, 0),
                1,
            )
            .await?;
        lab.s.run_ticks(&format!("cooldown {i}"), 210).await?;
    }
    // The warden digs out at warning 4 (its emerge takes 134 ticks).
    lab.s.run_ticks("warden", 160).await?;
    lab.window("shrieks and the warden", from, Style::QUIET, &shrieker_line);
    lab.require_lines(from, "the warden emerging", |l| {
        l.starts_with("add_entity") && l.contains("warden")
    })?;
    Ok(())
}

// =============================================================================================
// Catalyst
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn catalyst_spread() {
    differential("sculk_catalyst_spread", |lab| Box::pin(catalyst_body(lab)));
}

async fn catalyst_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmds(&[
        "setblock 3 -60 2 minecraft:sculk_catalyst",
        "tp Alpha 3.5 -60 0.5 0 0",
    ])
    .await?;
    lab.steps("settle", 3).await?;
    let victim = lab
        .summon(
            "zombie",
            "zombie",
            [4.5, -60.0, 3.5],
            "{Tags:[\"m\"],PersistenceRequired:1b,NoAI:1b,Health:0.5f,DeathLootTable:\"minecraft:empty\"}",
        )
        .await?;
    lab.steps("ready", 2).await?;
    let from = lab.s.records().len();
    lab.attack("kill", &victim).await?;
    lab.s.run_ticks("spread", 100).await?;
    // Counts rather than lines in order: the app groups a tick's block changes per section,
    // and the spread's directions follow the shared level random, whose state differs after
    // the death's loot and orb draws.
    let mut counts: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    for index in from..lab.s.records().len() {
        for line in lab.record_lines(index, Style::QUIET) {
            if line.contains("experience_orb")
                || line.starts_with("take ")
                || line.contains("set_experience")
            {
                continue;
            }
            if line.starts_with("section_update [") {
                let changes = line.strip_prefix("section_update [").unwrap_or(&line);
                let changes = changes.strip_suffix(']').unwrap_or(changes);
                for change in changes.split("; ") {
                    let state = change.split_once(") ").map_or(change, |(_, s)| s);
                    // The veins' faces and count follow the spread's direction (the shared
                    // random's state differs after the death's loot and orb draws): left out.
                    if state.starts_with("sculk_vein") {
                        continue;
                    }
                    *counts.entry(format!("block {state}")).or_default() += 1;
                }
            } else if let Some(rest) = line.strip_prefix("level_event 3006 ") {
                let data = rest.rsplit(' ').next().unwrap_or("");
                *counts
                    .entry(format!("level_event 3006 {data}"))
                    .or_default() += 1;
            } else if let Some(sound) = sound_shape(&line) {
                *counts.entry(sound).or_default() += 1;
            } else if let Some(state) = line.strip_prefix("block_update ") {
                let state = state.split_once(") ").map_or(state, |(_, s)| s);
                // See the veins left out above.
                if state.starts_with("sculk_vein") {
                    continue;
                }
                *counts.entry(format!("block_update {state}")).or_default() += 1;
            } else if line.starts_with("entity_data ")
                || line.starts_with("attributes ")
                || line.starts_with("entity_event ")
                || line.starts_with("remove ")
            {
                *counts.entry(line).or_default() += 1;
            }
        }
    }
    lab.out
        .push("## catalyst after the death (counts)".to_owned());
    lab.out
        .extend(counts.into_iter().map(|(line, n)| format!("  {n} {line}")));
    Ok(())
}

// =============================================================================================
// Ominous item spawner
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn ominous_item_spawner_without_item() {
    differential("sculk_ominous_item_spawner_empty", |lab| {
        Box::pin(ominous_spawner_body(lab, ""))
    });
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn ominous_item_spawner_with_item() {
    differential("sculk_ominous_item_spawner_item", |lab| {
        Box::pin(ominous_spawner_body(
            lab,
            "item:{id:\"minecraft:diamond\",count:1},",
        ))
    });
}

/// An ominous item spawner (delay 100, with or without an item) beside a sculk sensor. After
/// the summon's own vibration has settled, the next 55 ticks are compared one by one, so the
/// tick of the removal and of the sensor's reaction both count. The sensor must have reacted
/// on each server in the window, so the case cannot pass empty: the spawner is killed, which
/// posts the entity-die game event with the spawner as its source.
async fn ominous_spawner_body(lab: &mut Lab<'_>, item: &str) -> Result<()> {
    preamble(lab).await?;
    lab.cmd("setblock 3 -60 2 minecraft:sculk_sensor").await?;
    lab.steps("registered", 3).await?;
    lab.cmd(&format!(
        "summon minecraft:ominous_item_spawner 3.5 -59.5 3.5 {{{item}spawn_item_after_ticks:100L}}"
    ))
    .await?;
    // The summon's own vibration, the sensor's cooldown and the first 40 ticks pass unseen.
    lab.s.run_ticks("settle", 55).await?;
    let from = lab.s.records().len();
    for tick in 56..=110 {
        let before = lab.s.records().len();
        lab.s.run_ticks(&format!("t{tick}"), 1).await?;
        lab.window(&format!("tick {tick}"), before, Style::QUIET, &sculk_line);
    }
    lab.require_lines(from, "the spawner removed", |l| l.starts_with("remove "))?;
    lab.require_lines(from, "the sensor reacting", |l| {
        l.starts_with("block_update ") && l.contains("power=")
    })?;
    Ok(())
}
