//! M11c1 SD: lightning and the weather against a throwaway Paper 26.3 (M11c1 plan section 4.3).
//!
//! The scenarios share the lab of [`crate::differential_mobs`]; pitches are not compared
//! (thunder draws them from the level random) and positions of sounds stay.
//!
//! * [`bolt`]: `/summon lightning_bolt` on flammable ground: the entity, the fire, the sounds
//!   as the client hears them, and the removal.
//! * [`rod_and_copper`]: a lightning rod struck (its power and the spark) and exposed copper
//!   cleaned by a bolt.
//! * [`channeling`]: a Channeling trident hitting a mob in a thunderstorm.
//! * [`thunder_state`]: the packets of `/weather thunder` and back to clear.
//! * [`nether_weather_leaves_the_overworld`]: `/weather thunder` commanded in the nether
//!   leaves the overworld's weather alone (Paper's per-level weather).
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_weather::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear scripts.
#![allow(clippy::too_many_lines)]

use anyhow::Result;

use crate::differential_hostiles::without_fire;
use crate::differential_mobs::{Lab, Style, differential, preamble};

/// The lines a lightning scenario compares: everything but the thunder's
/// wandering listeners and the mobs' own movement.
fn bolt_line(l: &str) -> Option<String> {
    if l == "bundle" {
        return None;
    }
    if l == "~tick~" || l.starts_with("remove") {
        // The flashes and so the removal tick are a random roll: the bolt's own unseeded
        // random draws `nextInt(3) + 1` flashes and, past its life, `nextInt(10)` per tick
        // (the same rule on both servers, so only the tick differs).
        return None;
    }
    without_fire(l)
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn bolt() {
    differential("weather_bolt", |lab| Box::pin(bolt_body(lab)));
}

async fn bolt_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmds(&[
        "fill 8 -61 8 12 -61 12 minecraft:oak_planks",
        "fill 14 -61 8 16 -61 10 minecraft:grass_block",
    ])
    .await?;
    lab.steps("ground", 3).await?;
    for (label, at) in [("planks", "10 -60 10"), ("grass", "15 -60 9")] {
        let from = lab.s.records().len();
        lab.s
            .command_step("bolt", &format!("summon minecraft:lightning_bolt {at}"))
            .await?;
        lab.steps("bolt", 6).await?;
        lab.window(&format!("bolt on {label}"), from, Style::QUIET, &|l| {
            bolt_line(l)
        });
    }
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn rod_and_copper() {
    differential("weather_rod_and_copper", |lab| Box::pin(rod_body(lab)));
}

async fn rod_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmds(&[
        "setblock 14 -60 14 minecraft:lightning_rod",
        "setblock 18 -60 10 minecraft:exposed_copper",
        "setblock 18 -60 12 minecraft:waxed_exposed_copper",
    ])
    .await?;
    lab.steps("place", 3).await?;
    for (label, at) in [
        ("rod", "14 -60 14"),
        ("copper", "18 -60 10"),
        ("waxed copper", "18 -60 12"),
    ] {
        let from = lab.s.records().len();
        lab.s
            .command_step("bolt", &format!("summon minecraft:lightning_bolt {at}"))
            .await?;
        lab.steps("bolt", 6).await?;
        lab.window(&format!("bolt on {label}"), from, Style::QUIET, &|l| {
            bolt_line(l)
        });
        // The rod's power ends after eight ticks.
        lab.steps("rest", 10).await?;
    }
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn channeling() {
    differential("weather_channeling", |lab| Box::pin(channeling_body(lab)));
}

async fn channeling_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    // A thundering level strikes a chunk by chance only when a player who is no spectator is
    // near it (`collectSpawningChunks`): as a spectator, Alpha sees the commanded bolt alone.
    lab.cmd("gamemode spectator Alpha").await?;
    lab.cmds(&["gamerule advance_weather true", "weather thunder 100000"])
        .await?;
    // `isThundering` needs a thunder level above 0.9, which takes 90 ticks.
    lab.steps("storm", 100).await?;
    lab.summon(
        "target",
        "zombie",
        [3.5, -60.0, 0.5],
        "{Tags:[\"m\"],PersistenceRequired:1b,NoAI:1b,Health:100f,attributes:[{id:\"minecraft:max_health\",base:100.0}]}",
    )
    .await?;
    lab.steps("settle", 2).await?;
    let from = lab.s.records().len();
    lab.s.command_step("trident", "summon minecraft:trident 3.5 -57 0.5 {Motion:[0.0d,-1.0d,0.0d],item:{id:\"minecraft:trident\",count:1,components:{\"minecraft:enchantments\":{\"minecraft:channeling\":1}}}}")
        .await?;
    lab.steps("throw", 12).await?;
    lab.require_lines(from, "the channeled bolt", |l| {
        l.starts_with("add_entity") && l.contains(" lightning_bolt at ")
    })?;
    lab.window("channeling", from, Style::QUIET, &|l| {
        // The bolt's removal tick is a random roll (see `bolt_line`).
        (l.starts_with("add_entity") || l.starts_with("sound"))
            .then(|| l.split(" at (").next().unwrap_or(l).to_owned())
    });
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn thunder_state() {
    differential("weather_thunder_state", |lab| Box::pin(thunder_body(lab)));
}

async fn thunder_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmd("gamerule advance_weather true").await?;
    let from = lab.s.records().len();
    lab.s
        .command_step("thunder", "weather thunder 100000")
        .await?;
    lab.steps("rising", 5).await?;
    lab.section("weather thunder", from, Style::QUIET, &|l| {
        l.starts_with("game_event").then(|| l.to_owned())
    });
    let from = lab.s.records().len();
    lab.s.command_step("clear", "weather clear 100000").await?;
    lab.steps("falling", 5).await?;
    lab.section("weather clear", from, Style::QUIET, &|l| {
        l.starts_with("game_event").then(|| l.to_owned())
    });
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn nether_weather_leaves_the_overworld() {
    differential("weather_nether_thunder", |lab| {
        Box::pin(nether_weather_body(lab))
    });
}

/// Thunder commanded in the nether changes the nether's weather only: Alpha, in the
/// overworld, sees no weather events (Paper's `WeatherCommand` passes the source's
/// level), while the same command in the overworld reaches Alpha within a few ticks.
async fn nether_weather_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmd("weather clear 100000").await?;
    lab.steps("clear", 3).await?;
    let from = lab.s.records().len();
    let answer = lab
        .s
        .command_step(
            "nether thunder",
            "execute in minecraft:the_nether run weather thunder 100000",
        )
        .await?;
    lab.out.push(format!("nether thunder answer: {answer}"));
    lab.steps("nether rising", 10).await?;
    lab.section("after nether thunder", from, Style::QUIET, &|l| {
        l.starts_with("game_event").then(|| l.to_owned())
    });
    let from = lab.s.records().len();
    lab.s
        .command_step("overworld thunder", "weather thunder 100000")
        .await?;
    lab.steps("overworld rising", 10).await?;
    lab.require_lines(from, "the overworld thunder", |l| {
        l.starts_with("game_event")
    })?;
    lab.section("after overworld thunder", from, Style::QUIET, &|l| {
        l.starts_with("game_event").then(|| l.to_owned())
    });
    Ok(())
}
