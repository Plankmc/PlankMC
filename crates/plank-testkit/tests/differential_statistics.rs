//! Statistics against a throwaway Paper in both game versions: the same scripted session
//! runs on Paper and on an in-process Plank, and the rows are the `award_stats` packet the
//! client asked for before the quit and the saved `players/stats/<uuid>.json` after it, one
//! row per statistic. The counters whose value is wall-clock ticks (play time, time since
//! death and rest) differ by how long each run took, so they are left out by name; every
//! other counter must match exactly.
//!
//! The session walks, opens one container of each counted kind, tunes and plays a note
//! block, inserts a disc, pots a flower, takes it out and pots it again, rings a bell,
//! equips a chestplate, talks to a villager, places a block, mines one, attacks and kills a
//! roofed zombie with a sword, and drops and picks an item back up.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_statistics::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// One linear script.
#![allow(clippy::too_many_lines)]

use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result};
use plank_data::GameVersion;
use plank_protocol::Decode;
use plank_protocol::packets::play::{
    Attack, AwardStats, ClientCommand, ClientCommandAction, Interact, InteractionHand,
    TakeItemEntity,
};
use plank_protocol::types::VarInt;
use plank_testkit::client::decode;
use plank_testkit::harness::TempWorld;
use plank_testkit::inventory_cases::{
    Options, Report, STONE_FLOOR, Script, Server, assert_rows, rows, side_by_side,
};
use plank_types::BlockPos;

use crate::differential_advancements::read_until;

/// The statistics that count ticks of wall time: each run lasts a different number of
/// ticks, so their values cannot match.
const TIME_STATS: &[&str] = &[
    "minecraft:custom:minecraft:play_time",
    "minecraft:custom:minecraft:total_world_time",
    "minecraft:custom:minecraft:time_since_death",
    "minecraft:custom:minecraft:time_since_rest",
    "minecraft:custom:minecraft:sneak_time",
];

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn log_to_stdout() {
    let _ = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_max_level(tracing::Level::INFO)
        .with_test_writer()
        .try_init();
}

/// Reads Alpha until a packet named `name` arrived since `from`.
async fn arrived(s: &mut Script<'_>, from: usize, name: &'static str) -> Result<()> {
    read_until(s, name, |t| t.play_since_name(from, name).next().is_some()).await
}

/// The entity id of the first entity spawned since `from`.
fn spawned_id(s: &mut Script<'_>, from: usize) -> Result<i32> {
    use plank_protocol::State;
    use plank_protocol::decode_exact;
    use plank_protocol::packets::play::AddEntity;

    let trace = s.session("Alpha")?.trace();
    trace
        .packets
        .iter()
        .skip(from)
        .filter(|packet| packet.state == State::Play)
        .filter_map(|packet| decode_exact::<AddEntity>(&packet.body).ok())
        .map(|entity| entity.entity_id.0)
        .next()
        .context("no entity spawned")
}

/// One scripted session, identical on both servers.
async fn session(s: &mut Script<'_>) -> Result<()> {
    s.join("Alpha").await?;
    s.quietly("tp Alpha 0.5 -60 0.5").await?;
    s.quietly("gamemode survival Alpha").await?;
    s.quietly(STONE_FLOOR).await?;
    s.quietly("clear Alpha").await?;
    s.quietly("effect give Alpha minecraft:resistance 9999 4")
        .await?;

    // Walking east counts walk_one_cm.
    s.session("Alpha")?.walk_to(7.5, -60.0, 0.5).await?;

    // One container of each counted kind: its statistic on open (all in reach).
    for (x, block) in [
        (5, "chest"),
        (7, "barrel"),
        (9, "hopper"),
        (10, "dispenser"),
    ] {
        s.quietly(&format!("setblock {x} -60 2 minecraft:{block}"))
            .await?;
        let from = s.session("Alpha")?.mark();
        s.session("Alpha")?
            .use_item_on(
                InteractionHand::MainHand,
                BlockPos::new(x, -60, 2),
                1,
                [0.5, 0.5, 0.5],
            )
            .await?;
        arrived(s, from, "minecraft:open_screen").await?;
        let id = s.open_menu("Alpha")?;
        s.session("Alpha")?.close(id).await?;
    }

    // Note block: tune with a right click, play with a left click.
    s.quietly("setblock 6 -60 0 minecraft:note_block").await?;
    s.session("Alpha")?
        .use_item_on(
            InteractionHand::MainHand,
            BlockPos::new(6, -60, 0),
            1,
            [0.5, 0.5, 0.5],
        )
        .await?;
    s.wait(Duration::from_millis(200)).await?;
    s.session("Alpha")?
        .start_dig(BlockPos::new(6, -60, 0), 1)
        .await?;
    s.session("Alpha")?
        .abort(BlockPos::new(6, -60, 0), 1)
        .await?;
    s.wait(Duration::from_millis(200)).await?;

    // A disc inserted in a jukebox.
    s.quietly("setblock 8 -60 0 minecraft:jukebox").await?;
    s.quietly("clear Alpha").await?;
    s.quietly("give Alpha minecraft:music_disc_cat").await?;
    s.session("Alpha")?.set_carried_item(0).await?;
    s.session("Alpha")?
        .use_item_on(
            InteractionHand::MainHand,
            BlockPos::new(8, -60, 0),
            1,
            [0.5, 0.5, 0.5],
        )
        .await?;
    s.wait(Duration::from_millis(300)).await?;

    // A flower potted.
    s.quietly("setblock 9 -60 0 minecraft:flower_pot").await?;
    s.quietly("clear Alpha").await?;
    s.quietly("give Alpha minecraft:poppy").await?;
    s.session("Alpha")?.set_carried_item(0).await?;
    s.session("Alpha")?
        .use_item_on(
            InteractionHand::MainHand,
            BlockPos::new(9, -60, 0),
            1,
            [0.5, 0.5, 0.5],
        )
        .await?;
    s.wait(Duration::from_millis(300)).await?;

    // The plant taken out of the pot and put back: the second pot_flower proves the pot
    // emptied (taking it out counts no statistic itself).
    s.session("Alpha")?
        .use_item_on(
            InteractionHand::MainHand,
            BlockPos::new(9, -60, 0),
            1,
            [0.5, 0.5, 0.5],
        )
        .await?;
    s.wait(Duration::from_millis(300)).await?;
    s.session("Alpha")?.set_carried_item(0).await?;
    s.session("Alpha")?
        .use_item_on(
            InteractionHand::MainHand,
            BlockPos::new(9, -60, 0),
            1,
            [0.5, 0.5, 0.5],
        )
        .await?;
    s.wait(Duration::from_millis(300)).await?;

    // A bell rung by a click on a proper side counts bell_ring.
    s.quietly("setblock 11 -60 0 minecraft:bell[attachment=floor,facing=east]")
        .await?;
    s.session("Alpha")?
        .use_item_on(
            InteractionHand::MainHand,
            BlockPos::new(11, -60, 0),
            4,
            [0.0, 0.5, 0.5],
        )
        .await?;
    s.wait(Duration::from_millis(300)).await?;

    // A chestplate equipped by a right-click counts the item use.
    s.quietly("clear Alpha").await?;
    s.quietly("give Alpha minecraft:iron_chestplate").await?;
    s.session("Alpha")?.set_carried_item(0).await?;
    s.session("Alpha")?
        .use_item(InteractionHand::MainHand, 0.0, 0.0)
        .await?;
    s.wait(Duration::from_millis(300)).await?;

    // A villager talked to.
    let from = s.session("Alpha")?.mark();
    s.quietly("summon minecraft:villager 8 -60 1 {NoAI:1b}")
        .await?;
    arrived(s, from, "minecraft:add_entity").await?;
    let villager = spawned_id(s, from)?;
    s.session("Alpha")?
        .send(&Interact {
            entity_id: VarInt(villager),
            hand: InteractionHand::MainHand,
            location: plank_protocol::types::LpVec3(plank_types::Vec3::new(0.0, 1.0, 0.0)),
            using_secondary_action: false,
        })
        .await?;
    s.wait(Duration::from_millis(400)).await?;
    s.quietly("kill @e[type=minecraft:villager]").await?;

    // A placed block counts the item's use.
    s.quietly("clear Alpha").await?;
    s.quietly("give Alpha minecraft:stone 5").await?;
    s.session("Alpha")?.set_carried_item(0).await?;
    s.session("Alpha")?
        .use_item_on(
            InteractionHand::MainHand,
            BlockPos::new(6, -61, 1),
            1,
            [0.5, 1.0, 0.5],
        )
        .await?;
    s.wait(Duration::from_millis(300)).await?;

    // A block mined with a pickaxe: the tool's use and the block's mined statistic.
    s.quietly("clear Alpha").await?;
    s.quietly("give Alpha minecraft:diamond_pickaxe").await?;
    s.quietly("setblock 9 -60 3 minecraft:stone").await?;
    s.session("Alpha")?.set_carried_item(0).await?;
    s.session("Alpha")?
        .dig_for(BlockPos::new(9, -60, 3), 1, Duration::from_millis(400))
        .await?;
    s.wait(Duration::from_millis(300)).await?;
    // The cobblestone drop stays out of the pickup step below.
    s.quietly("kill @e[type=minecraft:item]").await?;

    // A zombie hit with a sword, then killed by the player: the weapon's use, damage
    // dealt, the typed kill and mob kills.
    // A roof over the zombie: under the open sky a zombie catches fire at a random tick (NoAI
    // included), and a hit within 10 ticks of a fire tick deals only the difference to it (5
    // of the 6 damage). Fire ticks count no statistic, so only `damage_dealt` would differ.
    s.quietly("setblock 7 -57 1 minecraft:stone").await?;
    let from = s.session("Alpha")?.mark();
    s.quietly("summon minecraft:zombie 7 -60 1 {NoAI:1b,Silent:1b}")
        .await?;
    arrived(s, from, "minecraft:add_entity").await?;
    let zombie = spawned_id(s, from)?;
    s.quietly("clear Alpha").await?;
    s.quietly("give Alpha minecraft:iron_sword").await?;
    s.session("Alpha")?.set_carried_item(0).await?;
    // A fully charged attack (the strength scale is tick-based, the crit tests are false on
    // the ground): a fixed 6 damage. The sword is charged 13 ticks after the server took it
    // in hand.
    s.handled("Alpha").await?;
    s.wait_server_ticks(20).await?;
    // Nothing hurt the zombie before the hit.
    let health = s
        .quietly("data get entity @e[type=minecraft:zombie,limit=1] Health")
        .await?;
    s.put("zombie health before the hit", health);
    s.session("Alpha")?
        .send(&Attack {
            entity_id: VarInt(zombie),
        })
        .await?;
    // Past the hurt window of the attack (10 ticks).
    s.handled("Alpha").await?;
    s.wait_server_ticks(12).await?;
    s.quietly("damage @e[type=minecraft:zombie,limit=1] 1000 minecraft:player_attack by Alpha")
        .await?;
    s.wait(Duration::from_millis(500)).await?;

    // A dropped stack, then an item put at the player's feet and picked up.
    s.quietly("clear Alpha").await?;
    s.quietly("give Alpha minecraft:dirt 5").await?;
    s.session("Alpha")?.set_carried_item(0).await?;
    let from = s.session("Alpha")?.mark();
    s.session("Alpha")?.drop_item(false).await?;
    arrived(s, from, "minecraft:add_entity").await?;
    let dirt = spawned_id(s, from)?;
    // Past the dropped item's pickup delay (40 ticks).
    s.wait_server_ticks(45).await?;
    s.quietly("tp @e[type=minecraft:item] 7.5 -60 0.5").await?;
    read_until(s, "the dropped dirt picked up", |t| {
        t.play_since_name(from, "minecraft:take_item_entity")
            .filter_map(|p| decode::<TakeItemEntity>(p).ok())
            .any(|p| p.item_id.0 == dirt)
    })
    .await?;
    Ok(())
}

/// The rows of one session: the `award_stats` packet's counters, then the saved file's.
async fn report(server: &Server, version: GameVersion) -> Report {
    let mut s = Script::new(server, &["Alpha"], Options { recipes: false })
        .unwrap()
        .with_version(version);
    session(&mut s)
        .await
        .unwrap_or_else(|e| panic!("statistics session failed: {e:#}"));
    // Ask for the statistics: the server sends the counters changed since the join.
    s.session("Alpha")
        .unwrap()
        .send(&ClientCommand {
            action: ClientCommandAction::RequestStats,
        })
        .await
        .unwrap();
    s.wait(Duration::from_millis(500)).await.unwrap();
    let stats_id = plank_protocol::ids_26_3::play::clientbound::AWARD_STATS;
    let packet = {
        let trace = s.session("Alpha").unwrap().trace();
        trace
            .packets
            .iter()
            .rev()
            .find(|packet| packet.id == stats_id)
            .map(|packet| AwardStats::decode(&mut packet.body.as_slice()).unwrap())
    };
    if let Some(packet) = packet {
        for stat in packet.stats {
            if let Some((kind, value)) = stat_names(version, stat.stat_type.0, stat.value.0) {
                let name = format!("{kind}:{value}");
                if stat.amount.0 != 0 && !TIME_STATS.contains(&name.as_str()) {
                    s.put(format!("packet {name}"), stat.amount.0.to_string());
                }
            }
        }
    }
    s.quit("Alpha").await.unwrap();
    s.finish().await.unwrap()
}

/// The stat type and value names of a pair of registry ids in `version`.
fn stat_names(version: GameVersion, stat_type: i32, value: i32) -> Option<(String, String)> {
    use plank_game::stat::StatKind;

    let name = |registry: &str, id: i32| plank_data::translation::entry_name(registry, version, id);
    let kind = StatKind::from_name(name("minecraft:stat_type", stat_type)?)?;
    let value = name(kind.value_registry(), value)?;
    Some((kind.name().to_owned(), value.to_owned()))
}

/// The saved statistics of `name` in `world`, as rows (zero counters dropped: a reset leaves
/// a zero in Paper's file).
fn file_rows(world: &Path, name: &str) -> Vec<(String, i32)> {
    let uuid = plank_types::GameProfile::offline(name).id;
    let path = world
        .join("players")
        .join("stats")
        .join(format!("{uuid}.json"));
    let text =
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    let mut out = Vec::new();
    if let Some(kinds) = json.get("stats").and_then(serde_json::Value::as_object) {
        for (kind, entries) in kinds {
            let Some(entries) = entries.as_object() else {
                continue;
            };
            for (value, count) in entries {
                let count = i32::try_from(count.as_i64().unwrap_or(0)).unwrap_or(0);
                let stat = format!("{kind}:{value}");
                if count != 0 && !TIME_STATS.contains(&stat.as_str()) {
                    out.push((stat, count));
                }
            }
        }
    }
    out
}

fn version_report(version: GameVersion) -> (Report, Report) {
    if version == GameVersion::V26_4 {
        plank_testkit::harness::ensure_paper_26_4().expect("the 26.4 reference container");
    }
    side_by_side(
        |started| {
            let world = tempfile::tempdir().unwrap();
            let server = Server::paper_version(&world.path().join("new"), version).unwrap();
            started.now();
            server.prepare().unwrap();
            let mut report = runtime().block_on(report(&server, version));
            let saved = server.stop().unwrap();
            for (stat, count) in file_rows(saved.path(), "Alpha") {
                report.put(format!("file {stat}"), count.to_string());
            }
            report
        },
        || {
            let server = Server::plank_version(TempWorld::empty().unwrap(), version).unwrap();
            server.prepare().unwrap();
            let mut report = runtime().block_on(report(&server, version));
            let saved = server.stop().unwrap();
            for (stat, count) in file_rows(saved.path(), "Alpha") {
                report.put(format!("file {stat}"), count.to_string());
            }
            report
        },
    )
}

/// Rows the script must have produced on Paper: each action really happened (a row missing
/// on both sides would otherwise compare equal and prove nothing).
const EXPECTED: &[&str] = &[
    "packet minecraft:custom:minecraft:walk_one_cm",
    "file minecraft:custom:minecraft:walk_one_cm",
    "file minecraft:custom:minecraft:open_chest",
    "file minecraft:custom:minecraft:open_barrel",
    "file minecraft:custom:minecraft:inspect_hopper",
    "file minecraft:custom:minecraft:inspect_dispenser",
    "file minecraft:custom:minecraft:tune_noteblock",
    "file minecraft:custom:minecraft:play_noteblock",
    "file minecraft:custom:minecraft:play_record",
    "file minecraft:custom:minecraft:pot_flower",
    "file minecraft:custom:minecraft:bell_ring",
    "file minecraft:used:minecraft:iron_chestplate",
    "file minecraft:custom:minecraft:talked_to_villager",
    "file minecraft:killed:minecraft:zombie",
    "file minecraft:custom:minecraft:mob_kills",
    "file minecraft:custom:minecraft:damage_dealt",
    "file minecraft:mined:minecraft:stone",
    "file minecraft:used:minecraft:diamond_pickaxe",
    "file minecraft:used:minecraft:iron_sword",
    "file minecraft:picked_up:minecraft:dirt",
    "file minecraft:dropped:minecraft:dirt",
    "file minecraft:custom:minecraft:drop",
    "file minecraft:custom:minecraft:leave_game",
];

fn prove(paper: &Report) {
    for row in EXPECTED {
        assert!(
            paper.get(row).is_some(),
            "Paper never recorded {row}; rows: {:?}",
            paper.rows
        );
    }
}

#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn statistics_26_3() {
    log_to_stdout();
    let (paper, plank) = version_report(GameVersion::V26_3);
    prove(&paper);
    assert_rows("statistics_26_3", &rows(&paper, &plank), &[]);
}

#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn statistics_26_4() {
    log_to_stdout();
    let (paper, plank) = version_report(GameVersion::V26_4);
    prove(&paper);
    assert_rows("statistics_26_4", &rows(&paper, &plank), &[]);
}
