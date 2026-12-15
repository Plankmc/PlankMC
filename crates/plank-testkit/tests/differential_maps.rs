//! Maps against a throwaway Paper 26.3: a player creates a filled map from an empty map in a
//! fixed area of the flat world and holds it, and the `map_item_data` packets the two servers
//! send are compared (colours and decorations).
//!
//! The map id is left out (both counters start at 0, but the id is not a fact of the map's
//! content). A colour patch is compared by an FNV-1a hash of its bytes and their histogram,
//! and the decoration list as a set: Paper's ordered map order is not a fact of the map.
//!
//! ```text
//! PROFILE=standard-x86-docker run-remote.sh <worktree> nextest run -p plank-testkit \
//!     --features docker --test docker --profile docker --run-ignored all \
//!     -E 'test(/^differential_maps::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear scripts.
#![allow(clippy::too_many_lines)]

use anyhow::Result;
use plank_protocol::packets::play::{Interact, InteractionHand, UseItem};
use plank_protocol::types::{LpVec3, VarInt};
use plank_types::Vec3;

use crate::differential_mobs::{ALPHA, Lab, Style, differential};

async fn preamble(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&[
        "gamemode survival Alpha",
        "tp Alpha 0.5 -60 0.5 0 0",
        "time set 6000",
        "difficulty peaceful",
        "gamerule doMobSpawning false",
    ])
    .await
}

/// Alpha uses its main hand on the entity labelled `target`, recorded as an action.
async fn interact(lab: &mut Lab<'_>, label: &str, target: &str) -> Result<()> {
    let id = lab.entity_id(target)?;
    let marks = lab.s.begin();
    lab.s
        .session(ALPHA)?
        .send(&Interact {
            entity_id: VarInt(id),
            hand: InteractionHand::MainHand,
            location: LpVec3(Vec3::new(0.0, 0.5, 0.0)),
            using_secondary_action: false,
        })
        .await?;
    lab.s.end(label, &marks).await?;
    Ok(())
}

/// A map put in an item frame becomes the frame's marker on the map data sent to viewers.
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn framed_map_shows_its_marker() {
    differential("maps_frame", |lab| {
        Box::pin(async move {
            lab.s.set_movement_quiet(true);
            preamble(lab).await?;
            lab.cmds(&[
                "tp Alpha 3.5 -60 2.5 0 0",
                "setblock 4 -60 4 minecraft:stone",
                "give Alpha minecraft:map 1",
            ])
            .await?;
            lab.steps("settle", 5).await?;
            let marks = lab.s.begin();
            lab.s
                .session(ALPHA)?
                .send(&UseItem {
                    hand: InteractionHand::MainHand,
                    sequence: VarInt(0),
                    yaw: 0.0,
                    pitch: 0.0,
                })
                .await?;
            lab.s.end("use the empty map", &marks).await?;
            let frame = lab
                .summon("frame", "item_frame", [3.5, -59.5, 4.03125], "{Facing:2b}")
                .await?;
            lab.steps("settle", 2).await?;
            let from = lab.s.records().len();
            interact(lab, "put the map in the frame", &frame).await?;
            lab.steps("hold", 30).await?;
            let before = lab.out.len();
            lab.window("map data", from, Style::QUIET, &|line| {
                line.starts_with("map ").then(|| line.to_owned())
            });
            assert!(
                lab.out.len() > before + 1,
                "no map_item_data line was compared"
            );
            Ok(())
        })
    });
}

/// A framed map's marker goes when the frame is destroyed (a kill here, the same destroying
/// removal as an explosion's): the map held by the player shows the frame decoration before,
/// not after.
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn frame_marker_removed_when_the_frame_is_destroyed() {
    differential("maps_frame_removal", |lab| {
        Box::pin(async move {
            lab.s.set_movement_quiet(true);
            preamble(lab).await?;
            lab.cmds(&[
                "tp Alpha 3.5 -60 2.5 0 0",
                "setblock 4 -60 4 minecraft:stone",
                "give Alpha minecraft:map 1",
            ])
            .await?;
            lab.steps("settle", 5).await?;
            let marks = lab.s.begin();
            lab.s
                .session(ALPHA)?
                .send(&UseItem {
                    hand: InteractionHand::MainHand,
                    sequence: VarInt(0),
                    yaw: 0.0,
                    pitch: 0.0,
                })
                .await?;
            lab.s.end("use the empty map", &marks).await?;
            // A second copy of the same map stays in the hand while one goes to the frame.
            lab.cmd("give Alpha minecraft:filled_map[minecraft:map_id=0] 1")
                .await?;
            let frame = lab
                .summon(
                    "frame",
                    "item_frame",
                    [3.5, -59.5, 4.03125],
                    "{Facing:2b,Tags:[\"f\"]}",
                )
                .await?;
            lab.steps("settle", 2).await?;
            let from = lab.s.records().len();
            interact(lab, "put the map in the frame", &frame).await?;
            lab.steps("hold", 25).await?;
            // Destroy the frame (a kill is a destroying removal like an explosion's).
            lab.cmd("kill @e[type=item_frame,tag=f]").await?;
            lab.steps("gone", 40).await?;
            let before = lab.out.len();
            lab.window("map data", from, Style::QUIET, &|line| {
                line.starts_with("map ").then(|| line.to_owned())
            });
            assert!(
                lab.out.len() > before + 1,
                "no map_item_data line was compared"
            );
            Ok(())
        })
    });
}

/// A frame's chunk unloading: what Paper does with the map marker (the task's question). The
/// map stays in the player's hand while the frame's chunk leaves the view.
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn frame_marker_on_chunk_unload() {
    differential("maps_frame_unload", |lab| {
        Box::pin(async move {
            lab.s.set_movement_quiet(true);
            preamble(lab).await?;
            lab.cmds(&[
                "tp Alpha 500.5 -60 500.5 0 0",
                "setblock 504 -60 504 minecraft:stone",
                "give Alpha minecraft:map 1",
            ])
            .await?;
            lab.steps("settle", 10).await?;
            let marks = lab.s.begin();
            lab.s
                .session(ALPHA)?
                .send(&UseItem {
                    hand: InteractionHand::MainHand,
                    sequence: VarInt(0),
                    yaw: 0.0,
                    pitch: 0.0,
                })
                .await?;
            lab.s.end("use the empty map", &marks).await?;
            lab.cmd("give Alpha minecraft:filled_map[minecraft:map_id=0] 1")
                .await?;
            let frame = lab
                .summon(
                    "frame",
                    "item_frame",
                    [503.5, -59.5, 504.03125],
                    "{Facing:2b,Tags:[\"f\"]}",
                )
                .await?;
            lab.steps("settle", 2).await?;
            interact(lab, "put the map in the frame", &frame).await?;
            lab.steps("hold", 20).await?;
            let from = lab.s.records().len();
            // Leave: the frame's chunk leaves the view and unloads.
            lab.cmd("tp Alpha 1500.5 -60 1500.5 0 0").await?;
            lab.steps("away", 300).await?;
            lab.cmd("execute if entity @e[type=item_frame] run say frame present")
                .await?;
            lab.steps("report", 2).await?;
            lab.window("map data while away", from, Style::QUIET, &|line| {
                line.map(str::to_owned)
            });
            Ok(())
        })
    });
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn held_map_paints_the_flat_world() {
    differential("maps_held", |lab| {
        Box::pin(async move {
            lab.s.set_movement_quiet(true);
            preamble(lab).await?;
            lab.cmd("give Alpha minecraft:map 1").await?;
            // The scan reads loaded chunks: let the spawn area load first.
            lab.steps("settle", 10).await?;
            let from = lab.s.records().len();
            let marks = lab.s.begin();
            lab.s
                .session(ALPHA)?
                .send(&UseItem {
                    hand: InteractionHand::MainHand,
                    sequence: VarInt(0),
                    yaw: 0.0,
                    pitch: 0.0,
                })
                .await?;
            lab.s.end("use the empty map", &marks).await?;
            // Hold the filled map: the scan runs every tick and its patches go out.
            lab.steps("hold", 40).await?;
            let before = lab.out.len();
            lab.window("map data", from, Style::QUIET, &|line| {
                line.starts_with("map ").then(|| line.to_owned())
            });
            assert!(
                lab.out.len() > before + 1,
                "no map_item_data line was compared"
            );
            Ok(())
        })
    });
}
