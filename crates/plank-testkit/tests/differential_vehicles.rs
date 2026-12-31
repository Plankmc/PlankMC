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
//! * [`tnt_minecart_track`]: what a primed and an unprimed TNT minecart do to rails.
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

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::time::{Duration, Instant};

use plank_protocol::packets::play::InteractionHand;

/// The settled position of the tagged vehicle (`Pos` of `@e[tag=m,...]`).
async fn vehicle_pos(lab: &mut Lab<'_>, tag: &str) -> Result<[f64; 3]> {
    let answer = lab
        .cmd(&format!("execute at @a[name=Alpha] run data get entity @e[tag={tag},sort=nearest,distance=..60,limit=1] Pos"))
        .await
        .context("vehicle_pos cmd")?;
    answer_pos(&answer).with_context(|| format!("the vehicle position: {answer:?}"))
}

/// Rides the tagged vehicle `steps` packets of `step` blocks along +x, one packet per
/// tick, and requires the vehicle to actually travel and no correction to be sent.
#[allow(clippy::too_many_arguments, reason = "one ride scenario's inputs")]
async fn ride_long(
    lab: &mut Lab<'_>,
    label: &str,
    at: [f64; 3],
    nbt: &str,
    step: f64,
    steps: u32,
    on_ground: bool,
    settle: u32,
    track_y: bool,
) -> Result<()> {
    let tag = format!("rt_{label}");
    let nbt = nbt.replace("[\"m\"]", &format!("[\"{tag}\"]"));
    lab.cmd("tp Alpha 0.5 -60 0.5 0 0")
        .await
        .with_context(|| format!("{label}: tp back"))?;
    lab.steps("rider back at the lane", 3)
        .await
        .with_context(|| format!("{label}: rider back"))?;
    let vehicle = lab
        .summon(&format!("ride_{label}"), label, at, &nbt)
        .await
        .with_context(|| format!("{label}: summon"))?;
    lab.steps("settle vehicle", settle)
        .await
        .with_context(|| format!("{label}: settle vehicle"))?;
    let mount_from = lab.s.records().len();
    lab.interact("mount vehicle", &vehicle)
        .await
        .with_context(|| format!("{label}: mount interact"))?;
    lab.steps("mounted vehicle", 2)
        .await
        .with_context(|| format!("{label}: mounted vehicle"))?;
    let passenger_lines: Vec<String> = (mount_from..lab.s.records().len())
        .flat_map(|index| lab.record_lines(index, Style::QUIET))
        .filter(|l| l.contains("passenger"))
        .collect();
    let mut start = vehicle_pos(lab, &tag).await?;
    let from = lab.s.records().len();
    let mark = lab.s.session(ALPHA)?.mark();
    let mut first_pos: Option<[f64; 3]> = None;
    for i in 1..=steps {
        move_vehicle(
            lab,
            &format!("ride {i}"),
            [start[0] + step * f64::from(i), start[1], start[2]],
            on_ground,
        )
        .await
        .with_context(|| format!("{label}: ride packet {i}"))?;
        if i == 1 {
            first_pos = Some(vehicle_pos(lab, &tag).await?);
            // Mounted evidence: the passenger sync, or (on 26.4, where the sync
            // packet renders under a shifted id) the first packet moving the vehicle.
            let moved = first_pos.is_some_and(|p| p[0] > start[0] + step * 0.5);
            anyhow::ensure!(
                passenger_lines.iter().any(|l| l.contains("@Alpha")) || moved,
                "{label}: not mounted after interact: passenger lines {passenger_lines:?}, boat at {start:?}, after packet 1 {first_pos:?}"
            );
        }
        if track_y {
            // The boat sinks slowly toward its floating depth; aim each packet at
            // the depth it has now so the replay residual stays small. The read's
            // own tick is the tick between packets (an extra step would let the
            // submerged-boat ejection counter reach its limit mid-ride).
            start[1] = vehicle_pos(lab, &tag).await?[1];
        } else {
            lab.steps(&format!("ride tick {i}"), 1)
                .await
                .with_context(|| format!("{label}: ride tick {i}"))?;
        }
    }
    let end = vehicle_pos(lab, &tag).await?;
    let _ = from;
    let move_vehicle_id = plank_protocol::ids_26_3::play::clientbound::MOVE_VEHICLE;
    let corrections = lab
        .s
        .session(ALPHA)?
        .trace()
        .packets
        .iter()
        .skip(mark)
        .filter(|p| p.state == plank_protocol::State::Play && p.id == move_vehicle_id)
        .count();
    anyhow::ensure!(
        corrections == 0,
        "{label}: {corrections} correction packets (start {start:?}, end {end:?})"
    );
    anyhow::ensure!(
        end[0] - start[0] > 30.0,
        "{label}: travelled {} blocks, not 30+ (start {start:?}, after packet 1 {first_pos:?}, end {end:?}, {corrections} corrections)",
        end[0] - start[0]
    );
    lab.window(
        &format!("a long ride on a {label}"),
        from,
        Style::QUIET,
        &vehicle_line,
    );
    lab.cmd(&format!("kill @e[tag={tag}]"))
        .await
        .with_context(|| format!("{label}: kill"))?;
    // The dismount's boarding cooldown (60 ticks) must pass before the next mount.
    // Stand on the lane sending ground moves meanwhile (a passive idle would leave
    // the rider's floating flag from the eject to accumulate).
    lab.cmd("tp Alpha 0.5 -60 0.5 0 0")
        .await
        .with_context(|| format!("{label}: tp after kill"))?;
    lab.steps("rider back after kill", 3)
        .await
        .with_context(|| format!("{label}: rider back after kill"))?;
    for _ in 0..58 {
        move_player(lab, "cooldown stand", [0.5, -60.0, 0.5], true).await?;
        lab.steps("cooldown tick", 1)
            .await
            .with_context(|| format!("{label}: cooldown tick"))?;
    }
    Ok(())
}

/// Boat on water, boat on blue ice, horse, strider and camel, each ridden more than
/// 30 blocks in one-block packets: no correction packet on either server.
async fn long_ride_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    preamble(lab).await.context("preamble")?;
    lab.cmds(&[
        "gamemode survival Alpha",
        "fill -5 -63 -5 48 -61 9 minecraft:stone",
        "fill -4 -61 -1 47 -60 2 minecraft:water",
    ])
    .await
    .context("body fills")?;
    lab.steps("settle ground", 5)
        .await
        .context("settle ground")?;
    // Mounted dry on the stone first (the proven rider-fall shape), then the lane is
    // flooded under the boat and the packets start from the floating position.
    ride_long(
        lab,
        "oak_boat",
        [2.5, -58.5, 0.5],
        "{Tags:[\"m\"],PersistenceRequired:1b}",
        1.0,
        35,
        false,
        3,
        true,
    )
    .await?;
    lab.cmds(&[
        "fill -4 -61 -1 47 -60 2 minecraft:air",
        "fill 0 -61 -1 47 -61 2 minecraft:blue_ice",
    ])
    .await?;
    lab.steps("ice laid", 3).await.context("ice laid")?;
    ride_long(
        lab,
        "oak_boat",
        [2.5, -60.0, 0.5],
        "{Tags:[\"m\"],PersistenceRequired:1b}",
        1.2,
        30,
        true,
        3,
        false,
    )
    .await?;
    lab.cmd("fill -4 -61 -1 47 -61 2 minecraft:stone").await?;
    lab.steps("stone relaid", 3).await.context("stone relaid")?;
    let owner = crate::differential_mobs::uuid_ints(plank_types::offline_uuid(ALPHA));
    let horse_nbt = format!(
        "{{Tags:[\"m\"],NoAI:1b,PersistenceRequired:1b,Silent:1b,Tame:1b,Owner:{owner},Variant:257,equipment:{{saddle:{{id:\"minecraft:saddle\",count:1}}}}}}"
    );
    ride_long(
        lab,
        "horse",
        [2.5, -60.0, 0.5],
        &horse_nbt,
        1.0,
        35,
        true,
        3,
        false,
    )
    .await?;
    // A strider's controlling passenger must hold a warped fungus on a stick; in the
    // offhand, so the mount interact's main hand stays empty (food in hand feeds).
    lab.cmd("item replace entity Alpha weapon.offhand with minecraft:warped_fungus_on_a_stick 1")
        .await?;
    lab.steps("stick given", 2).await.context("stick given")?;
    ride_long(
        lab,
        "strider",
        [2.5, -60.0, 0.5],
        "{Tags:[\"m\"],NoAI:1b,PersistenceRequired:1b,Silent:1b,equipment:{saddle:{id:\"minecraft:saddle\",count:1}}}",
        1.0,
        35,
        true,
        3,
        false,
    )
    .await?;
    ride_long(
        lab,
        "camel",
        [2.5, -60.0, 0.5],
        "{Tags:[\"m\"],NoAI:1b,PersistenceRequired:1b,Silent:1b,equipment:{saddle:{id:\"minecraft:saddle\",count:1}}}",
        1.0,
        35,
        true,
        3,
        false,
    )
    .await?;
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn long_ride() {
    differential("vehicles_long_ride", |lab| Box::pin(long_ride_body(lab)));
}

#[test]
#[ignore = "Docker: Paper 26.4 beside an in-process Plank in 26.4 mode"]
fn long_ride_26_4() {
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    let mut ride_setup = setup();
    ride_setup.version = plank_data::GameVersion::V26_4;
    differential_with(&ride_setup, "vehicles_long_ride_26_4", |lab| {
        Box::pin(long_ride_body(lab))
    });
}

/// Alpha sends one `move_player_pos` packet (and the client tick end) to `at`.
async fn move_player(lab: &mut Lab<'_>, label: &str, at: [f64; 3], on_ground: bool) -> Result<()> {
    let marks = lab.s.begin();
    let session = lab.s.session(ALPHA)?;
    session
        .send(&plank_protocol::packets::play::MovePlayerPos {
            x: at[0],
            y: at[1],
            z: at[2],
            flags: if on_ground {
                plank_protocol::packets::play::move_flags::ON_GROUND
            } else {
                0
            },
        })
        .await?;
    session
        .send(&plank_protocol::packets::play::ClientTickEnd)
        .await?;
    lab.s.end(label, &marks).await?;
    Ok(())
}

/// The world border stops the player's own moves: walking into a size-20 border sends
/// the player back instead of crossing.
async fn border_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    preamble(lab).await?;
    lab.cmds(&[
        "gamemode survival Alpha",
        "fill -5 -61 -5 16 -61 5 minecraft:stone",
        "worldborder center 0 0",
        "worldborder set 20",
        "tp Alpha 0.5 -60 0.5",
    ])
    .await?;
    lab.steps("settle border", 5).await?;
    let from = lab.s.records().len();
    for i in 1..=13 {
        move_player(
            lab,
            &format!("walk {i}"),
            [0.5 + f64::from(i), -60.0, 0.5],
            true,
        )
        .await?;
        lab.steps(&format!("walk tick {i}"), 1).await?;
    }
    let answer = lab.cmd("data get entity Alpha Pos").await?;
    let pos = answer_pos(&answer).with_context(|| format!("Alpha's position: {answer:?}"))?;
    anyhow::ensure!(
        pos[0] > 8.0 && pos[0] < 11.0,
        "Alpha stopped at x {}, not at the border",
        pos[0]
    );
    lab.require_lines(from, "a teleport back at the border", |l| {
        l.starts_with("player_position")
    })?;
    lab.section("walking into the world border", from, Style::QUIET, &|l| {
        l.starts_with("player_position")
            .then(|| "player_position".to_owned())
    });
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn border_move() {
    differential("vehicles_border_move", |lab| Box::pin(border_body(lab)));
}

/// Sneaking onto slime deals no fall damage (and counts no fall): the rider... the
/// player lands at full health after a 10-block fall while sneaking.
async fn slime_sneak_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    preamble(lab).await?;
    lab.cmds(&[
        "gamemode survival Alpha",
        "gamerule natural_health_regeneration false",
        "fill -5 -61 -5 9 -61 9 minecraft:stone",
        "setblock 2 -61 2 minecraft:slime_block",
        "tp Alpha 2.5 -60 2.5",
    ])
    .await?;
    lab.steps("settle slime", 4).await?;
    lab.input(input_flags::SHIFT).await?;
    lab.steps("sneaking", 3).await?;
    // Teleport ten blocks up (packet-climbing in the air would be floating), then
    // fall back onto the slime in one-block packets.
    lab.cmd("tp Alpha 2.5 -50 2.5").await?;
    lab.steps("lifted", 2).await?;
    let from = lab.s.records().len();
    for i in (0..10).rev() {
        move_player(
            lab,
            &format!("fall {i}"),
            [2.5, -60.0 + f64::from(i), 2.5],
            i == 0,
        )
        .await?;
        lab.steps(&format!("fall tick {i}"), 1).await?;
    }
    let health = lab.cmd("data get entity Alpha Health").await?;
    let value = answer_number(&health)
        .with_context(|| format!("Alpha's health after the slime landing: {health:?}"))?;
    anyhow::ensure!(
        (value - 20.0).abs() < f64::EPSILON,
        "sneaking on slime: health {value}, not 20"
    );
    lab.window("a sneaking landing on slime", from, Style::QUIET, &|l| {
        (l.starts_with("set_health") || l.contains("minecraft:fall")).then(|| l.to_owned())
    });
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn slime_sneak() {
    differential("vehicles_slime_sneak", |lab| {
        Box::pin(slime_sneak_body(lab))
    });
}
use anyhow::{Context, Result};
use plank_protocol::State;
use plank_protocol::decode_exact;
use plank_protocol::packets::play::entity::{EntityPositionSync, SetEntityData};
use plank_protocol::packets::play::input_flags;
use plank_protocol::packets::play::{EntityDataValue, MoveVehicle, PaddleBoat, PlayerInput};
use plank_testkit::client::decode_in;
use plank_testkit::inventory_cases::{Report, side_by_side};
use plank_testkit::tick_cases::{Kind, RenderExtras, TickScript, TickServer, TickSetup};

use crate::differential_mobs::{
    ALPHA, Lab, Style, differential, differential_with, mask, runtime, setup, shape_only,
    without_pickup,
};
use plank_testkit::comparison_rules::sound_shape;

const BRAVO: &str = "Bravo";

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
    let l = &without_pickup(l)?;
    if let Some(sound) = sound_shape(l) {
        return Some(sound);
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
// A player-driven boat is moved by the client, not the server (two clients)
// =============================================================================================

type BoatScript = for<'a> fn(&'a TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + 'a>>;

fn run_boat_script(kind: Kind, version: plank_data::GameVersion, script: BoatScript) -> Report {
    let mut setup = TickSetup::default().with_operators(&[ALPHA]);
    setup.version = version;
    let server =
        TickServer::start(kind, &setup).unwrap_or_else(|e| panic!("starting {kind:?}: {e:#}"));
    let report = runtime().block_on(script(&server));
    let stopped = server.stop();
    let report = report.unwrap_or_else(|e| panic!("{kind:?} script failed: {e:#}"));
    drop(stopped.unwrap_or_else(|e| panic!("stopping {kind:?}: {e:#}")));
    report
}

fn differential_boats(test: &str, version: plank_data::GameVersion, script: BoatScript) {
    let t0 = Instant::now();
    let (paper, plank) = side_by_side(
        |_started| run_boat_script(Kind::Paper, version, script),
        || run_boat_script(Kind::Plank, version, script),
    );
    let paper_rows: BTreeMap<&str, &str> = paper
        .rows
        .iter()
        .map(|(l, v)| (l.as_str(), v.as_str()))
        .collect();
    let plank_rows: BTreeMap<&str, &str> = plank
        .rows
        .iter()
        .map(|(l, v)| (l.as_str(), v.as_str()))
        .collect();
    let mut problems: Vec<String> = Vec::new();
    for label in paper_rows.keys().chain(plank_rows.keys()) {
        let (a, b) = (paper_rows.get(label), plank_rows.get(label));
        if a != b {
            problems.push(format!(
                "{label}:\n  Paper: {}\n  Plank: {}",
                a.map_or("(none)", |v| *v),
                b.map_or("(none)", |v| *v)
            ));
        }
    }
    problems.sort();
    problems.dedup();
    println!(
        "{test}: Paper {} rows, Plank {} rows, {} differences, {:.1} s",
        paper.rows.len(),
        plank.rows.len(),
        problems.len(),
        t0.elapsed().as_secs_f64()
    );
    assert!(
        problems.is_empty(),
        "{test}: {} differences\n\n{}",
        problems.len(),
        problems.join("\n\n")
    );
}

/// The items of every `set_entity_data` about the boat that the watcher got since `from`,
/// one entry a packet.
fn watcher_boat_data(s: &TickScript<'_>, from: usize, boat_id: i32) -> Vec<String> {
    let bravo = &s.players()[1].session;
    let version = bravo.trace().version;
    bravo
        .trace()
        .packets
        .get(from..)
        .unwrap_or_default()
        .iter()
        .filter(|p| p.state == State::Play && p.name() == "minecraft:set_entity_data")
        .filter_map(|p| decode_in::<SetEntityData>(version, p).ok())
        .filter(|data| data.entity_id.0 == boat_id)
        .map(|data| {
            let items: Vec<String> = data
                .items
                .iter()
                .map(|item| format!("{}={:?}", item.index, item.value))
                .collect();
            items.join(", ")
        })
        .collect()
}

/// The boat's position as the server holds it (`data get entity ... Pos`).
async fn boat_pos(s: &mut TickScript<'_>) -> Result<[f64; 3]> {
    let answer = s
        .command(
            "execute at @a[name=Alpha] run data get entity \
             @e[type=minecraft:oak_boat,tag=m,distance=..15,limit=1] Pos",
        )
        .await?;
    answer_pos(&answer).with_context(|| format!("the boat position: {answer:?}"))
}

/// The end positions of Bravo's boat position syncs since `from`, and how many of
/// Bravo's packets since `from` carry a paddling (boolean true) synched value of the boat.
fn bravo_boat_packets(
    s: &TickScript<'_>,
    from: usize,
    boat_id: i32,
) -> (Vec<[f64; 3]>, usize, usize) {
    let mut syncs = Vec::new();
    let mut paddles = 0;
    let mut any_data = 0;
    let bravo = &s.players()[1].session;
    for packet in bravo.trace().packets.get(from..).unwrap_or_default() {
        if packet.state != State::Play {
            continue;
        }
        match packet.name() {
            "minecraft:entity_position_sync" => {
                if let Ok(sync) = decode_exact::<EntityPositionSync>(&packet.body)
                    && sync.entity_id.0 == boat_id
                    && let Some(pos) = sync.position.end_position()
                {
                    syncs.push([pos.x, pos.y, pos.z]);
                }
            }
            "minecraft:set_entity_data" => {
                if let Ok(data) = decode_in::<SetEntityData>(bravo.trace().version, packet)
                    && data.entity_id.0 == boat_id
                {
                    any_data += 1;
                    if data
                        .items
                        .iter()
                        .any(|item| item.value == EntityDataValue::Boolean(true))
                    {
                        paddles += 1;
                    }
                }
            }
            _ => {}
        }
    }
    (syncs, paddles, any_data)
}

/// Bravo's position syncs of the boat between its next time packet and the third after it.
async fn syncs_in_sixty_ticks(s: &mut TickScript<'_>, boat_id: i32) -> Result<usize> {
    let session = s.session(BRAVO)?;
    let mark = session.mark();
    let times = |packets: &[plank_testkit::client::Captured]| {
        packets
            .iter()
            .enumerate()
            .filter(|(_, p)| p.state == State::Play && p.name() == "minecraft:set_time")
            .map(|(index, _)| index)
            .collect::<Vec<_>>()
    };
    let done = session
        .pump_until(Duration::from_secs(20), &mut |trace| {
            times(trace.packets.get(mark..).unwrap_or_default()).len() >= 4
        })
        .await?;
    anyhow::ensure!(done, "Bravo received no four time packets");
    let window = session.trace().packets.get(mark..).unwrap_or_default();
    let at = times(window);
    let between = window.get(at[0]..at[3]).unwrap_or_default();
    Ok(between
        .iter()
        .filter(|p| p.state == State::Play && p.name() == "minecraft:entity_position_sync")
        .filter(|p| {
            decode_exact::<EntityPositionSync>(&p.body)
                .is_ok_and(|sync| sync.entity_id.0 == boat_id)
        })
        .count())
}

async fn boat_player_driven(server: &TickServer) -> Result<Report> {
    let mut report = Report::default();
    let mut s = TickScript::start(server, &[ALPHA, BRAVO]).await?;
    s.set_movement_quiet(true);
    s.commands(&[
        "gamemode survival Alpha",
        "gamemode survival Bravo",
        "time set 18000",
        "difficulty normal",
        "fill -5 -61 -5 9 -61 9 minecraft:stone",
        "tp Alpha 0.5 -60 0.5",
        "tp Bravo 2.5 -60 3.5 0 0",
    ])
    .await?;
    s.steps("settle", 5).await?;
    let label = s
        .summon(
            "boat",
            "oak_boat",
            [2.5, -60.0, 0.5],
            "{Tags:[\"m\"],PersistenceRequired:1b}",
        )
        .await?
        .with_context(|| "Alpha saw no boat")?;
    s.steps("float", 5).await?;
    let boat_id = s
        .labels()
        .id_of(&label)
        .with_context(|| format!("no entity labelled {label}"))?;
    let floated = boat_pos(&mut s).await?;
    // Alpha mounts (by command, so the mount does not depend on the interact packet);
    // Bravo watches.
    s.command("ride Alpha mount @e[type=minecraft:oak_boat,tag=m,limit=1]")
        .await?;
    s.steps("mounted", 5).await?;
    let alpha_answer = s.command("data get entity Alpha Pos").await?;
    let alpha_pos =
        answer_pos(&alpha_answer).with_context(|| format!("Alpha's position: {alpha_answer:?}"))?;
    let floated_now = boat_pos(&mut s).await?;
    anyhow::ensure!(
        (alpha_pos[0] - floated_now[0]).abs() < 1.0 && (alpha_pos[2] - floated_now[2]).abs() < 1.0,
        "Alpha is not mounted on the boat: alpha={alpha_pos:?} boat={floated_now:?}"
    );
    let mounted = boat_pos(&mut s).await?;
    anyhow::ensure!(
        (mounted[0] - floated[0]).abs() < 1.0e-6
            && (mounted[1] - floated[1]).abs() < 1.0e-6
            && (mounted[2] - floated[2]).abs() < 1.0e-6,
        "the boat moved between floating and mounting (no mount?): {floated:?} -> {mounted:?}"
    );
    let bravo_mark = s.players()[1].session.mark();
    // Alpha holds forward for 15 ticks without sending any move of its own: on the
    // official server the boat stays put (the client does the steering and moving).
    s.session(ALPHA)?
        .send(&PlayerInput {
            flags: input_flags::FORWARD,
        })
        .await?;
    s.steps("forward held", 15).await?;
    let (syncs, _, _) = bravo_boat_packets(&s, bravo_mark, boat_id);
    let held = boat_pos(&mut s).await?;
    anyhow::ensure!(
        (held[0] - mounted[0]).abs() < 1.0e-6
            && (held[1] - mounted[1]).abs() < 1.0e-6
            && (held[2] - mounted[2]).abs() < 1.0e-6,
        "the server moved the boat while forward was held: {mounted:?} -> {held:?}"
    );
    anyhow::ensure!(
        syncs.iter().all(|pos| (pos[0] - mounted[0]).abs() < 1.0e-6
            && (pos[1] - mounted[1]).abs() < 1.0e-6
            && (pos[2] - mounted[2]).abs() < 1.0e-6),
        "Bravo saw the boat at another place while forward was held: {syncs:?} (mounted {mounted:?})"
    );
    // A ridden boat ticks in a frozen game too (`isEntityFrozen` is false with a player
    // passenger), at the server's own rate, so how many syncs a run of steps sends depends
    // on how long they took. The time packet comes every 20 ticks: between four of them
    // the server ran exactly 60.
    report.put(
        "boat syncs to the watcher in 60 server ticks",
        syncs_in_sixty_ticks(&mut s, boat_id).await?.to_string(),
    );
    // The rider's paddle report reaches the watcher as synched data.
    let paddle_mark = s.players()[1].session.mark();
    let marks = s.begin();
    s.session(ALPHA)?
        .send(&PaddleBoat {
            left: true,
            right: true,
        })
        .await?;
    s.end("paddling", &marks).await?;
    s.steps("paddling ticks", 3).await?;
    let (_, paddles, any_data) = bravo_boat_packets(&s, paddle_mark, boat_id);
    anyhow::ensure!(
        paddles >= 1,
        "Bravo saw no paddle data for the boat ({paddles} paddling, {any_data} data packets)"
    );
    report.put("watcher saw the paddles", "yes");
    // One paddle only, then none: a change back to the default is sent like any other.
    for (label, left, right) in [("one paddle", true, false), ("no paddle", false, false)] {
        let marks = s.begin();
        s.session(ALPHA)?.send(&PaddleBoat { left, right }).await?;
        s.end(label, &marks).await?;
        s.steps(label, 3).await?;
    }
    report.put(
        "boat values to the watcher from the first paddle on",
        watcher_boat_data(&s, paddle_mark, boat_id).join(" | "),
    );
    // The client's own move of the boat (`move_vehicle`) does move it on the server.
    let move_mark = s.players()[1].session.mark();
    s.session(ALPHA)?
        .send(&MoveVehicle {
            x: held[0] + 0.3,
            y: held[1],
            z: held[2] + 0.2,
            yaw: 0.0,
            pitch: 0.0,
            on_ground: false,
        })
        .await?;
    s.steps("client moved the boat", 3).await?;
    let moved = boat_pos(&mut s).await?;
    let dist = ((moved[0] - held[0]).powi(2)
        + (moved[1] - held[1]).powi(2)
        + (moved[2] - held[2]).powi(2))
    .sqrt();
    anyhow::ensure!(
        dist > 0.2,
        "the boat did not follow the client's move: {held:?} -> {moved:?}"
    );
    let (syncs, _, _) = bravo_boat_packets(&s, move_mark, boat_id);
    anyhow::ensure!(
        !syncs.is_empty(),
        "Bravo saw no boat sync after the client's move"
    );
    report.put("boat moved by the client", "yes");
    report.put("watcher saw the client move", "yes");
    Ok(report)
}

fn boat_player_driven_boxed(
    server: &TickServer,
) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(boat_player_driven(server))
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank, two clients watching a boat"]
fn boat_player_driven_is_client_moved() {
    differential_boats(
        "vehicles_boat_player_driven_is_client_moved",
        plank_data::GameVersion::V26_3,
        boat_player_driven_boxed,
    );
}

#[test]
#[ignore = "Docker: Paper 26.4 beside an in-process Plank in 26.4 mode, two clients watching a boat"]
fn boat_player_driven_is_client_moved_26_4() {
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    differential_boats(
        "vehicles_boat_player_driven_is_client_moved_26_4",
        plank_data::GameVersion::V26_4,
        boat_player_driven_boxed,
    );
}

// =============================================================================================
// A ridden vehicle falls
// =============================================================================================

/// Alpha, the controlling rider, moves the vehicle it rides to `at` (`move_vehicle`, recorded
/// as one action): the lift and the drop of a client-authoritative vehicle.
async fn move_vehicle(lab: &mut Lab<'_>, label: &str, at: [f64; 3], on_ground: bool) -> Result<()> {
    let marks = lab.s.begin();
    lab.s
        .session(ALPHA)?
        .send(&plank_protocol::packets::play::MoveVehicle {
            x: at[0],
            y: at[1],
            z: at[2],
            yaw: 0.0,
            pitch: 0.0,
            on_ground,
        })
        .await?;
    lab.s.end(label, &marks).await?;
    Ok(())
}

/// The last number of a `data get entity` answer (`20.0f`).
fn answer_number(answer: &str) -> Option<f64> {
    answer
        .split_whitespace()
        .filter_map(|word| word.trim_end_matches(['f', 'd']).parse::<f64>().ok())
        .next_back()
}

/// The position of a `data get entity ... Pos` answer (`[2.5d, -51.0d, 0.5d]`).
fn answer_pos(answer: &str) -> Option<[f64; 3]> {
    let start = answer.find('[')?;
    let end = start + answer[start..].find(']')?;
    let mut values = answer[start + 1..end]
        .split(',')
        .filter_map(|word| word.trim().trim_end_matches(['f', 'd']).parse::<f64>().ok());
    Some([values.next()?, values.next()?, values.next()?])
}

/// Whether a trace line is Alpha's `set_health` below the full 20 (its fall hurt).
fn rider_fall_hurt(l: &str) -> bool {
    (l.starts_with("set_health ")
        && l.split_whitespace()
            .nth(1)
            .and_then(|word| word.parse::<f32>().ok())
            .is_some_and(|health| health < 20.0))
        || (l.starts_with("damage_event @Alpha ") && l.contains("minecraft:fall"))
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn boat_rider_fall() {
    differential("vehicles_boat_rider_fall", |lab| {
        Box::pin(async move {
            lab.s.set_movement_quiet(true);
            preamble(lab).await?;
            lab.cmds(&[
                "gamemode survival Alpha",
                "fill -5 -61 -5 9 -61 9 minecraft:stone",
            ])
            .await?;
            // Mounted first, on the ground within reach; the client then lifts and drops it.
            let boat = lab
                .summon(
                    "boat",
                    "oak_boat",
                    [2.5, -60.0, 0.5],
                    "{Tags:[\"m\"],PersistenceRequired:1b}",
                )
                .await?;
            lab.steps("settle", 3).await?;
            lab.interact("mount", &boat).await?;
            lab.steps("mounted", 2).await?;
            let from = lab.s.records().len();
            move_vehicle(lab, "lift", [2.5, -51.0, 0.5], false).await?;
            let lifted = lab
                .cmd("execute at @a[name=Alpha] run data get entity @e[type=minecraft:oak_boat,tag=m,distance=..15,limit=1] Pos")
                .await?;
            let lifted_pos = answer_pos(&lifted)
                .with_context(|| format!("the boat position after the lift: {lifted:?}"))?;
            anyhow::ensure!(
                (lifted_pos[1] + 51.0).abs() < 0.01,
                "the lift did not put the boat at y -51: {lifted:?}"
            );
            move_vehicle(lab, "drop", [2.5, -60.0, 0.5], true).await?;
            lab.steps("landed", 4).await?;
            let landed = lab
                .cmd("execute at @a[name=Alpha] run data get entity @e[type=minecraft:oak_boat,tag=m,distance=..15,limit=1] Pos")
                .await?;
            let landed_pos = answer_pos(&landed)
                .with_context(|| format!("the boat position after the drop: {landed:?}"))?;
            anyhow::ensure!(
                (landed_pos[1] + 60.0).abs() < 0.01,
                "the drop did not put the boat back at y -60: {landed:?}"
            );
            // A boat's own fall rule takes the fall off: neither it nor its rider is hurt.
            let hurt = (from..lab.s.records().len())
                .flat_map(|index| lab.record_lines(index, Style::QUIET))
                .any(|l| rider_fall_hurt(&l));
            anyhow::ensure!(!hurt, "the boat rider took fall damage");
            let health = lab.cmd("data get entity Alpha Health").await?;
            let rider_health = answer_number(&health)
                .with_context(|| format!("the rider health after the drop: {health:?}"))?;
            anyhow::ensure!(
                (rider_health - 20.0).abs() < f64::EPSILON,
                "the boat rider's health is {rider_health}, not 20: {health:?}"
            );
            lab.window("a ridden boat fell", from, Style::QUIET, &vehicle_line);
            Ok(())
        })
    });
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn minecart_rider_fall() {
    differential("vehicles_minecart_rider_fall", |lab| {
        Box::pin(async move {
            lab.s.set_movement_quiet(true);
            preamble(lab).await?;
            // No natural regeneration: the long server-side fall must not heal the rider
            // back before the landing is read.
            lab.cmds(&[
                "gamemode survival Alpha",
                "gamerule natural_health_regeneration false",
                "fill -5 -61 -5 9 -61 9 minecraft:stone",
                "fill 0 -53 0 3 -53 1 minecraft:stone",
                "tp Alpha 0.5 -52 0.5",
            ])
            .await?;
            // Mounted first, on a platform within reach; removing the platform drops both.
            let cart = lab
                .summon(
                    "cart",
                    "minecart",
                    [2.5, -52.0, 0.5],
                    "{Tags:[\"m\"],PersistenceRequired:1b}",
                )
                .await?;
            lab.steps("settle", 3).await?;
            lab.interact("mount", &cart).await?;
            lab.steps("mounted", 2).await?;
            let before = lab
                .cmd("execute at @a[name=Alpha] run data get entity @e[type=minecraft:minecart,tag=m,distance=..6,limit=1] Pos")
                .await?;
            let pos_before = answer_pos(&before)
                .with_context(|| format!("the cart position on the platform: {before:?}"))?;
            let from = lab.s.records().len();
            lab.cmd("fill 0 -53 0 3 -53 1 minecraft:air").await?;
            lab.steps("fell", 40).await?;
            let after = lab
                .cmd("execute at @a[name=Alpha] run data get entity @e[type=minecraft:minecart,tag=m,distance=..6,limit=1] Pos")
                .await?;
            let pos_after = answer_pos(&after)
                .with_context(|| format!("the cart position after the fall: {after:?}"))?;
            anyhow::ensure!(
                pos_before[1] - pos_after[1] > 7.0,
                "the cart did not fall from the platform: {pos_before:?} -> {pos_after:?}"
            );
            lab.require_lines(from, "the rider's fall damage", rider_fall_hurt)?;
            lab.window("a ridden minecart fell", from, Style::QUIET, &vehicle_line);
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
                "{Tags:[\"m\"],PersistenceRequired:1b}",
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
// TNT minecart on a track
// =============================================================================================

/// Requires `block` at `at` on this server, and adds the probe to what both must agree on.
async fn expect_block(lab: &mut Lab<'_>, at: [i32; 3], block: &str) -> Result<()> {
    let [x, y, z] = at;
    let answer = lab
        .cmd(&format!("execute if block {x} {y} {z} minecraft:{block}"))
        .await?;
    anyhow::ensure!(
        answer.to_ascii_lowercase().contains("passed"),
        "{x} {y} {z} is not {block}: {answer:?}"
    );
    lab.out.push(format!("  {x} {y} {z} {block}"));
    Ok(())
}

/// Summons a TNT cart over `x` and waits `ticks`, requiring that it exploded.
async fn explode_cart(lab: &mut Lab<'_>, x: f64, y: f64, nbt: &str, ticks: u32) -> Result<()> {
    let from = lab.s.records().len();
    lab.summon("cart", "tnt_minecart", [x, y, 0.5], nbt).await?;
    lab.steps("until the blast", ticks).await?;
    lab.require_lines(from, "the cart exploded", |l| l.starts_with("explode "))
}

/// Alpha in survival behind a raised shield on obsidian, facing north: a TNT cart and a
/// falling large fireball go off in front of it. Health, shield wear, the block sound, the
/// damage packets and the knockback.
async fn blasts_at_a_shield(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&[
        "kill @e[type=!minecraft:player]",
        "gamerule mob_griefing false",
        "fill 46 -61 0 54 -61 9 minecraft:obsidian",
        "tp Alpha 50.5 -60 5.5 180 0",
        "item replace entity Alpha weapon.offhand with minecraft:shield",
    ])
    .await?;
    lab.steps("shield settle", 5).await?;
    lab.cmd("gamemode survival Alpha").await?;
    lab.s
        .session(ALPHA)?
        .use_item(InteractionHand::OffHand, 180.0, 0.0)
        .await?;
    lab.steps("shield raised", 10).await?;
    let blasts = [
        (
            "cart",
            "tnt_minecart",
            [50.5, -60.0, 3.5],
            "{Tags:[\"s\"],fuse:2}",
        ),
        (
            "fireball",
            "fireball",
            [50.5, -59.5, 4.2],
            "{Tags:[\"s\"],Motion:[0.0d,-1.0d,0.0d],acceleration_power:0.0d}",
        ),
    ];
    for (name, kind, at, nbt) in blasts {
        let from = lab.s.records().len();
        lab.summon(name, kind, at, nbt).await?;
        lab.steps("shielded blast", 8).await?;
        lab.require_lines(from, "the blast", |l| l.starts_with("explode "))?;
        lab.window(
            &format!("{name} on a raised shield"),
            from,
            Style::QUIET,
            &|l| {
                let kept = l.starts_with("explode ")
                    || l.starts_with("damage_event ")
                    || l.starts_with("add_entity_motion ")
                    || (l.starts_with("sound ") && l.contains("shield"));
                kept.then(|| l.to_owned())
            },
        );
        for query in [
            "data get entity Alpha Health",
            "data get entity Alpha equipment.offhand.components",
        ] {
            let answer = lab.cmd(query).await?;
            lab.out.push(format!("  {name}: {answer}"));
        }
    }
    lab.cmd("gamerule mob_griefing true").await?;
    Ok(())
}

/// A primed cart leaves the rails and what is under them, and breaks the rest; a cart that
/// is not primed breaks a rail like any other block. Rays draw random powers, so only the
/// blocks that every draw leaves or breaks are probed.
async fn tnt_minecart_track_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    preamble(lab).await?;
    lab.cmds(&[
        "fill 2 -62 -2 24 -61 2 minecraft:stone",
        "fill 30 -62 -2 38 -61 2 minecraft:stone",
        "setblock 6 -61 0 minecraft:redstone_block",
        "fill 3 -60 0 5 -60 0 minecraft:rail[shape=east_west]",
        "setblock 6 -60 0 minecraft:activator_rail[shape=east_west]",
        "fill 7 -60 0 9 -60 0 minecraft:rail[shape=east_west]",
        "setblock 6 -60 -1 minecraft:glass",
        "setblock 6 -60 1 minecraft:glass",
        "setblock 21 -60 0 minecraft:rail",
        "setblock 35 -60 0 minecraft:rail",
    ])
    .await?;
    lab.steps("settle", 2).await?;

    lab.out.push("## primed by an activator rail".to_owned());
    explode_cart(lab, 6.5, -60.0, "{Tags:[\"m\"]}", 90).await?;
    for x in [3, 4, 5, 7, 8, 9] {
        expect_block(lab, [x, -60, 0], "rail").await?;
    }
    expect_block(lab, [6, -60, 0], "activator_rail").await?;
    expect_block(lab, [6, -61, 0], "redstone_block").await?;
    for x in [5, 7] {
        expect_block(lab, [x, -61, 0], "stone").await?;
    }
    for z in [-1, 1] {
        expect_block(lab, [6, -60, z], "air").await?;
    }

    lab.out
        .push("## not primed, exploding by its fall".to_owned());
    explode_cart(lab, 20.5, -54.0, "{Tags:[\"m\"]}", 30).await?;
    expect_block(lab, [21, -60, 0], "air").await?;

    lab.out.push("## primed, exploding by its fall".to_owned());
    explode_cart(lab, 34.5, -54.0, "{Tags:[\"m\"],fuse:200}", 30).await?;
    expect_block(lab, [35, -60, 0], "rail").await?;
    expect_block(lab, [35, -61, 0], "stone").await?;
    expect_block(lab, [34, -61, 0], "air").await?;
    blasts_at_a_shield(lab).await?;
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn tnt_minecart_track() {
    differential("vehicles_tnt_minecart_track", |lab| {
        Box::pin(tnt_minecart_track_body(lab))
    });
}

#[test]
#[ignore = "Docker: Paper 26.4 beside an in-process Plank in 26.4 mode"]
fn tnt_minecart_track_26_4() {
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    let mut setup = setup();
    setup.version = plank_data::GameVersion::V26_4;
    differential_with(&setup, "vehicles_tnt_minecart_track_26_4", |lab| {
        Box::pin(tnt_minecart_track_body(lab))
    });
}

// =============================================================================================
// A minecart pushed on foot
// =============================================================================================

/// Alpha stands where an empty cart is put on level rails: it rolls away until it rests, and
/// how far depends on the pushes alone, not on when the commands arrive.
async fn minecart_pushed_on_foot_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    preamble(lab).await?;
    lab.cmds(&[
        "fill 1 -61 0 24 -61 0 minecraft:stone",
        "fill 1 -60 0 24 -60 0 minecraft:rail[shape=east_west]",
        "tp Alpha 2.9 -60 0.5 -90 0",
    ])
    .await?;
    lab.steps("settle", 5).await?;
    lab.summon("cart", "minecart", [3.5, -59.9375, 0.5], "{Tags:[\"m\"]}")
        .await?;
    lab.steps("roll", 240).await?;
    let [x, y, z] = vehicle_pos(lab, "m").await?;
    anyhow::ensure!(x > 4.0, "the cart did not roll: it is at {x}");
    lab.out
        .push(format!("  the pushed cart rests at {x:.3} {y:.3} {z:.3}"));
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn minecart_pushed_on_foot() {
    differential("vehicles_minecart_pushed_on_foot", |lab| {
        Box::pin(minecart_pushed_on_foot_body(lab))
    });
}

#[test]
#[ignore = "Docker: Paper 26.4 beside an in-process Plank in 26.4 mode"]
fn minecart_pushed_on_foot_26_4() {
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    let mut setup = setup();
    setup.version = plank_data::GameVersion::V26_4;
    differential_with(&setup, "vehicles_minecart_pushed_on_foot_26_4", |lab| {
        Box::pin(minecart_pushed_on_foot_body(lab))
    });
}

// =============================================================================================
// A minecart pushed by its rider
// =============================================================================================

/// Alpha sits in a cart standing on an unpowered golden rail and holds forward: the cart
/// leaves the rail, and a second golden stretch further on stops it.
async fn minecart_pushed_by_rider_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    preamble(lab).await?;
    lab.cmds(&[
        "gamemode survival Alpha",
        "fill 1 -61 0 30 -61 0 minecraft:stone",
        "fill 1 -60 0 30 -60 0 minecraft:rail[shape=east_west]",
        "setblock 3 -60 0 minecraft:powered_rail[shape=east_west]",
        "fill 10 -60 0 30 -60 0 minecraft:powered_rail[shape=east_west]",
        "tp Alpha 3.5 -60 2.5 -90 0",
    ])
    .await?;
    lab.steps("settle", 5).await?;
    let cart = lab
        .summon("cart", "minecart", [3.5, -59.9375, 0.5], "{Tags:[\"m\"]}")
        .await?;
    lab.steps("cart settles", 5).await?;
    lab.interact("mount", &cart).await?;
    lab.steps("mounted", 3).await?;
    let [start, ..] = vehicle_pos(lab, "m").await?;
    lab.input(input_flags::FORWARD).await?;
    lab.steps("forward held", 60).await?;
    lab.input(0).await?;
    lab.steps("roll", 400).await?;
    let [x, y, z] = vehicle_pos(lab, "m").await?;
    anyhow::ensure!(x > start + 1.0, "the rider did not push: {start} -> {x}");
    lab.out
        .push(format!("  the ridden cart rests at {x:.3} {y:.3} {z:.3}"));
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn minecart_pushed_by_rider() {
    differential("vehicles_minecart_pushed_by_rider", |lab| {
        Box::pin(minecart_pushed_by_rider_body(lab))
    });
}

#[test]
#[ignore = "Docker: Paper 26.4 beside an in-process Plank in 26.4 mode"]
fn minecart_pushed_by_rider_26_4() {
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    let mut setup = setup();
    setup.version = plank_data::GameVersion::V26_4;
    differential_with(&setup, "vehicles_minecart_pushed_by_rider_26_4", |lab| {
        Box::pin(minecart_pushed_by_rider_body(lab))
    });
}

// =============================================================================================
// Standing on a still happy ghast
// =============================================================================================

/// Alpha stands on a happy ghast that waits in the air, longer than the flying kick waits:
/// it stays connected and on the ground.
async fn standing_on_a_still_ghast_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    preamble(lab).await?;
    lab.cmds(&["gamemode survival Alpha", "tp Alpha 8.5 -60 0.5"])
        .await?;
    lab.steps("settle", 5).await?;
    lab.summon(
        "ghast",
        "happy_ghast",
        [0.5, -50.0, 0.5],
        "{Tags:[\"m\"],NoAI:1b,NoGravity:1b,PersistenceRequired:1b,still_timeout:10}",
    )
    .await?;
    lab.cmd("tp Alpha 0.5 -46 0.5").await?;
    lab.steps("on the ghast", 3).await?;
    let from = lab.s.records().len();
    for i in 1..=120 {
        move_player(lab, &format!("stand {i}"), [0.5, -46.0, 0.5], true).await?;
        lab.steps(&format!("stand tick {i}"), 1).await?;
    }
    for query in [
        "data get entity Alpha Pos",
        "data get entity Alpha OnGround",
    ] {
        let answer = lab.cmd(query).await?;
        anyhow::ensure!(answer.contains("Alpha"), "{query}: {answer}");
        lab.out.push(format!("  {answer}"));
    }
    lab.section("standing on the ghast", from, Style::QUIET, &|l| {
        (l.starts_with("disconnect") || l.starts_with("player_position")).then(|| l.to_owned())
    });
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn standing_on_a_still_ghast() {
    differential("vehicles_standing_on_a_still_ghast", |lab| {
        Box::pin(standing_on_a_still_ghast_body(lab))
    });
}

#[test]
#[ignore = "Docker: Paper 26.4 beside an in-process Plank in 26.4 mode"]
fn standing_on_a_still_ghast_26_4() {
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    let mut setup = setup();
    setup.version = plank_data::GameVersion::V26_4;
    differential_with(&setup, "vehicles_standing_on_a_still_ghast_26_4", |lab| {
        Box::pin(standing_on_a_still_ghast_body(lab))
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

/// A mob riding a cart still plans paths: a pig in a standing cart turns to walk to the player
/// who holds a carrot (the cart holds it in its seat, only its yaw shows the path).
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn cart_passenger_path() {
    differential("vehicles_cart_passenger_path", |lab| {
        Box::pin(async move {
            lab.s.set_movement_quiet(true);
            preamble(lab).await?;
            lab.cmds(&[
                "setblock 5 -60 0 minecraft:rail[shape=east_west]",
                "item replace entity Alpha weapon.mainhand with minecraft:carrot",
            ])
            .await?;
            lab.summon(
                "cart",
                "minecart",
                [5.0, -60.0, 0.0],
                "{Tags:[\"m\"],Silent:1b,Passengers:[{id:\"minecraft:pig\",Tags:[\"p\"],Silent:1b,PersistenceRequired:1b}]}",
            )
            .await?;
            lab.steps("tempted", 40).await?;
            let answer = lab
                .cmd("data get entity @e[tag=p,limit=1] Rotation")
                .await?;
            let yaw = answer
                .split_once('[')
                .and_then(|(_, rest)| rest.split_once('f'))
                .and_then(|(yaw, _)| yaw.parse::<f32>().ok())
                .with_context(|| format!("the pig's rotation: {answer:?}"))?;
            // The player stands toward -x: a yaw of 0 would mean no path on either server.
            anyhow::ensure!(yaw > 45.0, "the pig never turned: {answer:?}");
            lab.out.push(format!("pig yaw {yaw}"));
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
