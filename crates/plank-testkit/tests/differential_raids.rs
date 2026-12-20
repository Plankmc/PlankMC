//! M11e SD: raids, omen effects and the bell against a throwaway Paper 26.3.
//!
//! Shares the lab of [`crate::differential_mobs`] (see [`crate::differential_villages`]).
//!
//! * [`bell_reveal`]: ringing a bell with a raider inside 32 blocks (and one outside) makes
//!   it glow for 60 ticks; the glow packets, the bell sounds and the block events are
//!   compared.
//! * [`omen_effects`]: bad omen, raid omen and hero of the village on a player far from any
//!   village: the effect packets, the omen sounds and the synched effect particles.
//! * [`raiders_stay_far_away`]: in a raid that has started, the player moves beyond the hard
//!   despawn range; the wave's raiders stay (a raider in a raid never despawns).
//!
//! The raid itself (bad omen converting to raid omen in a village, the raid's start, its
//! waves, the boss bar, victory and hero rewards) has no Paper differential here: wave spawn
//! positions are random. The in-process case `villages_e2e::raid`, the `Raid` unit tests, the
//! `m11e_raid.digest` lines and the world-lab scenario `mobs/raid` cover it.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_raids::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear scripts.
#![allow(clippy::too_many_lines)]

use anyhow::Result;
use plank_testkit::tick_cases::TickSetup;
use plank_types::{BlockPos, ChunkPos};

use crate::differential_mobs::{ALPHA, Lab, Style, differential, preamble};
use crate::differential_villages::{saved_with_tag, square};

// =============================================================================================
// Bell
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn bell_reveal() {
    differential("raids_bell_reveal", |lab| Box::pin(bell_body(lab)));
}

async fn bell_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmds(&[
        "time set 1000",
        "setblock 0 -60 3 minecraft:bell[attachment=floor,facing=north]",
    ])
    .await?;
    // One raider in range of the bell (32), one outside it, both still.
    lab.summon(
        "near",
        "pillager",
        [3.5, -60.0, 0.5],
        "{Tags:[\"m\"],PersistenceRequired:1b,NoAI:1b,Silent:1b}",
    )
    .await?;
    lab.summon(
        "far",
        "pillager",
        [55.5, -60.0, 0.5],
        "{Tags:[\"m\"],PersistenceRequired:1b,NoAI:1b,Silent:1b}",
    )
    .await?;
    lab.steps("settle", 3).await?;
    let from = lab.s.records().len();
    // A proper hit on the south face of the north-facing floor bell.
    lab.s
        .use_on_step("ring", ALPHA, BlockPos::new(0, -60, 3), 3)
        .await?;
    lab.s.run_ticks("shake and resonate", 80).await?;
    lab.window("bell", from, Style::QUIET, &|l| Some(l.to_owned()));
    let saved = saved_with_tag(lab, "m").await?;
    let mut effects: Vec<String> = saved
        .iter()
        .flat_map(crate::differential_villages::active_effect_ids)
        .collect();
    effects.sort();
    crate::differential_villages::push(lab, "saved raider effects", effects);
    Ok(())
}

// =============================================================================================
// Omen effects
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn omen_effects() {
    differential("raids_omen_effects", |lab| Box::pin(omen_body(lab)));
}

async fn omen_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmd("time set 1000").await?;
    let from = lab.s.records().len();
    lab.cmds(&[
        "effect give Alpha minecraft:bad_omen 600 0",
        "effect give Alpha minecraft:raid_omen 600 2",
        "effect give Alpha minecraft:hero_of_the_village 600 1",
    ])
    .await?;
    lab.steps("omen", 5).await?;
    lab.window("omen effects", from, Style::QUIET, &|l| Some(l.to_owned()));
    // The synched particles of the effect list (Alpha's own entity data).
    lab.window("omen particles", from, Style::QUIET, &|l| {
        l.starts_with("entity_data @").then(|| l.to_owned())
    });
    Ok(())
}

// =============================================================================================
// Raiders far away
// =============================================================================================

/// A started raid's wave keeps its raiders when the nearest player stands beyond the hard
/// despawn range (140 blocks east, inside the tick distance at 12/12): the raid pillagers
/// around the village are still there twenty ticks later, on both servers.
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn raiders_stay_far_away() {
    let (paper, plank) = crate::differential_spawning::both(
        &TickSetup::default()
            .with_operators(&[ALPHA])
            .with_distances(12, 12),
        |lab| Box::pin(raiders_far_body(lab)),
    );
    let count = |lines: &[String], prefix: &str| -> u32 {
        lines
            .iter()
            .find_map(|l| l.strip_prefix(prefix))
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or_else(|| panic!("no `{prefix}` line in {lines:?}"))
    };
    for (name, lines) in [("Paper", &paper), ("Plank", &plank)] {
        let before = count(lines, "raid pillagers before ");
        let after = count(lines, "raid pillagers after ");
        println!("{name}: {before} raid pillagers before, {after} after");
        assert!(before >= 1, "{name}: no raid pillager spawned");
        assert!(
            after >= 1,
            "{name}: the raid's pillagers despawned far away ({before} before)"
        );
    }
}

async fn raid_pillagers(lab: &mut Lab<'_>) -> Result<u32> {
    lab.s.save().await?;
    let chunks: Vec<ChunkPos> = square(8);
    let mut raiders = 0_u32;
    for chunk in lab.s.server().entity_records(&chunks)?.values() {
        for e in plank_testkit::tick_cases::saved_entities(chunk) {
            if e.string("id") == Some("minecraft:pillager") && e.int("RaidId").is_some() {
                raiders += 1;
            }
        }
    }
    Ok(raiders)
}

async fn raiders_far_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmds(&[
        "gamemode creative Alpha",
        "difficulty hard",
        "gamerule advance_time false",
        "setblock 4 -60 0 minecraft:red_bed[part=head,facing=north]",
        "setblock 4 -60 1 minecraft:red_bed[part=foot,facing=north]",
        "setblock 2 -60 4 minecraft:composter",
        "setblock 0 -60 3 minecraft:bell[attachment=floor,facing=north]",
        "summon minecraft:villager 3.5 -60 2.5 {Tags:[\"m\"],PersistenceRequired:1b,Silent:1b}",
    ])
    .await?;
    lab.steps("settle", 40).await?;
    lab.cmd("effect give Alpha minecraft:bad_omen 1000000 0")
        .await?;
    // The omen converts in the village, the raid forms and its first wave spawns.
    let mut wave = false;
    for i in 0..16 {
        lab.s.run_ticks(&format!("raid {i}"), 200).await?;
        if raid_pillagers(lab).await? >= 1 {
            wave = true;
            break;
        }
    }
    anyhow::ensure!(wave, "the first raid wave never spawned");
    let before = raid_pillagers(lab).await?;
    // Beyond the hard despawn range from every raider, still ticking their chunks.
    lab.cmd("tp Alpha 140.5 -60 0.5 0 0").await?;
    lab.s.run_ticks("far away", 20).await?;
    let after = raid_pillagers(lab).await?;
    lab.out.push(format!("raid pillagers before {before}"));
    lab.out.push(format!("raid pillagers after {after}"));
    Ok(())
}
