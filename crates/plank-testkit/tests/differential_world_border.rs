//! What happens to blocks on both sides of a small world border, against a throwaway Paper:
//! commands, support, falling blocks, fluids, plants, pistons, explosions and block entities
//! change the world outside it as they do inside; a player places, pours and breaks nothing
//! there.
//!
//! The border is 16 blocks wide around the origin, so x from -8 to 7 is inside it.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_world_border::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear scripts.
#![allow(clippy::too_many_lines)]

use std::time::Duration;

use anyhow::{Context, Result, ensure};
use plank_protocol::packets::play::InteractionHand;
use plank_protocol::types::direction;
use plank_testkit::interaction::face_centre;
use plank_testkit::tick_cases::Kind;
use plank_types::BlockPos;

use crate::differential_block_contact::{holds, scene};
use crate::differential_mobs::{ALPHA, Lab, preamble};

scene!(world_border, world_border_26_4, "world_border", body);

/// Marks a line whose answer on Paper is not the one the scene expects.
const UNEXPECTED: &str = "(not what the scene expects)";

/// Writes whether the block at `pos` is `block`. An answer of Paper's that differs is marked,
/// and the scene fails at its end with every marked line.
async fn block(lab: &mut Lab<'_>, what: &str, pos: (i32, i32, i32), block: &str) -> Result<()> {
    let condition = format!("block {} {} {} minecraft:{block}", pos.0, pos.1, pos.2);
    let got = holds(lab, &condition).await?;
    let mark = if lab.s.kind() == Kind::Paper && !got {
        UNEXPECTED
    } else {
        ""
    };
    lab.out.push(format!("  {what}: {condition}: {got}{mark}"));
    Ok(())
}

/// Writes how many items of `id` lie on the ground.
async fn items(lab: &mut Lab<'_>, what: &str, id: &str) -> Result<()> {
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
    let count: u32 = answer
        .split_whitespace()
        .nth(2)
        .and_then(|word| word.parse().ok())
        .with_context(|| format!("score of {id}: {answer:?}"))?;
    lab.out.push(format!("  {what}: {id}={count}"));
    lab.cmd("kill @e[type=minecraft:item]").await?;
    Ok(())
}

/// Alpha, outside the border and looking back at it, uses `item` on the side of the block
/// just inside that faces out.
async fn use_outward(lab: &mut Lab<'_>, item: &str) -> Result<()> {
    lab.cmds(&[
        "setblock 7 -59 2 minecraft:stone",
        "setblock 8 -59 2 minecraft:air strict",
        "setblock 8 -58 2 minecraft:air strict",
        &format!("item replace entity Alpha weapon.mainhand with minecraft:{item}"),
    ])
    .await?;
    let session = lab.s.session(ALPHA)?;
    session
        .use_item_on(
            InteractionHand::MainHand,
            BlockPos::new(7, -59, 2),
            direction::EAST,
            face_centre(direction::EAST),
        )
        .await?;
    if item == "water_bucket" {
        session
            .use_item(InteractionHand::MainHand, 90.0, 0.0)
            .await?;
    }
    session.pump_for(Duration::from_millis(100)).await?;
    lab.steps(&format!("use {item}"), 3).await
}

async fn body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmds(&[
        "gamerule spawn_mobs false",
        "scoreboard objectives add drops dummy",
        "kill @e[type=minecraft:item]",
    ])
    .await?;
    // Centred on 0, not on the middle of block 0: integers would be taken as a block.
    lab.cmds(&["worldborder center 0.0 0.0", "worldborder set 16"])
        .await?;

    // Commands.
    lab.cmd("setblock 10 -60 -6 minecraft:stone").await?;
    block(lab, "setblock", (10, -60, -6), "stone").await?;
    lab.cmd("fill 6 -59 -6 10 -59 -6 minecraft:oak_planks")
        .await?;
    block(lab, "fill", (10, -59, -6), "oak_planks").await?;
    lab.cmd("clone 10 -60 -6 10 -60 -6 12 -60 -6").await?;
    block(lab, "clone", (12, -60, -6), "stone").await?;
    lab.cmd("setblock 12 -60 -6 minecraft:air destroy").await?;
    block(lab, "destroy", (12, -60, -6), "air").await?;
    items(lab, "destroy", "cobblestone").await?;

    // Support taken away: from inside the border and from outside it.
    lab.cmds(&[
        "setblock 7 -59 -3 minecraft:stone",
        "setblock 8 -59 -3 minecraft:wall_torch[facing=east]",
        "setblock 7 -59 -3 minecraft:air",
    ])
    .await?;
    lab.steps("torch", 2).await?;
    block(lab, "wall torch", (8, -59, -3), "air").await?;
    items(lab, "wall torch", "torch").await?;
    lab.cmds(&[
        "setblock 10 -60 -3 minecraft:dandelion",
        "setblock 10 -61 -3 minecraft:air",
    ])
    .await?;
    lab.steps("flower", 2).await?;
    block(lab, "flower", (10, -60, -3), "air").await?;
    items(lab, "flower", "dandelion").await?;

    // A falling block leaves its place and lands.
    lab.cmd("setblock 10 -55 0 minecraft:sand").await?;
    lab.s.run_ticks("sand falls", 40).await?;
    block(lab, "sand left", (10, -55, 0), "air").await?;
    block(lab, "sand landed", (10, -60, 0), "sand").await?;
    items(lab, "sand", "sand").await?;

    // A cactus with a neighbour breaks on its scheduled tick.
    lab.cmds(&[
        "setblock 10 -61 -1 minecraft:sand",
        "setblock 10 -60 -1 minecraft:cactus",
        "setblock 11 -60 -1 minecraft:stone",
    ])
    .await?;
    lab.s.run_ticks("cactus", 4).await?;
    block(lab, "cactus", (10, -60, -1), "air").await?;
    items(lab, "cactus", "cactus").await?;

    // Pistons move nothing outside the border.
    lab.cmds(&[
        "setblock 6 -60 7 minecraft:piston[facing=east]",
        "setblock 7 -60 7 minecraft:stone",
        "setblock 5 -60 7 minecraft:redstone_block",
        "setblock 10 -60 7 minecraft:piston[facing=east]",
        "setblock 11 -60 7 minecraft:stone",
        "setblock 9 -60 7 minecraft:redstone_block",
    ])
    .await?;
    lab.s.run_ticks("pistons", 5).await?;
    block(
        lab,
        "piston to the border",
        (6, -60, 7),
        "piston[extended=false]",
    )
    .await?;
    block(lab, "piston to the border", (7, -60, 7), "stone").await?;
    block(lab, "piston to the border", (8, -60, 7), "air").await?;
    block(
        lab,
        "piston outside",
        (10, -60, 7),
        "piston[extended=false]",
    )
    .await?;

    // An explosion.
    lab.cmds(&[
        "setblock 13 -60 -10 minecraft:dirt",
        "summon minecraft:tnt 12 -60 -10 {fuse:1}",
    ])
    .await?;
    lab.steps("explosion", 3).await?;
    block(lab, "explosion", (13, -60, -10), "air").await?;
    lab.cmd("kill @e[type=minecraft:item]").await?;

    // Block entities tick inside the border only.
    for pos in ["5 -60 -5", "10 -60 10"] {
        lab.cmds(&[
            &format!("setblock {pos} minecraft:furnace"),
            &format!("item replace block {pos} container.0 with minecraft:raw_iron"),
            &format!("item replace block {pos} container.1 with minecraft:coal"),
        ])
        .await?;
    }
    lab.s.run_ticks("furnaces", 20).await?;
    block(lab, "furnace inside", (5, -60, -5), "furnace[lit=true]").await?;
    block(lab, "furnace outside", (10, -60, 10), "furnace[lit=false]").await?;

    // Water flows out of the border and outside it.
    lab.cmds(&[
        "setblock 7 -60 5 minecraft:water",
        "setblock 13 -60 13 minecraft:water",
    ])
    .await?;
    lab.s.run_ticks("water", 12).await?;
    block(lab, "water out of the border", (8, -60, 5), "water").await?;
    block(lab, "water outside", (14, -60, 13), "water").await?;

    // A player outside the border, using what it holds towards the outside.
    lab.cmds(&[
        "fill 4 -60 0 11 -57 4 minecraft:air",
        "setblock 8 -60 2 minecraft:stone",
        "tp Alpha 10.5 -60 2.5 90 0",
        "kill @e[type=minecraft:item]",
    ])
    .await?;
    for item in [
        "stone",
        "oak_door",
        "torch",
        "flint_and_steel",
        "water_bucket",
        "powder_snow_bucket",
    ] {
        use_outward(lab, item).await?;
        block(lab, item, (8, -59, 2), "air").await?;
    }

    // Breaking: nothing outside, everything inside.
    for x in [8, 7] {
        let y = if x == 8 { -60 } else { -59 };
        let session = lab.s.session(ALPHA)?;
        session
            .start_dig(BlockPos::new(x, y, 2), direction::EAST)
            .await?;
        session.pump_for(Duration::from_millis(100)).await?;
        lab.steps("dig", 2).await?;
    }
    block(lab, "dig outside", (8, -60, 2), "stone").await?;
    block(lab, "dig inside", (7, -59, 2), "air").await?;
    let wrong: Vec<&String> = lab.out.iter().filter(|l| l.ends_with(UNEXPECTED)).collect();
    ensure!(wrong.is_empty(), "Paper answered otherwise: {wrong:#?}");
    Ok(())
}
