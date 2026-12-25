//! What a player who comes into range later is told about an entity, beside what the player
//! who was there all along got: a mob's effect values (the shared flags, the effect particles
//! and their ambience) and a furnace cart's fuel flag.
//!
//! Alpha stays; Bravo is sent 300 blocks away while the entities are summoned and their
//! effects given, ended or saved on them, and comes back afterwards. Only the synched values
//! under test are compared: indices 0, 10 and 11 of the mobs and the fuel flag (13) of the
//! cart. Alpha's are compared step by step, so a value sent twice or not at all shows.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_later_viewer::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use std::time::Duration;

use anyhow::{Context as _, Result, ensure};
use plank_testkit::comparison_rules::{data_entries, data_line};

use crate::differential_mobs::{
    ALPHA, BRAVO, Lab, Style, differential_two_players, differential_with_players, preamble, setup,
};

/// The synched indices under test: the shared flags, the effect particles, their ambience and
/// the furnace cart's fuel flag.
const INDICES: [&str; 4] = ["0", "10", "11", "13"];

/// `line` cut down to the values under test, `None` when it has none.
fn relevant(line: &str) -> Option<String> {
    let (label, mut entries) = data_entries(line)?;
    entries.retain(|(index, _)| INDICES.contains(index));
    (!entries.is_empty()).then(|| data_line(label, &entries))
}

async fn body(lab: &mut Lab<'_>) -> Result<()> {
    // A resting cart sends its position every few ticks: that must not hold a step open.
    lab.s.set_movement_quiet(true);
    preamble(lab).await?;
    lab.cmds(&[
        "gamemode creative Bravo",
        "fill -5 -61 -5 9 -61 9 minecraft:stone",
        "tp Bravo 300.5 -60 0.5 0 0",
    ])
    .await?;
    lab.s.settle_chunks(Duration::from_secs(1)).await?;
    lab.steps("Bravo away", 5).await?;
    lab.summon(
        "given",
        "pig",
        [2.5, -60.0, 0.5],
        "{NoAI:1b,Silent:1b,Tags:[\"given\"]}",
    )
    .await?;
    lab.summon(
        "saved ambient",
        "cow",
        [2.5, -60.0, 2.5],
        "{NoAI:1b,Silent:1b,active_effects:[{id:\"minecraft:invisibility\",duration:6000,ambient:1b}]}",
    )
    .await?;
    lab.summon(
        "tagged",
        "pig",
        [2.5, -60.0, 4.5],
        "{NoAI:1b,Silent:1b,Glowing:1b,Tags:[\"tagged\"]}",
    )
    .await?;
    lab.summon(
        "cleared",
        "pig",
        [4.5, -60.0, 0.5],
        "{NoAI:1b,Silent:1b,Tags:[\"cleared\"]}",
    )
    .await?;
    lab.summon(
        "lit cart",
        "furnace_minecart",
        [4.5, -60.0, 2.5],
        "{Fuel:3000s}",
    )
    .await?;
    lab.steps("summoned", 3).await?;
    // A command records nothing by itself: the marks take in what it sends at once.
    let given = lab.s.begin();
    lab.cmds(&[
        "effect give @e[tag=given] minecraft:invisibility 600",
        // Hidden particles: with two effects in the list, its order would be the official
        // server's hash order.
        "effect give @e[tag=given] minecraft:glowing 600 0 true",
        "effect give @e[tag=tagged] minecraft:speed 600",
        "effect give @e[tag=cleared] minecraft:invisibility 600",
    ])
    .await?;
    lab.s.end("effects given", &given).await?;
    lab.steps("after the effects", 3).await?;
    let cleared = lab.s.begin();
    lab.cmd("effect clear @e[tag=cleared]").await?;
    lab.s.end("effects cleared", &cleared).await?;
    lab.steps("after the clearing", 3).await?;
    let back = lab.s.records().len();
    let returned = lab.s.begin();
    lab.cmd("tp Bravo 0.5 -60 -2.5 0 0").await?;
    lab.s.settle_chunks(Duration::from_secs(1)).await?;
    lab.s.end("Bravo back", &returned).await?;
    lab.steps("after the return", 5).await?;

    let mut paired: Vec<String> = (back..lab.s.records().len())
        .flat_map(|index| lab.record_lines_of(BRAVO, index, Style::QUIET))
        .filter_map(|line| relevant(&line))
        .collect();
    paired.sort();
    // Both servers silent would compare equal: the cart's flag and some mob's must be there.
    ensure!(
        paired.iter().any(|line| line.contains("13=true")),
        "Bravo was not told of the lit cart: {paired:?}"
    );
    paired
        .iter()
        .find(|line| line.contains("10="))
        .with_context(|| format!("Bravo was told of no effect particles: {paired:?}"))?;
    lab.out.push("## Bravo, once back".to_owned());
    lab.out.extend(paired);
    lab.section(ALPHA, 0, Style::QUIET, &relevant);
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank, two clients"]
fn effects_and_fuel_for_a_later_viewer() {
    differential_two_players("later_viewer", |lab| Box::pin(body(lab)));
}

#[test]
#[ignore = "Docker: Paper 26.4 beside an in-process Plank in 26.4 mode, two clients"]
fn effects_and_fuel_for_a_later_viewer_26_4() {
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    let mut later = setup();
    later.version = plank_data::GameVersion::V26_4;
    differential_with_players(
        &later,
        "later_viewer_26_4",
        |lab| Box::pin(body(lab)),
        &[ALPHA, BRAVO],
    );
}
