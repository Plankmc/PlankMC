//! The drops of tall grass and large fern against a throwaway Paper, for every cause of a
//! break, and those of a block in transit between pistons.
//!
//! Both tables ask for the other half beside the broken one, so they must be judged by what
//! stood there when the plant broke. A client's break with shears is deterministic and is
//! compared item by item. Seeds are one chance in eight and the servers do not share their
//! random sequences, so each other cause breaks a field of plants and both servers must be
//! within the same bounds (about five standard deviations around the expected count).
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_plant_drops::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear scripts.
#![allow(clippy::too_many_lines)]

use std::fmt::Write as _;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use plank_testkit::tick_cases::Kind;
use plank_types::BlockPos;

use crate::differential_block_contact::{holds, scene};
use crate::differential_mobs::{ALPHA, Lab, NOTE, preamble};

/// Both plants, with what shears give.
const PLANTS: [(&str, &str); 2] = [("tall_grass", "short_grass"), ("large_fern", "fern")];

/// Where the client breaks its plants.
const AT: (i32, i32, i32) = (2, -60, 3);

scene!(plant_drops, plant_drops_26_4, "plant_drops", body);

/// The items of `id` on the ground.
async fn count(lab: &mut Lab<'_>, id: &str) -> Result<u32> {
    let items = format!("@e[type=minecraft:item,nbt={{Item:{{id:\"minecraft:{id}\"}}}}]");
    lab.cmd("scoreboard players set #n drops 0").await?;
    lab.cmd(&format!(
        "execute as {items} store result score @s drops run data get entity @s Item.count"
    ))
    .await?;
    lab.cmd(&format!(
        "scoreboard players operation #n drops += {items} drops"
    ))
    .await?;
    let answer = lab.cmd("scoreboard players get #n drops").await?;
    answer
        .split_whitespace()
        .nth(2)
        .and_then(|word| word.parse().ok())
        .with_context(|| format!("score of {id}: {answer:?}"))
}

/// Writes the counts of `ids` under `what`.
async fn items(lab: &mut Lab<'_>, what: &str, ids: &[&str]) -> Result<()> {
    let mut line = format!("  {what}:");
    for id in ids {
        write!(line, " {id}={}", count(lab, id).await?)?;
    }
    lab.out.push(line);
    Ok(())
}

async fn expect_block(lab: &mut Lab<'_>, pos: (i32, i32, i32), block: &str) -> Result<()> {
    let condition = format!("block {} {} {} minecraft:{block}", pos.0, pos.1, pos.2);
    let got = holds(lab, &condition).await?;
    lab.out.push(format!("  {condition}: {got}"));
    ensure!(
        lab.s.kind() != Kind::Paper || got,
        "the scene expects {condition}"
    );
    Ok(())
}

async fn clear_items(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmd("kill @e[type=minecraft:item]").await?;
    Ok(())
}

/// Alpha breaks the `half` of `plant` with what it holds; the items are written.
async fn dig(lab: &mut Lab<'_>, plant: &str, half: &str, what: &str) -> Result<()> {
    let (x, y, z) = AT;
    lab.cmds(&[
        &format!("fill {x} {y} {z} {x} {} {z} minecraft:air strict", y + 1),
        &format!("setblock {x} {y} {z} minecraft:{plant}[half=lower] strict"),
        &format!(
            "setblock {x} {} {z} minecraft:{plant}[half=upper] strict",
            y + 1
        ),
    ])
    .await?;
    clear_items(lab).await?;
    let broken = if half == "lower" { y } else { y + 1 };
    expect_block(lab, (x, broken, z), &format!("{plant}[half={half}]")).await?;
    let session = lab.s.session(ALPHA)?;
    session.start_dig(BlockPos::new(x, broken, z), 1).await?;
    session.pump_for(Duration::from_millis(100)).await?;
    let label = format!("{what}, {plant} {half}");
    lab.steps(&label, 3).await?;
    expect_block(lab, (x, y, z), "air").await?;
    expect_block(lab, (x, y + 1, z), "air").await?;
    items(lab, &label, &["short_grass", "fern", "wheat_seeds"]).await
}

/// The plants of a rectangle of columns: both halves, without shape updates.
async fn sow(lab: &mut Lab<'_>, plant: &str, x: (i32, i32), z: (i32, i32)) -> Result<()> {
    for (y, half) in [(-60, "lower"), (-59, "upper")] {
        let answer = lab
            .cmd(&format!(
                "fill {} {y} {} {} {y} {} minecraft:{plant}[half={half}] strict",
                x.0, z.0, x.1, z.1
            ))
            .await?;
        ensure!(answer.contains("Successfully"), "sow {plant}: {answer}");
    }
    Ok(())
}

/// Writes whether the seeds on the ground are what `plants` broken plants give.
async fn seeds(lab: &mut Lab<'_>, what: &str, plants: u32) -> Result<()> {
    let got = count(lab, "wheat_seeds").await?;
    let mean = f64::from(plants) / 8.0;
    let spread = 5.0 * (mean * 0.875).sqrt();
    let within = (f64::from(got) - mean).abs() <= spread;
    lab.out
        .push(format!("{NOTE}{what}: {got} seeds of {plants} plants"));
    lab.out
        .push(format!("  {what}: seeds of one plant in eight: {within}"));
    ensure!(
        lab.s.kind() != Kind::Paper || within,
        "{what}: Paper gave {got} seeds of {plants} plants"
    );
    Ok(())
}

/// Empties the fields and restores their floor.
async fn reset(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&[
        "fill 1 -60 1 31 -59 55 minecraft:air strict",
        "fill 1 -61 1 31 -61 55 minecraft:grass_block strict",
    ])
    .await?;
    clear_items(lab).await
}

async fn body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmds(&[
        "gamerule spawn_mobs false",
        "scoreboard objectives add drops dummy",
    ])
    .await?;
    clear_items(lab).await?;

    for (plant, _) in PLANTS {
        lab.cmds(&[
            "gamemode survival Alpha",
            "item replace entity Alpha weapon.mainhand with minecraft:shears",
        ])
        .await?;
        for half in ["lower", "upper"] {
            dig(lab, plant, half, "shears").await?;
            lab.cmd("gamerule block_drops false").await?;
            dig(lab, plant, half, "block_drops off").await?;
            lab.cmd("gamerule block_drops true").await?;
        }
        lab.cmd("gamemode creative Alpha").await?;
        for half in ["lower", "upper"] {
            dig(lab, plant, half, "creative").await?;
        }
    }

    for (plant, _) in PLANTS {
        // The soil goes: 400 plants.
        reset(lab).await?;
        sow(lab, plant, (8, 27), (8, 27)).await?;
        lab.cmd("fill 8 -61 8 27 -61 27 minecraft:air").await?;
        lab.steps("support", 3).await?;
        seeds(lab, &format!("{plant}, soil removed"), 400).await?;

        // Water from one side: 40 rows of 7 plants.
        reset(lab).await?;
        sow(lab, plant, (17, 23), (8, 47)).await?;
        lab.cmd("fill 16 -60 8 16 -60 47 minecraft:water").await?;
        lab.s.run_ticks("water", 60).await?;
        for x in [17, 23] {
            expect_block(lab, (x, -59, 27), "air").await?;
        }
        seeds(lab, &format!("{plant}, water"), 280).await?;

        // Pistons: five columns of 40, powered from behind.
        reset(lab).await?;
        for column in 0..5 {
            let x = 8 + 4 * column;
            lab.cmd(&format!(
                "fill {} -60 8 {} -60 47 minecraft:piston[facing=east] strict",
                x + 1,
                x + 1
            ))
            .await?;
            sow(lab, plant, (x + 2, x + 2), (8, 47)).await?;
        }
        for column in 0..5 {
            let x = 8 + 4 * column;
            lab.cmd(&format!(
                "fill {x} -60 8 {x} -60 47 minecraft:redstone_block"
            ))
            .await?;
        }
        lab.s.run_ticks("pistons", 10).await?;
        expect_block(lab, (10, -59, 27), "air").await?;
        seeds(lab, &format!("{plant}, pistons"), 200).await?;

        // One large explosion: the plants it destroyed are those no longer there.
        reset(lab).await?;
        sow(lab, plant, (8, 27), (8, 27)).await?;
        lab.cmd("summon minecraft:tnt 18 -60 18 {fuse:1,explosion_power:12f}")
            .await?;
        lab.steps("explosion", 4).await?;
        let answer = lab
            .cmd(&format!(
                "fill 8 -60 8 27 -60 27 minecraft:air replace minecraft:{plant}[half=lower] strict"
            ))
            .await?;
        let left: u32 = answer
            .split_whitespace()
            .find_map(|word| word.parse().ok())
            .unwrap_or(0);
        let destroyed = 400 - left;
        ensure!(
            destroyed >= 100,
            "the explosion destroyed {destroyed} plants"
        );
        seeds(lab, &format!("{plant}, explosion"), destroyed).await?;
    }

    // A block in transit: destroyed by a command, then hit by an explosion.
    for cause in ["destroyed", "explosion"] {
        reset(lab).await?;
        lab.cmds(&[
            "setblock 9 -60 8 minecraft:piston[facing=east]",
            "setblock 10 -60 8 minecraft:diamond_block",
            "setblock 8 -60 8 minecraft:redstone_block",
        ])
        .await?;
        lab.steps("push", 1).await?;
        clear_items(lab).await?;
        expect_block(lab, (11, -60, 8), "moving_piston").await?;
        if cause == "destroyed" {
            lab.cmd("setblock 11 -60 8 minecraft:air destroy").await?;
        } else {
            lab.cmd("summon minecraft:tnt 13 -60 8 {fuse:1}").await?;
        }
        lab.steps(cause, 1).await?;
        items(lab, &format!("moving block, {cause}"), &["diamond_block"]).await?;
    }
    Ok(())
}
