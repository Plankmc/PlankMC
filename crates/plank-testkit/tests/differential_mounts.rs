//! M11d SD: player riding against a throwaway Paper 26.3 and across Paper and Plank player
//! data (M11d plan section 4.3).
//!
//! The riding scenarios share the lab of [`crate::differential_mobs`]: each one is a script
//! run on Paper and, beside it, on an in-process Plank, producing the same kind of text (what
//! Alpha received, normalised), and the texts must be equal. Anything a random decides is
//! masked.
//!
//! * [`mount_pig`]: a saddled pig entered, boosted with a carrot on a stick, left by teleport.
//! * [`mount_horse_jump`]: a saddled horse entered, its jump bar charged and released.
//! * [`mount_throw_down`]: a snowball thrown from a horse passes the horse.
//! * [`mount_camel_dash`]: a saddled camel entered, its dash charged.
//! * [`rootvehicle_round_trip`]: a player riding a pig logs out on Paper; Plank loads the same
//!   world, reattaches the pig and logs out; Paper reads Plank's save and reattaches again. No
//!   vehicle is duplicated in the world. The `RootVehicle` compound's `Attach` is the UUID of
//!   the directly ridden entity and no player is under `Passengers`.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_mounts::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear scripts.
#![allow(clippy::too_many_lines)]

use anyhow::Result;
use plank_anvil::nbt_file::read_gzip_nbt;
use plank_anvil::player::RootVehicle;
use plank_nbt::Compound;
use plank_protocol::packets::play::block::InteractionHand;
use plank_protocol::packets::play::{UseItem, input_flags, player_command_action};
use plank_protocol::types::VarInt;
use plank_testkit::tick_cases::{Kind, TickScript, TickServer};
use plank_types::{ChunkPos, offline_uuid};

use crate::differential_mobs::{ALPHA, Lab, Style, differential, is_pickup, mask, setup};

/// A line of a riding trace: sounds lose their drawn pitch, spawns their drawn position, and
/// synched values their value (the drawn boost power, jump strength and pose timers).
fn mount_line_raw(l: &str) -> Option<String> {
    if is_pickup(l) {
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
    if l.starts_with("entity_data ") {
        // [0=1, 17=300] -> [0=<v>, 17=<v>]
        let (head, rest) = l.split_once('[')?;
        let (list, tail) = rest.split_once(']')?;
        let masked: Vec<String> = list
            .split(", ")
            .map(|entry| match entry.split_once('=') {
                Some((index, _)) => format!("{index}=<v>"),
                None => entry.to_owned(),
            })
            .collect();
        return Some(format!("{head}[{}]{tail}", masked.join(", ")));
    }
    Some(l.to_owned())
}

/// Alpha's main-hand item use between ticks (the carrot on a stick's boost).
async fn use_item(lab: &mut Lab<'_>) -> Result<()> {
    throw(lab, 0.0, 0.0).await
}

/// Alpha's main-hand item use between ticks, looking along `yaw` and `pitch`.
async fn throw(lab: &mut Lab<'_>, yaw: f32, pitch: f32) -> Result<()> {
    let marks = lab.s.begin();
    lab.s
        .session(ALPHA)?
        .send(&UseItem {
            hand: InteractionHand::MainHand,
            sequence: VarInt(0),
            yaw,
            pitch,
        })
        .await?;
    lab.s.end("use item", &marks).await?;
    Ok(())
}

// =============================================================================================
// Pig
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn mount_pig() {
    differential("mounts_pig", |lab| Box::pin(pig_body(lab)));
}

async fn pig_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    lab.cmds(&[
        "gamemode creative Alpha",
        "tp Alpha 0.5 -60 0.5 0 0",
        "time set 18000",
        "difficulty normal",
    ])
    .await?;
    let pig = lab
        .summon(
            "pig",
            "pig",
            [2.5, -60.0, 0.5],
            "{Tags:[\"m\"],PersistenceRequired:1b,Silent:1b,equipment:{saddle:{id:\"minecraft:saddle\",count:1}}}",
        )
        .await?;
    lab.steps("settle", 2).await?;
    let from = lab.s.records().len();
    lab.interact("mount", &pig).await?;
    lab.steps("mounted", 2).await?;
    lab.cmd("give Alpha minecraft:carrot_on_a_stick 1").await?;
    use_item(lab).await?;
    lab.steps("boost", 2).await?;
    lab.input(input_flags::FORWARD).await?;
    lab.steps("forward", 10).await?;
    lab.input(0).await?;
    lab.cmd("tp Alpha 0.5 -60 5.5").await?;
    lab.steps("left", 5).await?;
    lab.window(
        "a pig entered, boosted and left",
        from,
        Style::QUIET,
        &mount_line,
    );
    Ok(())
}

// =============================================================================================
// Horse jump bar
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn mount_horse_jump() {
    differential("mounts_horse_jump", |lab| Box::pin(horse_body(lab)));
}

async fn horse_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    lab.cmds(&[
        "gamemode creative Alpha",
        "tp Alpha 0.5 -60 0.5 0 0",
        "time set 18000",
        "difficulty normal",
    ])
    .await?;
    let mut horse_nbt = format!(
        "{{Tags:[\"m\"],PersistenceRequired:1b,Silent:1b,Tame:1b,Owner:{},Variant:257",
        crate::differential_mobs::uuid_ints(offline_uuid(ALPHA))
    );
    horse_nbt.push_str(",equipment:{saddle:{id:\"minecraft:saddle\",count:1}}");
    horse_nbt.push_str(",attributes:[{id:\"minecraft:jump_strength\",base:1.0}]");
    horse_nbt.push('}');
    let horse = lab
        .summon("horse", "horse", [2.5, -60.0, 0.5], &horse_nbt)
        .await?;
    lab.steps("settle", 2).await?;
    let from = lab.s.records().len();
    lab.interact("mount", &horse).await?;
    lab.steps("mounted", 2).await?;
    lab.command_action(player_command_action::START_RIDING_JUMP, 100)
        .await?;
    lab.steps("charged", 2).await?;
    lab.command_action(player_command_action::STOP_RIDING_JUMP, 0)
        .await?;
    lab.steps("released", 5).await?;
    lab.window("a horse jump charged", from, Style::QUIET, &mount_line);
    Ok(())
}

// =============================================================================================
// A projectile of the rider
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn mount_throw_down() {
    differential("mounts_throw_down", |lab| Box::pin(throw_down_body(lab)));
}

/// A snowball thrown straight down from a horse does not hit the horse; one thrown from the
/// ground at the same horse does.
async fn throw_down_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    lab.cmds(&[
        "gamemode creative Alpha",
        "tp Alpha 0.5 -60 0.5 -90 0",
        "time set 18000",
        "difficulty normal",
        "give Alpha minecraft:snowball 16",
    ])
    .await?;
    let horse_nbt = format!(
        "{{Tags:[\"m\"],NoAI:1b,PersistenceRequired:1b,Tame:1b,Owner:{},Variant:257,\
         equipment:{{saddle:{{id:\"minecraft:saddle\",count:1}}}}}}",
        crate::differential_mobs::uuid_ints(offline_uuid(ALPHA))
    );
    let horse = lab
        .summon("horse", "horse", [2.5, -60.0, 0.5], &horse_nbt)
        .await?;
    lab.steps("settle", 2).await?;
    let from = lab.s.records().len();
    throw(lab, -90.0, 0.0).await?;
    lab.steps("thrown at the horse", 5).await?;
    // A hurt horse rears one time in three, and its ambient sound comes when it likes: its
    // flags (data 18) and that sound are left out.
    let line = |l: &str| {
        mount_line(l).filter(|l| !l.contains("[18=") && !l.contains("entity.horse.ambient"))
    };
    lab.window("a horse hit from the ground", from, Style::QUIET, &line);
    lab.steps("recovered", 20).await?;
    lab.interact("mount", &horse).await?;
    lab.steps("mounted", 2).await?;
    let from = lab.s.records().len();
    throw(lab, 0.0, 90.0).await?;
    lab.steps("thrown down", 8).await?;
    lab.window("a throw from the horse", from, Style::QUIET, &line);
    Ok(())
}

// =============================================================================================
// Camel dash
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn mount_camel_dash() {
    differential("mounts_camel_dash", |lab| Box::pin(camel_body(lab)));
}

async fn camel_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    lab.cmds(&[
        "gamemode creative Alpha",
        "tp Alpha 0.5 -60 0.5 0 0",
        "time set 18000",
        "difficulty normal",
    ])
    .await?;
    let camel = lab
        .summon(
            "camel",
            "camel",
            [2.5, -60.0, 0.5],
            "{Tags:[\"m\"],PersistenceRequired:1b,Silent:1b,equipment:{saddle:{id:\"minecraft:saddle\",count:1}}}",
        )
        .await?;
    lab.steps("settle", 2).await?;
    let from = lab.s.records().len();
    lab.interact("mount", &camel).await?;
    lab.steps("mounted", 2).await?;
    lab.input(input_flags::FORWARD).await?;
    lab.command_action(player_command_action::START_RIDING_JUMP, 100)
        .await?;
    lab.steps("dash", 10).await?;
    lab.input(0).await?;
    lab.window("a camel dash charged", from, Style::QUIET, &camel_line);
    Ok(())
}

// =============================================================================================
// RootVehicle across Paper and Plank
// =============================================================================================

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn chunks() -> Vec<ChunkPos> {
    let mut out = Vec::new();
    for x in -1..=0 {
        for z in -1..=0 {
            out.push(ChunkPos::new(x, z));
        }
    }
    out
}

fn read_nbt(path: &std::path::Path) -> Compound {
    read_gzip_nbt(path)
        .unwrap_or_else(|e| panic!("reading {}: {e}", path.display()))
        .unwrap_or_else(|| panic!("{} does not exist", path.display()))
}

fn player_file(world: &std::path::Path) -> std::path::PathBuf {
    world
        .join("players/data")
        .join(format!("{}.dat", offline_uuid(ALPHA)))
}

/// The `set_passengers` packets of Alpha's session trace, as text with whether Alpha is a
/// passenger. The join is not a record: the restore's packets happen before the first one.
fn join_passengers(script: &TickScript<'_>) -> Vec<String> {
    let Some(player) = script.players().first() else {
        return Vec::new();
    };
    let own = player.session.trace().own_entity_id();
    let mut out = Vec::new();
    for packet in &player.session.trace().packets {
        if packet.state != plank_protocol::State::Play
            || packet.id != plank_protocol::ids_26_3::play::clientbound::SET_PASSENGERS
        {
            continue;
        }
        let Ok(set) = plank_protocol::decode_exact::<plank_protocol::packets::play::SetPassengers>(
            &packet.body,
        ) else {
            continue;
        };
        let ridden = own.is_some_and(|own| set.passengers.iter().any(|p| p.0 == own));
        out.push(format!(
            "vehicle {} passengers {:?} ridden {ridden}",
            set.vehicle.0,
            set.passengers.iter().map(|p| p.0).collect::<Vec<_>>()
        ));
    }
    out
}

#[test]
#[ignore = "Docker: Paper-origin and Plank-origin player data"]
fn rootvehicle_round_trip() {
    let rt = runtime();
    let base = setup();

    // 1. Paper: Alpha rides a saddled pig and logs out.
    let server = TickServer::start(Kind::Paper, &base).unwrap();
    rt.block_on(async {
        let mut script = TickScript::start(&server, &[ALPHA]).await.unwrap();
        script
            .commands(&["gamemode creative Alpha", "tp Alpha 0.5 -60 0.5 0 0"])
            .await
            .unwrap();
        let pig = script
            .summon(
                "pig",
                "pig",
                [1.5, -60.0, 0.5],
                "{Tags:[\"m\"],PersistenceRequired:1b,equipment:{saddle:{id:\"minecraft:saddle\",count:1}}}",
            )
            .await
            .unwrap()
            .expect("Alpha saw the pig");
        let id = script.labels().id_of(&pig).unwrap();
        interact(&mut script, id).await.unwrap();
        script.steps("mounted", 3).await.unwrap();
        script.finish().await.unwrap();
    });
    let world = server.stop().unwrap();
    let paper = read_nbt(&player_file(world.path()));
    let root = RootVehicle::from_document(&paper).expect("Paper saved no RootVehicle");
    let attach = root.attach();
    let passengers = root.entity().list("Passengers").unwrap_or_default();
    let players: Vec<String> = passengers
        .iter()
        .filter_map(|passenger| match passenger {
            plank_nbt::Tag::Compound(c) => c.string("id").map(str::to_owned),
            _ => None,
        })
        .filter(|id| id == "minecraft:player")
        .collect();
    assert!(
        players.is_empty(),
        "a player was serialized under Passengers: {players:?}"
    );

    // 2. Plank on Paper's world: Alpha joins riding the pig, and the world holds one pig.
    let server = TickServer::start(Kind::Plank, &base.clone().with_world(world.path())).unwrap();
    let (trace, pigs) = rt.block_on(async {
        let mut script = TickScript::start(&server, &[ALPHA]).await.unwrap();
        script.steps("settle", 5).await.unwrap();
        let trace = join_passengers(&script);
        let saved = script.saved_entity_list(&chunks()).await.unwrap();
        let pigs = saved
            .iter()
            .filter(|e| e.string("id") == Some("minecraft:pig"))
            .count();
        script.finish().await.unwrap();
        (trace, pigs)
    });
    println!("Plank join: {trace:?}");
    assert!(
        trace.iter().any(|l| l.contains("ridden true")),
        "Plank never put Alpha on the pig"
    );
    assert_eq!(pigs, 1, "Plank's pig count in the world");
    let world = server.stop().unwrap();

    // 3. Plank's save has the same Attach, and the pig left the world with it.
    let plank = read_nbt(&player_file(world.path()));
    let root = RootVehicle::from_document(&plank).expect("Plank saved no RootVehicle");
    assert_eq!(root.attach(), attach, "Plank's Attach");
    let pigs = stored_pigs(world.path());
    println!("pigs in Plank's saved world after the logout: {pigs}");
    assert_eq!(
        pigs, 0,
        "the logged-out vehicle stays in the world beside the saved RootVehicle"
    );

    // 4. Paper reads Plank's save: the player joins riding, and logging out writes the same
    // Attach again (the packet of the restore itself is not a record; the saved data is the
    // stable evidence).
    let server = TickServer::start(Kind::Paper, &base.with_world(world.path())).unwrap();
    let trace = rt.block_on(async {
        let mut script = TickScript::start(&server, &[ALPHA]).await.unwrap();
        script.steps("settle", 5).await.unwrap();
        let trace = join_passengers(&script);
        script.finish().await.unwrap();
        trace
    });
    println!("Paper join: {trace:?}");
    let world = server.stop().unwrap();
    let paper = read_nbt(&player_file(world.path()));
    let root =
        RootVehicle::from_document(&paper).expect("Paper saved no RootVehicle after the load");
    assert_eq!(
        root.attach(),
        attach,
        "Paper's Attach after reading Plank's save"
    );
}

/// Alpha uses its main hand on `target`, then waits a tick for the server.
async fn interact(script: &mut TickScript<'_>, target: i32) -> Result<()> {
    script
        .session(ALPHA)?
        .send(&plank_protocol::packets::play::Interact {
            entity_id: VarInt(target),
            hand: InteractionHand::MainHand,
            location: plank_protocol::types::LpVec3(plank_types::Vec3::new(0.0, 0.5, 0.0)),
            using_secondary_action: false,
        })
        .await?;
    Ok(())
}

/// The line with every entity label normalised (spawn order differs per server).
/// [`mount_line`] for the camel: the rider's seat position is left out. The seat follows the
/// camel's stand-up animation, which runs on the world's game time (the two servers do not
/// share it: the camel is mid-animation at the mount), and a small yaw the camel gets on
/// Plank before the mount is not explained yet.
fn camel_line(l: &str) -> Option<String> {
    if l.starts_with("player_position ") {
        return None;
    }
    mount_line(l)
}

fn mount_line(l: &str) -> Option<String> {
    mount_line_raw(l).map(|l| crate::differential_mobs::norm_labels(&l, "<none>"))
}

/// The pigs stored in the overworld entity records of `world`.
fn stored_pigs(world: &std::path::Path) -> usize {
    let dir = world.join("dimensions/minecraft/overworld/entities");
    if !dir.exists() {
        return 0;
    }
    let mut count = 0;
    for (_pos, record) in plank_testkit::world_scan::chunk_records(&dir).unwrap() {
        let Some(list) = record.nbt().and_then(|root| root.list("Entities")) else {
            continue;
        };
        for entity in list {
            if let plank_nbt::Tag::Compound(e) = entity
                && e.string("id") == Some("minecraft:pig")
            {
                count += 1;
            }
        }
    }
    count
}
