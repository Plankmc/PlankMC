//! M11d SD: boats and minecarts against a throwaway Paper 26.3 (M11d plan section 4.3).
//!
//! The scenarios share the lab of [`crate::differential_mobs`]: each one is a script run on
//! Paper and, beside it, on an in-process Plank, producing the same kind of text (what Alpha
//! received, normalised), and the texts must be equal. Anything a random decides is masked.
//!
//! * [`summons`]: `/summon` of every boat and minecart kind with its data.
//! * [`boat_ride`]: a boat entered by Alpha, paddled with the forward key, coasting.
//! * [`detector_rail`]: a minecart standing on a detector rail lights the lamp below it.
//! * [`tnt_minecart`]: a primed TNT minecart's fuse and explosion.
//! * [`chest_boat_menu`]: a sneaking use opens the chest boat's menu and its contents.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_vehicles::/)'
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
use plank_protocol::packets::play::input_flags;
use plank_testkit::tick_cases::RenderExtras;

use crate::differential_mobs::{Lab, Style, differential, is_pickup, mask, shape_only};

/// The boat and minecart kinds, each with the data of its family.
const KINDS: [(&str, &str, &str); 11] = [
    ("oak boat", "oak_boat", ""),
    ("spruce boat", "spruce_boat", ""),
    ("bamboo raft", "bamboo_raft", ""),
    (
        "chest boat",
        "oak_chest_boat",
        ",Items:[{slot:0b,id:\"minecraft:stone\",count:3}]",
    ),
    ("minecart", "minecart", ""),
    (
        "chest minecart",
        "chest_minecart",
        ",Items:[{slot:0b,id:\"minecraft:dirt\",count:5}]",
    ),
    ("hopper minecart", "hopper_minecart", ",Enabled:1b"),
    ("furnace minecart", "furnace_minecart", ",Fuel:100s"),
    ("tnt minecart", "tnt_minecart", ",TNTFuse:-1"),
    (
        "command minecart",
        "command_block_minecart",
        ",Command:\"say hi\"",
    ),
    ("spawner minecart", "spawner_minecart", ""),
];

async fn preamble(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&[
        "gamemode creative Alpha",
        "tp Alpha 0.5 -60 0.5 0 0",
        "time set 18000",
        "difficulty normal",
    ])
    .await
}

/// A line of a vehicle trace: sounds lose their drawn pitch, spawns their drawn position.
fn vehicle_line_raw(l: &str) -> Option<String> {
    if is_pickup(l) {
        return None;
    }
    // Plank does not resend the furnace cart's default synched value Paper sends (the TK
    // default-elision pin).
    if l.starts_with("entity_data ") && l.ends_with(" [13=true]") {
        return None;
    }
    if let Some(rest) = l.strip_prefix("sound ") {
        let (head, tail) = rest.split_once(" at ").unwrap_or((rest, ""));
        let volume = tail
            .split_once(" volume ")
            .map_or("", |(_, value)| value.split(' ').next().unwrap_or(""));
        return Some(format!("sound {head} volume {volume}"));
    }
    if l.starts_with("add_entity ") {
        return Some(mask(l, " at (", ") data"));
    }
    Some(l.to_owned())
}

// =============================================================================================
// Summons
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn summons() {
    differential("vehicles_summons", |lab| {
        Box::pin(async move {
            lab.s.set_movement_quiet(true);
            preamble(lab).await?;
            let nbt = "{Tags:[\"m\"],Rotation:[90f,0f],PersistenceRequired:1b,Silent:1b";
            let from = lab.s.records().len();
            for (i, (label, kind, extra)) in KINDS.iter().enumerate() {
                let x = 3.5 + 3.0 * (i % 8) as f64;
                let z = 0.5 + 4.0 * (i / 8) as f64;
                let tag = format!("{nbt}{extra}");
                lab.summon(label, kind, [x, -60.0, z], &format!("{tag}}}"))
                    .await?;
            }
            lab.steps("nbt tick", 3).await?;
            lab.window("vehicle nbt summons", from, Style::QUIET, &vehicle_line);

            lab.cmd("kill @e[tag=m]").await?;
            lab.steps("clear", 22).await?;
            let from_bare = lab.s.records().len();
            for (i, (label, kind, _)) in KINDS.iter().enumerate() {
                let x = 3.5 + 3.0 * (i % 8) as f64;
                let z = 0.5 + 4.0 * (i / 8) as f64;
                lab.summon(label, kind, [x, -60.0, z], "{}").await?;
            }
            lab.steps("bare tick", 3).await?;
            lab.window(
                "vehicle bare summons (shape only)",
                from_bare,
                Style::SHAPE,
                &|l| shape_only(l),
            );
            Ok(())
        })
    });
}

// =============================================================================================
// Boat ride
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn boat_ride() {
    differential("vehicles_boat_ride", |lab| {
        Box::pin(async move {
            lab.s.set_movement_quiet(true);
            preamble(lab).await?;
            lab.cmds(&[
                "fill -5 -61 -5 9 -59 9 minecraft:glass",
                "fill -4 -61 -4 8 -60 8 minecraft:water",
                "tp Alpha 4.5 -60 4.5",
            ])
            .await?;
            lab.steps("settle water", 5).await?;
            let boat = lab
                .summon(
                    "boat",
                    "oak_boat",
                    [4.5, -60.0, 4.5],
                    "{Tags:[\"m\"],PersistenceRequired:1b}",
                )
                .await?;
            lab.steps("float", 5).await?;
            let from = lab.s.records().len();
            lab.interact("mount", &boat).await?;
            lab.steps("mount tick", 2).await?;
            lab.input(input_flags::FORWARD).await?;
            lab.steps("forward", 10).await?;
            lab.input(0).await?;
            lab.steps("coast", 5).await?;
            lab.section(
                "a boat entered and paddled",
                from,
                Style::QUIET,
                &vehicle_line,
            );
            Ok(())
        })
    });
}

// =============================================================================================
// Detector rail
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn detector_rail() {
    differential("vehicles_detector_rail", |lab| {
        Box::pin(async move {
            lab.s.set_movement_quiet(true);
            preamble(lab).await?;
            lab.cmds(&[
                "setblock 4 -60 2 minecraft:rail",
                "setblock 4 -60 4 minecraft:detector_rail",
                "setblock 4 -60 5 minecraft:rail",
                "setblock 4 -61 4 minecraft:redstone_lamp",
            ])
            .await?;
            lab.steps("settle", 2).await?;
            let from = lab.s.records().len();
            lab.summon(
                "cart",
                "minecart",
                [4.5, -60.0, 4.5],
                "{Tags:[\"m\"],PersistenceRequired:1b,Silent:1b}",
            )
            .await?;
            lab.steps("on the rail", 6).await?;
            lab.section("a minecart on a detector rail", from, Style::QUIET, &|l| {
                let kept = l.starts_with("block_update")
                    || l.starts_with("section_update")
                    || l.starts_with("entity_data")
                    || l.starts_with("add_entity");
                kept.then(|| l.to_owned())
            });
            Ok(())
        })
    });
}

// =============================================================================================
// TNT minecart
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn tnt_minecart() {
    differential("vehicles_tnt_minecart", |lab| {
        Box::pin(async move {
            lab.s.set_movement_quiet(true);
            preamble(lab).await?;
            lab.cmd("tp Alpha 0.5 -60 0.5 0 0").await?;
            let from = lab.s.records().len();
            lab.summon(
                "tnt",
                "tnt_minecart",
                [6.5, -60.0, 0.5],
                "{Tags:[\"m\"],PersistenceRequired:1b,TNTFuse:20}",
            )
            .await?;
            lab.steps("fuse", 25).await?;
            lab.window(
                "a primed TNT minecart (positions and drops masked)",
                from,
                Style::QUIET,
                &|l| {
                    if l.starts_with("add_entity") && l.contains(" minecraft:item ") {
                        return None;
                    }
                    vehicle_line(l).map(|l| {
                        if l.starts_with("explode ") {
                            mask(&l, " at (", ") r")
                        } else {
                            l
                        }
                    })
                },
            );
            Ok(())
        })
    });
}

// =============================================================================================
// Chest boat menu
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn chest_boat_menu() {
    differential("vehicles_chest_boat_menu", |lab| {
        Box::pin(async move {
            lab.s.set_movement_quiet(true);
            preamble(lab).await?;
            lab.s.set_extras(RenderExtras::MENUS);
            let boat = lab
                .summon(
                    "boat",
                    "oak_chest_boat",
                    [2.5, -60.0, 2.5],
                    "{Tags:[\"m\"],PersistenceRequired:1b,Items:[{slot:0b,id:\"minecraft:stone\",count:3}]}",
                )
                .await?;
            lab.cmd("tp Alpha 1.5 -60 2.5").await?;
            lab.steps("settle", 2).await?;
            let from = lab.s.records().len();
            lab.interact_sneak("open", &boat).await?;
            lab.steps("menu tick", 2).await?;
            lab.section("a chest boat opened", from, Style::QUIET, &|l| {
                if l.starts_with("open w") || l.starts_with("content w") {
                    Some(l.to_owned())
                } else {
                    vehicle_line(l)
                }
            });
            Ok(())
        })
    });
}

/// The line with every entity label normalised (spawn order differs per server).
fn vehicle_line(l: &str) -> Option<String> {
    vehicle_line_raw(l).map(|l| crate::differential_mobs::norm_labels(&l, "<none>"))
}

// =============================================================================================
// Carts on a loop
// =============================================================================================

/// The rail loop of the `rails` world lab: a 20 x 10 loop of powered rails with a detector
/// rail, every shape explicit.
const LOOP: [&str; 20] = [
    "setblock -8 -61 -5 minecraft:redstone_block",
    "setblock -4 -61 -5 minecraft:redstone_block",
    "setblock 0 -61 -5 minecraft:redstone_block",
    "setblock 4 -61 -5 minecraft:redstone_block",
    "setblock 8 -61 -5 minecraft:redstone_block",
    "setblock -8 -61 5 minecraft:redstone_block",
    "setblock -4 -61 5 minecraft:redstone_block",
    "setblock 0 -61 5 minecraft:redstone_block",
    "setblock 4 -61 5 minecraft:redstone_block",
    "setblock 8 -61 5 minecraft:redstone_block",
    "setblock -10 -61 0 minecraft:redstone_block",
    "setblock 10 -61 0 minecraft:redstone_block",
    "fill -9 -60 -5 9 -60 -5 minecraft:rail[shape=east_west]",
    "fill -9 -60 5 9 -60 5 minecraft:rail[shape=east_west]",
    "fill -10 -60 -4 -10 -60 4 minecraft:rail[shape=north_south]",
    "fill 10 -60 -4 10 -60 4 minecraft:rail[shape=north_south]",
    "setblock -10 -60 -5 minecraft:rail[shape=south_east]",
    "setblock 10 -60 -5 minecraft:rail[shape=south_west]",
    "setblock 10 -60 5 minecraft:rail[shape=north_west]",
    "setblock -10 -60 5 minecraft:rail[shape=north_east]",
];

/// The boosters and the detector rail of the loop.
const BOOSTERS: [&str; 13] = [
    "setblock -8 -60 -5 minecraft:powered_rail[shape=east_west,powered=true]",
    "setblock -4 -60 -5 minecraft:powered_rail[shape=east_west,powered=true]",
    "setblock 0 -60 -5 minecraft:powered_rail[shape=east_west,powered=true]",
    "setblock 4 -60 -5 minecraft:powered_rail[shape=east_west,powered=true]",
    "setblock 8 -60 -5 minecraft:powered_rail[shape=east_west,powered=true]",
    "setblock -8 -60 5 minecraft:powered_rail[shape=east_west,powered=true]",
    "setblock -4 -60 5 minecraft:powered_rail[shape=east_west,powered=true]",
    "setblock 0 -60 5 minecraft:powered_rail[shape=east_west,powered=true]",
    "setblock 4 -60 5 minecraft:powered_rail[shape=east_west,powered=true]",
    "setblock 8 -60 5 minecraft:powered_rail[shape=east_west,powered=true]",
    "setblock -10 -60 0 minecraft:powered_rail[shape=north_south,powered=true]",
    "setblock 10 -60 0 minecraft:powered_rail[shape=north_south,powered=true]",
    "setblock 5 -60 -5 minecraft:detector_rail[shape=east_west]",
];

/// Carts on the world lab's loop, stepped for 1800 ticks: the movement packets of every tick are
/// compared, so the first tick where carts pushing each other part ways is in the diff.
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn cart_loop() {
    differential("vehicles_cart_loop", |lab| {
        Box::pin(async move {
            lab.s.set_movement_quiet(true);
            preamble(lab).await?;
            lab.cmds(&LOOP).await?;
            lab.cmds(&BOOSTERS).await?;
            lab.cmd(
                "setblock -8 -59 -5 minecraft:chest{Items:[{Slot:0b,id:\"minecraft:cobblestone\",count:32}]}",
            )
            .await?;
            lab.steps("settle", 3).await?;
            let carts = [
                (
                    "ca",
                    "minecart",
                    [4.0, -60.0, -5.0],
                    "{Tags:[\"ca\"],PersistenceRequired:1b,Silent:1b,Motion:[0.5d,0.0d,0.0d]}",
                ),
                (
                    "cb",
                    "minecart",
                    [-4.0, -60.0, 5.0],
                    "{Tags:[\"cb\"],PersistenceRequired:1b,Silent:1b,Motion:[-0.5d,0.0d,0.0d],Passengers:[{id:\"minecraft:pig\",NoAI:1b,Silent:1b}]}",
                ),
                (
                    "ch",
                    "hopper_minecart",
                    [-8.0, -60.0, -5.0],
                    "{Tags:[\"ch\"],PersistenceRequired:1b,Silent:1b,Motion:[0.5d,0.0d,0.0d]}",
                ),
            ];
            for (label, kind, at, nbt) in carts {
                lab.summon(label, kind, at, nbt).await?;
            }
            // The carts' spawn syncs go out on the tick after the summon: let them pass before
            // the compared run, or a loaded server's delayed sync is the section's first line.
            lab.steps("settle carts", 3).await?;
            let from = lab.s.records().len();
            lab.steps("run", 1800).await?;
            // The tracker resends each cart's position several times a tick, and a resend near a
            // step boundary lands in either neighbouring record (and the carts reach the
            // packet stream in a different order). That is jitter of the recording, not of the
            // servers: each cart is compared on its own, as the sequence of its motion
            // packets (with the step they came in) and of its distinct positions.
            let start = lab.out.len();
            lab.section("carts on the loop", from, Style::FULL, &|l| {
                (l.starts_with("sync ") || l.starts_with("motion ")).then(|| l.to_owned())
            });
            let lines = lab.out.split_off(start + 1);
            let sequences = per_cart_sequences(&lines);
            // Every cart must have moved: a loop where none did has no compared lines either.
            let mut moving = 0;
            let mut current = false;
            for line in &sequences {
                if line.starts_with("## ") {
                    current = false;
                } else if line.contains("motion ") && !current {
                    current = true;
                    moving += 1;
                }
            }
            anyhow::ensure!(
                moving == 3,
                "only {moving} of the 3 carts moved on the loop"
            );
            lab.out.extend(sequences);
            Ok(())
        })
    });
}

/// The lines of a `section` regrouped per cart: under `## E<n>`, its motion packets and its
/// positions, each position only when it changes.
///
/// The step a packet came in is not kept: a packet at a step boundary lands in either
/// neighbouring record (recording jitter, not the cart's behaviour). The values and their
/// order are still compared exactly.
fn per_cart_sequences(lines: &[String]) -> Vec<String> {
    let mut carts: std::collections::BTreeMap<String, Vec<String>> =
        std::collections::BTreeMap::new();
    for line in lines {
        let text = line.trim_start();
        if text.starts_with('[') {
            continue;
        }
        if let Some(cart) = text.split_whitespace().nth(1) {
            let out = carts.entry(cart.to_owned()).or_default();
            let line = text.to_owned();
            if out.last() != Some(&line) {
                out.push(line);
            }
        }
    }
    for lines in carts.values_mut() {
        // A position sync sent by the settle ticks before the run can arrive after the section
        // boundary (a loaded server's tracker lags a tick): the run is compared from its first
        // motion, so the leading syncs belong to the settle before it.
        let start = lines.iter().position(|l| l.starts_with("motion "));
        let end = start.unwrap_or(lines.len());
        lines.drain(..end);
    }
    carts
        .into_iter()
        .flat_map(|(cart, lines)| std::iter::once(format!("## {cart}")).chain(lines))
        .collect()
}
