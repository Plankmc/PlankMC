//! M11e SD: raids, omen effects and the bell against a throwaway Paper 26.3.
//!
//! Shares the lab of [`crate::differential_mobs`] (see [`crate::differential_villages`]).
//!
//! * [`bell_reveal`]: ringing a bell with a raider inside 32 blocks (and one outside) makes
//!   it glow for 60 ticks; the glow packets, the bell sounds and the block events are
//!   compared.
//! * [`omen_effects`]: bad omen, raid omen and hero of the village on a player far from any
//!   village: the effect packets, the omen sounds and the synched effect particles.
//!
//! The raid itself (bad omen converting to raid omen in a village, the raid's start, its
//! waves, the boss bar, victory and hero rewards) has no differential here: the application
//! does not load or tick the `raids` saved data (`RaidsLevel::tick` is still the neutral
//! seam), no live effect tick dispatches the omen rules, and no host spawns a wave, so on
//! Plank a bad omen never becomes a raid. The `m11e_raid.digest` lines and the `Raid` unit
//! tests cover the state machine; the protocol-level raid test belongs to the wiring (see
//! the M11e SD report).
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
    lab.window("bell", from, Style::QUIET, &|l| {
        // The raider's synched metadata after the glow (`entity_data` with the effect
        // particles and flags) is not sent for stored mobs yet (see the module doc): the
        // effect itself is compared from the saved NBT below.
        (!l.starts_with("entity_data")).then(|| l.to_owned())
    });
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
