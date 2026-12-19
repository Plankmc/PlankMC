//! M11e SD: raids, omen effects and the bell against a throwaway Paper 26.3.
//!
//! Shares the lab of [`crate::differential_mobs`] (see [`crate::differential_villages`]).
//!
//! * [`bell_reveal`]: ringing a bell with a raider inside 32 blocks (and one outside) makes
//!   it glow for 60 ticks; the glow packets, the bell sounds and the block events are
//!   compared.
//! * [`omen_effects`]: bad omen, raid omen and hero of the village on a player far from any
//!   village: the effect packets, the omen sounds and the synched effect particles.
//! * [`vindicator_break_door`]: a vindicator summoned beside an active raid and a wooden
//!   door on hard: the door's sounds and the crack overlay of the break goal, compared as a
//!   set (the tick each attempt falls on is random).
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
use plank_types::BlockPos;

use crate::differential_mobs::{ALPHA, Lab, Style, differential, preamble};
use crate::differential_villages::saved_with_tag;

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
// A vindicator breaking a door in a raid
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn vindicator_break_door() {
    differential("raids_vindicator_break_door", |lab| {
        Box::pin(vindicator_door_body(lab))
    });
}

/// A village (bell, bed, villager), bad omen on Alpha, and the raid that forms. Then a stone
/// wall with one wooden door between the village and a vindicator summoned on the far side:
/// it joins the raid and, in front of the door, its break goal runs (the crack overlay) beside
/// the raider open-door goal (the door's sounds). The tick of each attempt is random, so the
/// lines are compared as a set, with the mob labels masked and the sound pitch (a level draw)
/// cut.
async fn vindicator_door_body(lab: &mut Lab<'_>) -> Result<()> {
    use crate::differential_mobs::mask;

    preamble(lab).await?;
    lab.cmds(&[
        "difficulty hard",
        "setblock 4 -60 0 minecraft:red_bed[part=head,facing=north]",
        "setblock 4 -60 1 minecraft:red_bed[part=foot,facing=north]",
        "setblock 0 -60 3 minecraft:bell[attachment=floor,facing=north]",
        "summon minecraft:villager 3.5 -60 2.5 {Tags:[\"m\"],PersistenceRequired:1b,Silent:1b}",
    ])
    .await?;
    lab.steps("village", 5).await?;
    lab.cmd("effect give Alpha minecraft:bad_omen 1000000 0")
        .await?;
    // The omen becomes a raid omen (30 s), which expires into the raid and its pre-raid
    // cooldown (15 s) before the first wave.
    for stretch in 0..6 {
        lab.steps(&format!("raid {stretch}"), 200).await?;
    }
    // The row would pass with nothing happening if the raid never formed: say whether wave
    // one is there.
    let raiders = lab
        .cmd("execute if entity @e[type=minecraft:pillager]")
        .await?;
    lab.out.push(format!(
        "wave one: {}",
        !raiders.to_ascii_lowercase().contains("failed")
    ));

    // A wall with one wooden door; the vindicator on the far side of it from the village.
    lab.cmds(&[
        "fill 8 -60 -3 8 -58 3 minecraft:stone",
        "setblock 8 -60 0 minecraft:oak_door[facing=east,half=lower,open=false,hinge=left]",
        "setblock 8 -59 0 minecraft:oak_door[facing=east,half=upper,open=false,hinge=left]",
    ])
    .await?;
    lab.steps("wall", 2).await?;
    let from = lab.s.records().len();
    lab.summon(
        "vindicator",
        "vindicator",
        [10.5, -60.0, 0.5],
        "{Tags:[\"m\"],PersistenceRequired:1b}",
    )
    .await?;
    lab.steps("in front of the door", 400).await?;

    // Each server must have run the break goal and the door open goal at least once: two
    // empty traces are equal but prove nothing.
    lab.require_lines(from, "the break goal's crack overlay", |l| {
        l.starts_with("destruction ")
    })?;
    lab.require_lines(from, "the door's sound", |l| {
        l.starts_with("sound ") && l.contains("wooden_door")
    })?;
    for (what, command) in [
        (
            "door open after the run",
            "execute if block 8 -60 0 minecraft:oak_door[open=true]",
        ),
        (
            "door broken after the run",
            "execute if block 8 -60 0 minecraft:air",
        ),
    ] {
        let state = lab.cmd(command).await?;
        lab.out.push(format!(
            "{what}: {}",
            !state.to_ascii_lowercase().contains("failed")
        ));
    }

    lab.window(
        "the door's sounds and crack overlay",
        from,
        Style::QUIET,
        &|l| {
            if l.contains("wooden_door") {
                // The pitch is a level draw.
                return Some(l.split(" vol ").next().unwrap_or(l).to_owned());
            }
            if l.starts_with("destruction ")
                && (l.contains("(8, -60, 0)") || l.contains("(8, -59, 0)"))
            {
                // The breaker's spawn-order label.
                return Some(mask(l, "destruction ", " ("));
            }
            None
        },
    );
    println!("{}", lab.out.join("\n"));
    Ok(())
}
