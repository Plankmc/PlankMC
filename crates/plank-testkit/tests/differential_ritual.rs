//! The end pillars through a dragon respawn, against a throwaway Paper (26.3 and 26.4).
//!
//! The flat end has no pillars of its own, so what stands after the ritual is what the ritual
//! built from the world seed. Before it, after its first pillar, once all ten stand (the
//! dragon not yet summoned) and after it, both servers answer the same commands about each of
//! the ten columns: the pillar's height, radius, cage, fire and clearance, and its crystal
//! (count, position, invulnerability, beam target). Last, `/place feature` puts one more
//! spike of the world seed on the first column.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_ritual::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use std::collections::BTreeMap;

use anyhow::{Result, ensure};
use plank_testkit::tick_cases::TickSetup;
use plank_types::BlockPos;

use crate::differential_mobs::{ALPHA, Lab, NOTE, Style, differential_with, preamble, setup};

/// The columns of the ten pillars (the same for every seed).
const COLUMNS: [(i32, i32); 10] = [
    (42, 0),
    (33, 24),
    (12, 39),
    (-13, 39),
    (-34, 24),
    (-42, -1),
    (-34, -25),
    (-13, -40),
    (12, -40),
    (33, -25),
];

const END: &str = "execute in minecraft:the_end";

fn end_setup() -> TickSetup {
    setup().with_dimensions("minecraft:flat_all_dimensions")
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn ritual_pillars() {
    differential_with(&end_setup(), "ritual_pillars", |lab| Box::pin(body(lab)));
}

#[test]
#[ignore = "Docker: a throwaway Paper 26.4 beside an in-process Plank in 26.4 mode"]
fn ritual_pillars_26_4() {
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    let mut setup = end_setup();
    setup.version = plank_data::GameVersion::V26_4;
    differential_with(&setup, "ritual_pillars_26_4", |lab| Box::pin(body(lab)));
}

/// Runs `queries` in the end and adds each with its answer to the compared lines.
async fn ask(lab: &mut Lab<'_>, label: &str, queries: &[String]) -> Result<Vec<String>> {
    let commands: Vec<String> = queries.iter().map(|q| format!("{END} {q}")).collect();
    let commands: Vec<&str> = commands.iter().map(String::as_str).collect();
    let answers = lab.s.commands(&commands).await?;
    for (query, answer) in queries.iter().zip(&answers) {
        lab.out.push(format!("{label}: {query} -> {answer}"));
    }
    Ok(answers)
}

/// The height of the pillar of the column: where its crystal's bedrock is, if anywhere.
async fn height(lab: &mut Lab<'_>, (x, z): (i32, i32)) -> Result<Option<i32>> {
    let heights: Vec<i32> = (0..10).map(|size| 76 + size * 3).collect();
    let commands: Vec<String> = heights
        .iter()
        .map(|y| format!("{END} if block {x} {y} {z} minecraft:bedrock"))
        .collect();
    let commands: Vec<&str> = commands.iter().map(String::as_str).collect();
    let answers = lab.s.commands(&commands).await?;
    Ok(heights
        .into_iter()
        .zip(answers)
        .find(|(_, answer)| answer.starts_with("Test passed"))
        .map(|(y, _)| y))
}

/// The ten pillars as commands see them.
async fn pillars(lab: &mut Lab<'_>, when: &str) -> Result<()> {
    let mut heights = Vec::new();
    for (x, z) in COLUMNS {
        let label = format!("{when} ({x},{z})");
        let height = height(lab, (x, z)).await?;
        let shown = height.map_or_else(|| "none".to_owned(), |y| y.to_string());
        heights.push(format!("({x},{z}) {shown}"));
        lab.out.push(format!("{label}: height {shown}"));
        let column = format!("type=minecraft:end_crystal,x={x},y=0,z={z},dx=0,dy=200,dz=0");
        let mut queries = vec![format!("if entity @e[{column}]")];
        for data in ["Pos", "Invulnerable", "beam_target"] {
            queries.push(format!(
                "run data get entity @e[{column},limit=1,sort=nearest] {data}"
            ));
        }
        if let Some(y) = height {
            let at = |dx: i32, dy: i32, block: &str| {
                format!("if block {} {} {z} minecraft:{block}", x + dx, y + dy)
            };
            queries.extend([
                at(0, 1, "fire"),
                at(0, -1, "obsidian"),
                format!("if block {x} 1 {z} minecraft:obsidian"),
                at(2, -1, "obsidian"),
                at(3, -1, "obsidian"),
                at(4, -1, "obsidian"),
                at(5, -1, "obsidian"),
                at(2, 1, "air"),
                at(
                    2,
                    1,
                    "iron_bars[north=true,south=true,west=false,east=false]",
                ),
                at(0, 3, "iron_bars[north=true,south=true,west=true,east=true]"),
                at(0, 5, "air"),
            ]);
        }
        ask(lab, &label, &queries).await?;
    }
    ask(
        lab,
        when,
        &["if entity @e[type=minecraft:end_crystal]".to_owned()],
    )
    .await?;
    lab.out
        .push(format!("{NOTE}{when}: heights {}", heights.join(", ")));
    Ok(())
}

/// The crystal beams Alpha's client was told of since record `from`: each target (`-` for a
/// cleared one) and how often it was sent.
fn beams(lab: &mut Lab<'_>, when: &str, from: usize) -> Result<()> {
    let mut sent: BTreeMap<String, usize> = BTreeMap::new();
    for index in from..lab.s.records().len() {
        for line in lab.record_lines(index, Style::QUIET) {
            let Some((_, values)) = line
                .strip_prefix("entity_data ")
                .and_then(|rest| rest.split_once(" [8="))
            else {
                continue;
            };
            // A crystal's 8 is a position or nothing; other entities have one number or a stack.
            let value = values.trim_end_matches(']');
            let value = value.split_once(", 9=").map_or(value, |(target, _)| target);
            if value == "-"
                || (value.parse::<f64>().is_err() && !value.contains(char::is_alphabetic))
            {
                *sent.entry(value.to_owned()).or_default() += 1;
            }
        }
    }
    ensure!(!sent.is_empty(), "{when}: no beam was sent");
    lab.out.extend(
        sent.into_iter()
            .map(|(target, times)| format!("{when}: beam {target} sent {times} times")),
    );
    Ok(())
}

/// Alpha kills the dragon, puts a crystal on each side of the exit portal and the respawn
/// ritual runs.
async fn body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmds(&[
        "execute in minecraft:the_end run gamerule spawn_monsters false",
        "execute in minecraft:the_end run gamerule spawn_mobs false",
        "execute in minecraft:the_end run gamerule mob_drops false",
        "execute in minecraft:the_end run gamerule mob_griefing false",
        "execute in minecraft:the_end run tp Alpha 10.5 80.0 10.5 0 0",
        "give Alpha minecraft:end_crystal 64",
    ])
    .await?;
    lab.steps("arrival", 20).await?;
    lab.cmd("execute in minecraft:the_end run kill @e[type=ender_dragon,limit=1]")
        .await?;
    lab.steps("death", 260).await?;
    lab.cmd("execute in minecraft:the_end run forceload add -64 -64 63 63")
        .await?;
    lab.steps("loaded", 40).await?;
    let seed = lab.cmd("seed").await?;
    lab.out.push(format!("seed -> {seed}"));
    pillars(lab, "before").await?;
    // Beside each rim bedrock of the portal, as in the ritual's explosion scene: the flat
    // end's rim is at y 3, y 2 is tried first and refused.
    for (dx, dz, ax, az) in [(3, 0, 5, 0), (0, 3, 0, 5), (-3, 0, -5, 0), (0, -3, 0, -5)] {
        for y in [2, 3] {
            lab.cmd(&format!(
                "{END} run setblock {dx} {y} {dz} minecraft:bedrock"
            ))
            .await?;
            lab.cmd(&format!("{END} run tp Alpha {ax}.5 {} {az}.5 0 0", y + 1))
                .await?;
            lab.s
                .use_on_step_handled(
                    &format!("crystal {dx} {y} {dz}"),
                    ALPHA,
                    BlockPos::new(dx, y, dz),
                    1,
                )
                .await?;
        }
    }
    let started = lab.s.records().len();
    // The first pillar is rebuilt after about 141 ticks, the last after about 501, and the
    // dragon is summoned after about 603.
    lab.steps("first pillar", 160).await?;
    pillars(lab, "first pillar").await?;
    beams(lab, "first pillar", started)?;
    let rebuilding = lab.s.records().len();
    lab.steps("all pillars", 380).await?;
    pillars(lab, "all pillars").await?;
    beams(lab, "all pillars", rebuilding)?;
    let summoning = lab.s.records().len();
    lab.steps("summoned", 140).await?;
    pillars(lab, "after").await?;
    beams(lab, "after", summoning)?;
    let dragon = lab
        .cmd(&format!("{END} if entity @e[type=minecraft:ender_dragon]"))
        .await?;
    ensure!(dragon.starts_with("Test passed"), "no dragon: {dragon}");
    let (x, z) = COLUMNS[0];
    ask(
        lab,
        "place feature",
        &[format!("run place feature minecraft:end_spike {x} 45 {z}")],
    )
    .await?;
    pillars(lab, "placed").await?;
    Ok(())
}
