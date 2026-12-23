//! M11d SD: vehicles with a real bot player on an in-process Plank (the rules that depend on
//! a player cannot be accepted from a player-less unit test).
//!
//! * a minecart on a powered rail carries Alpha and runs along the track;
//! * a boat is paddled by scripted key input;
//! * a lead from Alpha to a wolf pulls the wolf when Alpha moves away;
//! * a hopper minecart under a chest minecart takes the items down.
//!
//! ```text
//! cargo nextest run -p plank-testkit --test inprocess -E 'test(/^vehicles_e2e::/)'
//! ```

// Test code: panicking on failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use anyhow::{Context, Result, ensure};
use plank_nbt::Compound;
use plank_protocol::packets::play::{Interact, InteractionHand, PlayerInput, input_flags};
use plank_protocol::types::{LpVec3, VarInt};
use plank_testkit::tick_cases::{
    EntityRender, Kind, TickScript, TickServer, TickSetup, entity_tags,
};
use plank_types::{ChunkPos, Vec3};

const ALPHA: &str = "Alpha";

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn setup() -> TickSetup {
    TickSetup::default().with_operators(&[ALPHA])
}

fn chunks_around(x: i32, z: i32, r: i32) -> Vec<ChunkPos> {
    let mut out = Vec::new();
    for dx in -r..=r {
        for dz in -r..=r {
            out.push(ChunkPos::new(x + dx, z + dz));
        }
    }
    out
}

/// Runs `body` against a new Plank with Alpha joined.
fn run<F>(body: F)
where
    F: for<'a, 'b> FnOnce(
        &'b mut TickScript<'a>,
    )
        -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + 'b>>,
{
    let server = TickServer::start(Kind::Plank, &setup()).unwrap();
    let result = runtime().block_on(async {
        let mut script = TickScript::start(&server, &[ALPHA])
            .await?
            .with_entities(EntityRender::PROJECTILES);
        // Moving boats and carts keep sending tracker lines: the record still shows them,
        // the settle does not wait for them.
        script.set_movement_quiet(true);
        let result = body(&mut script).await;
        let _ = script.finish().await;
        result
    });
    drop(server.stop().unwrap());
    result.unwrap();
}

async fn preamble(script: &mut TickScript<'_>) -> Result<()> {
    script
        .commands(&[
            "gamemode creative Alpha",
            "tp Alpha 0.5 -60 0.5 0 0",
            "difficulty normal",
            "gamerule advance_time false",
        ])
        .await?;
    Ok(())
}

async fn interact(script: &mut TickScript<'_>, target: i32) -> Result<()> {
    script
        .session(ALPHA)?
        .send(&Interact {
            entity_id: VarInt(target),
            hand: InteractionHand::MainHand,
            location: LpVec3(Vec3::new(0.0, 0.5, 0.0)),
            using_secondary_action: false,
        })
        .await?;
    Ok(())
}

/// The saved entity tagged `tag`.
fn find<'a>(saved: &'a [Compound], tag: &str) -> Result<&'a Compound> {
    saved
        .iter()
        .find(|e| entity_tags(e).split(',').any(|t| t == tag))
        .with_context(|| {
            let tags: Vec<String> = saved.iter().map(entity_tags).collect();
            format!("no saved entity tagged {tag} among {tags:?}")
        })
}

/// The position of a `data get entity ... Pos` answer (`[2.5d, -51.0d, 0.5d]`).
fn pos_of(answer: &str) -> Option<[f64; 3]> {
    let start = answer.find('[')?;
    let end = start + answer[start..].find(']')?;
    let mut values = answer[start + 1..end]
        .split(',')
        .filter_map(|word| word.trim().trim_end_matches(['f', 'd']).parse::<f64>().ok());
    Some([values.next()?, values.next()?, values.next()?])
}

/// The position of the entity tagged `tag` in the running server. A boat a player rides is
/// saved with the player, not with its chunk.
async fn live_pos(script: &mut TickScript<'_>, tag: &str) -> Result<[f64; 3]> {
    let answer = script
        .command(&format!("data get entity @e[tag={tag},limit=1] Pos"))
        .await?;
    pos_of(&answer).with_context(|| format!("the position of {tag}: {answer:?}"))
}

fn pos(e: &Compound) -> Result<[f64; 3]> {
    let p = e.numbers("Pos").context("no Pos")?;
    ensure!(p.len() == 3, "Pos {p:?}");
    Ok([p[0], p[1], p[2]])
}

/// The displacement (in blocks) of entity `label` over the records from `from`, from its
/// `move` deltas and its absolute `sync` positions.
fn swept(script: &TickScript<'_>, label: &str, from: usize) -> [f64; 3] {
    let mut pos = [0.0; 3];
    let mut first: Option<[f64; 3]> = None;
    let mut last = [0.0; 3];
    let note = |pos: [f64; 3], first: &mut Option<[f64; 3]>, last: &mut [f64; 3]| {
        first.get_or_insert(pos);
        *last = pos;
    };
    for record in &script.records()[from..] {
        for line in record.lines(ALPHA) {
            if let Some(rest) = line.strip_prefix(&format!("move {label} (")) {
                let Some((numbers, _)) = rest.split_once(")/4096") else {
                    continue;
                };
                let values: Vec<i32> = numbers.split(", ").filter_map(|n| n.parse().ok()).collect();
                if let [x, y, z] = values[..] {
                    pos[0] += f64::from(x) / 4096.0;
                    pos[1] += f64::from(y) / 4096.0;
                    pos[2] += f64::from(z) / 4096.0;
                    note(pos, &mut first, &mut last);
                }
            } else if let Some(rest) = line.strip_prefix(&format!("sync {label} at (")) {
                let Some((numbers, _)) = rest.split_once(')') else {
                    continue;
                };
                let values: Vec<f64> = numbers.split(", ").filter_map(|n| n.parse().ok()).collect();
                if let [x, y, z] = values[..] {
                    pos = [x, y, z];
                    note(pos, &mut first, &mut last);
                }
            }
        }
    }
    let start = first.unwrap_or([0.0; 3]);
    [last[0] - start[0], last[1] - start[1], last[2] - start[2]]
}

// =============================================================================================
// Minecart on a powered rail
// =============================================================================================

#[test]
fn rail_ride_on_a_booster() {
    let server = TickServer::start(Kind::Plank, &setup()).unwrap();
    let result = runtime().block_on(async {
        let mut script = TickScript::start(&server, &[ALPHA])
            .await?
            .with_entities(EntityRender::PROJECTILES);
        script.set_movement_quiet(true);
        preamble(&mut script).await?;
        script
            .commands(&[
                "fill 0 -60 0 10 -60 0 minecraft:rail",
                "setblock 1 -60 0 minecraft:stone",
                "setblock 2 -60 0 minecraft:powered_rail[shape=east_west]",
                "setblock 5 -60 0 minecraft:powered_rail[shape=east_west]",
                "setblock 2 -61 0 minecraft:redstone_block",
                "setblock 5 -61 0 minecraft:redstone_block",
            ])
            .await?;
        let cart = script
            .summon(
                "cart",
                "minecart",
                [2.5, -60.0, 0.5],
                "{Tags:[\"m\"],PersistenceRequired:1b,Motion:[0.05d,0.0d,0.0d]}",
            )
            .await?
            .expect("Alpha saw the minecart");
        script.steps("settle", 2).await?;
        // No rider: the server runs the rail physics and the booster.
        let from = script.records().len();
        script.run_ticks("boost", 40).await?;
        let moved = swept(&script, &cart, from);
        let seen: Vec<String> = script.records()[from..]
            .iter()
            .flat_map(|record| record.lines(ALPHA).to_vec())
            .filter(|l| l.contains(&cart) || l.contains("minecart"))
            .collect();
        ensure!(
            moved[0] > 1.0,
            "the minecart did not run along the track: {moved:?}; {seen:?}"
        );

        // A rider on a fresh cart: logging out while riding writes RootVehicle.
        script.command("tp Alpha 0.5 -60 5.5").await?;
        let rider_cart = script
            .summon(
                "ride cart",
                "minecart",
                [2.5, -60.0, 5.5],
                "{Tags:[\"ride\"],PersistenceRequired:1b}",
            )
            .await?
            .expect("Alpha saw the second minecart");
        let id = script.labels().id_of(&rider_cart).unwrap();
        interact(&mut script, id).await?;
        script.steps("mounted", 2).await?;
        script.finish().await?;
        Ok::<(), anyhow::Error>(())
    });
    let world = server.stop().unwrap();
    result.unwrap();
    // The saved player rides the cart: RootVehicle is there, with no player under Passengers.
    let path = world
        .path()
        .join("players/data")
        .join(format!("{}.dat", plank_types::offline_uuid(ALPHA)));
    let document = plank_anvil::nbt_file::read_gzip_nbt(&path)
        .unwrap()
        .unwrap_or_else(|| panic!("{} does not exist", path.display()));
    let root = plank_anvil::player::RootVehicle::from_document(&document)
        .expect("logging out while riding saved no RootVehicle");
    assert_eq!(
        root.entity().string("id"),
        Some("minecraft:minecart"),
        "the saved root vehicle"
    );
    let passengers = root.entity().list("Passengers").unwrap_or_default();
    assert!(
        !passengers.iter().any(|p| matches!(p, plank_nbt::Tag::Compound(c) if c.string("id") == Some("minecraft:player"))),
        "a player was serialized under Passengers"
    );
}

// =============================================================================================
// Boat paddled by the client (the server does not move a player-driven boat)
// =============================================================================================

#[test]
fn boat_paddled_by_input() {
    run(|script| {
        Box::pin(async move {
            preamble(script).await?;
            script
                .commands(&[
                    "fill -6 -61 -6 6 -61 6 minecraft:stone",
                    "tp Alpha 0.5 -60 0.5",
                ])
                .await?;
            script.run_ticks("settle", 5).await?;
            let boat = script
                .summon(
                    "boat",
                    "oak_boat",
                    [2.5, -60.0, 0.5],
                    "{Tags:[\"m\"],PersistenceRequired:1b}",
                )
                .await?
                .expect("Alpha saw the boat");
            script.run_ticks("landed", 3).await?;
            let id = script.labels().id_of(&boat).unwrap();
            interact(script, id).await?;
            script.steps("mounted", 1).await?;
            // A player-driven boat is client-authoritative: holding the forward key
            // alone does not move it on the server (measured against Paper: the
            // client steers and moves it, and reports each move with `move_vehicle`).
            let mounted = live_pos(script, "m").await?;
            let alpha_answer = script.command("data get entity Alpha Pos").await?;
            let alpha_pos = pos_of(&alpha_answer)
                .with_context(|| format!("Alpha's position: {alpha_answer:?}"))?;
            ensure!(
                (alpha_pos[0] - mounted[0]).abs() < 1.0 && (alpha_pos[2] - mounted[2]).abs() < 1.0,
                "Alpha is not mounted on the boat: alpha={alpha_pos:?} boat={mounted:?}"
            );
            script
                .session(ALPHA)?
                .send(&PlayerInput {
                    flags: input_flags::FORWARD,
                })
                .await?;
            script.run_ticks("paddle", 40).await?;
            let held = live_pos(script, "m").await?;
            ensure!(
                (held[0] - mounted[0]).abs() < 1.0e-6
                    && (held[1] - mounted[1]).abs() < 1.0e-6
                    && (held[2] - mounted[2]).abs() < 1.0e-6,
                "the server moved the boat from the input alone: {mounted:?} -> {held:?}"
            );
            // The client then moves it itself, one `move_vehicle` a tick.
            for step in 1..=40 {
                let marks = script.begin();
                script
                    .session(ALPHA)?
                    .send(&plank_protocol::packets::play::MoveVehicle {
                        x: held[0],
                        y: held[1],
                        z: held[2] + 0.1 * f64::from(step),
                        yaw: 0.0,
                        pitch: 0.0,
                        on_ground: false,
                    })
                    .await?;
                script.end("client paddle", &marks).await?;
                script.run_ticks("client paddle tick", 1).await?;
            }
            script
                .session(ALPHA)?
                .send(&PlayerInput { flags: 0 })
                .await?;
            script.run_ticks("coast", 5).await?;
            let p = live_pos(script, "m").await?;
            let distance = (p[0] - mounted[0]).hypot(p[2] - mounted[2]);
            let corrections = script
                .players()
                .iter()
                .find(|player| player.name == ALPHA)
                .map_or(0, |player| {
                    player
                        .session
                        .trace()
                        .packets
                        .iter()
                        .filter(|packet| {
                            packet.id == plank_protocol::ids_26_3::play::clientbound::MOVE_VEHICLE
                        })
                        .count()
                });
            ensure!(
                distance > 0.5,
                "the boat moved {distance} blocks only ({p:?}, {corrections} corrections)"
            );
            Ok(())
        })
    });
}

// =============================================================================================
// Lead
// =============================================================================================

#[test]
fn lead_pulls_a_wolf() {
    run(|script| {
        Box::pin(async move {
            preamble(script).await?;
            script
                .commands(&["give Alpha minecraft:lead 1", "tp Alpha 2.5 -60 0.5"])
                .await?;
            let wolf = script
                .summon(
                    "wolf",
                    "wolf",
                    [4.5, -60.0, 0.5],
                    "{Tags:[\"m\"],PersistenceRequired:1b}",
                )
                .await?
                .expect("Alpha saw the wolf");
            let id = script.labels().id_of(&wolf).unwrap();
            interact(script, id).await?;
            script.run_ticks("leash", 2).await?;
            let before = pos(find(
                &script.saved_entity_list(&chunks_around(0, 0, 2)).await?,
                "m",
            )?)?;
            // Ten blocks away: beyond the elastic range, inside the break limit.
            script.command("tp Alpha 11.5 -60 0.5").await?;
            script.run_ticks("pull", 60).await?;
            let after = pos(find(
                &script.saved_entity_list(&chunks_around(0, 0, 2)).await?,
                "m",
            )?)?;
            let d0 = (before[0] - 11.5).abs();
            let d1 = (after[0] - 11.5).abs();
            ensure!(
                d1 < d0,
                "the wolf did not come closer: {d0} -> {d1} ({before:?} -> {after:?})"
            );
            Ok(())
        })
    });
}

// =============================================================================================
// Hopper minecart under a chest minecart
// =============================================================================================

#[test]
fn hopper_minecart_takes_from_the_chest_above() {
    run(|script| {
        Box::pin(async move {
            preamble(script).await?;
            script
                .commands(&[
                    "summon minecraft:chest_minecart 4.5 -58 2.5 {Tags:[\"src\"],PersistenceRequired:1b,NoGravity:1b,Items:[{slot:0b,id:\"minecraft:stone\",count:3}]}",
                    "summon minecraft:hopper_minecart 4.5 -59 2.5 {Tags:[\"dst\"],PersistenceRequired:1b,NoGravity:1b,Enabled:1b}",
                ])
                .await?;
            script.run_ticks("transfer", 60).await?;
            let saved = script.saved_entity_list(&chunks_around(0, 0, 1)).await?;
            let hopper = find(&saved, "dst")?;
            let items = hopper.list("Items").unwrap_or_default();
            ensure!(
                !items.is_empty(),
                "the hopper minecart took nothing (saved {hopper:?})"
            );
            Ok(())
        })
    });
}
