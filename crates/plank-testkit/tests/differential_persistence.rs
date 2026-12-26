//! Persistence rows (persistence-2): player-file behaviour against Paper and Plank in both
//! game versions (26.3 and 26.4), driven through throwaway servers whose world is handed
//! over between phases, as `differential_mounts::rootvehicle_round_trip` does:
//!
//! * [`corrupt_dat_keeps_stats_and_advancements`]: with a damaged `.dat`, a join and logout
//!   leaves the statistics and advancements files' content intact (they load on their own).
//! * [`two_riders_boat_logout_keeps_boat`]: two players ride one boat; the first to log out
//!   saves no `RootVehicle` and the boat stays with the other rider.
//! * [`mid_fall_relogin_takes_the_saved_fall`]: a player who logs out mid-fall saves the
//!   fallen distance, and landing after the rejoin deals the damage of the whole fall.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --profile docker --run-ignored all \
//!     -E 'test(/^differential_persistence::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear multi-phase scripts.
#![allow(clippy::too_many_lines)]

use anyhow::Result;
use plank_anvil::nbt_file::read_gzip_nbt;
use plank_anvil::player::RootVehicle;
use plank_nbt::Compound;
use plank_protocol::packets::play::block::InteractionHand;
use plank_protocol::packets::play::{ClientTickEnd, Interact, MovePlayerPos, SetHealth};
use plank_protocol::types::VarInt;
use plank_testkit::tick_cases::{Kind, TickScript, TickServer, TickSetup};
use plank_types::offline_uuid;

use crate::differential_mobs::{ALPHA, setup};

const BRAVO: &str = "Bravo";

/// Both server kinds in both game versions. The 26.4 Paper server runs first (as in the
/// 26.4 dispenser suite): its stepped ticks are the least tolerant of a busy host.
fn combos() -> [(Kind, plank_data::GameVersion); 4] {
    // The in-process Plank 26.4 server runs last: a 26.3 Plank server started after it in
    // the same process drops a packet per join at shutdown.
    [
        (Kind::Paper, plank_data::GameVersion::V26_4),
        (Kind::Paper, plank_data::GameVersion::V26_3),
        (Kind::Plank, plank_data::GameVersion::V26_3),
        (Kind::Plank, plank_data::GameVersion::V26_4),
    ]
}

fn tick_setup(version: plank_data::GameVersion) -> TickSetup {
    let mut base = setup();
    base.version = version;
    base
}

/// The throwaway 26.4 Paper servers read the shared 26.4 runtime, which the reference
/// container start creates.
fn ensure_paper_26_4() {
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn read_nbt(path: &std::path::Path) -> Compound {
    read_gzip_nbt(path)
        .unwrap_or_else(|e| panic!("reading {}: {e}", path.display()))
        .unwrap_or_else(|| panic!("{} does not exist", path.display()))
}

fn player_file(world: &std::path::Path, name: &str) -> std::path::PathBuf {
    world
        .join("players/data")
        .join(format!("{}.dat", offline_uuid(name)))
}

/// The entities of `id` stored in the overworld entity records of `world`.
fn stored_entities(world: &std::path::Path, id: &str) -> Vec<Compound> {
    let dir = world.join("dimensions/minecraft/overworld/entities");
    if !dir.exists() {
        return Vec::new();
    }
    let mut found = Vec::new();
    for (_pos, record) in plank_testkit::world_scan::chunk_records(&dir).unwrap() {
        let Some(list) = record.nbt().and_then(|root| root.list("Entities")) else {
            continue;
        };
        for entity in list {
            if let plank_nbt::Tag::Compound(e) = entity
                && e.string("id") == Some(id)
            {
                found.push(e.clone());
            }
        }
    }
    found
}

/// `name` uses its main hand on `target`.
async fn interact_as(script: &mut TickScript<'_>, name: &str, target: i32) -> Result<()> {
    script
        .session(name)?
        .send(&Interact {
            entity_id: VarInt(target),
            hand: InteractionHand::MainHand,
            location: plank_protocol::types::LpVec3(plank_types::Vec3::new(0.0, 0.5, 0.0)),
            using_secondary_action: false,
        })
        .await?;
    Ok(())
}

// =============================================================================================
// Corrupt .dat keeps the statistics and advancements files
// =============================================================================================

#[test]
#[ignore = "Docker: Paper and Plank in both versions, a damaged player file"]
fn corrupt_dat_keeps_stats_and_advancements() {
    let rt = runtime();
    ensure_paper_26_4();
    ensure_paper_26_4();
    ensure_paper_26_4();
    for (kind, version) in combos() {
        let label = format!("{kind:?} {version:?}");
        let base = tick_setup(version);

        // Phase A: Alpha plays and logs out, so both side files are written.
        let server = TickServer::start(kind, &base).unwrap();
        rt.block_on(async {
            let mut script = TickScript::start(&server, &[ALPHA]).await.unwrap();
            script.run_ticks("settle", 5).await.unwrap();
            script.finish().await.unwrap();
        });
        let world = server.stop().unwrap();

        // A marker counter that the second session cannot earn: if the statistics file is
        // reloaded on its own it survives the damaged `.dat`; if it is rebuilt empty the
        // marker is gone.
        let uuid = offline_uuid(ALPHA);
        let stats_path = world
            .path()
            .join("players/stats")
            .join(format!("{uuid}.json"));
        let mut stats: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&stats_path).unwrap()).unwrap();
        stats["stats"]["minecraft:custom"]["minecraft:jump"] = serde_json::json!(4242);
        std::fs::write(&stats_path, stats.to_string()).unwrap();
        let adv_path = world
            .path()
            .join("players/advancements")
            .join(format!("{uuid}.json"));
        let advancements_before: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&adv_path).unwrap()).unwrap();

        // Damage every copy of the `.dat`.
        for suffix in ["dat", "dat_old"] {
            let dat = world
                .path()
                .join("players/data")
                .join(format!("{uuid}.{suffix}"));
            if dat.exists() {
                std::fs::write(&dat, b"broken").unwrap();
            }
        }

        // Phase B: Alpha rejoins (as a new player for the `.dat`) and logs out again.
        let server = TickServer::start(kind, &base.clone().with_world(world.path())).unwrap();
        rt.block_on(async {
            let mut script = TickScript::start(&server, &[ALPHA]).await.unwrap();
            script.run_ticks("settle", 5).await.unwrap();
            script.finish().await.unwrap();
        });
        let world = server.stop().unwrap();

        // Read back the world phase B actually wrote (Plank copies the input world).
        let stats_path = world
            .path()
            .join("players/stats")
            .join(format!("{uuid}.json"));
        let adv_path = world
            .path()
            .join("players/advancements")
            .join(format!("{uuid}.json"));
        let stats_after: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&stats_path).unwrap()).unwrap();
        assert_eq!(
            stats_after["stats"]["minecraft:custom"]["minecraft:jump"],
            serde_json::json!(4242),
            "{label}: the statistics marker survives a damaged .dat"
        );
        let advancements_after: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&adv_path).unwrap()).unwrap();
        assert_eq!(
            advancements_after, advancements_before,
            "{label}: the advancements content survives a damaged .dat"
        );
        println!("{label}: corrupt .dat kept both side files");
    }
}

// =============================================================================================
// Two riders on a boat: the leaver saves no vehicle stack
// =============================================================================================

#[test]
#[ignore = "Docker: Paper and Plank in both versions, two riders on a boat"]
fn two_riders_boat_logout_keeps_boat() {
    let rt = runtime();
    ensure_paper_26_4();
    for (kind, version) in combos() {
        let label = format!("{kind:?} {version:?}");
        let base = tick_setup(version);
        let server = TickServer::start(kind, &base).unwrap();
        rt.block_on(async {
            let mut script = TickScript::start(&server, &[ALPHA, BRAVO]).await.unwrap();
            script
                .commands(&[
                    "gamemode creative Alpha",
                    "gamemode creative Bravo",
                    "tp Alpha 0.5 -60 0.5 0 0",
                    "tp Bravo 2.5 -60 0.5 0 0",
                ])
                .await
                .unwrap();
            let boat = script
                .summon(
                    "boat",
                    "oak_boat",
                    [1.5, -60.0, 0.5],
                    "{Tags:[\"m\"],PersistenceRequired:1b}",
                )
                .await
                .unwrap()
                .expect("Alpha saw the boat");
            let boat_id = script.labels().id_of(&boat).unwrap();
            interact_as(&mut script, ALPHA, boat_id).await.unwrap();
            interact_as(&mut script, BRAVO, boat_id).await.unwrap();
            script.run_ticks("both mounted", 5).await.unwrap();
            // Alpha (first in the script) disconnects first, then Bravo.
            script.finish().await.unwrap();
        });
        let world = server.stop().unwrap();

        let alpha_doc = read_nbt(&player_file(world.path(), ALPHA));
        assert!(
            RootVehicle::from_document(&alpha_doc).is_none()
                && !alpha_doc.contains_key("RootVehicle"),
            "{label}: the shared vehicle's first leaver saves no RootVehicle"
        );
        let bravo_doc = read_nbt(&player_file(world.path(), BRAVO));
        let root = RootVehicle::from_document(&bravo_doc).expect("Bravo's save carries the boat");
        assert_eq!(
            root.entity().string("id"),
            Some("minecraft:oak_boat"),
            "{label}: the boat left with the remaining rider"
        );
        assert!(
            stored_entities(world.path(), "minecraft:oak_boat").is_empty(),
            "{label}: the boat is not left beside the saved stack in the chunk records"
        );
        println!("{label}: two riders, boat kept with the remaining rider");
    }
}

// =============================================================================================
// Logging out mid-fall: the rejoin keeps the fallen distance
// =============================================================================================

/// One downward move of `name` to `y` (on the ground only for the landing move), then one
/// stepped tick.
async fn fall_step(
    script: &mut TickScript<'_>,
    name: &str,
    x: f64,
    y: f64,
    z: f64,
    on_ground: bool,
) -> Result<()> {
    script
        .session(name)?
        .send(&MovePlayerPos {
            x,
            y,
            z,
            flags: u8::from(on_ground),
        })
        .await?;
    // One position packet per client tick: the tick-end packet clears the server's
    // received-position-this-tick flag for the next move.
    script.session(name)?.send(&ClientTickEnd).await?;
    script.run_ticks("fall", 1).await?;
    Ok(())
}

#[test]
#[ignore = "Docker: Paper and Plank in both versions, a mid-fall relogin"]
fn mid_fall_relogin_takes_the_saved_fall() {
    let rt = runtime();
    ensure_paper_26_4();
    for (kind, version) in combos() {
        let label = format!("{kind:?} {version:?}");
        let base = tick_setup(version);

        // Phase A: Alpha falls 10 blocks of a 20-block fall and logs out in the air.
        let server = TickServer::start(kind, &base).unwrap();
        rt.block_on(async {
            let mut script = TickScript::start(&server, &[ALPHA]).await.unwrap();
            script
                .commands(&[
                    "gamemode survival Alpha",
                    "setblock 0 -60 -10 minecraft:stone",
                    "tp Alpha 0.5 -39 -9.5 0 0",
                ])
                .await
                .unwrap();
            // No settle ticks in the air: the client sends no moves while stepped ticks run,
            // which the 26.4 server counts towards its floating kick.
            for i in 1..=10 {
                fall_step(&mut script, ALPHA, 0.5, -39.0 - f64::from(i), -9.5, false)
                    .await
                    .unwrap();
            }
            script.finish().await.unwrap();
        });
        let world = server.stop().unwrap();

        let doc = read_nbt(&player_file(world.path(), ALPHA));
        let fallen = doc.double("fall_distance").unwrap_or(f64::NAN);
        assert!(
            (fallen - 10.0).abs() < 1.0e-6,
            "{label}: the saved fall_distance is {fallen}, not 10"
        );

        // Phase B: Alpha rejoins in the air and falls the remaining 10 blocks onto the stone
        // (feet at -59): the whole 20-block fall, so 17 damage and 3 health.
        let server = TickServer::start(kind, &base.clone().with_world(world.path())).unwrap();
        let health = rt.block_on(async {
            let mut script = TickScript::start(&server, &[ALPHA]).await.unwrap();
            // Players heal in wall time while the game is frozen, which would change the
            // health read after the landing.
            script
                .rule_off("minecraft:overworld", "natural_health_regeneration")
                .await
                .unwrap();
            for i in 1..=10 {
                fall_step(&mut script, ALPHA, 0.5, -49.0 - f64::from(i), -9.5, false)
                    .await
                    .unwrap();
            }
            fall_step(&mut script, ALPHA, 0.5, -59.0, -9.5, true)
                .await
                .unwrap();
            script.run_ticks("landed", 5).await.unwrap();
            let mut last = None;
            let set_health = plank_protocol::ids_26_3::play::clientbound::SET_HEALTH;
            for packet in &script.session(ALPHA).unwrap().trace().packets {
                if packet.state == plank_protocol::State::Play
                    && packet.id == set_health
                    && let Ok(health) = plank_protocol::decode_exact::<SetHealth>(&packet.body)
                {
                    last = Some(health.health);
                }
            }
            script.finish().await.unwrap();
            last
        });
        let _world = server.stop().unwrap();
        // The whole 20-block fall: 17 damage, so 3 health on every server and version (measured
        // with natural regeneration off); a reset fall distance would leave about 13.
        assert_eq!(
            health,
            Some(3.0),
            "{label}: landing after the rejoin takes the whole fall's damage"
        );
        println!("{label}: mid-fall relogin landed at {health:?} health");
    }
}

// =============================================================================================
// The loot random sequences continue across servers
// =============================================================================================

/// Runs `commands` on `server` through RCON and returns the replies.
fn replies(server: &TickServer, commands: &[&str]) -> Vec<String> {
    let mut rcon = server.connect().unwrap();
    commands
        .iter()
        .map(|command| rcon.command(command).unwrap())
        .collect()
}

// New defaults (saved as the salt), then a sequence created before the handover.
const SEQUENCE_DEFAULTS: [&str; 2] = [
    "random reset * 42",
    "random value 1..1000000 plank:round_trip",
];
// Plank continues it and creates another one from the saved defaults.
const SEQUENCE_MIDDLE: [&str; 2] = [
    "random value 1..1000000 plank:round_trip",
    "random value 1..1000000 plank:second",
];
const SEQUENCE_LAST: [&str; 2] = [
    "random value 1..1000000 plank:round_trip",
    "random value 1..1000000 plank:second",
];
/// `minecraft:random_sequences` is read and written by both: the values drawn over a world
/// handed Paper, Plank, Paper equal those of one Paper session.
#[test]
#[ignore = "Docker: a world with random sequences handed between Paper and Plank"]
fn random_sequences_continue_across_servers() {
    ensure_paper_26_4();
    for version in [
        plank_data::GameVersion::V26_4,
        plank_data::GameVersion::V26_3,
    ] {
        let base = tick_setup(version);
        let reference = TickServer::start(Kind::Paper, &base).unwrap();
        let expected = replies(
            &reference,
            &[SEQUENCE_DEFAULTS, SEQUENCE_MIDDLE, SEQUENCE_LAST].concat(),
        );
        drop(reference.stop().unwrap());

        let mut drawn = Vec::new();
        let mut world: Option<plank_testkit::harness::TempWorld> = None;
        for (kind, commands) in [
            (Kind::Paper, SEQUENCE_DEFAULTS),
            (Kind::Plank, SEQUENCE_MIDDLE),
            (Kind::Paper, SEQUENCE_LAST),
        ] {
            let mut setup = base.clone();
            if let Some(world) = &world {
                setup = setup.with_world(world.path());
            }
            let server = TickServer::start(kind, &setup).unwrap();
            drawn.extend(replies(&server, &commands));
            world = Some(server.stop().unwrap());
        }
        println!("{version:?}: one Paper session {expected:?}");
        println!("{version:?}: handed over        {drawn:?}");
        assert_eq!(drawn, expected, "{version:?}");
    }
}

// =============================================================================================
// The wandering trader's saved data
// =============================================================================================

/// Both servers open the same `wandering_trader.dat`, with a delay and a chance away from the
/// defaults, run one 1200-tick step of the spawner with a player in the overworld and save.
/// Paper puts the configured defaults back at the spawner's first tick, so the document holds
/// one step off the default delay and no chance; no spawn attempt is due.
#[test]
#[ignore = "Docker: Paper and Plank in both versions, a stored wandering_trader.dat"]
fn wandering_trader_document_over_one_step() {
    const FILE: &str = "dimensions/minecraft/overworld/data/minecraft/wandering_trader.dat";
    let rt = runtime();
    ensure_paper_26_4();
    let mut rows = Vec::new();
    for version in [
        plank_data::GameVersion::V26_4,
        plank_data::GameVersion::V26_3,
    ] {
        let base = tick_setup(version);
        // One world made by Paper, with the document put into it, for both servers.
        let world = TickServer::start(Kind::Paper, &base)
            .unwrap()
            .stop()
            .unwrap();
        let weather = world.path().join(FILE).with_file_name("weather.dat");
        let data_version = read_nbt(&weather)
            .int("DataVersion")
            .expect("a DataVersion");
        let stored = Compound::new().with("DataVersion", data_version).with(
            "data",
            Compound::new()
                .with("spawn_delay", 12000i32)
                .with("spawn_chance", 50i32),
        );
        let bytes = plank_anvil::nbt_file::encode_gzip_nbt(&stored).unwrap();
        std::fs::write(world.path().join(FILE), bytes).unwrap();

        for kind in [Kind::Paper, Kind::Plank] {
            let server = TickServer::start(kind, &base.clone().with_world(world.path())).unwrap();
            rt.block_on(async {
                let mut script = TickScript::start(&server, &[ALPHA]).await.unwrap();
                script
                    .commands(&["gamerule spawn_mobs true"])
                    .await
                    .unwrap();
                script.run_ticks("one step", 1300).await.unwrap();
                script.finish().await.unwrap();
            });
            let after = server.stop().unwrap();
            let data = read_nbt(&after.path().join(FILE)).compound("data").cloned();
            println!("{kind:?} {version:?}: {data:?}");
            rows.push((format!("{kind:?} {version:?}"), data));
        }
    }
    let expected = Some(Compound::new().with("spawn_delay", 22800i32));
    for (label, data) in &rows {
        assert_eq!(data, &expected, "{label}: all rows {rows:?}");
    }
}
