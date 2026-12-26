//! 26.4 checks: the headless client speaks protocol 778 to the real vanilla/Paper 26.4
//! servers and to an in-process Plank running in 26.4 mode.

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing traces are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::differential_dimensions::partial_flat_chunk_differences;
use crate::local_services::with_local_services;
use plank_config::PlankConfig;
use plank_items::ItemStack;
use plank_nbt::{Compound, Tag};
use plank_net::RconSettings;
use plank_protocol::Decode;
use plank_protocol::State;
use plank_protocol::packets::configuration::{SelectKnownPacksRequest, UpdateEnabledFeatures};
use plank_protocol::packets::login::v26_4;
use plank_protocol::packets::play::{
    AddEntity, BlockUpdate, ChunksBiomes, ClickType, InteractionHand, LevelChunkWithLight,
    LevelEvent, Login, OpenScreen, PlayerPosition, Respawn, SetEntityLink, SetHealth,
    SetPassengers, Sound, UpdateAdvancements, UseItem,
};
use plank_protocol::types::{VarInt, direction};
use plank_testkit::client::{
    Captured, JoinTrace, Kicked, KnownPacks, LoginOptions, Session, SystemMessage, TestClient,
    chunk_positions, decode, decode_in, operators_json,
};
use plank_testkit::compare::{
    ChunkView, OVERWORLD_SECTIONS, diff_chunk, login_diff, position_diff,
};
use plank_testkit::harness::{
    PlankUnderTest, TempWorld, ensure_paper, ensure_paper_26_4, ensure_paper_26_4_online,
    launch_config_with, paper_26_4_props, reference_settings, reference_world,
    start_plank_for_version, start_plank_launch, start_plank_with, with_dimensions,
};
use plank_testkit::interaction::Click;
use plank_testkit::inventory_cases::{MAX, QUIET};
use plank_testkit::paper::{PaperProps, THROWAWAY_RCON_PASSWORD, ThrowawayExtras, ThrowawayPaper};
use plank_testkit::rcon::{Rcon, RconTarget};
use plank_testkit::{stacks, trace, world_scan};
use plank_types::{BlockPos, ChunkPos};

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

/// Joins the shared Paper 26.4 reference, retrying once when Paper's login throttle refuses
/// the previous test's immediate reconnect from the same address.
fn join_paper_26_4(addr: std::net::SocketAddr, name: &str, chunks: usize) -> JoinTrace {
    for attempt in 0..2 {
        match runtime().block_on(TestClient::join_26_4(addr, name, chunks)) {
            Ok(trace) => return trace,
            Err(error) if attempt == 0 && error.to_string().contains("Connection throttled") => {
                std::thread::sleep(std::time::Duration::from_secs(5));
            }
            Err(error) => panic!("join Paper 26.4: {error:#}"),
        }
    }
    unreachable!("the retry returns or panics")
}

/// Writes a login handshake with `protocol` and returns the disconnect body Paper sends.
fn wrong_protocol_disconnect(addr: SocketAddr, protocol: i32) -> String {
    use std::io::{Read, Write};

    use plank_protocol::Decode;
    use plank_protocol::Encode;
    use plank_protocol::types::VarInt;
    let mut stream = std::net::TcpStream::connect(addr).expect("connect Paper");
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .unwrap();
    let mut body = Vec::new();
    VarInt(0).encode(&mut body).unwrap();
    VarInt(protocol).encode(&mut body).unwrap();
    let host = b"localhost";
    VarInt(i32::try_from(host.len()).unwrap())
        .encode(&mut body)
        .unwrap();
    body.extend_from_slice(host);
    body.extend_from_slice(&25565u16.to_be_bytes());
    VarInt(2).encode(&mut body).unwrap(); // login
    let mut frame = Vec::new();
    VarInt(i32::try_from(body.len()).unwrap())
        .encode(&mut frame)
        .unwrap();
    frame.extend_from_slice(&body);
    stream.write_all(&frame).unwrap();

    let mut read_varint = || {
        let mut value = 0u32;
        let mut shift = 0;
        loop {
            let mut byte = [0u8; 1];
            stream.read_exact(&mut byte).unwrap();
            value |= u32::from(byte[0] & 0x7f) << shift;
            if byte[0] & 0x80 == 0 {
                return i32::try_from(value).unwrap();
            }
            shift += 7;
        }
    };
    let length = read_varint();
    let mut data = vec![0u8; usize::try_from(length).unwrap()];
    stream.read_exact(&mut data).unwrap();
    let mut input = data.as_slice();
    let id = VarInt::decode(&mut input).unwrap().0;
    let text_len = VarInt::decode(&mut input).unwrap().0;
    let text = std::str::from_utf8(&input[..usize::try_from(text_len).unwrap()]).unwrap();
    format!("packet {id}: {text}")
}

/// Pins Paper's wrong-version disconnect bodies for both references (26.3 and 26.4.1): the
/// 26.3 server sends its configured sentences, the 26.4.1 server the translation keys with its
/// own release name. 26.4.1 is protocol 779, so the older neighbour is 777 and the newer 780.
#[test]
fn paper_wrong_protocol_disconnect_texts() {
    let paper_26_3 = ensure_paper().expect("Paper 26.3 reference server");
    let paper_26_4 = ensure_paper_26_4().expect("Paper 26.4 reference server");
    for (label, addr, protocol, expected) in [
        (
            "26.3 older",
            paper_26_3,
            776,
            r#"packet 0: "Outdated client! Please use 26.3""#,
        ),
        (
            "26.3 newer",
            paper_26_3,
            778,
            r#"packet 0: "Outdated server! I'm still on 26.3""#,
        ),
        (
            "26.4.1 older",
            paper_26_4,
            777,
            r#"packet 0: {"translate":"multiplayer.disconnect.outdated_client","with":["26.4.1"]}"#,
        ),
        (
            "26.4.1 newer",
            paper_26_4,
            780,
            r#"packet 0: {"translate":"multiplayer.disconnect.outdated_server","with":["26.4.1"]}"#,
        ),
    ] {
        assert_eq!(
            wrong_protocol_disconnect(addr, protocol),
            expected,
            "Paper {label}"
        );
        std::thread::sleep(Duration::from_secs(4));
    }
}

#[test]
fn paper_26_4_reference_join() {
    let addr = ensure_paper_26_4().expect("Paper 26.4 reference server");
    let trace = join_paper_26_4(addr, "Ref264", 1);
    assert_eq!(trace.version, plank_data::GameVersion::V26_4);
    assert!(trace.uuid.is_some(), "login finished with a profile");
    assert!(trace.chunks >= 1, "at least one chunk arrived");

    let configuration: Vec<_> = trace
        .in_state(State::Configuration)
        .map(|packet| packet.name_for(trace.version))
        .collect();
    println!("Paper 26.4 configuration: {configuration:#?}");
    for expected in [
        "minecraft:select_known_packs",
        "minecraft:registry_data",
        "minecraft:update_tags",
        "minecraft:finish_configuration",
    ] {
        assert!(
            configuration.contains(&expected),
            "configuration sent {expected}"
        );
    }

    let play: Vec<_> = trace
        .in_state(State::Play)
        .map(|packet| packet.name_for(trace.version))
        .take(20)
        .collect();
    println!("Paper 26.4 play head: {play:#?}");
    assert!(play.contains(&"minecraft:login"));
}

#[test]
fn vanilla_26_4_reference_join() {
    let (dir, jar) = plank_testkit::vanilla::runtime(plank_data::GameVersion::V26_4);
    let world = TempWorld::empty().unwrap();
    let props = PaperProps::flat(4).with_vanilla(&dir, &jar);
    let server = ThrowawayPaper::start(world.path(), &props).expect("start vanilla 26.4");
    let trace = runtime()
        .block_on(TestClient::join_26_4(server.addr(), "RefVanilla264", 1))
        .expect("join vanilla 26.4");
    assert_eq!(trace.version, plank_data::GameVersion::V26_4);
    assert!(trace.uuid.is_some(), "login finished with a profile");
    assert!(trace.chunks >= 1, "at least one chunk arrived");
    let configuration: Vec<_> = trace
        .in_state(State::Configuration)
        .map(|packet| packet.name_for(trace.version))
        .collect();
    println!("Vanilla 26.4 configuration: {configuration:#?}");
    for expected in [
        "minecraft:select_known_packs",
        "minecraft:registry_data",
        "minecraft:update_tags",
        "minecraft:finish_configuration",
    ] {
        assert!(
            configuration.contains(&expected),
            "configuration sent {expected}"
        );
    }
}

/// Whether the trace shows a sleeping pose (synched data index 6 = pose 2) since `mark`
/// (the watcher's view of the sleeper; only Alpha sleeps in the straw bed test).
fn sleeping_pose_seen(trace: &JoinTrace, mark: usize) -> bool {
    use plank_protocol::packets::play::entity::{EntityDataValue, SetEntityData};

    trace
        .play_since_name(mark, "minecraft:set_entity_data")
        .filter_map(|packet| decode_in::<SetEntityData>(trace.version, packet).ok())
        .flat_map(|data| data.items)
        .any(|item| item.index == 6 && item.value == EntityDataValue::Pose(2))
}

/// One straw-bed sleep on a 26.4 server: Alpha uses the straw bed at night with
/// `players_sleeping_percentage 1`; the facts are the sleeping pose, the overlay chats,
/// the `sleep_in_straw_bed` statistic, the skipped night and the head block after waking
/// (destroyed on leave).
#[allow(
    clippy::too_many_lines,
    reason = "one linear session script, step by step"
)]
async fn straw_bed_facts(addr: SocketAddr, rcon: &mut Rcon) -> anyhow::Result<BTreeSet<String>> {
    let mut setup_answers = Vec::new();
    for command in [
        "gamerule players_sleeping_percentage 1",
        "time set 13000",
        "scoreboard objectives add straw minecraft.custom:minecraft.sleep_in_straw_bed",
    ] {
        setup_answers.push(rcon.command(command)?);
    }
    let options = LoginOptions::for_version(addr, plank_data::GameVersion::V26_4);
    let mut session = Session::join_with_login(addr, "Alpha", KnownPacks::Echo, &options).await?;
    session.wait_ready().await?;
    session.pump_for(Duration::from_millis(500)).await?;
    session
        .pump_until(Duration::from_secs(30), &mut |trace| {
            chunk_positions(trace).contains(&(0, 0))
        })
        .await?;
    // The bed goes in once the spawn chunk is loaded (Plank's setblock refuses an
    // unloaded position; vanilla's loads it).
    for command in [
        "setblock 2 -60 0 minecraft:straw_bed[part=foot,facing=south]",
        "setblock 2 -60 1 minecraft:straw_bed[part=head,facing=south]",
    ] {
        setup_answers.push(rcon.command(command)?);
    }
    // Beside the bed, whatever column the spawn search picked.
    rcon.command("tp Alpha 1.5 -60 0.5")?;
    session.pump_for(Duration::from_secs(1)).await?;
    // Bravo watches: the sleeping pose is synched data other players receive.
    let mut watcher = Session::join_with_login(addr, "Bravo", KnownPacks::Echo, &options).await?;
    watcher.wait_ready().await?;
    watcher.pump_for(Duration::from_secs(1)).await?;
    // Night, held still, and no monsters to refuse the rest or kill the watcher.
    for command in ["difficulty peaceful", "time set 13000"] {
        rcon.command(command)?;
    }
    session.pump_for(Duration::from_secs(2)).await?;
    watcher.pump_for(Duration::from_millis(500)).await?;
    let head = BlockPos::new(2, -60, 1);
    let pos_before = rcon.command("data get entity Alpha Pos")?;
    let mark = session.mark();
    let watch_mark = watcher.mark();
    session
        .use_item_on(
            InteractionHand::MainHand,
            BlockPos::new(2, -60, 0),
            1,
            [0.5, 1.0, 0.5],
        )
        .await?;
    session.pump_for(Duration::from_millis(300)).await?;
    let pos_after_use = rcon.command("data get entity Alpha Pos")?;
    let head_after_use = rcon.command("execute if block 2 -60 1 minecraft:straw_bed")?;
    let slept = watcher
        .pump_until(Duration::from_secs(15), &mut |trace| {
            sleeping_pose_seen(trace, watch_mark)
        })
        .await?;
    // Deep sleep after 100 ticks skips the night and wakes the sleeper; give it room.
    session.pump_for(Duration::from_secs(8)).await?;
    watcher.pump_for(Duration::from_millis(500)).await?;
    let mut facts = BTreeSet::from([
        format!("slept pose: {slept}"),
        format!("pos before use: {pos_before}"),
        format!("pos after use: {pos_after_use}"),
        format!("head straw after use: {head_after_use}"),
        format!("setup answers: {setup_answers:?}"),
    ]);
    for chat in session.trace().system_chats_since(mark)? {
        if chat.overlay {
            facts.insert(format!("overlay: {}", chat.plain()));
        }
    }
    for chat in session.trace().system_chats_since(mark)? {
        facts.insert(format!("chat {}: {}", chat.overlay, chat.plain()));
    }
    facts.insert(format!(
        "head block updates (watcher): {:?}",
        watcher
            .trace()
            .play_since_name(watch_mark, "minecraft:block_update")
            .filter_map(|packet| decode::<BlockUpdate>(packet).ok())
            .filter(|update| update.pos == head)
            .map(|update| update.state.0)
            .collect::<Vec<_>>()
    ));
    facts.insert(format!(
        "positions since use: {:?}",
        session
            .trace()
            .play_since_name(mark, "minecraft:player_position")
            .filter_map(|packet| decode_in::<PlayerPosition>(session.trace().version, packet).ok())
            .map(|position| (position.x, position.y, position.z))
            .collect::<Vec<_>>()
    ));
    let head_air = rcon.command("execute if block 2 -60 1 minecraft:air")?;
    facts.insert(format!("head is air after wake: {head_air}"));
    let foot_straw = rcon.command("execute if block 2 -60 0 minecraft:straw_bed")?;
    facts.insert(format!("foot still straw: {foot_straw}"));
    let statistic = rcon.command("scoreboard players get Alpha straw")?;
    facts.insert(format!("straw bed statistic: {statistic}"));
    // The clock was set to 13000 of the first day; a skipped night ends at the next morning.
    let time = rcon.command("time query time")?;
    let ticks: i64 = time
        .split(|c: char| !c.is_ascii_digit())
        .rfind(|word| !word.is_empty())
        .and_then(|word| word.parse().ok())
        .ok_or_else(|| anyhow::anyhow!("time query time answered {time:?}"))?;
    facts.insert(format!("night skipped: {}", ticks >= 24000));
    session.disconnect().await?;
    Ok(facts)
}

/// Sleeping in a straw bed (26.4 only) against the official 26.4 server: the pose, the
/// action bar, the straw statistic, the skipped night and the bed destroyed on leave.
#[test]
fn straw_bed_sleep_matches_the_vanilla_26_4_server() {
    let runtime = runtime();
    let (dir, jar) = plank_testkit::vanilla::runtime(plank_data::GameVersion::V26_4);
    let world = TempWorld::empty().unwrap();
    let props = PaperProps::flat(4).with_vanilla(&dir, &jar);
    let vanilla = ThrowawayPaper::start(world.path(), &props).expect("start vanilla 26.4");
    let mut vanilla_rcon = vanilla
        .rcon_target()
        .wait_ready(Duration::from_secs(60))
        .expect("vanilla RCON");
    let vanilla_facts = runtime.block_on(straw_bed_facts(vanilla.addr(), &mut vanilla_rcon));
    drop(vanilla);

    let (plank, mut plank_rcon) = start_plank_26_4(4);
    let plank_facts = runtime.block_on(straw_bed_facts(plank.local_addr(), &mut plank_rcon));
    plank.shutdown();

    let vanilla_facts = vanilla_facts.expect("the vanilla straw bed sleep");
    let plank_facts = plank_facts.expect("the Plank straw bed sleep");
    println!("vanilla facts: {vanilla_facts:?}\nplank facts: {plank_facts:?}");
    assert_eq!(plank_facts, vanilla_facts, "straw bed sleep facts");
    assert!(
        plank_facts.contains("slept pose: true"),
        "the player actually slept: {plank_facts:?}"
    );
    assert!(
        plank_facts.contains("night skipped: true"),
        "the night was skipped: {plank_facts:?}"
    );
    assert!(
        plank_facts
            .iter()
            .any(|fact| fact.starts_with("straw bed statistic: Alpha has 1 ")),
        "the straw bed statistic was counted: {plank_facts:?}"
    );
}

/// What one 26.4 server did with a dispenser firing a snowball that carries a custom
/// inline `dispense_behavior` shoot (power 2, no spread, a configured launch sound):
/// the stack comes from `/give`, is copied into the dispenser, and a redstone block
/// fires it. The facts are the level events at the dispenser, the launch sound at its
/// face, the spawned snowball and whether the dispenser slot is empty afterwards.
#[allow(
    clippy::too_many_lines,
    reason = "one linear session script, step by step"
)]
async fn custom_dispense_facts(
    addr: SocketAddr,
    rcon: &mut Rcon,
) -> anyhow::Result<BTreeSet<String>> {
    rcon.command("gamerule random_tick_speed 0")?;
    let options = LoginOptions::for_version(addr, plank_data::GameVersion::V26_4);
    let mut session = Session::join_with_login(addr, "Alpha", KnownPacks::Echo, &options).await?;
    session.wait_ready().await?;
    session.pump_for(Duration::from_millis(500)).await?;
    session
        .pump_until(Duration::from_secs(30), &mut |trace| {
            chunk_positions(trace).contains(&(0, 0))
        })
        .await?;
    rcon.command("tp Alpha 2.5 -60 2.5")?;
    session.pump_for(Duration::from_secs(1)).await?;
    let dispenser = BlockPos::new(0, -60, 0);
    let mut setup_answers = Vec::new();
    for command in [
        "setblock 0 -60 0 minecraft:dispenser[facing=east]",
        "give Alpha minecraft:snowball[minecraft:dispense_behavior=[{type:\"minecraft:shoot_projectile\",offset:[0.0,0.0,0.0],scale:1.0,uncertainty:0.0,power:2.0,sound:{sound:\"minecraft:entity.firework_rocket.launch\",volume:0.5,pitch:1.0}}]] 1",
        "item replace block 0 -60 0 container.0 from entity Alpha hotbar.0",
    ] {
        setup_answers.push(rcon.command(command)?);
    }
    // A refused setup command (a parse error on either server) fails here, with its answer.
    for answer in &setup_answers {
        let lower = answer.to_ascii_lowercase();
        assert!(
            !lower.contains("unknown")
                && !lower.contains("invalid")
                && !lower.contains("expected")
                && !lower.contains("failed"),
            "setup refused: {setup_answers:?}"
        );
    }
    session.pump_for(Duration::from_millis(500)).await?;
    let mark = session.mark();
    rcon.command("setblock -1 -60 0 minecraft:redstone_block")?;
    // The launch sound at the dispenser's face (fixed point (8, -476, 4)) is the firing.
    let fired = session
        .pump_until(Duration::from_secs(15), &mut |trace| {
            trace
                .play_since_name(mark, "minecraft:sound")
                .filter_map(|packet| {
                    decode_in::<Sound>(plank_data::GameVersion::V26_4, packet).ok()
                })
                .any(|sound| (sound.x, sound.y, sound.z) == (8, -476, 4))
        })
        .await?;
    assert!(fired, "the launch sound never arrived");
    session.pump_for(Duration::from_millis(300)).await?;

    let mut facts = BTreeSet::new();
    let trace = session.trace();
    for packet in trace.play_since_name(mark, "minecraft:level_event") {
        if let Ok(event) = decode_in::<LevelEvent>(plank_data::GameVersion::V26_4, packet)
            && event.pos == dispenser
        {
            facts.insert(format!("level_event {} data {}", event.event, event.data));
        }
    }
    for packet in trace.play_since_name(mark, "minecraft:sound") {
        if let Ok(sound) = decode_in::<Sound>(plank_data::GameVersion::V26_4, packet)
            && (sound.x, sound.y, sound.z) == (8, -476, 4)
        {
            let name = match &sound.sound {
                plank_protocol::packets::play::SoundEventRef::Registry(id) => u32::try_from(*id)
                    .ok()
                    .and_then(|id| plank_items::registry::entry_of("minecraft:sound_event", id))
                    .map_or_else(|| format!("#{id}"), str::to_owned),
                plank_protocol::packets::play::SoundEventRef::Direct { location, .. } => {
                    location.to_string()
                }
            };
            facts.insert(format!(
                "sound {name} source{} at ({}, {}, {}) volume {} pitch {}",
                sound.source.0,
                f64::from(sound.x) / 8.0,
                f64::from(sound.y) / 8.0,
                f64::from(sound.z) / 8.0,
                sound.volume,
                sound.pitch,
            ));
        }
    }
    for packet in trace.play_since_name(mark, "minecraft:add_entity") {
        if let Ok(entity) = decode_in::<AddEntity>(plank_data::GameVersion::V26_4, packet)
            && let Some(name) = u32::try_from(entity.entity_type.0)
                .ok()
                .and_then(|id| plank_items::registry::entry_of("minecraft:entity_type", id))
            && name == "minecraft:snowball"
        {
            facts.insert(format!(
                "add_entity {name} at ({}, {}, {})",
                entity.x, entity.y, entity.z
            ));
        }
    }
    // The dispenser is empty now: open it with an empty main hand and read slot 0.
    rcon.command("item replace entity Alpha weapon.mainhand with minecraft:air")?;
    session.pump_for(Duration::from_millis(300)).await?;
    let open_mark = session.mark();
    session
        .use_item_on(
            InteractionHand::MainHand,
            dispenser,
            direction::UP,
            [0.5, 1.0, 0.5],
        )
        .await?;
    let opened = session
        .pump_until(Duration::from_secs(15), &mut |trace| {
            trace
                .play_since_name(open_mark, "minecraft:open_screen")
                .next()
                .is_some()
        })
        .await?;
    assert!(opened, "the dispenser never opened");
    let open: OpenScreen = decode(
        session
            .trace()
            .play_since_name(open_mark, "minecraft:open_screen")
            .next()
            .expect("the dispenser opened"),
    )
    .unwrap();
    session.pump_for(Duration::from_millis(300)).await?;
    let slot0 = session.menu_view().unwrap().slot(open.container_id.0, 0);
    facts.insert(format!("slot0 empty: {}", slot0.is_empty()));
    session.close(open.container_id.0).await?;
    session.disconnect().await?;
    Ok(facts)
}

/// A custom inline `dispense_behavior` shot from a dispenser (26.4 only) against the
/// official 26.4 server: the configured launch sound and the snowball a block out with
/// power 2, and the dispenser slot emptied.
#[test]
fn custom_dispense_behavior_matches_the_vanilla_26_4_server() {
    let runtime = runtime();
    let (dir, jar) = plank_testkit::vanilla::runtime(plank_data::GameVersion::V26_4);
    let world = TempWorld::empty().unwrap();
    let props = PaperProps::flat(4).with_vanilla(&dir, &jar);
    let vanilla = ThrowawayPaper::start(world.path(), &props).expect("start vanilla 26.4");
    let mut vanilla_rcon = vanilla
        .rcon_target()
        .wait_ready(Duration::from_secs(60))
        .expect("vanilla RCON");
    let vanilla_facts = runtime.block_on(custom_dispense_facts(vanilla.addr(), &mut vanilla_rcon));
    drop(vanilla);

    let (plank, mut plank_rcon) = start_plank_26_4(4);
    let plank_facts = runtime.block_on(custom_dispense_facts(plank.local_addr(), &mut plank_rcon));
    plank.shutdown();

    let vanilla_facts = vanilla_facts.expect("the vanilla custom dispense");
    let plank_facts = plank_facts.expect("the Plank custom dispense");
    println!("vanilla facts: {vanilla_facts:?}\nplank facts: {plank_facts:?}");
    assert!(
        vanilla_facts.contains(
            "sound minecraft:entity.firework_rocket.launch source4 at (1, -59.5, 0.5) volume 0.5 pitch 1"
        ),
        "the configured launch sound fired: {vanilla_facts:?}"
    );
    assert!(
        vanilla_facts.contains("add_entity minecraft:snowball at (1.5, -59.5, 0.5)"),
        "the snowball spawned a block out: {vanilla_facts:?}"
    );
    assert_eq!(plank_facts, vanilla_facts, "custom dispense facts");
}

/// The position a dead player respawns at on a 26.4 server whose default game mode is
/// adventure: no `respawn_radius` walk, the spawn column itself.
async fn adventure_respawn_position(
    addr: SocketAddr,
    rcon: &mut Rcon,
) -> anyhow::Result<(f64, f64, f64)> {
    rcon.command("gamerule respawn_radius 10")?;
    let options = LoginOptions::for_version(addr, plank_data::GameVersion::V26_4);
    let mut session = Session::join_with_login(addr, "Alpha", KnownPacks::Echo, &options).await?;
    session.wait_ready().await?;
    session.pump_for(Duration::from_millis(500)).await?;
    session
        .pump_until(Duration::from_secs(30), &mut |trace| {
            chunk_positions(trace).contains(&(0, 0))
        })
        .await?;
    let mark = session.mark();
    rcon.command("kill Alpha")?;
    session
        .pump_until(Duration::from_secs(15), &mut |trace| {
            trace
                .play_since_name(mark, "minecraft:respawn")
                .next()
                .is_some()
        })
        .await?;
    session
        .pump_until(Duration::from_secs(15), &mut |trace| {
            trace
                .play_since_name(mark, "minecraft:player_position")
                .next()
                .is_some()
        })
        .await?;
    session.pump_for(Duration::from_millis(500)).await?;
    let position = session
        .trace()
        .play_since_name(mark, "minecraft:player_position")
        .filter_map(|packet| decode::<PlayerPosition>(packet).ok())
        .last()
        .expect("the respawn position packet");
    session.disconnect().await?;
    Ok((position.x, position.y, position.z))
}

/// With `gamemode=adventure` as the default, a death respawn lands on the spawn column
/// (the height fix-up), never scattered by `respawn_radius`: Paper 26.4 and Plank agree.
#[test]
fn adventure_default_respawn_matches_paper_26_4() {
    let runtime = runtime();
    ensure_paper_26_4().expect("the Paper 26.4 reference container (runtime source)");
    let world = TempWorld::empty().unwrap();
    let props = paper_26_4_props(4).with("gamemode", "adventure");
    let paper = ThrowawayPaper::start(world.path(), &props).expect("start adventure Paper 26.4");
    let mut paper_rcon = paper
        .rcon_target()
        .wait_ready(Duration::from_secs(60))
        .expect("Paper RCON");
    let paper_position =
        runtime.block_on(adventure_respawn_position(paper.addr(), &mut paper_rcon));
    drop(paper);

    let plank_world = TempWorld::empty().unwrap();
    let mut settings = reference_settings();
    settings.view_distance = 4;
    settings.simulation_distance = 4;
    settings.spawn_protection = 0;
    settings.game_mode = plank_types::GameMode::Adventure;
    let config = plank_server::WorldConfig {
        allow_end: true,
        ..reference_world(plank_world.path())
    };
    let mut plank_config = PlankConfig::default();
    plank_config.world.game_version = plank_data::GameVersion::V26_4;
    let mut launch =
        launch_config_with(&plank_world, settings, config, Some(256), plank_config).unwrap();
    launch.rcon = Some(RconSettings {
        bind: "127.0.0.1:0".parse().unwrap(),
        password: THROWAWAY_RCON_PASSWORD.to_owned(),
    });
    let plank = start_plank_launch(plank_world, launch).unwrap();
    let mut plank_rcon = RconTarget::new(plank.rcon_addr().unwrap(), THROWAWAY_RCON_PASSWORD)
        .wait_ready(Duration::from_secs(60))
        .expect("Plank RCON");
    let plank_position = runtime.block_on(adventure_respawn_position(
        plank.local_addr(),
        &mut plank_rcon,
    ));
    plank.shutdown();

    let paper_position = paper_position.expect("the Paper adventure respawn");
    let plank_position = plank_position.expect("the Plank adventure respawn");
    println!("paper: {paper_position:?}\nplank: {plank_position:?}");
    assert_eq!(plank_position.0, 0.5, "on the spawn column, not scattered");
    assert_eq!(plank_position.2, 0.5, "on the spawn column, not scattered");
    assert_eq!(plank_position, paper_position, "respawn positions agree");
}

#[test]
fn paper_26_4_reference_chat_and_disconnect() {
    let addr = ensure_paper_26_4().expect("Paper 26.4 reference server");
    let login = LoginOptions::for_version(addr, plank_data::GameVersion::V26_4);
    let mut last = None;
    for attempt in 0..2 {
        let result = runtime().block_on(async {
            let mut session = Session::join_login(addr, "Ref264Chat", &login).await?;
            let replies = session.run_command("list").await?;
            assert!(
                !replies.is_empty(),
                "the server answered the chat command with system chat"
            );
            let trace = session.disconnect().await?;
            assert_eq!(trace.version, plank_data::GameVersion::V26_4);
            Ok::<(), anyhow::Error>(())
        });
        match result {
            Ok(()) => return,
            Err(error) if attempt == 0 && error.to_string().contains("Connection throttled") => {
                last = Some(error);
                std::thread::sleep(std::time::Duration::from_secs(5));
            }
            Err(error) => panic!("join Paper 26.4 chat: {error:#}"),
        }
    }
    panic!("join Paper 26.4 chat failed: {last:?}");
}

/// The same 26.4 client joins Plank and the Paper 26.4 reference: both finish the login with the
/// offline profile, negotiate compression, send the required configuration packets and enter
/// play with the login packet and a chunk.
#[test]
fn plank_26_4_joins_like_the_paper_reference() {
    let paper_addr = ensure_paper_26_4().expect("Paper 26.4 reference server");
    let paper = join_paper_26_4(paper_addr, "Ref264", 1);

    let plank_server = start_plank_for_version(Some(256), plank_data::GameVersion::V26_4)
        .expect("start Plank 26.4");
    let plank = runtime()
        .block_on(TestClient::join_26_4(
            plank_server.local_addr(),
            "Ref264",
            1,
        ))
        .expect("join Plank 26.4");
    plank_server.shutdown();

    for (name, trace) in [("Paper", &paper), ("Plank", &plank)] {
        assert_eq!(trace.version, plank_data::GameVersion::V26_4, "{name}");
        assert_eq!(
            trace.uuid,
            Some(plank_types::offline_uuid("Ref264")),
            "{name}: offline profile"
        );
        assert!(trace.chunks >= 1, "{name}: a chunk");
        let configuration: Vec<_> = trace
            .in_state(State::Configuration)
            .map(|packet| packet.name_for(trace.version))
            .collect();
        for expected in [
            "minecraft:select_known_packs",
            "minecraft:registry_data",
            "minecraft:update_tags",
            "minecraft:finish_configuration",
        ] {
            assert!(
                configuration.contains(&expected),
                "{name}: configuration sent {expected}: {configuration:#?}"
            );
        }
        let play: Vec<_> = trace
            .in_state(State::Play)
            .map(|packet| packet.name_for(trace.version))
            .take(20)
            .collect();
        assert!(
            play.contains(&"minecraft:login"),
            "{name}: play login in {play:#?}"
        );
        let finished = trace
            .in_state(State::Login)
            .find(|packet| packet.name_for(trace.version) == "minecraft:login_finished")
            .expect("login_finished");
        let v26_4::LoginFinished { options, .. } =
            plank_protocol::decode_exact(&finished.body).expect("decode login_finished");
        assert!(options.is_compression(), "{name}: compression announced");
    }
}

#[test]
fn paper_26_4_online_key_exchange_is_accepted() {
    let addr = ensure_paper_26_4_online().expect("online Paper 26.4 reference");
    let login = LoginOptions {
        encryption: true,
        ..LoginOptions::for_version(addr, plank_data::GameVersion::V26_4)
            .with_client_key([0x42; 32])
    };
    let error = runtime()
        .block_on(TestClient::join_with_login(
            addr,
            "Ref264Online",
            1,
            KnownPacks::Echo,
            &login,
        ))
        .expect_err("no Mojang session, so the login cannot finish");
    println!("online 26.4 error: {error:#}");
    let logs = std::process::Command::new("docker")
        .args([
            "logs",
            "--tail",
            "120",
            plank_testkit::harness::PAPER_26_4_ONLINE_CONTAINER,
        ])
        .output()
        .expect("docker logs");
    println!("{}", String::from_utf8_lossy(&logs.stdout));
    println!("{}", String::from_utf8_lossy(&logs.stderr));
    let kicked = error
        .downcast_ref::<Kicked>()
        .expect("the server refuses the unauthenticated login");
    println!("online 26.4 refusal: {} ({:?})", kicked.reason, kicked.json);
    assert!(
        kicked.reason.contains("authservers_down")
            || kicked.reason.contains("unverified_username")
            || kicked.reason.contains("Failed to verify username"),
        "the server accepted the key signature and failed at the session check, got {:?}",
        kicked.reason
    );
}

// =============================================================================================
// A full 26.4 session against Paper 26.4 and Plank 26.4
// =============================================================================================

/// What one 26.4 session observed, one field per compared step.
///
/// Every field is built from a packet the server really sent: a missing event panics inside
/// [`play_session`], so comparing two `Facts` never compares two absences.
#[derive(Debug)]
struct Facts {
    status_name: String,
    status_protocol: i32,
    registries: BTreeMap<String, Vec<String>>,
    tags: BTreeMap<String, BTreeMap<String, Vec<i32>>>,
    features: Vec<String>,
    known_packs: Vec<(String, String, String)>,
    chunk: ChunkView,
    chunk_blocks: BTreeSet<String>,
    correction: PlayerPosition,
    chat: Vec<(Option<String>, String)>,
    chat_signed: Vec<(Option<String>, String)>,
    placed: i32,
    broken: i32,
    inventory_hotbar_after: ItemStack,
    inventory_moved_to: usize,
    chest_menu_type: i32,
    chest_slot: ItemStack,
    chest_hotbar: ItemStack,
    ice_ball_golem_health: String,
    frostbite_spawn_health: String,
    frostbite_loot: String,
    respawn: (String, i32, bool, i64, i32, u8),
}

/// An in-process Plank 26.4 with RCON on a fresh flat world (the reference settings and seed).
pub(crate) fn start_plank_26_4(view_distance: u8) -> (PlankUnderTest, Rcon) {
    let world = TempWorld::empty().unwrap();
    let mut settings = reference_settings();
    settings.view_distance = view_distance;
    settings.simulation_distance = view_distance;
    settings.spawn_protection = 0;
    // Paper 26.4's reference lists the overworld and the end (its bukkit allow-end setting
    // no longer removes the end level), so the Plank side enables the end as well.
    let config = plank_server::WorldConfig {
        allow_end: true,
        ..reference_world(world.path())
    };
    let mut plank = PlankConfig::default();
    plank.world.game_version = plank_data::GameVersion::V26_4;
    let mut launch = launch_config_with(&world, settings, config, Some(256), plank).unwrap();
    launch.rcon = Some(RconSettings {
        bind: "127.0.0.1:0".parse().unwrap(),
        password: THROWAWAY_RCON_PASSWORD.to_owned(),
    });
    let server = start_plank_launch(world, launch).unwrap();
    let target = RconTarget::new(server.rcon_addr().unwrap(), THROWAWAY_RCON_PASSWORD);
    let rcon = target.wait_ready(Duration::from_secs(60)).unwrap();
    (server, rcon)
}

/// A throwaway Paper 26.4 (fresh flat world, reference seed) with RCON, its runtime copied
/// from the 26.4 reference container.
pub(crate) fn start_paper_26_4(view_distance: u8) -> (ThrowawayPaper, Rcon) {
    ensure_paper_26_4().expect("the Paper 26.4 reference container (runtime source)");
    let world = TempWorld::empty().unwrap();
    let paper = ThrowawayPaper::start(world.path(), &paper_26_4_props(view_distance))
        .expect("start a throwaway Paper 26.4");
    let rcon = paper
        .rcon_target()
        .wait_ready(Duration::from_secs(60))
        .expect("Paper RCON");
    (paper, rcon)
}

/// The last `block_update` for `pos` after `from`, or `None` when the server never sent one.
fn block_update_at(trace: &JoinTrace, from: usize, pos: BlockPos) -> Option<i32> {
    trace
        .play_since_name(from, "minecraft:block_update")
        .filter_map(|packet| decode::<BlockUpdate>(packet).ok())
        .filter(|update| update.pos == pos)
        .map(|update| update.state.0)
        .last()
}

/// The longest a step of [`play_session`] waits for the server's answer.
const ANSWER: Duration = Duration::from_secs(30);

/// Pumps until `done` holds; fails naming `step` after [`ANSWER`].
async fn wait_until(session: &mut Session, step: &str, mut done: impl FnMut(&Session) -> bool) {
    let deadline = std::time::Instant::now() + ANSWER;
    while !done(session) {
        assert!(
            std::time::Instant::now() < deadline,
            "{step}: no answer in {ANSWER:?}"
        );
        session.pump_for(Duration::from_millis(50)).await.unwrap();
    }
}

/// The stack in `slot` of window `id`, as the server sent it so far.
fn slot_of(session: &Session, id: i32, slot: usize) -> ItemStack {
    session.menu_view().unwrap().slot(id, slot)
}

/// The game time, the last number of the `time query gametime` answer.
fn game_time(rcon: &mut Rcon) -> i64 {
    let answer = rcon.command("time query gametime").unwrap();
    answer
        .split(|c: char| !c.is_ascii_digit())
        .rfind(|word| !word.is_empty())
        .and_then(|word| word.parse().ok())
        .unwrap_or_else(|| panic!("time query gametime answered {answer:?}"))
}

/// The protocol-778 session every compared step runs in: join, configuration, chunk, a
/// corrected movement, chat, creative block place and break, a survival inventory click, a
/// chest click, and death and respawn. Panics with the step name when a server does not do it.
#[allow(
    clippy::too_many_lines,
    reason = "one linear session script, step by step"
)]
async fn play_session(who: &str, addr: SocketAddr, rcon: &mut Rcon) -> (Facts, Login) {
    for rule in [
        "gamerule spawn_mobs false",
        "gamerule spawn_monsters false",
        "gamerule mob_drops false",
        "gamerule respawn_radius 0",
        "gamerule random_tick_speed 0",
        "gamerule mob_griefing false",
        "weather clear 1000000",
        "kill @e[type=!minecraft:player]",
    ] {
        rcon.command(rule).unwrap();
    }

    // Status advertises the configured version (the protocol is compared with Paper; the
    // version name is Paper's own string there, so it is asserted only for Plank by the test).
    let options = LoginOptions::for_version(addr, plank_data::GameVersion::V26_4);
    let status = TestClient::status_with(addr, &options).await.unwrap();
    assert!(status.pong_matches, "status pong");
    let status_name = status.json["version"]["name"].as_str().unwrap().to_owned();
    let status_protocol =
        i32::try_from(status.json["version"]["protocol"].as_i64().unwrap()).unwrap();

    let mut session = Session::join_with_login(addr, "Alpha", KnownPacks::Echo, &options)
        .await
        .expect("join the 26.4 server");
    session.wait_ready().await.unwrap();
    // The confirmation is sent, not necessarily processed yet: give the server a tick or two
    // before a movement packet that it would otherwise ignore as unconfirmed.
    session.pump_for(Duration::from_millis(500)).await.unwrap();
    let arrived = session
        .pump_until(Duration::from_secs(30), &mut |trace| {
            chunk_positions(trace).contains(&(0, 0))
        })
        .await
        .unwrap();
    assert!(
        arrived,
        "chunk (0, 0) arrived on {addr}: got {:?}",
        chunk_positions(session.trace())
    );

    // Configuration and join, from the trace.
    let (login, registries, tags, features, known_packs, chunk) = {
        let trace = session.trace();
        let login: Login = decode_in(
            plank_data::GameVersion::V26_4,
            trace
                .first_named(State::Play, "minecraft:login")
                .expect("the play login packet"),
        )
        .unwrap();
        let registries: BTreeMap<String, Vec<String>> = trace::registries(trace)
            .unwrap()
            .into_iter()
            .map(|(name, data)| {
                // Paper registers a few entries of its own (e.g. `paper:raw` chat type), a
                // documented known difference; every other entry and its order is compared.
                let entries = data
                    .entries
                    .into_iter()
                    .filter(|e| e.id.namespace() != "paper")
                    .map(|e| e.id.to_string())
                    .collect();
                (name, entries)
            })
            .collect();
        assert!(
            registries.contains_key("minecraft:dimension_type"),
            "the configuration sent the dimension type registry: {:?}",
            registries.keys().collect::<Vec<_>>()
        );
        let tags = trace::tags(trace).unwrap();
        assert!(
            tags.contains_key("minecraft:block"),
            "the configuration sent block tags"
        );
        let features: Vec<String> = trace
            .in_state(State::Configuration)
            .filter(|packet| packet.name_for(trace.version) == "minecraft:update_enabled_features")
            .flat_map(|packet| decode::<UpdateEnabledFeatures>(packet).unwrap().features)
            .map(|feature| feature.to_string())
            .collect();
        assert!(
            features
                .iter()
                .any(|feature| feature == "minecraft:vanilla"),
            "the configuration enabled the vanilla feature flag: {features:?}"
        );
        let known_packs: Vec<(String, String, String)> = trace
            .in_state(State::Configuration)
            .filter(|packet| packet.name_for(trace.version) == "minecraft:select_known_packs")
            .flat_map(|packet| decode::<SelectKnownPacksRequest>(packet).unwrap().packs)
            .map(|pack| (pack.namespace, pack.id, pack.version))
            .collect();
        assert_eq!(
            known_packs,
            [(
                "minecraft".to_owned(),
                "core".to_owned(),
                plank_data::GameVersion::V26_4.release_name().to_owned()
            )],
            "the configuration offers the core pack of the release the client speaks"
        );
        let chunk = trace
            .in_state(State::Play)
            .filter(|packet| packet.name_for(trace.version) == "minecraft:level_chunk_with_light")
            .find_map(|packet| {
                let chunk: LevelChunkWithLight = decode(packet).ok()?;
                (chunk.x == 0 && chunk.z == 0)
                    .then(|| ChunkView::from_packet(&chunk, OVERWORLD_SECTIONS).unwrap())
            })
            .expect("chunk (0, 0)");
        (login, registries, tags, features, known_packs, chunk)
    };

    // The 26.4 block palette: every state id of the chunk resolves in the 26.4 block table,
    // and the flat layers are really there.
    let mut chunk_blocks = BTreeSet::new();
    for &id in chunk
        .sections
        .iter()
        .flat_map(|section| section.blocks.iter())
    {
        let state = u16::try_from(id).expect("a chunk state id fits the 26.4 block table");
        let block = plank_data::blocks::block_of_state(state)
            .unwrap_or_else(|| panic!("chunk state {state} is a 26.4 block"));
        chunk_blocks.insert(block.name.to_owned());
    }
    for expected in ["minecraft:bedrock", "minecraft:grass_block"] {
        assert!(
            chunk_blocks.contains(expected),
            "the chunk contains {expected}: {chunk_blocks:?}"
        );
    }

    // Chat: the /list answer comes back as system chat. It also proves the server is
    // processing this connection before the movement check below. Paper only lets operators
    // run /list, so the player is one on both servers.
    rcon.command("op Alpha").unwrap();
    session.pump_until_quiet(QUIET, MAX).await.unwrap();
    let render =
        |message: &SystemMessage| (message.translate_key().map(str::to_owned), message.plain());
    let chat: Vec<(Option<String>, String)> = session
        .run_command("list")
        .await
        .unwrap()
        .iter()
        .map(render)
        .collect();
    assert!(!chat.is_empty(), "the server answered /list");
    // The signed form too (the 26.4 client sends it for commands typed in chat).
    let mark = session.mark();
    session.send_signed_command("list").await.unwrap();
    wait_until(&mut session, &format!("{who}: signed /list"), |session| {
        !session.trace().system_chats_since(mark).unwrap().is_empty()
    })
    .await;
    session
        .pump_until_quiet(Duration::from_millis(500), Duration::from_secs(10))
        .await
        .unwrap();
    let chat_signed: Vec<(Option<String>, String)> = session
        .trace()
        .system_chats_since(mark)
        .unwrap()
        .iter()
        .map(render)
        .collect();
    assert!(
        !chat_signed.is_empty(),
        "the server answered the signed /list"
    );

    // Movement: a jump of 11 blocks and 60 up in one tick is corrected back to the spawn
    // position (the movement cases' scenario, which Paper corrects too).
    let spawn = session.position().expect("the spawn teleport");
    let mark = session.mark();
    session
        .move_to(spawn[0] + 11.0, spawn[1] + 60.0, spawn[2])
        .await
        .unwrap();
    session
        .pump_until(ANSWER, &mut |trace| {
            trace
                .play_since_name(mark, "minecraft:player_position")
                .next()
                .is_some()
        })
        .await
        .unwrap();
    session.pump_until_quiet(QUIET, MAX).await.unwrap();
    let corrected = session
        .trace()
        .play_since_name(mark, "minecraft:player_position")
        .next();
    let correction: PlayerPosition = match corrected {
        Some(packet) => decode(packet).unwrap(),
        None => panic!(
            "no correction on {who} {addr} after a move of 11 blocks: {:?}",
            session.trace().packets[mark..]
                .iter()
                .filter(|packet| packet.state == State::Play)
                .map(|packet| packet.name_for(session.trace().version))
                .collect::<Vec<_>>()
        ),
    };

    // Block place and break as a creative player.
    rcon.command("gamemode creative Alpha").unwrap();
    session.pump_until_quiet(QUIET, MAX).await.unwrap();
    session
        .creative_slot(36, &stacks::stack("stone", 64).unwrap())
        .await
        .unwrap();
    session.set_carried_item(0).await.unwrap();
    session.pump_until_quiet(QUIET, MAX).await.unwrap();
    let target = BlockPos::new(2, -60, 0);
    let mark = session.mark();
    session
        .place_against(BlockPos::new(2, -61, 0), direction::UP)
        .await
        .unwrap();
    // The answer itself, then the quiet: under load it can take longer than the quiet.
    session
        .pump_until(MAX, &mut |t| block_update_at(t, mark, target).is_some())
        .await
        .unwrap();
    session.pump_until_quiet(QUIET, MAX).await.unwrap();
    let placed = block_update_at(session.trace(), mark, target)
        .unwrap_or_else(|| panic!("{who} sent no update of the placed block"));
    assert_ne!(placed, 0, "placing left a block");
    assert_eq!(
        plank_data::blocks::block_of_state(u16::try_from(placed).unwrap()).map(|b| b.name),
        Some("minecraft:stone"),
        "the placed state is stone"
    );
    let mark = session.mark();
    session.start_dig(target, direction::NORTH).await.unwrap();
    // The answer itself, then the quiet: under load it can take longer than the quiet.
    session
        .pump_until(MAX, &mut |t| block_update_at(t, mark, target).is_some())
        .await
        .unwrap();
    session.pump_until_quiet(QUIET, MAX).await.unwrap();
    let broken = block_update_at(session.trace(), mark, target)
        .unwrap_or_else(|| panic!("{who} sent no update of the broken block"));
    assert_eq!(broken, 0, "breaking leaves air");

    // Inventory: a shift click in window 0 moves the dirt from the hotbar to the first
    // free main-inventory slot, and both servers answer with the changed slots.
    rcon.command("gamemode survival Alpha").unwrap();
    rcon.command("clear Alpha").unwrap();
    rcon.command("item replace entity Alpha hotbar.0 with minecraft:dirt 5")
        .unwrap();
    let dirt = stacks::stack("dirt", 5).unwrap();
    wait_until(
        &mut session,
        &format!("{who}: dirt in the hotbar"),
        |session| slot_of(session, 0, 36) == dirt,
    )
    .await;
    session.pump_until_quiet(QUIET, MAX).await.unwrap();
    assert_eq!(
        session.menu_view().unwrap().slot(0, 36),
        dirt,
        "the dirt is in hotbar 0"
    );
    session
        .click(
            // Blind: predict nothing, so the server answers every slot it changed.
            &Click::pickup(0, 36, 0).input(ClickType::QuickMove),
        )
        .await
        .unwrap();
    wait_until(&mut session, &format!("{who}: shift click"), |session| {
        let slots = &session.menu_view().unwrap().menus[&0].slots;
        slots[36] == ItemStack::EMPTY && slots.contains(&dirt)
    })
    .await;
    session.pump_until_quiet(QUIET, MAX).await.unwrap();
    let slots = session.menu_view().unwrap().menus[&0].slots.clone();
    let inventory_hotbar_after = slots[36].clone();
    let inventory_moved_to = slots
        .iter()
        .position(|stack| *stack == dirt)
        .expect("the shift click moved the dirt inside window 0");
    assert_eq!(
        inventory_hotbar_after,
        ItemStack::EMPTY,
        "the shift click emptied the hotbar"
    );

    // Container: open a chest and shift the dirt from the hotbar into it.
    rcon.command("setblock 3 -60 3 minecraft:chest").unwrap();
    rcon.command("item replace entity Alpha hotbar.0 with minecraft:dirt 5")
        .unwrap();
    wait_until(
        &mut session,
        &format!("{who}: dirt for the chest"),
        |session| slot_of(session, 0, 36) == dirt,
    )
    .await;
    session.pump_until_quiet(QUIET, MAX).await.unwrap();
    let mark = session.mark();
    session
        .use_item_on(
            InteractionHand::MainHand,
            BlockPos::new(3, -60, 3),
            direction::UP,
            [0.5, 1.0, 0.5],
        )
        .await
        .unwrap();
    session
        .pump_until(ANSWER, &mut |trace| {
            trace
                .play_since_name(mark, "minecraft:open_screen")
                .next()
                .is_some()
        })
        .await
        .unwrap();
    session.pump_until_quiet(QUIET, MAX).await.unwrap();
    let open: OpenScreen = decode(
        session
            .trace()
            .play_since_name(mark, "minecraft:open_screen")
            .next()
            .unwrap_or_else(|| panic!("{who}: the chest did not open")),
    )
    .unwrap();
    // The chest menu holds 27 chest slots, then the main inventory, then the hotbar at 54.
    wait_until(&mut session, &format!("{who}: chest content"), |session| {
        slot_of(session, open.container_id.0, 54) == dirt
    })
    .await;
    session
        .click(&Click::pickup(open.container_id.0, 54, 0).input(ClickType::QuickMove))
        .await
        .unwrap();
    // Wait for the server's answer itself: a quiet gap is not proof that a loaded
    // server has already handled the click.
    wait_until(
        &mut session,
        &format!("{who}: dirt into the chest"),
        |session| slot_of(session, open.container_id.0, 0) == dirt,
    )
    .await;
    session.pump_until_quiet(QUIET, MAX).await.unwrap();
    let view = session.menu_view().unwrap();
    let chest_slot = view.slot(open.container_id.0, 0);
    let chest_hotbar = view.slot(open.container_id.0, 54);
    assert_eq!(
        chest_slot, dirt,
        "the shift click put the dirt into the chest"
    );
    assert_eq!(chest_hotbar, ItemStack::EMPTY, "the dirt left the hotbar");
    session.close(open.container_id.0).await.unwrap();
    session.pump_until_quiet(QUIET, MAX).await.unwrap();

    // The player's ice ball: an iron golem three blocks east is hit, its health drops. The
    // throw is the item use (the ice ball's item), so this steps the item, the projectile and
    // the hurt on both servers.
    rcon.command("give Alpha minecraft:ice_ball").unwrap();
    rcon.command(
        "summon minecraft:iron_golem 3.5 -60 0.5 {NoAI:1b,NoGravity:1b,PersistenceRequired:1b}",
    )
    .unwrap();
    let ice_ball = stacks::stack("ice_ball", 1).unwrap();
    wait_until(
        &mut session,
        &format!("{who}: ice ball in hand"),
        |session| slot_of(session, 0, 36) == ice_ball,
    )
    .await;
    session.pump_until_quiet(QUIET, MAX).await.unwrap();
    session
        .use_item(InteractionHand::MainHand, -90.0, 10.0)
        .await
        .unwrap();
    let deadline = std::time::Instant::now() + ANSWER;
    let ice_ball_golem_health = loop {
        let health = rcon
            .command("data get entity @e[type=minecraft:iron_golem,limit=1] Health")
            .unwrap();
        if !health.contains("100.0f") {
            break health;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "{who}: the ice ball never hurt the golem: {health}"
        );
        session.pump_for(Duration::from_millis(50)).await.unwrap();
    };
    rcon.command("kill @e[type=minecraft:iron_golem]").unwrap();

    // The frostbite spawn egg places a frostbite (full 24 health), and twenty killed
    // frostbites drop their loot table's items: over enough kills the set of drops is the same
    // on both servers (the counts are random, the set is not).
    // Midnight: a frostbite is a zombie and burns in the day, which would change its health.
    rcon.command("time set 18000").unwrap();
    rcon.command("setblock 2 -60 2 minecraft:stone").unwrap();
    rcon.command("item replace entity Alpha weapon.mainhand with minecraft:frostbite_spawn_egg")
        .unwrap();
    let egg = stacks::stack("frostbite_spawn_egg", 1).unwrap();
    wait_until(
        &mut session,
        &format!("{who}: spawn egg in hand"),
        |session| slot_of(session, 0, 36) == egg,
    )
    .await;
    session.pump_until_quiet(QUIET, MAX).await.unwrap();
    session
        .use_item_on(
            InteractionHand::MainHand,
            BlockPos::new(2, -60, 2),
            direction::UP,
            [0.5, 1.0, 0.5],
        )
        .await
        .unwrap();
    let deadline = std::time::Instant::now() + ANSWER;
    let frostbite_spawn_health = loop {
        let health = rcon
            .command("data get entity @e[type=minecraft:frostbite,limit=1] Health")
            .unwrap();
        // Until the egg's use was handled there is no frostbite to read.
        if health.contains("24.0f") || std::time::Instant::now() >= deadline {
            break health;
        }
        session.pump_for(Duration::from_millis(50)).await.unwrap();
    };
    assert!(
        frostbite_spawn_health.contains("24.0f"),
        "{who}: the spawn egg placed no frostbite: {frostbite_spawn_health}"
    );
    rcon.command("kill @e[type=minecraft:item]").unwrap();
    rcon.command("gamerule mob_drops true").unwrap();
    for _ in 0..20 {
        rcon.command(
            "summon minecraft:frostbite 10.5 -60 10.5 {NoAI:1b,NoGravity:1b,PersistenceRequired:1b}",
        )
        .unwrap();
    }
    rcon.command(
        "item replace entity @e[type=minecraft:frostbite] weapon.mainhand with minecraft:air",
    )
    .unwrap();
    // Out of pickup range: the drops must stay on the ground for the query.
    rcon.command("tp Alpha 20 -60 20").unwrap();
    // `/damage` runs the death pipeline (Plank's `/kill` removes a non-player entity
    // without its loot), and the loot drops while the death animation runs.
    let killed = rcon
        .command("execute as @e[type=minecraft:frostbite] run damage @s 1000 minecraft:generic")
        .unwrap();
    // Past the 20 ticks of the death animation every drop is on the ground.
    let killed_at = game_time(rcon);
    let deadline = std::time::Instant::now() + ANSWER;
    while game_time(rcon) < killed_at + 25 {
        assert!(
            std::time::Instant::now() < deadline,
            "{who}: 25 server ticks after the kill did not pass in {ANSWER:?}"
        );
        session.pump_for(Duration::from_millis(50)).await.unwrap();
    }
    let loot = rcon
        .command("execute as @e[type=minecraft:item] run data get entity @s Item.id")
        .unwrap();
    let frostbite_loot: BTreeSet<String> = loot
        .split('"')
        .filter(|word| word.starts_with("minecraft:"))
        .map(str::to_owned)
        .collect();
    assert!(
        frostbite_loot.contains("minecraft:rotten_flesh")
            && frostbite_loot.contains("minecraft:ice_ball"),
        "the frostbite loot: {loot} (kill: {killed})"
    );
    let frostbite_loot = frostbite_loot.into_iter().collect::<Vec<_>>().join(",");
    rcon.command("gamerule mob_drops false").unwrap();
    rcon.command("kill @e[type=minecraft:item]").unwrap();

    // Death and respawn: the server sends respawn and a fresh play login.
    let mark = session.mark();
    rcon.command("kill Alpha").unwrap();
    let respawned = session
        .pump_until(Duration::from_secs(15), &mut |trace| {
            trace
                .play_since_name(mark, "minecraft:respawn")
                .next()
                .is_some()
        })
        .await
        .unwrap();
    assert!(respawned, "the server respawned the dead player");
    let respawn: Respawn = decode_in(
        plank_data::GameVersion::V26_4,
        session
            .trace()
            .play_since_name(mark, "minecraft:respawn")
            .next()
            .unwrap(),
    )
    .unwrap();
    let respawn = (
        respawn.spawn.dimension.to_string(),
        respawn.spawn.game_mode.0,
        respawn.spawn.is_flat,
        respawn.spawn.hashed_seed,
        respawn.spawn.sea_level.0,
        respawn.data_to_keep,
    );
    // 26.4 re-enters the level after a respawn with the level info it already has: no
    // second play `login`, but a positive health and chunks again.
    let reentered = session
        .pump_until(Duration::from_secs(15), &mut |trace| {
            let alive = trace
                .play_since_name(mark, "minecraft:set_health")
                .filter_map(|packet| decode::<SetHealth>(packet).ok())
                .any(|health| health.health > 0.0);
            let chunks = trace.packets[mark..]
                .iter()
                .filter(|packet| {
                    packet.name_for(trace.version) == "minecraft:level_chunk_with_light"
                })
                .count();
            alive && chunks > 0
        })
        .await
        .unwrap();
    assert!(
        reentered,
        "the respawned player is alive again and gets chunks"
    );
    session.disconnect().await.unwrap();

    (
        Facts {
            status_name,
            status_protocol,
            registries,
            tags,
            features,
            known_packs,
            chunk,
            chunk_blocks,
            correction,
            chat,
            chat_signed,
            placed,
            broken,
            inventory_hotbar_after,
            inventory_moved_to,
            chest_menu_type: open.menu_type.0,
            chest_slot,
            chest_hotbar,
            ice_ball_golem_health,
            frostbite_spawn_health,
            frostbite_loot,
            respawn,
        },
        login,
    )
}

/// One line per differing synchronized registry, naming its first differing entry.
fn registry_differences(
    paper: &BTreeMap<String, Vec<String>>,
    plank: &BTreeMap<String, Vec<String>>,
    differences: &mut Vec<String>,
) {
    for name in paper.keys().chain(plank.keys()).collect::<BTreeSet<_>>() {
        match (paper.get(name), plank.get(name)) {
            (Some(a), Some(b)) if a == b => {}
            (Some(a), Some(b)) => {
                let at = a.iter().zip(b.iter()).position(|(x, y)| x != y);
                differences.push(format!(
                    "registry {name}: Paper {} entries vs Plank {}; first difference at {at:?}: \
                     Paper {:?} vs Plank {:?}",
                    a.len(),
                    b.len(),
                    at.and_then(|i| a.get(i)),
                    at.and_then(|i| b.get(i)),
                ));
            }
            (Some(a), None) => {
                differences.push(format!("registry {name}: only Paper ({} entries)", a.len()));
            }
            (None, Some(b)) => {
                differences.push(format!("registry {name}: only Plank ({} entries)", b.len()));
            }
            (None, None) => unreachable!("the name comes from one of the maps"),
        }
    }
}

/// Up to three differing tags per registry (id counts, not the whole list).
fn tag_differences(
    paper: &BTreeMap<String, BTreeMap<String, Vec<i32>>>,
    plank: &BTreeMap<String, BTreeMap<String, Vec<i32>>>,
    differences: &mut Vec<String>,
) {
    for name in paper.keys().chain(plank.keys()).collect::<BTreeSet<_>>() {
        match (paper.get(name), plank.get(name)) {
            (Some(a), Some(b)) if a == b => {}
            (Some(a), Some(b)) => {
                let mut shown = 0;
                let mut differing = 0;
                for tag in a.keys().chain(b.keys()).collect::<BTreeSet<_>>() {
                    let line = match (a.get(tag), b.get(tag)) {
                        (Some(x), Some(y)) if x == y => None,
                        (Some(x), Some(y)) => Some(format!(
                            "tag {name} {tag}: Paper {} ids vs Plank {} ids",
                            x.len(),
                            y.len()
                        )),
                        (Some(x), None) => {
                            Some(format!("tag {name} {tag}: only Paper ({} ids)", x.len()))
                        }
                        (None, Some(y)) => {
                            Some(format!("tag {name} {tag}: only Plank ({} ids)", y.len()))
                        }
                        (None, None) => None,
                    };
                    if let Some(line) = line {
                        differing += 1;
                        if shown < 3 {
                            shown += 1;
                            differences.push(line);
                        }
                    }
                }
                if differing > shown {
                    differences.push(format!("tags {name}: {differing} tags differ"));
                }
            }
            (Some(a), None) => {
                differences.push(format!("tags {name}: only Paper ({} tags)", a.len()));
            }
            (None, Some(b)) => {
                differences.push(format!("tags {name}: only Plank ({} tags)", b.len()));
            }
            (None, None) => unreachable!("the name comes from one of the maps"),
        }
    }
}

/// Asserts that `paper` and `plank` agree, field by field (chunks and the login packet with
/// their own diff functions, which say what differs).
fn compare_facts(paper: &Facts, plank: &Facts, paper_login: &Login, plank_login: &Login) {
    let mut differences = login_diff(paper_login, plank_login);
    differences.extend(diff_chunk(&paper.chunk, &plank.chunk));
    differences.extend(position_diff(&paper.correction, &plank.correction));
    macro_rules! same {
        ($($field:ident),* $(,)?) => {
            $(
                if paper.$field != plank.$field {
                    differences.push(format!(
                        "{}: Paper {:?} vs Plank {:?}",
                        stringify!($field), paper.$field, plank.$field
                    ));
                }
            )*
        };
    }
    registry_differences(&paper.registries, &plank.registries, &mut differences);
    tag_differences(&paper.tags, &plank.tags, &mut differences);
    same!(
        status_protocol,
        features,
        known_packs,
        chunk_blocks,
        chat,
        chat_signed,
        placed,
        broken,
        inventory_hotbar_after,
        inventory_moved_to,
        chest_menu_type,
        chest_slot,
        chest_hotbar,
        ice_ball_golem_health,
        frostbite_spawn_health,
        frostbite_loot,
        respawn,
    );
    assert!(
        differences.is_empty(),
        "26.4 session differences:\n{}",
        differences.join("\n")
    );
}

/// The whole 26.4 session against a throwaway Paper 26.4 and Plank 26.4: the same client
/// script, the same seed, and every compared value a packet one of the servers really sent.
#[test]
fn full_26_4_session_matches_paper() {
    let runtime = runtime();
    let (paper, mut paper_rcon) = start_paper_26_4(4);
    let (paper_facts, paper_login) =
        runtime.block_on(play_session("Paper", paper.addr(), &mut paper_rcon));
    drop(paper);

    let (plank, mut plank_rcon) = start_plank_26_4(4);
    let (plank_facts, plank_login) =
        runtime.block_on(play_session("Plank", plank.local_addr(), &mut plank_rcon));
    plank.shutdown();

    compare_facts(&paper_facts, &plank_facts, &paper_login, &plank_login);
    assert_eq!(
        plank_facts.status_name,
        plank_data::GameVersion::V26_4.release_name(),
        "Plank's status advertises the canonical release"
    );
    assert_eq!(
        plank_facts.status_protocol,
        plank_data::GameVersion::V26_4.protocol(),
        "Plank's status advertises the canonical protocol"
    );
}

// --- world open and upgrade comparisons -----------------------------------------------

/// The keys allowed to differ at the top level of each compared record, per place, with the
/// reason. A list applies only at its place, and only to the record's own keys (never to a
/// nested compound or to another kind of record).
#[derive(Debug, Default, Clone, Copy)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent switches of one comparison"
)]
struct AllowedDifferences {
    chunk: &'static [(&'static str, &'static str)],
    block_entity: &'static [(&'static str, &'static str)],
    entity: &'static [(&'static str, &'static str)],
    player: &'static [(&'static str, &'static str)],
    saved_data: &'static [(&'static str, &'static str)],
    /// `level.dat` keys allowed to differ (the version stamp).
    level: &'static [(&'static str, &'static str)],
    /// Saved-data files (path suffix, reason) whose counters differ between two runs.
    saved_data_skips: &'static [(&'static str, &'static str)],
    /// Whether the whole chunk record is compared (both sides must then be the same version).
    records: bool,
    /// Whether the 5125 default component sounds are stripped before comparing (a source
    /// world has them absent, an upgraded one has them).
    strip_component_sounds: bool,
    /// Whether a pending block/fluid tick's delay is normalized to 0 before comparing: it
    /// counts down with the ticks of each run, while the tick's kind, position and priority
    /// are compared.
    normalize_tick_delays: bool,
    /// Whether light arrays and light state keys are removed before comparing: light is
    /// recomputed while each server runs, and the block states and biomes are compared exactly.
    normalize_light: bool,
    /// Whether a stored-light difference of a section whose block states are equal fails the
    /// comparison. Proven equal for the upgrade oracle once the source world is at rest.
    light_must_match: bool,
    /// Whether run counters (effect duration, warden timer, experience seed, weather and
    /// clock times, hash-ordered lists) are set to fixed values before comparing.
    normalize_counters: bool,
    /// Whether flowing fluids may differ because each server run ticks them.
    fluids_may_flow: bool,
    /// Whether a terrain chunk missing from the result is tolerated. Only for a comparison
    /// whose "nothing lost" claim is made separately against the original world: a freshly
    /// generated oracle world need not have exactly the chunks of another run.
    allow_missing: bool,
    /// Whether every stored record must be compared (a skipped position fails): the proof
    /// that an upgraded world really runs its retrogen.
    must_compare_all: bool,
}

impl AllowedDifferences {
    const NONE: Self = Self {
        chunk: &[],
        block_entity: &[],
        entity: &[],
        player: &[],
        saved_data: &[],
        level: &[],
        saved_data_skips: &[],
        records: true,
        fluids_may_flow: false,
        strip_component_sounds: false,
        normalize_tick_delays: false,
        normalize_light: false,
        light_must_match: false,
        normalize_counters: false,
        allow_missing: false,
        must_compare_all: false,
    };
}

/// Chunk keys that two server runs necessarily change: ticks, light and save times.
/// Everything else in a chunk record is compared exactly.
const RUNTIME_CHUNK_DIFFERENCES: &[(&str, &str)] = &[
    (
        "LastUpdate",
        "the wall-clock time of each oracle run's save",
    ),
    (
        "InhabitedTime",
        "the chunk accumulates inhabited time while each server runs",
    ),
    (
        "Heightmaps",
        "compared separately below, where every block state of the chunk is equal (they are computed from the blocks)",
    ),
    (
        "block_ticks",
        "pending ticks fire at different times in two runs; the source comparison checks that the upgrade keeps them",
    ),
    (
        "fluid_ticks",
        "pending ticks fire at different times in two runs; the source comparison checks that the upgrade keeps them and renames the fluid",
    ),
    (
        "sections",
        "the light arrays are recomputed while each server runs; block states, biomes and noise biomes are compared decoded section by section",
    ),
];

/// A world opened and saved again by the same server version: only what ticking changes.
const OPEN_ALLOWED: AllowedDifferences = AllowedDifferences {
    chunk: RUNTIME_CHUNK_DIFFERENCES,
    // Both sides of an open-and-save are written by a server that ticks, so fluids flow.
    fluids_may_flow: true,
    normalize_tick_delays: true,
    normalize_light: true,
    normalize_counters: true,
    entity: &[
        (
            "Motion",
            "the entity ticks between the oracle's save and Plank's; its Pos is compared",
        ),
        (
            "LastGossipDecay",
            "a villager's gossip decay advances with the game time",
        ),
        (
            "OnGround",
            "the entity settles onto the ground during the session; its Pos is compared",
        ),
        (
            "Bukkit.Aware",
            "Plank stores Paper's activation state; it is session metadata, not entity content",
        ),
        (
            "Paper.SpawnReason",
            "Paper's Entity.load assigns the load-default spawn reason (SPAWNER for a \
             mob-spawner mob, NATURAL for a non-persistent animal or fish, else DEFAULT) \
             and its save stamps it back; the official server writes no such key, so an \
             entity loaded from a vanilla world gains it in Plank's save",
        ),
    ],
    ..AllowedDifferences::NONE
};

/// A 26.3 world against its upgraded copy: the full chunk records necessarily differ (the
/// version keys are the upgrade), so only the decoded content is compared; the player file's
/// own `DataVersion` is stamped by the upgrade.
const CONTENT_ALLOWED: AllowedDifferences = AllowedDifferences {
    player: &[(
        "DataVersion",
        "the upgrade stamps the player file's version",
    )],
    records: false,
    strip_component_sounds: true,
    ..AllowedDifferences::NONE
};

/// The official data fixer against Plank's upgrade: no server runs, so nothing ticks. Only the
/// level's version stamps differ (the official fixer leaves the old ones; the server writes
/// them on save, and Plank's upgrade writes them directly).
const EXACT_ALLOWED: AllowedDifferences = AllowedDifferences {
    level: &[
        ("DataVersion", "the stored version stamp"),
        ("Version", "the version stamp's name and id"),
        (
            "version_history",
            "the history gains the target version on save",
        ),
    ],
    ..AllowedDifferences::NONE
};

/// The upgrade oracle (E): both sides are opened and saved by the same vanilla 26.4 server, so
/// nothing about Plank's own runtime is allowed to differ. Only what a run really shows is
/// added here, with the reason.
const UPGRADE_ALLOWED: AllowedDifferences = AllowedDifferences {
    allow_missing: true,
    chunk: RUNTIME_CHUNK_DIFFERENCES,
    // Both sides are saved by servers that ticked before the oracle froze the level.
    fluids_may_flow: true,
    normalize_tick_delays: true,
    normalize_light: true,
    light_must_match: true,
    normalize_counters: true,
    saved_data_skips: &[(
        "maps/0.dat",
        "the map paints the blocks around the player, whose exact position differs between runs; the document's existence and its item are compared",
    )],
    entity: &[
        (
            "Motion",
            "the entity ticks before the oracle freezes the level, at a different phase in each run; every other key is compared",
        ),
        (
            "OnGround",
            "the entity settles onto the ground at a different tick; its Pos is compared",
        ),
    ],
    player: &[
        (
            "Motion",
            "the player falls for a different number of ticks; Pos is compared",
        ),
        (
            "OnGround",
            "the player lands at a different tick; Pos is compared",
        ),
        (
            "attributes",
            "the attribute map is stored in hash order; the entries are the same set",
        ),
    ],
    ..AllowedDifferences::NONE
};

/// The props of the 26.4 oracle, with both extra dimensions enabled (the official vanilla
/// 26.4 server, from the versioned runtime helper).
fn reference_26_4_props() -> (PaperProps, plank_testkit::auth_server::FakeServices) {
    let (dir, jar) = plank_testkit::vanilla::runtime(plank_data::GameVersion::V26_4);
    let props = PaperProps::flat(4)
        .with_dimensions()
        .with("region-file-compression", "deflate")
        // No mobs: the two oracle runs would otherwise spawn different slimes.
        .with("difficulty", "peaceful")
        .with("spawn-monsters", "false")
        .with_vanilla(&dir, &jar);
    // No internet waits in the server's log.
    with_local_services(props)
}

/// Starts Plank in 26.4 mode on `world`, with the nether and the end.
fn start_plank_26_4_on(world: TempWorld) -> PlankUnderTest {
    let config = with_dimensions(reference_world(world.path()));
    let mut plank = PlankConfig::default();
    plank.world.game_version = plank_data::GameVersion::V26_4;
    start_plank_with(world, reference_settings(), config, Some(256), plank)
        .expect("Plank starts in 26.4 mode")
}

/// Joins once so chunks generate, then leaves; the shutdown saves the player.
fn join_plank_26_4(plank: &PlankUnderTest) {
    let trace = runtime()
        .block_on(TestClient::join_26_4(plank.local_addr(), "Oracle264", 1))
        .expect("join Plank 26.4");
    assert!(trace.chunks >= 1, "at least one chunk arrived");
}

/// Asserts that the oracle's log has no error, exception or data fix. Warnings are printed.
fn assert_clean_oracle_log(server: &ThrowawayPaper, allow_datafix: bool) {
    let log = server.log().unwrap();
    let mut problems = Vec::new();
    for line in log.lines() {
        let upper = line.to_uppercase();
        // The session service is the only outside service the server talks to at
        // startup; when the sandbox cannot reach it, the failure is not about the world.
        let session_service = line.contains("discovery.minecraftservices.com")
            || line.contains("authlib")
            || line.contains("Services are unavailable")
            || line.contains("Connect timed out");
        if !session_service
            && (upper.contains("ERROR]")
                || upper.contains("SEVERE")
                || line.contains("Exception")
                || (!allow_datafix && (line.contains("DataVersion") || line.contains("DataFixer"))))
        {
            problems.push(line.to_owned());
        }
        if upper.contains("WARN]") {
            println!("oracle warning: {line}");
        }
    }
    assert!(
        problems.is_empty(),
        "the oracle logged problems: {problems:#?}"
    );
}

/// Every player `.dat` file under `players/data` or `playerdata`.
fn player_files(world: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "dat") {
                out.push(path);
            }
        }
    }
    let mut out = Vec::new();
    walk(&world.join("players"), &mut out);
    walk(&world.join("playerdata"), &mut out);
    out.sort();
    out
}

/// A canonical, order-insensitive form of an NBT tag: compound keys sorted, list order kept,
/// every value exact.
fn canonical_value(tag: &plank_nbt::Tag) -> String {
    match tag {
        plank_nbt::Tag::Compound(compound) => {
            let mut items: Vec<String> = compound
                .iter()
                .map(|(key, value)| format!("{key}={}", canonical_value(value)))
                .collect();
            items.sort();
            format!("{{{}}}", items.join(","))
        }
        plank_nbt::Tag::List(list) => format!(
            "[{}]",
            list.iter()
                .map(canonical_value)
                .collect::<Vec<_>>()
                .join(",")
        ),
        other => format!("{other:?}"),
    }
}

/// `root` without the top-level keys of `allowed` (each with a reason).
fn without_keys(mut root: Compound, allowed: &[(&str, &str)]) -> Compound {
    for (key, _) in allowed {
        root.remove(key);
    }
    root
}

/// One NBT path where two tags differ, with the value of each side.
#[derive(Debug)]
struct NbtDifference {
    path: String,
    left: String,
    right: String,
}

/// Lists the paths where two NBT tags differ, with short values, so a comparison reports the
/// exact difference instead of two whole records.
fn nbt_differences(
    left: &plank_nbt::Tag,
    right: &plank_nbt::Tag,
    path: &str,
    out: &mut Vec<NbtDifference>,
) {
    use plank_nbt::Tag;
    let push = |out: &mut Vec<NbtDifference>, path: String, left: String, right: String| {
        out.push(NbtDifference { path, left, right });
    };
    match (left, right) {
        (Tag::Compound(left), Tag::Compound(right)) => {
            for (key, value) in left.iter() {
                match right.get(key) {
                    Some(other) => nbt_differences(value, other, &format!("{path}.{key}"), out),
                    None => push(
                        out,
                        format!("{path}.{key}"),
                        format!("{value:?}"),
                        "absent".to_owned(),
                    ),
                }
            }
            for (key, value) in right.iter() {
                if !left.contains_key(key) {
                    push(
                        out,
                        format!("{path}.{key}"),
                        "absent".to_owned(),
                        format!("{value:?}"),
                    );
                }
            }
        }
        (Tag::List(left), Tag::List(right)) => {
            if left.len() != right.len() {
                push(
                    out,
                    path.to_owned(),
                    format!("a list of {}", left.len()),
                    format!("a list of {}", right.len()),
                );
            }
            for (index, (value, other)) in left.iter().zip(right).enumerate() {
                nbt_differences(value, other, &format!("{path}[{index}]"), out);
            }
        }
        _ if left != right => push(
            out,
            path.to_owned(),
            format!("{left:?}"),
            format!("{right:?}"),
        ),
        _ => {}
    }
}

/// The text of one NBT difference below `record`, with a readable key path.
fn difference_text(record: &str, difference: &NbtDifference) -> String {
    let key = difference.path.trim_start_matches('.');
    let key = if key.is_empty() { "record" } else { key };
    format!(
        "{record} key {key}: left {} right {}",
        difference.left, difference.right
    )
}

/// One record's canonical form: its own top-level keys minus `allowed` (each with a reason),
/// every nested value exact.
fn canonical_record(tag: &plank_nbt::Tag, allowed: &[(&str, &str)]) -> String {
    let plank_nbt::Tag::Compound(compound) = tag else {
        return canonical_value(tag);
    };
    let mut items: Vec<String> = compound
        .iter()
        .filter(|(key, _)| !allowed.iter().any(|(skipped, _)| skipped == key))
        .map(|(key, value)| format!("{key}={}", canonical_value(value)))
        .collect();
    items.sort();
    format!("{{{}}}", items.join(","))
}

/// The canonical name and properties of a block-state palette entry.
fn block_state_name(entry: &plank_nbt::Tag) -> String {
    match entry {
        plank_nbt::Tag::String(name) => name.clone(),
        plank_nbt::Tag::Compound(compound) => {
            let name = compound.string("Name").unwrap_or("minecraft:air");
            let mut properties: Vec<String> =
                compound
                    .compound("Properties")
                    .map_or_else(Vec::new, |properties| {
                        properties
                            .iter()
                            .map(|(key, value)| format!("{key}={}", value.as_str().unwrap_or("")))
                            .collect()
                    });
            properties.sort();
            if properties.is_empty() {
                name.to_owned()
            } else {
                format!("{name}[{}]", properties.join(","))
            }
        }
        _ => "?".to_owned(),
    }
}

/// `root` with the differences a comparison declares as normalized removed.
fn normalized_record(root: &Compound, allowed: &AllowedDifferences) -> Compound {
    let mut root = root.clone();
    if allowed.normalize_tick_delays {
        normalize_tick_delays(&mut root);
    }
    if allowed.normalize_light {
        normalize_light(&mut root);
    }
    if allowed.normalize_counters {
        normalize_counters(&mut root);
    }
    if allowed.strip_component_sounds {
        let mut tag = plank_nbt::Tag::Compound(std::mem::take(&mut root));
        strip_component_sounds(&mut tag, &mut 0);
        let plank_nbt::Tag::Compound(normalized) = tag else {
            unreachable!()
        };
        root = normalized;
    }
    root
}

/// `root` without the sections outside the dimension's buildable range, which vanilla (and
/// Plank's codec) drop when the chunk loads; returns how many were dropped.
fn in_range_sections(root: &Compound, dimension_id: &str) -> (Compound, usize) {
    let Some(kind) = plank_data::dimension::dimension_type(dimension_id) else {
        return (root.clone(), 0);
    };
    let min = kind.min_y >> 4;
    let max = min + i32::try_from(kind.section_count()).unwrap();
    let mut root = root.clone();
    let mut dropped = 0;
    if let Some(Tag::List(sections)) = root.get_mut("sections") {
        sections.retain(|section| {
            let y = section
                .as_compound()
                .and_then(|section| section.byte("Y"))
                .map_or(0, i32::from);
            let keep = (min..max).contains(&y);
            dropped += usize::from(!keep);
            keep
        });
    }
    (root, dropped)
}

/// Removes the light arrays and light state keys: light is recomputed while each server runs,
/// and the block states and biomes are compared exactly.
fn normalize_light(root: &mut Compound) {
    fn remove(compound: &mut Compound) {
        for key in [
            "SkyLight",
            "BlockLight",
            "isLightOn",
            // Flat dotted keys as Plank writes them, and the nested 26.4 form.
            "starlight.light_version",
            "starlight.blocklight_state",
            "starlight.skylight_state",
            "light_version",
            "blocklight_state",
            "skylight_state",
        ] {
            compound.remove(key);
        }
        let keys: Vec<String> = compound.iter().map(|(key, _)| key.to_owned()).collect();
        for key in keys {
            let Some(mut value) = compound.remove(&key) else {
                continue;
            };
            match &mut value {
                Tag::Compound(child) => remove(child),
                Tag::List(items) => {
                    for item in items {
                        if let Tag::Compound(child) = item {
                            remove(child);
                        }
                    }
                }
                _ => {}
            }
            compound.insert(key, value);
        }
    }
    remove(root);
}

/// Sets the run counters that differ between two server runs to fixed values, keeping the
/// rest of each record: effect duration, warden warning timer, experience seed, and the
/// hash-ordered recipe and attribute lists (sorted).
#[allow(
    clippy::float_cmp,
    reason = "the exact stored default is what is removed; a margin would keep entries that only look equal"
)]
fn normalize_counters(root: &mut Compound) {
    if root.contains_key("XpSeed") {
        root.insert("XpSeed", 0i32);
    }
    if let Some(Tag::List(effects)) = root.get_mut("active_effects") {
        for effect in effects.iter_mut() {
            if let Tag::Compound(effect) = effect {
                effect.insert("duration", 0i32);
            }
        }
    }
    if let Some(Tag::Compound(tracker)) = root.get_mut("warden_spawn_tracker") {
        tracker.insert("ticks_since_last_warning", 0i32);
    }
    if let Some(Tag::Compound(book)) = root.get_mut("recipeBook") {
        for key in ["recipes", "toBeDisplayed"] {
            if let Some(Tag::List(list)) = book.get_mut(key) {
                list.sort_by_key(canonical_value);
            }
        }
    }
    // An item's age counts the ticks of its run (it increments in ItemEntity.tick); the
    // two runs freeze at different ticks. It is a counter like the ones below: set to a
    // fixed value, the rest of the item stays compared.
    if root.string("id") == Some("minecraft:item") && root.contains_key("Age") {
        root.insert("Age", 0i16);
    }
    let entity = root.string("id").map(ToOwned::to_owned);
    if let Some(Tag::List(attributes)) = root.get_mut("attributes") {
        // Only the entries that differ from the entity type's default are content.
        attributes.retain(|entry| {
            let Tag::Compound(attribute) = entry else {
                return true;
            };
            let Some(name) = attribute.string("id") else {
                return true;
            };
            if attribute
                .list("modifiers")
                .is_some_and(|mods| !mods.is_empty())
            {
                return true;
            }
            let base = attribute.double("base").unwrap_or(f64::NAN);
            let default = entity
                .as_deref()
                .and_then(plank_data::entities::entity_type_named)
                .and_then(|kind| kind.attribute_base_named(name))
                .or_else(|| {
                    plank_data::attributes::attribute_named(name).map(|attribute| attribute.default)
                });
            default.is_none_or(|default| base != default)
        });
        attributes.sort_by_key(canonical_value);
    }
}

/// Sets every pending block/fluid tick's delay to 0: the delay counts down with the ticks
/// of each run, the tick itself (kind, position, priority) does not.
fn normalize_tick_delays(root: &mut Compound) {
    for key in ["block_ticks", "fluid_ticks"] {
        if let Some(Tag::List(ticks)) = root.get_mut(key) {
            for tick in ticks.iter_mut() {
                if let Tag::Compound(tick) = tick {
                    tick.insert("t", 0i32);
                }
            }
        }
    }
}

/// [`normalized_record`] for one tag (an entity or block entity).
fn normalized_tag(tag: &plank_nbt::Tag, allowed: &AllowedDifferences) -> plank_nbt::Tag {
    let mut tag = tag.clone();
    if allowed.strip_component_sounds {
        strip_component_sounds(&mut tag, &mut 0);
    }
    if let plank_nbt::Tag::Compound(compound) = &mut tag {
        if allowed.normalize_counters {
            normalize_counters(compound);
        }
        if allowed.normalize_tick_delays {
            normalize_tick_delays(compound);
        }
    }
    tag
}

/// Fluids may only differ where a server ticked between the two states compared: an offline
/// upgrade (by the official data fixer or by Plank) must keep every fluid as it is.
#[test]
fn fluids_may_differ_only_where_a_server_ticks() {
    for (name, allowed) in [("content", CONTENT_ALLOWED), ("exact", EXACT_ALLOWED)] {
        assert!(!allowed.fluids_may_flow, "{name}: no server runs");
    }
    for (name, allowed) in [
        ("open", OPEN_ALLOWED),
        ("open proof", OPEN_PROOF_ALLOWED),
        ("upgrade", UPGRADE_ALLOWED),
        ("proof upgrade", PROOF_UPGRADE_ALLOWED),
    ] {
        assert!(allowed.fluids_may_flow, "{name}: servers tick");
    }
}

/// Whether a block state is a fluid, whose spread differs between two ticking runs.
fn is_fluid(state: &str) -> bool {
    state.starts_with("minecraft:water") || state.starts_with("minecraft:lava")
}

/// Whether a difference between two block states is one a flowing fluid explains: a fluid
/// against air, or the same fluid at another level. A solid block that turned into a fluid (or
/// the other way) or a lost fluid is not.
fn fluid_difference_allowed(left: &str, right: &str) -> bool {
    let base = |state: &str| state.split('[').next().unwrap_or(state).to_owned();
    if left == right {
        return true;
    }
    if is_fluid(left) && right == "minecraft:air" {
        return true;
    }
    if is_fluid(right) && left == "minecraft:air" {
        return true;
    }
    is_fluid(left) && is_fluid(right) && base(left) == base(right)
}

/// The totals a comparison asserts on both sides before comparing.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Counts {
    chunks: usize,
    blocks: usize,
    /// Biome entries compared: 4096 for a 26.4 section's `biomes`, 64 otherwise.
    biomes: usize,
    block_entities: usize,
    entities: usize,
    items: usize,
    saved_data: usize,
    saved_data_compared: usize,
    player_files: usize,
}

/// Counts item stacks in an NBT tree (a compound with a string `id` and a numeric `count`).
fn count_items(tag: &plank_nbt::Tag, out: &mut usize) {
    match tag {
        plank_nbt::Tag::Compound(compound) => {
            if compound.string("id").is_some() && compound.get("count").is_some() {
                *out += 1;
            }
            for (_, value) in compound.iter() {
                count_items(value, out);
            }
        }
        plank_nbt::Tag::List(list) => {
            for item in list {
                count_items(item, out);
            }
        }
        _ => {}
    }
}

/// Every saved-data `.dat` under the world's `data` folders.
fn saved_data_files(world: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "dat") {
                out.push(path);
            }
        }
    }
    let mut out = Vec::new();
    walk(&world.join("data"), &mut out);
    if let Ok(entries) = std::fs::read_dir(world.join("dimensions")) {
        for namespace in entries.flatten() {
            if let Ok(dimensions) = std::fs::read_dir(namespace.path()) {
                for dimension in dimensions.flatten() {
                    walk(&dimension.path().join("data"), &mut out);
                }
            }
        }
    }
    out.sort();
    out
}

/// The dimension folders of a world, with their ids.
fn dimensions(world: &Path) -> Vec<(String, PathBuf)> {
    let mut out = vec![("minecraft:overworld".to_owned(), world.to_path_buf())];
    for namespace in ["minecraft", "plank"] {
        let dir = world.join("dimensions").join(namespace);
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten().filter(|e| e.path().is_dir()) {
            let name = entry.file_name().to_string_lossy().into_owned();
            out.push((format!("{namespace}:{name}"), entry.path()));
        }
    }
    out
}

/// The differences one comparison found, in the order they were found: the first
/// [`MAX_DIFFERENCE_LINES`] are kept as text, every one is counted per kind.
#[derive(Debug, Default)]
struct Differences {
    lines: Vec<String>,
    counts: BTreeMap<&'static str, usize>,
}

/// How many difference lines are kept; the counts still cover all of them.
const MAX_DIFFERENCE_LINES: usize = 200;

impl Differences {
    fn is_empty(&self) -> bool {
        self.counts.is_empty()
    }

    /// Records one difference of `kind`; `line` is only built while lines are kept.
    fn add(&mut self, kind: &'static str, line: impl FnOnce() -> String) {
        *self.counts.entry(kind).or_default() += 1;
        if self.lines.len() < MAX_DIFFERENCE_LINES {
            self.lines.push(format!("[{kind}] {}", line()));
        }
    }

    /// How many differences of `kind` were recorded so far.
    fn count(&self, kind: &'static str) -> usize {
        self.counts.get(kind).copied().unwrap_or(0)
    }

    /// Fails with every kept line and the count of each kind.
    fn finish(&self, name: &str) {
        use std::fmt::Write as _;

        if self.is_empty() {
            return;
        }

        let total: usize = self.counts.values().sum();
        let mut report = String::new();
        for line in &self.lines {
            let _ = writeln!(report, "{line}");
        }
        if total > self.lines.len() {
            let _ = writeln!(
                report,
                "({} more lines not shown)",
                total - self.lines.len()
            );
        }
        report.push_str("counts per kind:");
        for (kind, count) in &self.counts {
            let _ = write!(report, " {kind}={count}");
        }
        panic!("{name}: {total} differences:\n{report}");
    }
}

/// Compares every dimension of two worlds: no chunk is lost, every block state, block
/// entity and entity is equal, and every kind of content exists on both sides first.
/// Compares every dimension of two worlds, region file by region file and chunk by chunk:
/// only one chunk of each side is held at a time, and no block is turned into a string (a
/// section's palette is resolved once, then the packed data is compared, or the resolved
/// names where the palettes differ).
#[allow(clippy::too_many_lines, reason = "one comparison step by step")]
fn compare_worlds(name: &str, before: &Path, after: &Path, allowed: &AllowedDifferences) {
    let mut differences = Differences::default();
    let mut source_totals = Counts::default();
    let mut result_totals = Counts::default();
    let mut sections_dropped = 0;
    let mut light_total = LightCounts::default();
    // Player files and saved-data documents are world-wide and small: compared once.
    {
        let mut source = Counts::default();
        let mut result = Counts::default();
        compare_documents(
            name,
            "world",
            before,
            after,
            allowed,
            &mut source,
            &mut result,
            &mut differences,
        );
        add_counts(&mut source_totals, source);
        add_counts(&mut result_totals, result);
    }
    for (dimension, before_dir) in dimensions(before) {
        let after_dir = after.join(before_dir.strip_prefix(before).unwrap_or(Path::new("")));
        println!(
            "{name} ({dimension}): resident {} KiB before",
            resident_kib().unwrap_or(0)
        );
        let mut source = Counts::default();
        let mut result = Counts::default();
        let mut records_compared = 0;
        let mut positions_skipped = 0;
        let mut light = LightCounts::default();
        for (folder, kind) in [
            ("region", RecordKind::Chunk),
            ("entities", RecordKind::Entities),
            ("poi", RecordKind::Poi),
        ] {
            compare_region_folder(
                name,
                &dimension,
                &before_dir.join(folder),
                &after_dir.join(folder),
                kind,
                allowed,
                &mut source,
                &mut result,
                &mut records_compared,
                &mut positions_skipped,
                &mut sections_dropped,
                &mut light,
                &mut differences,
            );
        }
        println!(
            "{name} ({dimension}): resident {} KiB after; light: {} of {} equal-block sections              differ, {} without finished light on both sides (example: {:?})",
            resident_kib().unwrap_or(0),
            light.differing,
            light.compared,
            light.unfinished,
            light.example
        );
        light_total.compared += light.compared;
        light_total.unfinished += light.unfinished;
        light_total.differing += light.differing;
        if light_total.example.is_none() {
            light_total.example = light.example;
        }
        println!(
            "{name} ({dimension}): {records_compared} records compared, {positions_skipped} \
             positions skipped; source {source:?}, result {result:?}"
        );
        if records_compared == 0 && source.blocks == 0 && positions_skipped == 0 {
            // A folder with no chunk data (the world root next to the dimension folders).
            continue;
        }
        if records_compared == 0 && source.blocks == 0 {
            differences.add("count", || {
                format!("{dimension}: neither records nor blocks were compared")
            });
        }
        if allowed.must_compare_all && positions_skipped > 0 {
            differences.add("count", || {
                format!("{dimension}: {positions_skipped} positions skipped")
            });
        }
        add_counts(&mut source_totals, source);
        add_counts(&mut result_totals, result);
    }
    println!("{name}: {sections_dropped} sections outside their dimension dropped");
    println!("{name}: {} biome entries compared", source_totals.biomes);
    println!(
        "{name}: light total: {} of {} equal-block sections differ, {} without finished light on both sides (example: {:?})",
        light_total.differing, light_total.compared, light_total.unfinished, light_total.example
    );
    if allowed.light_must_match {
        // The five edge sections this rule leaves out must not turn the proof into a no-op:
        // a comparison that must prove light equal has to compare some finished sections.
        assert!(
            light_total.compared > 0,
            "{name}: no section with finished light on both sides was compared"
        );
    }
    for (label, old, new) in [
        ("chunks", source_totals.chunks, result_totals.chunks),
        ("blocks", source_totals.blocks, result_totals.blocks),
        (
            "block entities",
            source_totals.block_entities,
            result_totals.block_entities,
        ),
        ("entities", source_totals.entities, result_totals.entities),
        ("items", source_totals.items, result_totals.items),
        (
            "saved data",
            source_totals.saved_data,
            result_totals.saved_data,
        ),
    ] {
        if old == 0 {
            if new != 0 {
                differences.add("count", || format!("{label} appeared from nowhere: {new}"));
            }
            continue;
        }
        if new == 0 {
            differences.add("count", || format!("no {label} in the result world"));
        }
    }
    if source_totals.player_files > 0 && result_totals.player_files == 0 {
        differences.add("count", || "no player file in the result world".to_owned());
    }
    let level = plank_anvil::nbt_file::read_gzip_nbt(&after.join("level.dat"))
        .unwrap()
        .unwrap();
    let data = level.compound("Data").unwrap();
    if data.int("DataVersion") != Some(5141) {
        differences.add("level", || {
            format!(
                "level.dat DataVersion is {:?}, not 5141",
                data.int("DataVersion")
            )
        });
    }
    if data.string("LevelName") != Some("world") {
        differences.add("level", || {
            format!(
                "level.dat LevelName is {:?}, not world",
                data.string("LevelName")
            )
        });
    }
    differences.finish(name);
}

/// The kind of document stored in a region file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecordKind {
    Chunk,
    Entities,
    Poi,
}

/// Adds `from` into `into`.
fn add_counts(into: &mut Counts, from: Counts) {
    into.chunks += from.chunks;
    into.blocks += from.blocks;
    into.biomes += from.biomes;
    into.block_entities += from.block_entities;
    into.entities += from.entities;
    into.items += from.items;
    into.saved_data += from.saved_data;
    into.saved_data_compared += from.saved_data_compared;
    into.player_files += from.player_files;
}

/// The resident memory of this process in KiB (Linux), for the memory proof.
fn resident_kib() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|line| line.starts_with("VmRSS:"))?;
    line.split_whitespace().nth(1)?.parse().ok()
}

/// The `.mca` files of a folder, by name.
fn mca_files(dir: &Path) -> BTreeSet<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return BTreeSet::new();
    };
    entries
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "mca"))
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect()
}

/// Every decodable record of one region file, by position.
fn records_of(file: &Path) -> BTreeMap<ChunkPos, Compound> {
    if !file.is_file() {
        return BTreeMap::new();
    }
    world_scan::read_region(file)
        .unwrap()
        .into_iter()
        .filter_map(|record| record.nbt().map(|nbt| (record.pos, nbt.clone())))
        .collect()
}

/// Compares one folder of region files (chunks, entity records or POI records) record by
/// record, dropping each record before the next is read.
#[allow(clippy::too_many_arguments, reason = "the counters of one comparison")]
fn compare_region_folder(
    name: &str,
    dimension: &str,
    before_dir: &Path,
    after_dir: &Path,
    kind: RecordKind,
    allowed: &AllowedDifferences,
    source: &mut Counts,
    result: &mut Counts,
    records_compared: &mut usize,
    positions_skipped: &mut usize,
    sections_dropped: &mut usize,
    light: &mut LightCounts,
    differences: &mut Differences,
) {
    let mut files = mca_files(before_dir);
    files.extend(mca_files(after_dir));
    for file in files {
        let left = records_of(&before_dir.join(&file));
        let right = records_of(&after_dir.join(&file));
        let mut positions: BTreeSet<ChunkPos> = left.keys().copied().collect();
        positions.extend(right.keys().copied());
        for pos in positions {
            match (left.get(&pos), right.get(&pos)) {
                (Some(left_root), Some(right_root)) => compare_one_record(
                    name,
                    dimension,
                    pos,
                    kind,
                    left_root,
                    right_root,
                    allowed,
                    source,
                    result,
                    records_compared,
                    positions_skipped,
                    sections_dropped,
                    light,
                    differences,
                ),
                (Some(_), None) => {
                    if kind != RecordKind::Chunk || !allowed.allow_missing {
                        differences.add("record", || {
                            format!("{dimension}: {kind:?} record {pos:?} of {file} was lost")
                        });
                    } else {
                        println!(
                            "{name} ({dimension}): {pos:?} of {file} is missing from the result"
                        );
                    }
                }
                (None, Some(_)) => {
                    println!("{name} ({dimension}): {pos:?} of {file} is only in the result");
                }
                (None, None) => {}
            }
        }
    }
}

/// Compares one stored record of each side.
#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "the counters and places of one record in turn"
)]
fn compare_one_record(
    name: &str,
    dimension: &str,
    pos: ChunkPos,
    kind: RecordKind,
    left_root: &Compound,
    right_root: &Compound,
    allowed: &AllowedDifferences,
    source: &mut Counts,
    result: &mut Counts,
    records_compared: &mut usize,
    positions_skipped: &mut usize,
    sections_dropped: &mut usize,
    light: &mut LightCounts,
    differences: &mut Differences,
) {
    let (left, dropped) = in_range_sections(left_root, dimension);
    *sections_dropped += dropped;
    let (right, dropped) = in_range_sections(right_root, dimension);
    *sections_dropped += dropped;
    // Light is compared before the documented normalization removes it: where the block
    // states are equal, a stored-light difference is a finding if the comparison must prove
    // light equal, and is only counted otherwise.
    if kind == RecordKind::Chunk {
        compare_light(
            dimension,
            pos,
            &left,
            &right,
            allowed.light_must_match,
            light,
            differences,
        );
    }
    // The documented normalizations (light, run counters, tick delays) apply to the records
    // too; the exact comparison's list is empty, so nothing is normalized there.
    let left = normalized_record(&left, allowed);
    let right = normalized_record(&right, allowed);
    let left = if kind == RecordKind::Chunk {
        without_cleared_heightmaps(left, &right)
    } else {
        left
    };
    match kind {
        RecordKind::Chunk => {
            let record = format!(
                "chunk {dimension} {pos:?} DataVersion {:?} vs {:?}",
                left.int("DataVersion"),
                right.int("DataVersion")
            );
            let left_status = stored_status(&left);
            let right_status = stored_status(&right);
            let both_full = left_status == "minecraft:full" && right_status == "minecraft:full";
            let both_current =
                left.int("DataVersion") == Some(5141) && right.int("DataVersion") == Some(5141);
            // A proof comparison (`must_compare_all`) compares a proto pair by its content
            // instead of skipping it: the status and the retrogen record are generation
            // progress (one server ran the steps the other side still owes), while the
            // blocks, structures, ticks and block entities are stored content.
            let proto_pair =
                allowed.records && allowed.must_compare_all && both_current && !both_full;
            if allowed.records && both_full && both_current {
                diff_record(&record, &left, &right, allowed.chunk, differences);
                *records_compared += 1;
            } else if allowed.records && !proto_pair {
                // A proto chunk is generation progress and a chunk the server never read is
                // still in its stored old form on that side: neither can be compared.
                *positions_skipped += 1;
                println!(
                    "{name} ({dimension}): {pos:?} skipped ({left_status:?} vs \
                     {right_status:?}, DataVersion {:?} vs {:?})",
                    left.int("DataVersion"),
                    right.int("DataVersion")
                );
                if !both_full {
                    let entities = left.list("block_entities").unwrap_or_default().len();
                    if entities > 0 {
                        differences.add("chunk", || {
                            format!("{record} has {entities} block entities but was not compared")
                        });
                    }
                }
                return;
            } else {
                // No whole-record comparison here (across versions, or between a proto
                // chunk's two generation progresses): the keys that hold content are
                // compared on their own. A proto pair's heightmaps are compared below,
                // for the types both sides store.
                for key in [
                    "Heightmaps",
                    "UpgradeData",
                    "PostProcessing",
                    "block_ticks",
                    "fluid_ticks",
                    "structures",
                ] {
                    if proto_pair && key == "Heightmaps" {
                        continue;
                    }
                    match (left.get(key), right.get(key)) {
                        (Some(left_value), Some(right_value)) => {
                            // 5123 renames the flowing fluid names; the same rename on both
                            // sides compares the ticks' kind, position and delay.
                            let mut left_value = left_value.clone();
                            let mut right_value = right_value.clone();
                            if key.ends_with("ticks") {
                                rename_flowing(&mut left_value);
                                rename_flowing(&mut right_value);
                            }
                            let mut entries = Vec::new();
                            nbt_differences(&left_value, &right_value, key, &mut entries);
                            for entry in &entries {
                                differences.add("chunk", || difference_text(&record, entry));
                            }
                        }
                        (None, None) => {}
                        (left_value, right_value) => differences.add("chunk", || {
                            format!(
                                "{record} key {key} exists on one side only ({} vs {})",
                                left_value.is_some(),
                                right_value.is_some()
                            )
                        }),
                    }
                }
                // The fixer adds these; a key the source has may not be lost. A proto
                // pair's retrogen record shrinks as its server reruns the owed steps, so
                // it is generation progress, not content.
                if !proto_pair {
                    for key in ["blending_data", "retrogen"] {
                        match (left.get(key), right.get(key)) {
                            (Some(left_value), Some(right_value)) => {
                                let left_value = left_value.clone();
                                let right_value = right_value.clone();
                                let mut entries = Vec::new();
                                nbt_differences(&left_value, &right_value, key, &mut entries);
                                for entry in &entries {
                                    differences.add("chunk", || difference_text(&record, entry));
                                }
                            }
                            (Some(_), None) => {
                                differences.add("chunk", || format!("{record} key {key} was lost"));
                            }
                            (None, _) => {}
                        }
                    }
                }
                if proto_pair {
                    *records_compared += 1;
                    println!(
                        "{name} ({dimension}): {pos:?} proto chunk content compared \
                         ({left_status:?} vs {right_status:?})"
                    );
                }
            }
            let block_differences = differences.count("block");
            compare_sections(
                &record,
                dimension,
                pos,
                &left,
                &right,
                allowed,
                proto_pair,
                source,
                result,
                differences,
            );
            if differences.count("block") == block_differences {
                // Every block state of the chunk is equal, and the heightmaps are computed
                // from the blocks: they must be equal too.
                compare_heightmaps(&record, &left, &right, proto_pair, differences);
            }
            compare_block_entities(
                dimension,
                pos,
                &left,
                &right,
                allowed,
                source,
                result,
                differences,
            );
        }
        RecordKind::Entities => {
            let left_version = left.int("DataVersion");
            let right_version = right.int("DataVersion");
            if allowed.records && (left_version != Some(5141) || right_version != Some(5141)) {
                *positions_skipped += 1;
                println!(
                    "{name} ({dimension}): entities {pos:?} skipped (DataVersion \
                     {left_version:?} vs {right_version:?})"
                );
                return;
            }
            let one = |root: &Compound| -> Vec<Compound> {
                root.list("Entities")
                    .unwrap_or_default()
                    .iter()
                    .filter_map(Tag::as_compound)
                    .map(|entity| {
                        let normalized =
                            normalized_tag(&plank_nbt::Tag::Compound(entity.clone()), allowed);
                        let plank_nbt::Tag::Compound(entity) = normalized else {
                            unreachable!()
                        };
                        without_keys(entity, allowed.entity)
                    })
                    .collect()
            };
            let left_entities = one(&left);
            let right_entities = one(&right);
            source.entities += left_entities.len();
            result.entities += right_entities.len();
            if left_entities.len() != right_entities.len() {
                differences.add("entity", || {
                    format!(
                        "{dimension} {pos:?}: {} entities on the left, {} on the right",
                        left_entities.len(),
                        right_entities.len()
                    )
                });
            }
            for (index, entity) in left_entities.iter().enumerate() {
                let mut items = 0;
                count_items(&plank_nbt::Tag::Compound(entity.clone()), &mut items);
                source.items += items;
                let Some(other) = right_entities.get(index) else {
                    differences.add("entity", || {
                        format!(
                            "{dimension} {pos:?}: {} is only on the left",
                            entity_label(entity)
                        )
                    });
                    continue;
                };
                let label = entity_label(entity);
                let mut entries = Vec::new();
                nbt_differences(
                    &plank_nbt::Tag::Compound(entity.clone()),
                    &plank_nbt::Tag::Compound(other.clone()),
                    "",
                    &mut entries,
                );
                for entry in &entries {
                    differences.add("entity", || difference_text(&label, entry));
                }
            }
            for entity in &right_entities {
                let mut items = 0;
                count_items(&plank_nbt::Tag::Compound(entity.clone()), &mut items);
                result.items += items;
            }
        }
        RecordKind::Poi => {
            let mut left = left.clone();
            let mut right = right.clone();
            left.remove("DataVersion");
            right.remove("DataVersion");
            let mut entries = Vec::new();
            nbt_differences(
                &plank_nbt::Tag::Compound(left),
                &plank_nbt::Tag::Compound(right),
                "",
                &mut entries,
            );
            for entry in &entries {
                differences.add("poi", || {
                    difference_text(&format!("poi {dimension} {pos:?}"), entry)
                });
            }
        }
    }
}

/// A short identity of an entity record: type, UUID and position.
fn entity_label(entity: &Compound) -> String {
    let kind = entity.string("id").unwrap_or("?");
    let uuid = entity.int_array("UUID").map_or_else(
        || "no UUID".to_owned(),
        |uuid| {
            uuid.iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("-")
        },
    );
    let pos = entity.list("Pos").map_or_else(
        || "no Pos".to_owned(),
        |pos| {
            let parts: Vec<String> = pos
                .iter()
                .map(|part| match part {
                    Tag::Double(value) => format!("{value}"),
                    other => format!("{other:?}"),
                })
                .collect();
            format!("[{}]", parts.join(", "))
        },
    );
    format!("entity {kind} uuid {uuid} at {pos}")
}

/// Compares the block states, biomes and noise biomes of every section, counting the block
/// positions looked at.
#[allow(clippy::too_many_arguments, reason = "the counters of one comparison")]
fn compare_sections(
    record: &str,
    dimension: &str,
    pos: ChunkPos,
    left: &Compound,
    right: &Compound,
    allowed: &AllowedDifferences,
    proto_pair: bool,
    source: &mut Counts,
    result: &mut Counts,
    differences: &mut Differences,
) {
    let sections = |root: &Compound| -> BTreeMap<i32, Compound> {
        root.list("sections")
            .unwrap_or_default()
            .iter()
            .filter_map(Tag::as_compound)
            .map(|section| (i32::from(section.byte("Y").unwrap_or(0)), section.clone()))
            .collect()
    };
    let left_sections = sections(left);
    let right_sections = sections(right);
    let biomes = (biome_entries(left), biome_entries(right));
    let mut compared_biomes = 0;
    let mut ys: BTreeSet<i32> = left_sections.keys().copied().collect();
    ys.extend(right_sections.keys().copied());
    for y in ys {
        let empty = Compound::new();
        let left_section = left_sections.get(&y).unwrap_or(&empty);
        let right_section = right_sections.get(&y).unwrap_or(&empty);
        let blocks_left = Container::read(left_section, "block_states", 4, 4096);
        let blocks_right = Container::read(right_section, "block_states", 4, 4096);
        compare_container(
            record,
            dimension,
            pos,
            y,
            "block_states",
            &blocks_left,
            &blocks_right,
            allowed.fluids_may_flow,
            differences,
        );
        source.blocks += 4096;
        result.blocks += 4096;
        if allowed.records && proto_pair {
            compared_biomes += compare_proto_section_biomes(
                record,
                dimension,
                pos,
                y,
                left_section,
                right_section,
                biomes,
                differences,
            );
        } else if allowed.records {
            // `noise_biomes` is only stored for a proto chunk: a full chunk opened by the
            // server writes none (`SerializableChunkData.write`, the noise biome chunk is
            // null for a LevelChunk), so a server's save cannot be compared with a raw
            // upgrade's output there. The exact probe compares it, record by record.
            let left = Container::read(left_section, "biomes", 1, biomes.0);
            let right = Container::read(right_section, "biomes", 1, biomes.1);
            compared_biomes += compare_container(
                record,
                dimension,
                pos,
                y,
                "biomes",
                &left,
                &right,
                false,
                differences,
            );
        } else {
            // The 5116 fix moves the stored biome container to `noise_biomes`.
            let left = Container::read(left_section, "biomes", 1, biomes.0);
            let right = Container::read(right_section, "noise_biomes", 1, 64);
            compared_biomes += compare_container(
                record,
                dimension,
                pos,
                y,
                "biomes moved to noise_biomes",
                &left,
                &right,
                false,
                differences,
            );
        }
    }
    source.biomes += compared_biomes;
    result.biomes += compared_biomes;
}

/// The entries of a section's `biomes` container in the stored version of `root`: one per
/// block since the 5116 fix moved the 4x4x4 noise biomes to `noise_biomes`.
fn biome_entries(root: &Compound) -> usize {
    if root
        .int("DataVersion")
        .is_some_and(|version| version >= 5116)
    {
        4096
    } else {
        64
    }
}

/// The biome containers of one proto section pair: every container both sides store is
/// compared. Before the biomes step a chunk stores only its noise biomes (26.3's one
/// container, renamed by the 5116 fix); past it, it stores the upscaled `biomes` and the
/// noise is gone (the 26.4 write stores a proto chunk's noise container only while the
/// chunk still carries one). One side at the upscaled container and the other still at
/// the noise is generation progress with no shared container: the noise input is
/// compared against the original world in the upgrade comparison, and the upscaled
/// result is compared exactly on every chunk both sides finished.
#[allow(clippy::too_many_arguments, reason = "one section pair and its record")]
fn compare_proto_section_biomes(
    record: &str,
    dimension: &str,
    pos: ChunkPos,
    y: i32,
    left_section: &Compound,
    right_section: &Compound,
    biomes: (usize, usize),
    differences: &mut Differences,
) -> usize {
    let biomes_left = Container::read(left_section, "biomes", 1, biomes.0);
    let biomes_right = Container::read(right_section, "biomes", 1, biomes.1);
    let noise_left = Container::read(left_section, "noise_biomes", 1, 64);
    let noise_right = Container::read(right_section, "noise_biomes", 1, 64);
    let mut shared = false;
    let mut compared = 0;
    if biomes_left.present && biomes_right.present {
        compared += compare_container(
            record,
            dimension,
            pos,
            y,
            "biomes",
            &biomes_left,
            &biomes_right,
            false,
            differences,
        );
        shared = true;
    }
    if noise_left.present && noise_right.present {
        compared += compare_container(
            record,
            dimension,
            pos,
            y,
            "noise_biomes",
            &noise_left,
            &noise_right,
            false,
            differences,
        );
        shared = true;
    }
    let cross_resolution = (biomes_left.present && noise_right.present)
        || (biomes_right.present && noise_left.present);
    let any_stored =
        biomes_left.present || biomes_right.present || noise_left.present || noise_right.present;
    if !shared && any_stored && !cross_resolution {
        differences.add("biome", || {
            format!(
                "{record} section {y}: no biome container stored on both sides \
                 (biomes {} vs {}, noise_biomes {} vs {})",
                biomes_left.present, biomes_right.present, noise_left.present, noise_right.present,
            )
        });
    }
    compared
}

/// A paletted container read lazily: the palette is resolved once, the value of an index is
/// looked up in the packed data.
struct Container<'a> {
    palette: Vec<String>,
    data: Option<&'a [i64]>,
    bits: usize,
    per_long: usize,
    /// 4096 entries for block states and 26.4 biomes, 64 for 26.3 and noise biomes.
    size: usize,
    /// Whether the section stores this container at all (an absent one reads as air).
    present: bool,
}

impl<'a> Container<'a> {
    fn read(section: &'a Compound, key: &str, min_bits: usize, size: usize) -> Self {
        let states = section.compound(key);
        let palette: Vec<String> = states
            .and_then(|states| states.list("palette"))
            .unwrap_or_default()
            .iter()
            .map(block_state_name)
            .collect();
        let palette = if palette.is_empty() {
            vec!["minecraft:air".to_owned()]
        } else {
            palette
        };
        let bits = if palette.len() <= 1 {
            1
        } else {
            usize::try_from((palette.len() - 1).ilog2() + 1)
                .unwrap_or(1)
                .max(min_bits)
        };
        let data = states.and_then(|states| states.long_array("data"));
        Self {
            palette,
            data,
            bits,
            per_long: 64 / bits,
            size,
            present: states.is_some(),
        }
    }

    fn size(&self) -> usize {
        self.size
    }

    /// The resolved name at `index`.
    fn name(&self, index: usize) -> &str {
        if self.palette.len() == 1 {
            return &self.palette[0];
        }
        let Some(data) = self.data else {
            return "minecraft:air";
        };
        let long = u64::from_ne_bytes(data[index / self.per_long].to_ne_bytes());
        let mask = (1u64 << self.bits) - 1;
        let value =
            usize::try_from((long >> ((index % self.per_long) * self.bits)) & mask).unwrap();
        self.palette
            .get(value)
            .map_or("minecraft:air", String::as_str)
    }
}

/// Every entry of a 26.4 section's biomes is compared, not only the first 64.
#[test]
fn a_biome_difference_anywhere_in_a_26_4_section_is_a_finding() {
    // Two biomes, one bit per entry; `odd` names the entry that is the second one.
    let chunk = |version: i32, key: &str, entries: usize, odd: Option<usize>| {
        let palette =
            ["minecraft:plains", "minecraft:desert"].map(|name| Tag::String(name.to_owned()));
        let mut data = vec![0i64; entries / 64];
        if let Some(index) = odd {
            data[index / 64] |= 1 << (index % 64);
        }
        let container = Compound::new()
            .with("palette", Tag::List(palette.to_vec()))
            .with("data", Tag::LongArray(data));
        let section = Compound::new()
            .with("Y", 0i8)
            .with(key, Tag::Compound(container));
        Compound::new()
            .with("DataVersion", version)
            .with("sections", Tag::List(vec![Tag::Compound(section)]))
    };
    let compare = |left: &Compound, right: &Compound, records: bool| {
        let allowed = AllowedDifferences {
            records,
            ..AllowedDifferences::NONE
        };
        let (mut source, mut result) = (Counts::default(), Counts::default());
        let mut differences = Differences::default();
        compare_sections(
            "chunk",
            "minecraft:overworld",
            ChunkPos::new(0, 0),
            left,
            right,
            &allowed,
            false,
            &mut source,
            &mut result,
            &mut differences,
        );
        (source.biomes, differences)
    };
    let plain = chunk(5141, "biomes", 4096, None);
    for index in [100, 4095] {
        let (compared, differences) =
            compare(&plain, &chunk(5141, "biomes", 4096, Some(index)), true);
        assert_eq!(compared, 4096);
        assert_eq!(differences.count("biome"), 1, "entry {index}");
    }
    let old = chunk(4903, "biomes", 64, None);
    let (compared, differences) = compare(&old, &chunk(5141, "noise_biomes", 64, Some(63)), false);
    assert_eq!(compared, 64);
    assert_eq!(differences.count("biome"), 1);
}

/// The worldgen-only heightmaps: `Heightmap.Types` with `Usage.WORLDGEN`, which
/// `keepAfterWorldgen` excludes (`Heightmap.java`) and a promoted `LevelChunk` drops
/// (`LevelChunk.java`, it keeps only `ChunkStatus.FULL.heightmapsAfter()`).
const WORLDGEN_HEIGHTMAPS: [&str; 2] = ["OCEAN_FLOOR_WG", "WORLD_SURFACE_WG"];

/// Compares the heightmaps of a chunk whose block states are all equal, one line per
/// heightmap type: they are computed from the blocks, so a difference means one side's
/// stored heightmap does not follow them.
fn compare_heightmaps(
    record: &str,
    left: &Compound,
    right: &Compound,
    proto_pair: bool,
    differences: &mut Differences,
) {
    let left_maps = left.compound("Heightmaps");
    let right_maps = right.compound("Heightmaps");
    let mut types: BTreeSet<&str> = BTreeSet::new();
    for maps in [left_maps, right_maps].into_iter().flatten() {
        types.extend(maps.iter().map(|(key, _)| key));
    }
    let mut worldgen_only = 0;
    for kind in types {
        let left = left_maps.and_then(|maps| maps.long_array(kind));
        let right = right_maps.and_then(|maps| maps.long_array(kind));
        if left == right {
            continue;
        }
        if (WORLDGEN_HEIGHTMAPS.contains(&kind) || proto_pair) && left.is_none() != right.is_none()
        {
            // The worldgen-only maps are scratch data: a proto chunk promoted to a
            // LevelChunk drops them (LevelChunk keeps only `FULL.heightmapsAfter()`), so a
            // chunk the server generated again has none while an unread one keeps them.
            // Which chunks load differs between runs, so this is run progress, counted.
            worldgen_only += 1;
            continue;
        }
        differences.add("heightmaps", || match (left, right) {
            (Some(left), Some(right)) => {
                let first = left.iter().zip(right).position(|(a, b)| a != b);
                format!(
                    "{record} Heightmaps.{kind}: {} vs {} longs, first difference at {first:?}",
                    left.len(),
                    right.len()
                )
            }
            (left, right) => format!(
                "{record} Heightmaps.{kind}: left {}, right {}",
                left.map_or_else(
                    || "absent".to_owned(),
                    |left| format!("{} longs", left.len())
                ),
                right.map_or_else(
                    || "absent".to_owned(),
                    |right| format!("{} longs", right.len())
                ),
            ),
        });
    }
    if worldgen_only > 0 {
        println!("{record}: {worldgen_only} heightmaps present on one side only (run progress)");
    }
}

/// The four final heightmaps the 5138 fix removes from a stored chunk. The official 26.4.1 fixer
/// drops exactly these from a record older than 5138 and the chunk computes them again when it
/// loads, so an upgraded record legitimately lacks them.
const CLEARED_HEIGHTMAPS: [&str; 4] = [
    "WORLD_SURFACE",
    "OCEAN_FLOOR",
    "MOTION_BLOCKING",
    "MOTION_BLOCKING_NO_LEAVES",
];

/// `left` (the source record) without the heightmaps the upgrade from below 5138 to 5138 or later
/// is meant to clear, and only where `right` really has no such map. A map the result still has is
/// compared as it was, a source record from 5138 on is never touched, and every other key of
/// the compound stays.
fn without_cleared_heightmaps(mut left: Compound, right: &Compound) -> Compound {
    let from_before = left
        .int("DataVersion")
        .is_some_and(|version| version < 5138);
    let to_after = right
        .int("DataVersion")
        .is_some_and(|version| version >= 5138);
    if !(from_before && to_after) {
        return left;
    }
    let right_maps = right.compound("Heightmaps");
    let mut emptied = false;
    if let Some(Tag::Compound(maps)) = left.get_mut("Heightmaps") {
        for kind in CLEARED_HEIGHTMAPS {
            if right_maps.is_none_or(|maps| maps.long_array(kind).is_none()) {
                maps.remove(kind);
            }
        }
        emptied = maps.iter().next().is_none() && right_maps.is_none();
    }
    if emptied {
        left.remove("Heightmaps");
    }
    left
}

/// Compares one section's container: the palettes and data exactly, or every resolved name
/// when the palettes differ. No string per block is kept. Returns the entries compared.
#[allow(clippy::too_many_arguments, reason = "one record's place and counter")]
fn compare_container(
    record: &str,
    dimension: &str,
    pos: ChunkPos,
    y: i32,
    key: &str,
    left: &Container<'_>,
    right: &Container<'_>,
    fluids: bool,
    differences: &mut Differences,
) -> usize {
    let kind = if key == "block_states" {
        "block"
    } else {
        "biome"
    };
    if !left.present && !right.present {
        return 0;
    }
    if left.size() != right.size() {
        differences.add(kind, || {
            format!(
                "{record} section {y} {key}: {} entries on the left, {} on the right",
                left.size(),
                right.size()
            )
        });
        return 0;
    }
    if left.palette == right.palette && left.data == right.data {
        return left.size();
    }
    // The palettes or the packed data differ: compare every resolved name. A position where
    // either side is a fluid is run progress (fluids flow while a server runs); every other
    // difference is a finding.
    let mut flowed = 0;
    for index in 0..left.size() {
        let (left_name, right_name) = (left.name(index), right.name(index));
        if left_name == right_name {
            continue;
        }
        if fluids && fluid_difference_allowed(left_name, right_name) {
            flowed += 1;
            continue;
        }
        differences.add(kind, || {
            // Entries are ordered y, z, x; a 64-entry container has one per 4x4x4 cell.
            let side: usize = if left.size() == 64 { 4 } else { 16 };
            let at = |cell: usize| i32::try_from(cell * (16 / side)).unwrap();
            let block_x = pos.x * 16 + at(index % side);
            let block_z = pos.z * 16 + at(index / side % side);
            let block_y = y * 16 + at(index / (side * side));
            let missing = |present: bool| if present { "" } else { " (no container)" };
            format!(
                "{record} section {y} {key} index {index} at [{block_x}, {block_y}, {block_z}]: left {left_name}{} right {right_name}{}",
                missing(left.present),
                missing(right.present)
            )
        });
    }
    if flowed > 0 {
        println!("{dimension}: {flowed} fluid positions changed at {pos:?} section {y}");
    }
    left.size()
}

/// Compares the block-entity list of one chunk.
#[allow(clippy::too_many_arguments, reason = "the counters of one comparison")]
fn compare_block_entities(
    dimension: &str,
    pos: ChunkPos,
    left: &Compound,
    right: &Compound,
    allowed: &AllowedDifferences,
    source: &mut Counts,
    result: &mut Counts,
    differences: &mut Differences,
) {
    let one = |root: &Compound| -> Vec<Compound> {
        root.list("block_entities")
            .unwrap_or_default()
            .iter()
            .filter_map(Tag::as_compound)
            .map(|entity| {
                let normalized = normalized_tag(&plank_nbt::Tag::Compound(entity.clone()), allowed);
                let plank_nbt::Tag::Compound(entity) = normalized else {
                    unreachable!()
                };
                without_keys(entity, allowed.block_entity)
            })
            .collect()
    };
    let left_entities = one(left);
    let right_entities = one(right);
    source.block_entities += left_entities.len();
    result.block_entities += right_entities.len();
    if left_entities.len() != right_entities.len() {
        differences.add("block entity", || {
            format!(
                "{dimension} {pos:?}: {} block entities on the left, {} on the right",
                left_entities.len(),
                right_entities.len()
            )
        });
    }
    let label = |entity: &Compound| {
        let kind = entity.string("id").unwrap_or("?");
        let x = entity
            .get("x")
            .map_or_else(String::new, |x| format!("{x:?}"));
        let y = entity
            .get("y")
            .map_or_else(String::new, |y| format!("{y:?}"));
        let z = entity
            .get("z")
            .map_or_else(String::new, |z| format!("{z:?}"));
        format!("block entity {kind} {dimension} {pos:?} at [{x}, {y}, {z}]")
    };
    for (index, entity) in left_entities.iter().enumerate() {
        let mut items = 0;
        count_items(&plank_nbt::Tag::Compound(entity.clone()), &mut items);
        source.items += items;
        let Some(other) = right_entities.get(index) else {
            differences.add("block entity", || {
                format!("{} is only on the left", label(entity))
            });
            continue;
        };
        let record = label(entity);
        let mut entries = Vec::new();
        nbt_differences(
            &plank_nbt::Tag::Compound(entity.clone()),
            &plank_nbt::Tag::Compound(other.clone()),
            "",
            &mut entries,
        );
        for entry in &entries {
            differences.add("block entity", || difference_text(&record, entry));
        }
    }
    for entity in &right_entities {
        let mut items = 0;
        count_items(&plank_nbt::Tag::Compound(entity.clone()), &mut items);
        result.items += items;
    }
}

/// Compares the player files and saved-data documents of the world (small, whole).
#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "the counters of one comparison"
)]
fn compare_documents(
    name: &str,
    dimension: &str,
    before: &Path,
    after: &Path,
    allowed: &AllowedDifferences,
    source: &mut Counts,
    result: &mut Counts,
    differences: &mut Differences,
) {
    let players = |world: &Path| -> BTreeMap<String, Compound> {
        let mut out = BTreeMap::new();
        for file in player_files(world) {
            if let Ok(Some(player)) = plank_anvil::nbt_file::read_gzip_nbt(&file) {
                let normalized = normalized_tag(&plank_nbt::Tag::Compound(player), allowed);
                let plank_nbt::Tag::Compound(player) = normalized else {
                    unreachable!()
                };
                out.insert(
                    file.file_name().unwrap().to_string_lossy().into_owned(),
                    without_keys(player, allowed.player),
                );
            }
        }
        out
    };
    let old_players = players(before);
    let new_players = players(after);
    source.player_files += old_players.len();
    result.player_files += new_players.len();
    for (file, player) in &old_players {
        let Some(other) = new_players.get(file) else {
            differences.add("player", || format!("player file {file} lost"));
            continue;
        };
        let mut entries = Vec::new();
        nbt_differences(
            &plank_nbt::Tag::Compound(player.clone()),
            &plank_nbt::Tag::Compound(other.clone()),
            "",
            &mut entries,
        );
        for entry in &entries {
            differences.add("player", || {
                difference_text(&format!("player {file}"), entry)
            });
        }
    }
    let documents = |world: &Path| -> BTreeMap<String, Compound> {
        let mut out = BTreeMap::new();
        for file in saved_data_files(world) {
            let Ok(Some(mut root)) = plank_anvil::nbt_file::read_gzip_nbt(&file) else {
                continue;
            };
            // The stored DataVersion is a stamp the server writes on save, not content.
            root.remove("DataVersion");
            let relative = file
                .strip_prefix(world)
                .unwrap_or(&file)
                .display()
                .to_string();
            // Run counters are normalized, not dropped: the rest of the document is compared.
            if allowed.normalize_counters {
                if relative.ends_with("weather.dat") {
                    let data = root.compound_entry("data");
                    for key in ["clear_weather_time", "rain_time", "thunder_time"] {
                        data.insert(key, 0i32);
                    }
                }
                if relative.ends_with("raids.dat") {
                    // The raid manager's tick counter; the raids and `next_id` are compared.
                    let data = root.compound_entry("data");
                    if data.get("tick").is_some() {
                        data.insert("tick", 0i32);
                    }
                }
                if relative.ends_with("world_clocks.dat") {
                    let data = root.compound_entry("data");
                    let keys: Vec<String> = data.iter().map(|(key, _)| key.to_owned()).collect();
                    for key in keys {
                        if let Some(clock) = data.compound_mut(&key) {
                            clock.insert("total_ticks", 0i64);
                        }
                    }
                }
                if relative.ends_with("chunk_tickets.dat") {
                    // The tickets are a set: both saves hold the same ones in another order.
                    if let Some(Tag::List(tickets)) = root.compound_entry("data").get_mut("tickets")
                    {
                        tickets.sort_by_key(canonical_value);
                    }
                }
            }
            out.insert(relative, root);
        }
        out
    };
    let mut old_saved = documents(before);
    let mut new_saved = documents(after);
    source.saved_data += old_saved.len();
    result.saved_data += new_saved.len();
    for (suffix, reason) in allowed.saved_data_skips {
        let old_keys: Vec<String> = old_saved
            .keys()
            .filter(|path| path.ends_with(suffix))
            .cloned()
            .collect();
        let new_keys: Vec<String> = new_saved
            .keys()
            .filter(|path| path.ends_with(suffix))
            .cloned()
            .collect();
        assert!(
            !old_keys.is_empty(),
            "{name} ({dimension}): no {suffix} on the source side"
        );
        assert!(
            !new_keys.is_empty(),
            "{name} ({dimension}): no {suffix} on the result side"
        );
        println!(
            "{name} ({dimension}): skipping {} {suffix} file(s): {reason}",
            old_keys.len().max(new_keys.len())
        );
        for key in old_keys {
            old_saved.remove(&key);
        }
        for key in new_keys {
            new_saved.remove(&key);
        }
    }
    for (path, document) in &old_saved {
        let Some(other) = new_saved.get(path) else {
            differences.add("saved data", || format!("saved data {path} lost"));
            continue;
        };
        let mut entries = Vec::new();
        nbt_differences(
            &plank_nbt::Tag::Compound(document.clone()),
            &plank_nbt::Tag::Compound(other.clone()),
            "",
            &mut entries,
        );
        for entry in &entries {
            differences.add("saved data", || {
                difference_text(&format!("saved data {path}"), entry)
            });
        }
        source.saved_data_compared += 1;
    }
}

/// Light differences of sections whose block states are equal.
#[derive(Debug, Default)]
struct LightCounts {
    /// Sections with finished light on both sides, compared.
    compared: usize,
    /// Sections whose light is not finished on both sides, not compared.
    unfinished: usize,
    differing: usize,
    example: Option<String>,
}

/// One kind of stored light.
#[derive(Debug, Clone, Copy)]
enum LightKind {
    Sky,
    Block,
}

impl LightKind {
    /// The Starlight state key and the light array key of this kind.
    fn keys(self) -> (&'static str, &'static str) {
        match self {
            Self::Sky => ("starlight.skylight_state", "SkyLight"),
            Self::Block => ("starlight.blocklight_state", "BlockLight"),
        }
    }
}

/// One section's light of `kind` when the server finished lighting it, else `None`.
///
/// The rule is the same on both sides and comes from what each engine stores. The official
/// server writes a section's 2048-byte light array only when it has a light layer for it
/// (`SerializableChunkData.save`): an absent array is a section it never lit. Plank stores
/// Starlight's `starlight.{sky,block}light_state` beside the array, where 1 (UNINIT) is the
/// known all-zero value, 2 (INIT) is the stored array, and 0 (NULL) or 3 (HIDDEN) is no
/// finished light. A section still being lit at the loaded-area edge when a server saves is
/// therefore not compared; a finished section's values are compared exactly.
fn finished_light(section: &Compound, kind: LightKind) -> Option<Vec<i8>> {
    let (state_key, array_key) = kind.keys();
    let array = section
        .byte_array(array_key)
        .filter(|data| data.len() == 2048)
        .map(<[i8]>::to_vec);
    match section
        .get(state_key)
        .map(|state| state.as_i64().unwrap_or(0))
    {
        // UNINIT: the engine knows the section is all zero.
        Some(1) => Some(vec![0; 2048]),
        // INIT, or no Starlight state key (the official form): the stored array is the
        // finished layer.
        Some(2) | None => array,
        // NULL, HIDDEN, a negative state or one the format does not define: no light.
        Some(_) => None,
    }
}

/// Compares the stored light of every section whose block states are equal and whose light
/// both sides finished. A difference is counted, and it is a finding where the comparison
/// must prove light equal.
fn compare_light(
    dimension: &str,
    pos: ChunkPos,
    left: &Compound,
    right: &Compound,
    must_match: bool,
    counts: &mut LightCounts,
    differences: &mut Differences,
) {
    let sections = |root: &Compound| -> BTreeMap<i32, Compound> {
        root.list("sections")
            .unwrap_or_default()
            .iter()
            .filter_map(Tag::as_compound)
            .map(|section| (i32::from(section.byte("Y").unwrap_or(0)), section.clone()))
            .collect()
    };
    let left_sections = sections(left);
    let right_sections = sections(right);
    for (y, left_section) in &left_sections {
        let Some(right_section) = right_sections.get(y) else {
            continue;
        };
        let left_states = Container::read(left_section, "block_states", 4, 4096);
        let right_states = Container::read(right_section, "block_states", 4, 4096);
        if left_states.palette != right_states.palette || left_states.data != right_states.data {
            continue;
        }
        let mut compared = false;
        for kind in [LightKind::Sky, LightKind::Block] {
            let (Some(left_light), Some(right_light)) = (
                finished_light(left_section, kind),
                finished_light(right_section, kind),
            ) else {
                continue;
            };
            compared = true;
            if left_light == right_light {
                continue;
            }
            counts.differing += 1;
            let (_, key) = kind.keys();
            let example = format!("{dimension} {pos:?} section {y} {key}");
            if counts.example.is_none() {
                counts.example = Some(example.clone());
            }
            if must_match {
                differences.add("light", || {
                    let first = left_light
                        .iter()
                        .zip(&right_light)
                        .position(|(left, right)| left != right);
                    format!(
                        "{example}: left {} bytes right {} bytes, first difference at {first:?}",
                        left_light.len(),
                        right_light.len(),
                    )
                });
            }
            break;
        }
        if compared {
            counts.compared += 1;
        } else {
            counts.unfinished += 1;
        }
    }
}

/// The rule of [`compare_light`]: a light difference in a section both sides finished is a
/// finding, and a section without finished light on either side is left out.
#[test]
fn a_finished_light_difference_is_a_finding_and_an_unfinished_one_is_not() {
    let section = |y: i32, sky: Option<&[i8]>, state: Option<i64>| {
        let mut section = Compound::new().with("Y", i8::try_from(y).unwrap());
        if let Some(sky) = sky {
            section.insert("SkyLight", Tag::ByteArray(sky.to_vec()));
        }
        if let Some(state) = state {
            section.insert("starlight.skylight_state", state);
        }
        Tag::Compound(section)
    };
    let chunk = |sections: Vec<Tag>| Compound::new().with("sections", Tag::List(sections));
    let light_of = |left: &Compound, right: &Compound| {
        let mut counts = LightCounts::default();
        let mut differences = Differences::default();
        compare_light(
            "minecraft:overworld",
            ChunkPos::new(0, 0),
            left,
            right,
            true,
            &mut counts,
            &mut differences,
        );
        (counts, differences.count("light"))
    };
    let dark = vec![0i8; 2048];
    let mut lit = dark.clone();
    lit[7] = 15;

    // Both sides finished and differ: a finding.
    let (counts, found) = light_of(
        &chunk(vec![section(-4, Some(&dark), None)]),
        &chunk(vec![section(-4, Some(&lit), None)]),
    );
    assert_eq!((counts.compared, counts.differing, found), (1, 1, 1));

    // One side has no light layer at all: not finished, so not compared and not a finding.
    let (counts, found) = light_of(
        &chunk(vec![section(-4, Some(&dark), None)]),
        &chunk(vec![section(-4, None, None)]),
    );
    assert_eq!(
        (counts.compared, counts.differing, counts.unfinished, found),
        (0, 0, 1, 0)
    );

    // Starlight's NULL state: not finished either, even with an array.
    let (counts, found) = light_of(
        &chunk(vec![section(-4, Some(&dark), None)]),
        &chunk(vec![section(-4, Some(&lit), Some(0))]),
    );
    assert_eq!(
        (counts.compared, counts.differing, counts.unfinished, found),
        (0, 0, 1, 0)
    );

    // UNINIT is a finished all-zero value: equal to a stored dark array.
    let (counts, found) = light_of(
        &chunk(vec![section(-4, Some(&dark), None)]),
        &chunk(vec![section(-4, None, Some(1))]),
    );
    assert_eq!((counts.compared, counts.differing, found), (1, 0, 0));
}

/// Renames the flowing fluid names of a tick list to their 26.4 names.
fn rename_flowing(tag: &mut Tag) {
    match tag {
        Tag::List(items) => {
            for item in items {
                rename_flowing(item);
            }
        }
        Tag::Compound(compound) => {
            if let Some(Tag::String(fluid)) = compound.get_mut("i") {
                let renamed = match fluid.as_str() {
                    "minecraft:flowing_water" => Some("minecraft:water"),
                    "minecraft:flowing_lava" => Some("minecraft:lava"),
                    _ => None,
                };
                if let Some(renamed) = renamed {
                    fluid.clear();
                    fluid.push_str(renamed);
                }
            }
        }
        _ => {}
    }
}

/// Compares two records and reports the paths that differ.
fn diff_record(
    record: &str,
    left: &Compound,
    right: &Compound,
    allowed: &[(&str, &str)],
    differences: &mut Differences,
) {
    let left = without_keys(left.clone(), allowed);
    let right = without_keys(right.clone(), allowed);
    let mut entries = Vec::new();
    nbt_differences(
        &plank_nbt::Tag::Compound(left),
        &plank_nbt::Tag::Compound(right),
        "",
        &mut entries,
    );
    for entry in &entries {
        differences.add("chunk", || difference_text(record, entry));
    }
}

/// (a) The 26.4 oracle generates and saves a world (all three dimensions); Plank 26.4 opens
/// it, ticks and saves; `dest` (the oracle's save, untouched) and Plank's folder match.
#[test]
fn plank_26_4_opens_a_reference_26_4_world() {
    let world = TempWorld::empty().unwrap();
    let (props, _services) = reference_26_4_props();
    let server = ThrowawayPaper::start(world.path(), &props).expect("start the 26.4 oracle");
    rcon_all(
        &server,
        &[
            ("forceload add -1 -1", "Marked chunk"),
            ("forceload add 0 0", "Marked chunk"),
            (
                "execute in minecraft:the_nether run forceload add 0 0",
                "Marked chunk",
            ),
            (
                "execute in minecraft:the_end run forceload add 0 0",
                "Marked chunk",
            ),
        ],
    );
    for dimension in [
        "minecraft:overworld",
        "minecraft:the_nether",
        "minecraft:the_end",
    ] {
        wait_for_loaded_chunk(&server, dimension, ChunkPos::new(0, 0));
    }
    rcon_all(
        &server,
        &[
            (
                "setblock 0 -60 1 chest{Items:[{Slot:0b,id:\"minecraft:diamond_sword\",count:1}]}",
                "Changed the block",
            ),
            (
                "summon minecraft:villager 1 -60 1 {NoAI:1b,NoGravity:1b,Silent:1b,VillagerData:{profession:\"minecraft:none\",level:1,type:\"minecraft:plains\"}}",
                "Summoned new Villager",
            ),
            (
                "summon minecraft:armor_stand 2 -60 2 {NoGravity:1b}",
                "Summoned new Armor Stand",
            ),
            // Above the nether roof: free air, so the pig never suffocates. Its health
            // staying at the maximum is proved right after the summon.
            (
                "execute in minecraft:the_nether run summon minecraft:pig 0 200 0 {NoAI:1b,NoGravity:1b,Tags:[\"oracle_pig\"]}",
                "Summoned new Pig",
            ),
            (
                "execute in minecraft:the_nether run data get entity @e[tag=oracle_pig,limit=1] Health",
                "10.0f",
            ),
            (
                "execute in minecraft:the_nether run data get entity @e[tag=oracle_pig,limit=1] HurtTime",
                "0s",
            ),
        ],
    );
    std::thread::sleep(Duration::from_secs(3));
    server.save_all().unwrap();
    let saved = tempfile::tempdir().unwrap();
    let dest = saved.path().join("world");
    server.stop_and_copy_world(&dest).unwrap();

    let world = TempWorld::copy_from(&dest).unwrap();
    let plank = start_plank_26_4_on(world);
    join_plank_26_4(&plank);
    let world = plank.shutdown();

    // `dest` is the oracle's folder, never opened by Plank; the other is after Plank.
    compare_worlds("oracle to Plank", &dest, world.path(), &OPEN_ALLOWED);
}

/// (b) Plank 26.4 creates and saves a world; the 26.4 oracle opens it without an error or a
/// warning, saves it again, and Plank opens that save too.
#[test]
fn reference_26_4_opens_a_plank_26_4_world() {
    let world = TempWorld::empty().unwrap();
    let plank = start_plank_26_4_on(world);
    join_plank_26_4(&plank);
    let world = plank.shutdown();
    let plank_saved = world.path().to_path_buf();

    let (props, _services) = reference_26_4_props();
    let server = ThrowawayPaper::start(world.path(), &props).expect("start the 26.4 oracle");
    assert_clean_oracle_log(&server, false);
    server.save_all().unwrap();
    let resaved = tempfile::tempdir().unwrap();
    let dest = resaved.path().join("world");
    server.stop_and_copy_world(&dest).unwrap();

    // Nothing was lost or changed, and the content kept its types.
    compare_worlds("Plank to oracle", &plank_saved, &dest, &OPEN_ALLOWED);

    // Plank opens the oracle's save again.
    let world = TempWorld::copy_from(&dest).unwrap();
    let plank = start_plank_26_4_on(world);
    join_plank_26_4(&plank);
    drop(plank.shutdown());
}

/// The upgrade-acceptance comparison: `OPEN_ALLOWED` plus the session keys Plank keeps
/// verbatim from a Paper world, the global saved documents at their two layouts, and the
/// counters that count down with each run (see the reasons on the entries).
const OPEN_PROOF_ALLOWED: AllowedDifferences = AllowedDifferences {
    must_compare_all: true,
    entity: &[
        (
            "LastGossipDecay",
            "a villager's gossip decay advances with the game time",
        ),
        (
            "Bukkit.Aware",
            "Plank stores Paper's activation state; it is session metadata, not entity content",
        ),
        (
            "Bukkit.updateLevel",
            "Paper's session metadata, kept verbatim by Plank and dropped by the official server",
        ),
        (
            "Paper.Origin",
            "Paper's session metadata, kept verbatim by Plank and dropped by the official server",
        ),
        (
            "Paper.OriginWorld",
            "Paper's session metadata, kept verbatim by Plank and dropped by the official server",
        ),
        (
            "Paper.SpawnReason",
            "Paper's session metadata, kept verbatim by Plank and dropped by the official server",
        ),
        (
            "Paper.GeneratedByDragonFight",
            "Paper's session metadata, kept verbatim by Plank and dropped by the official server",
        ),
        (
            "Spigot.ticksLived",
            "Paper's session metadata, kept verbatim by Plank and dropped by the official server",
        ),
        (
            "WorldUUIDMost",
            "Paper's session metadata, kept verbatim by Plank and dropped by the official server",
        ),
        (
            "WorldUUIDLeast",
            "Paper's session metadata, kept verbatim by Plank and dropped by the official server",
        ),
    ],
    saved_data_skips: &[
        (
            "data/minecraft/game_rules.dat",
            "the official server writes the global documents at the world root, Plank (like Paper) under the overworld dimension; the dimension copy is compared in the 26.3 to upgraded comparison above",
        ),
        (
            "data/minecraft/scheduled_events.dat",
            "the official server writes the global documents at the world root, Plank (like Paper) under the overworld dimension; the dimension copy is compared in the 26.3 to upgraded comparison above",
        ),
        (
            "data/minecraft/weather.dat",
            "the official server writes the global documents at the world root, Plank (like Paper) under the overworld dimension; the dimension copy is compared in the 26.3 to upgraded comparison above",
        ),
        (
            "data/minecraft/world_gen_settings.dat",
            "the official server writes the global documents at the world root, Plank (like Paper) under the overworld dimension; the dimension copy is compared in the 26.3 to upgraded comparison above",
        ),
        (
            "chunk_tickets.dat",
            "a ticket's remaining ticks count down with each server's run (run progress)",
        ),
        (
            "level_overrides.dat",
            "Paper's per-level game time advances with each run (run progress)",
        ),
    ],
    ..OPEN_ALLOWED
};

/// (c) A 26.3 world upgraded by Plank keeps every block state, block entity and entity of
/// the original in all three dimensions (the comparison is against the original, not the
/// upgraded copy), and the 26.4 oracle accepts the copy.
#[test]
fn a_plank_upgrade_keeps_the_26_3_world_and_is_accepted_by_the_26_4_oracle() {
    plank_mojang::testing::install_registries().expect("official server jar");
    // A real 26.3 world, made by the 26.3 server: spawn chunks, both extra dimensions.
    let empty = TempWorld::empty().unwrap();
    let (paper_26_3, _services) = with_local_services(
        PaperProps::flat(4)
            .with_dimensions()
            .with("region-file-compression", "deflate"),
    );
    let server = ThrowawayPaper::start(empty.path(), &paper_26_3).expect("start the 26.3 server");
    server
        .rcon("setblock 0 -60 1 chest{Items:[{Slot:0b,id:\"minecraft:diamond_sword\",count:1}]}")
        .unwrap();
    server
        .rcon("summon minecraft:villager 1 -60 1 {NoAI:1b,NoGravity:1b,Silent:1b}")
        .unwrap();
    server
        .rcon("summon minecraft:armor_stand 2 -60 2 {NoGravity:1b}")
        .unwrap();
    // A sign, a villager's job site, a fluid tick and a biome border inside chunk (0, 0).
    server
        .rcon(
            "setblock 2 -60 2 minecraft:oak_sign{front_text:{messages:['{\"text\":\"hi\"}','','','']}}",
        )
        .unwrap();
    server.rcon("setblock 3 -60 1 minecraft:lectern").unwrap();
    server.rcon("setblock 4 -60 4 minecraft:water").unwrap();
    server
        .rcon("fillbiome 8 -64 0 15 319 15 minecraft:desert")
        .unwrap();
    server.rcon("forceload add -2 -2").unwrap();
    server
        .rcon("execute in minecraft:the_nether run forceload add 0 0")
        .unwrap();
    server
        .rcon("execute in minecraft:the_end run forceload add 0 0")
        .unwrap();
    // Above the nether roof: free air, so the pig never suffocates in the terrain at
    // y 64 (its health and hurt time then depend on the ticks each server runs). Its
    // health staying at the maximum is proved right after the summon, in the forced
    // chunk the selector can see.
    wait_for_loaded_chunk(&server, "minecraft:the_nether", ChunkPos::new(0, 0));
    rcon_all(
        &server,
        &[
            (
                "execute in minecraft:the_nether run summon minecraft:pig 0 200 0 {NoAI:1b,NoGravity:1b,Tags:[\"upgrade_pig\"]}",
                "Summoned new Pig",
            ),
            (
                "execute in minecraft:the_nether run data get entity @e[tag=upgrade_pig,limit=1] Health",
                "10.0f",
            ),
            (
                "execute in minecraft:the_nether run data get entity @e[tag=upgrade_pig,limit=1] HurtTime",
                "0s",
            ),
        ],
    );
    std::thread::sleep(Duration::from_secs(3));
    server.save_all().unwrap();
    let saved = tempfile::tempdir().unwrap();
    let saved_world = saved.path().join("world");
    server.stop_and_copy_world(&saved_world).unwrap();
    let source = TempWorld::copy_from(&saved_world).unwrap();
    let original = world_scan::snapshot(source.path()).unwrap();

    let copy = TempWorld::copy_from(source.path()).unwrap();
    let report = plank_anvil::upgrade::upgrade_world(
        copy.path(),
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    )
    .expect("the 26.3 world upgrades");
    println!("upgrade report: {report:?}");
    assert!(report.chunks > 0, "chunks were upgraded");

    // C: the original 26.3 world is the yardstick; the upgrade only changes the documented
    // version keys and item-component defaults.
    compare_worlds(
        "26.3 to upgraded",
        source.path(),
        copy.path(),
        &CONTENT_ALLOWED,
    );

    // The same upgraded copy through Plank 26.4 (taken before the oracle touches it): the
    // forced chunks and the joining player's area load, the retrogen runs, it saves and stops.
    let plank_world = TempWorld::copy_from(copy.path()).unwrap();
    let plank = start_plank_26_4_on(plank_world);
    join_plank_26_4(&plank);
    let plank_saved = plank.shutdown();

    // The 26.4 oracle accepts the upgraded copy and saves it.
    let (props, _services) = reference_26_4_props();
    let server = ThrowawayPaper::start(copy.path(), &props).expect("start the 26.4 oracle");
    assert_clean_oracle_log(&server, false);
    server.save_all().unwrap();
    let resaved = tempfile::tempdir().unwrap();
    let dest = resaved.path().join("world");
    server.stop_and_copy_world(&dest).unwrap();

    // Every stored record in the forced area (`-2..=2`, the area both servers load from
    // the saved forced tickets) is compared, none skipped: blocks, biomes, block
    // entities, entities, ticks and POI of the two servers' saves. Outside it the
    // records are the generated proto margin described on `crop_world_records`.
    let oracle_area = TempWorld::copy_from(&dest).unwrap();
    crop_world_records(oracle_area.path(), -2, 2);
    let plank_area = TempWorld::copy_from(plank_saved.path()).unwrap();
    crop_world_records(plank_area.path(), -2, 2);
    compare_worlds(
        "oracle to Plank",
        oracle_area.path(),
        plank_area.path(),
        &OPEN_PROOF_ALLOWED,
    );
    // The original world was never modified.
    assert_eq!(world_scan::snapshot(source.path()).unwrap(), original);
}

// --- the rich 26.3 world and the vanilla upgrade oracle (E) -----------------------------------

/// Waits until the chunk of `pos` is loaded in `dimension`: a server right after its Done
/// line may still be loading chunks, and a command on an unloaded chunk is refused. The probe
/// is `seed` because its reply ("Seed: [...]") comes back through RCON when the condition
/// holds, and nothing is printed when it does not.
fn wait_for_loaded_chunk(server: &ThrowawayPaper, dimension: &str, pos: ChunkPos) {
    let deadline = std::time::Instant::now() + Duration::from_secs(120);
    while !chunk_is_loaded(server, dimension, pos) {
        assert!(
            std::time::Instant::now() < deadline,
            "{dimension} {pos:?} was not loaded in time"
        );
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// Whether the chunk of `pos` in `dimension` is loaded, by the probe of
/// [`wait_for_loaded_chunk`].
fn chunk_is_loaded(server: &ThrowawayPaper, dimension: &str, pos: ChunkPos) -> bool {
    server
        .rcon(&format!(
            "execute in {dimension} if loaded {} 0 {} run seed",
            pos.x * 16,
            pos.z * 16
        ))
        .unwrap()
        .contains("Seed")
}

/// The random ticks off, and the reply that says so.
const STOP_RANDOM_TICKS: (&str, &str) = ("gamerule random_tick_speed 0", "set to");

/// Runs `(command, expected reply fragment)` pairs: each command must succeed with the
/// documented text, so a refused command is never mistaken for content.
fn rcon_all(server: &ThrowawayPaper, commands: &[(&str, &str)]) {
    for (command, expected) in commands {
        // The RCON listener may open a moment after the server's Done line.
        let mut attempt = 0;
        let reply = loop {
            match server.rcon(command) {
                Ok(reply) => break reply,
                Err(_error) if attempt < 20 => {
                    attempt += 1;
                    std::thread::sleep(Duration::from_millis(250));
                }
                Err(error) => panic!("{command}: {error}"),
            }
        };
        println!("{command} -> {reply}");
        assert!(
            reply.contains(expected),
            "{command}: expected {expected:?} in {reply:?}"
        );
    }
}

/// The content of the rich 26.3 world, made by the 26.3 server: containers with items that
/// have components (a custom equippable and consumable without sound fields among them), a
/// villager with offers, a pet, frames, a spawner, a sign, a banner, fluids and ticks, a
/// scoreboard, a bossbar and a team.
const RICH_COMMANDS: &[(&str, &str)] = &[
    ("setblock 2 -60 2 chest", "Changed the block"),
    (
        r#"data merge block 2 -60 2 {Items:[{Slot:0b,id:"minecraft:diamond_sword",count:1,components:{"minecraft:custom_name":"Relic","minecraft:enchantments":{levels:{"minecraft:sharpness":3}}}},{Slot:1b,id:"minecraft:written_book",count:1,components:{"minecraft:written_book_content":{title:"Tome",author:"Scribe",pages:["Hello"]}}},{Slot:2b,id:"minecraft:bundle",count:1},{Slot:3b,id:"minecraft:potion",count:1,components:{"minecraft:potion_contents":{potion:"minecraft:healing"}}},{Slot:4b,id:"minecraft:leather_boots",count:1,components:{"minecraft:equippable":{slot:"head"}}},{Slot:5b,id:"minecraft:bread",count:1,components:{"minecraft:consumable":{consume_seconds:1.0}}}]}"#,
        "Modified block data",
    ),
    ("setblock 5 -60 5 spawner", "Changed the block"),
    (
        r#"data merge block 5 -60 5 {SpawnData:{entity:{id:"minecraft:zombie"}}}"#,
        "Modified block data",
    ),
    (
        r#"summon minecraft:villager 1 -60 1 {NoAI:1b,NoGravity:1b,Silent:1b,VillagerData:{profession:"minecraft:cleric",level:1,type:"minecraft:plains"},Offers:{Recipes:[{buy:{id:"minecraft:emerald",count:1},sell:{id:"minecraft:bread",count:1},maxUses:8}]}}"#,
        "Summoned new Cleric",
    ),
    (
        r"summon minecraft:wolf 3 -60 3 {NoAI:1b,NoGravity:1b,Tame:1b,Owner:[I;1,2,3,4]}",
        "Summoned new Wolf",
    ),
    (
        r#"summon minecraft:item_frame 4 -60 4 {Facing:1b,NoGravity:1b,Item:{id:"minecraft:leather_boots",count:1,components:{"minecraft:equippable":{slot:"head"}}}}"#,
        "Summoned new Item Frame",
    ),
    (
        r#"summon minecraft:item_frame 14 -60 14 {Facing:1b,NoGravity:1b,Item:{id:"minecraft:bread",count:1,components:{"minecraft:consumable":{consume_seconds:1.0}}}}"#,
        "Summoned new Item Frame",
    ),
    (
        r#"summon minecraft:item_frame 13 -60 13 {Facing:1b,NoGravity:1b,Item:{id:"minecraft:filled_map",count:1,components:{"minecraft:map_id":0}}}"#,
        "Summoned new Item Frame",
    ),
    (
        r"summon minecraft:armor_stand 6 -60 6 {NoGravity:1b,ShowArms:1b}",
        "Summoned new Armor Stand",
    ),
    (
        r#"summon minecraft:chest_minecart 40 -60 40 {NoGravity:1b,Items:[{Slot:0b,id:"minecraft:apple",count:3}]}"#,
        "Summoned new Minecart with Chest",
    ),
    (
        r"summon minecraft:oak_boat 44 -60 44 {NoGravity:1b}",
        "Summoned new Oak Boat",
    ),
    (
        r#"setblock 11 -60 11 oak_sign{front_text:{messages:["Line one","Line two","",""],color:"black",has_glowing_text:0b}}"#,
        "Changed the block",
    ),
    ("setblock 12 -60 12 white_banner", "Changed the block"),
    ("setblock 9 -60 9 water", "Changed the block"),
    ("setblock 9 -60 8 lava", "Changed the block"),
    ("setblock 10 -61 10 stone", "Changed the block"),
    ("setblock 10 -60 10 repeater[delay=2]", "Changed the block"),
    (
        r#"scoreboard objectives add upgrade_test dummy "Upgrade Test""#,
        "Created new objective",
    ),
    (
        "scoreboard players set Sides upgrade_test 7",
        "Set [Upgrade Test]",
    ),
    (
        r#"bossbar add upgrade:test "Upgrade Bar""#,
        "Created custom bossbar",
    ),
    ("bossbar set upgrade:test value 3", "has changed value"),
    ("team add upgraders", "Created team"),
    ("team join upgraders Sides", "Added Sides to team"),
    ("forceload add -2 -2", "Marked chunk"),
    (
        "execute in minecraft:the_nether run forceload add 0 0",
        "Marked chunk",
    ),
    (
        "execute in minecraft:the_end run forceload add 0 0",
        "Marked chunk",
    ),
];

/// Makes the rich 26.3 world: the 26.3 server generates it, the commands fill it and a player
/// joins for ender-chest items and an effect; then it is saved and copied to `dest`.
fn rich_26_3_world(dest: &Path) {
    let empty = TempWorld::empty().unwrap();
    let props = PaperProps::flat(4)
        .with_dimensions()
        .with("region-file-compression", "deflate")
        .with("spawn-monsters", "false")
        .with("spawn-animals", "false")
        .with("spawn-npcs", "false")
        .with("difficulty", "peaceful");
    let server = ThrowawayPaper::start(empty.path(), &props).expect("start the 26.3 server");
    // The player joins first: its chunks must be loaded before blocks are placed in them.
    let runtime = runtime();
    let mut session = runtime.block_on(async {
        let mut session = Session::join(server.addr(), "Oracle").await.unwrap();
        // The server ignores item use until the player is loaded.
        session.wait_ready().await.unwrap();
        session
    });
    rcon_all(&server, RICH_COMMANDS);
    rcon_all(
        &server,
        &[
            ("op Oracle", "Made Oracle a server operator"),
            ("effect give Oracle minecraft:speed 600 2", "Applied effect"),
            (
                "item replace entity Oracle enderchest.0 with minecraft:diamond 5",
                "Replaced",
            ),
            (
                r#"item replace block 2 -60 2 container.4 with minecraft:leather_boots[minecraft:equippable={slot:"head"}]"#,
                "Replaced",
            ),
            (
                r"item replace block 2 -60 2 container.5 with minecraft:bread[minecraft:consumable={consume_seconds:1.0}]",
                "Replaced",
            ),
            (
                r#"item replace entity Oracle armor.head with minecraft:leather_boots[minecraft:equippable={slot:"head"}]"#,
                "Replaced",
            ),
            (
                r"item replace entity Oracle hotbar.1 with minecraft:bread[minecraft:consumable={consume_seconds:1.0}]",
                "Replaced",
            ),
            (
                r#"item replace entity Oracle hotbar.2 with minecraft:shulker_box[minecraft:container=[{slot:0b,item:{id:"minecraft:leather_boots",count:1,components:{"minecraft:equippable":{slot:"head"}}}}]]"#,
                "Replaced",
            ),
            (
                r#"item replace entity Oracle hotbar.3 with minecraft:bundle[minecraft:bundle_contents=[{id:"minecraft:bread",count:1,components:{"minecraft:consumable":{consume_seconds:1.0}}}]]"#,
                "Replaced",
            ),
            (
                r#"item replace entity Oracle hotbar.4 with minecraft:diamond_sword[minecraft:custom_data={opaque:{id:"minecraft:stone",count:1,components:{"minecraft:equippable":{slot:"head"}}}}]"#,
                "Replaced",
            ),
            (
                r#"item replace entity @e[type=minecraft:armor_stand,limit=1] armor.head with minecraft:leather_boots[minecraft:equippable={slot:"head"}]"#,
                "Replaced",
            ),
            (
                r"item replace entity @e[type=minecraft:armor_stand,limit=1] weapon.offhand with minecraft:bread[minecraft:consumable={consume_seconds:1.0}]",
                "Replaced",
            ),
            (
                "item replace entity Oracle hotbar.0 with minecraft:map 1",
                "Replaced",
            ),
            ("give Oracle minecraft:totem_of_undying", "Gave"),
        ],
    );
    // The player uses the empty map, so the server creates and paints a map document.
    runtime.block_on(async {
        session
            .send(&UseItem {
                hand: InteractionHand::MainHand,
                sequence: plank_protocol::types::VarInt(0),
                yaw: 0.0,
                pitch: 0.0,
            })
            .await
            .unwrap();
        session.pump_for(Duration::from_secs(1)).await.unwrap();
    });
    // Stop the random ticks first: from here only scheduled ticks (the placed fluids and the
    // repeater) may change blocks.
    rcon_all(&server, &[STOP_RANDOM_TICKS]);
    // Let the world come to rest before it becomes the input of two runs: fluids that still
    // flow break blocks and push entities, and the two runs would then differ by their tick
    // counts. Two saves in a row with the same block states are the witness, not a fixed wait.
    wait_for_block_states_to_rest(&server);
    // Freeze before the final save so the authored world is stored without ticking on.
    freeze_until_confirmed(|command| server.rcon(command));
    runtime.block_on(session.disconnect()).unwrap();
    server.save_all().unwrap();
    server.stop_and_copy_world(dest).unwrap();
}

/// Saves the running world again and again until two saves in a row hold the same block
/// states, so the caller copies a world that is at rest.
fn wait_for_block_states_to_rest(server: &ThrowawayPaper) {
    let mut previous: Option<u64> = None;
    for _ in 0..60 {
        // Longer than the slowest fluid tick (lava, 30 ticks = 1.5 s): a pending tick fires
        // between two saves instead of after them.
        std::thread::sleep(Duration::from_secs(3));
        server.save_all().unwrap();
        let copy = tempfile::tempdir().unwrap();
        let world = copy.path().join("world");
        server.copy_out("/data/world", &world).unwrap();
        let digest = block_state_digest(&world);
        if previous == Some(digest) {
            println!("the source world is at rest: the last two saves have the same blocks");
            return;
        }
        previous = Some(digest);
    }
    panic!("the source world keeps changing its block states");
}

/// A digest of every stored block state of a world: each dimension's chunk sections' block-state
/// palettes and packed data. Two saves with the same digest hold the same blocks; light,
/// entities and pending ticks are not part of it.
fn block_state_digest(world: &Path) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for (dimension, dir) in dimensions(world) {
        let region = dir.join("region");
        if !region.is_dir() {
            continue;
        }
        for (pos, record) in world_scan::chunk_records(&region).unwrap() {
            let Some(root) = record.nbt() else {
                continue;
            };
            dimension.hash(&mut hasher);
            pos.x.hash(&mut hasher);
            pos.z.hash(&mut hasher);
            for section in root
                .list("sections")
                .unwrap_or_default()
                .iter()
                .filter_map(Tag::as_compound)
            {
                section.byte("Y").hash(&mut hasher);
                for entry in section
                    .compound("block_states")
                    .and_then(|states| states.list("palette"))
                    .unwrap_or_default()
                {
                    canonical_value(entry).hash(&mut hasher);
                }
                for value in section
                    .compound("block_states")
                    .and_then(|states| states.long_array("data"))
                    .unwrap_or_default()
                {
                    value.hash(&mut hasher);
                }
            }
        }
    }
    hasher.finish()
}

/// The oracle opens `world` (a copy), the same player joins so its file is upgraded too and
/// stays until the server has sent its whole view, and the saved result is copied to `dest`.
///
/// The wait matters. Measured with the reference alone, on the untouched 26.3 world: saved right
/// after the first chunk, it had written 49 records of full chunks without the four final
/// heightmaps, and the two sides of a comparison had the maps of chunks the source held in
/// full on one side only. Why it wrote them so is not known. Saved after the whole view was
/// sent, the records hold the maps.
fn oracle_opens_and_saves(world: &Path, dest: &Path, expect_datafix: bool) {
    let copy = TempWorld::copy_from(world).unwrap();
    let (props, _services) = reference_26_4_props();
    let server = ThrowawayPaper::start(copy.path(), &props).expect("start the 26.4 oracle");
    // Stop the clock and the random ticks: the runs then differ by as little as possible.
    freeze_until_confirmed(|command| server.rcon(command));
    rcon_all(&server, &[STOP_RANDOM_TICKS]);
    let chunks = runtime().block_on(async {
        let login = LoginOptions::for_version(server.addr(), plank_data::GameVersion::V26_4);
        let mut session = Session::join_login(server.addr(), "Oracle", &login)
            .await
            .expect("join the 26.4 oracle");
        session
            .wait_ready()
            .await
            .expect("the oracle's player loads");
        let version = session.trace().version;
        let loaded = session
            .pump_until_signal_quiet(
                Duration::from_secs(5),
                Duration::from_secs(180),
                &mut |packet| packet.name_for(version) == "minecraft:level_chunk_with_light",
            )
            .await
            .expect("the oracle sends its chunks");
        assert!(loaded, "the oracle was still sending chunks");
        let trace = session.disconnect().await.expect("leave the oracle");
        chunk_positions(&trace).len()
    });
    // At least the square two chunks short of the view distance.
    let square = usize::from(2 * (props.view_distance - 2) + 1);
    assert!(chunks >= square * square, "the oracle sent {chunks} chunks");
    assert_clean_oracle_log(&server, expect_datafix);
    server.save_all().unwrap();
    server.stop_and_copy_world(dest).unwrap();
}

/// A player's inventory and ender chest entries, canonical.
fn player_inventory(world: &Path) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for file in player_files(world) {
        let Ok(Some(player)) = plank_anvil::nbt_file::read_gzip_nbt(&file) else {
            continue;
        };
        for key in ["Inventory", "EnderItems"] {
            for entry in player.list(key).unwrap_or_default() {
                out.insert(canonical_record(entry, &[]));
            }
        }
    }
    out
}

/// The level keys a version upgrade must keep in meaning.
fn compare_level_data(source_26_3: &Path, before: &Path, after: &Path) {
    let read = |world: &Path| {
        plank_anvil::nbt_file::read_gzip_nbt(&world.join("level.dat"))
            .unwrap()
            .unwrap()
            .compound("Data")
            .unwrap()
            .clone()
    };
    let source = read(source_26_3);
    let old = read(before);
    let new = read(after);
    // Every compared key must really exist in the 26.3 source: a missing-vs-missing
    // comparison would prove nothing.
    for key in ["LevelName", "GameType", "difficulty_settings", "Time"] {
        assert!(
            source.get(key).is_some(),
            "the 26.3 level has {key}: {:?}",
            source.get(key)
        );
    }
    for key in ["LevelName", "GameType", "difficulty_settings"] {
        assert_eq!(old.get(key), new.get(key), "level {key}");
    }
    // The game time advances while each server runs: the two oracle runs differ by a few
    // ticks (the upgrade itself never resets it, which the closeness shows).
    let left = old.long("Time").unwrap();
    let right = new.long("Time").unwrap();
    assert!((left - right).abs() < 1000, "level Time: {left} vs {right}");
    // The game rules are saved data in these versions (and are compared with every other
    // saved-data document): they must really exist in the 26.3 source.
    let rules: Vec<PathBuf> = saved_data_files(source_26_3)
        .into_iter()
        .filter(|file| {
            file.file_name()
                .is_some_and(|name| name == "game_rules.dat")
        })
        .collect();
    assert!(
        !rules.is_empty(),
        "the 26.3 world has game rules saved data"
    );
}

/// Map saved data, canonical and without its `DataVersion`.
fn map_documents(world: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for file in saved_data_files(world) {
        let name = file.file_name().unwrap().to_string_lossy();
        if !name.starts_with("map_") && !file.to_string_lossy().contains("/maps/") {
            continue;
        }
        if let Ok(Some(mut root)) = plank_anvil::nbt_file::read_gzip_nbt(&file) {
            root.remove("DataVersion");
            out.insert(
                file.strip_prefix(world).unwrap().display().to_string(),
                canonical_record(&plank_nbt::Tag::Compound(root), &[]),
            );
        }
    }
    out
}

/// The upgrade oracle: one rich 26.3 world, upgraded by the vanilla 26.4 server on one copy
/// and by Plank on another, both then opened by vanilla; blocks, entities, block entities,
/// inventories, level data, maps and POI are compared.
#[test]
#[allow(clippy::too_many_lines, reason = "the whole oracle flow in order")]
fn the_vanilla_upgrade_and_the_plank_upgrade_agree() {
    let scratch = tempfile::tempdir().unwrap();
    let rich = scratch.path().join("rich-26.3");
    rich_26_3_world(&rich);
    let edge = patch_edge_cases(&rich);
    println!("patched edge cases: {edge:?}");
    let patched = ensure_26_3_inputs(&rich);
    let stripped = strip_item_sounds(&rich);
    println!("patched the 26.3 world: {patched:?}; stripped {stripped} default component sounds");
    assert_summons_present("rich 26.3", &rich);

    let oracle = scratch.path().join("oracle");
    oracle_opens_and_saves(&rich, &oracle, true);
    assert_summons_present("oracle", &oracle);

    let plank = TempWorld::copy_from(&rich).unwrap();
    let report = plank_anvil::upgrade::upgrade_world(
        plank.path(),
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    )
    .expect("the rich world upgrades");
    println!("rich upgrade report: {report:?}");
    assert_upgrade_fixes(&rich, plank.path());
    // Nothing of the original 26.3 world is lost by the upgrade; the oracle comparison
    // below then checks the result against vanilla's own upgrade.
    compare_worlds(
        "rich 26.3 to Plank upgrade",
        &rich,
        plank.path(),
        &CONTENT_ALLOWED,
    );
    assert_summons_present("Plank upgrade", plank.path());
    let plank_normalized = scratch.path().join("plank-normalized");
    oracle_opens_and_saves(plank.path(), &plank_normalized, false);
    assert_summons_present("oracle on the Plank upgrade", &plank_normalized);

    compare_worlds(
        "vanilla upgrade vs Plank upgrade",
        &oracle,
        &plank_normalized,
        &UPGRADE_ALLOWED,
    );
    compare_level_data(&rich, &oracle, &plank_normalized);
    let old_maps = map_documents(&oracle);
    let new_maps = map_documents(&plank_normalized);
    assert!(!old_maps.is_empty(), "the oracle has map saved data");
    assert!(
        !new_maps.is_empty(),
        "Plank's upgraded world has map saved data"
    );
    // The painted colours depend on where the player stood when the map ticked; the
    // document exists on both sides (also in the saved-data comparison) and its item is
    // compared in the player inventory.

    let old_items = player_inventory(&oracle);
    let new_items = player_inventory(&plank_normalized);
    assert!(!old_items.is_empty(), "the oracle player has items");
    assert_eq!(old_items, new_items, "player inventory");
}

/// (H) A chunk older than 26.3 is never overwritten: Plank 26.4 opens the world, the player
/// plays near the chunk and the server saves, and the stored record is still byte-identical.
#[test]
fn an_older_chunk_is_never_overwritten() {
    use plank_anvil::RegionCompression;
    use plank_anvil::region::{MAX_DECOMPRESSED_BYTES, OpenMode, RegionFile};

    let empty = TempWorld::empty().unwrap();
    let (props, _services) = with_local_services(
        PaperProps::flat(4)
            .with("region-file-compression", "deflate")
            .with("spawn-monsters", "false"),
    );
    let server = ThrowawayPaper::start(empty.path(), &props).expect("start the 26.3 server");
    std::thread::sleep(Duration::from_secs(3));
    server.save_all().unwrap();
    let saved = tempfile::tempdir().unwrap();
    let dest = saved.path().join("world");
    server.stop_and_copy_world(&dest).unwrap();

    // The overworld region folder of a 26.3 world (the 26.4 dimensions layout or the root).
    let region_dir = if dest.join("dimensions/minecraft/overworld/region").is_dir() {
        dest.join("dimensions/minecraft/overworld/region")
    } else {
        dest.join("region")
    };
    let file = region_dir.join("r.0.0.mca");
    let pos = ChunkPos::new(0, 0);
    // Rewrite the spawn chunk as a chunk nobody visited since an earlier update.
    let patched = {
        let mut region = RegionFile::open(&file, OpenMode::ReadWrite)
            .unwrap()
            .unwrap();
        let record = region.read(pos).unwrap().expect("the spawn chunk exists");
        let (bytes, _) = record.decompress_prefix(MAX_DECOMPRESSED_BYTES);
        let (_, mut root, _) = plank_nbt::from_file_prefix(&bytes).unwrap();
        root.insert("DataVersion", 4903i32);
        let raw = plank_nbt::to_file_bytes("", &root).unwrap();
        let compressed = RegionCompression::Zlib.compress(&raw).unwrap();
        region
            .write(pos, RegionCompression::Zlib, &compressed, 7)
            .unwrap();
        region.sync().unwrap();
        let record = region.read(pos).unwrap().unwrap();
        record.decompress_prefix(MAX_DECOMPRESSED_BYTES).0
    };

    let world = TempWorld::copy_from(&dest).unwrap();
    let copy_file = if world
        .path()
        .join("dimensions/minecraft/overworld/region")
        .is_dir()
    {
        world
            .path()
            .join("dimensions/minecraft/overworld/region/r.0.0.mca")
    } else {
        world.path().join("region/r.0.0.mca")
    };
    // The world upgrade runs first (level.dat moves to 26.4) and keeps the old chunk.
    let report = plank_anvil::upgrade::upgrade_world(
        world.path(),
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    )
    .unwrap();
    assert_eq!(report.older_records, 1);
    let plank = start_plank_26_4_on(world);
    join_plank_26_4(&plank);
    let world = plank.shutdown();

    let mut region = RegionFile::open(&copy_file, OpenMode::ReadOnly)
        .unwrap()
        .unwrap();
    let record = region
        .read(pos)
        .unwrap()
        .expect("the chunk is still stored");
    let (bytes, _) = record.decompress_prefix(MAX_DECOMPRESSED_BYTES);
    assert_eq!(bytes, patched, "the older chunk was overwritten");
    assert!(world.path().exists());
}

// --- the rich world's fixes, made visible ----------------------------------------------------

/// Every chunk root of a world, across its dimensions.
fn chunk_roots(world: &Path) -> Vec<Compound> {
    let mut out = Vec::new();
    for (_, dir) in dimensions(world) {
        let region = dir.join("region");
        if !region.is_dir() {
            continue;
        }
        for (_, record) in world_scan::chunk_records(&region).unwrap() {
            if let Some(root) = record.nbt() {
                out.push(root.clone());
            }
        }
    }
    out
}

/// Every entity-record root of a world, across its dimensions.
fn entity_roots(world: &Path) -> Vec<Compound> {
    let mut out = Vec::new();
    for (_, dir) in dimensions(world) {
        let entities = dir.join("entities");
        if !entities.is_dir() {
            continue;
        }
        for (_, record) in world_scan::chunk_records(&entities).unwrap() {
            if let Some(root) = record.nbt() {
                out.push(root.clone());
            }
        }
    }
    out
}

/// The stored status of a chunk root, whichever key its version uses.
fn stored_status(root: &Compound) -> String {
    root.string("status")
        .or_else(|| root.string("Status"))
        .unwrap_or("")
        .to_owned()
}

/// Every entity type the rich world summons, with how many the world must hold.
const RICH_SUMMONS: [(&str, usize); 6] = [
    ("minecraft:villager", 1),
    ("minecraft:wolf", 1),
    ("minecraft:item_frame", 3),
    ("minecraft:armor_stand", 1),
    ("minecraft:chest_minecart", 1),
    ("minecraft:oak_boat", 1),
];

/// Counts the entities of a world's entity records and asserts every rich-world summon is
/// still there: a comparison that silently lost them would compare nothing.
fn assert_summons_present(name: &str, world: &Path) {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for (_, dir) in dimensions(world) {
        for folder in ["entities", "region"] {
            let folder = dir.join(folder);
            if !folder.is_dir() {
                continue;
            }
            for file in mca_files(&folder) {
                for (_, root) in records_of(&folder.join(file)) {
                    for entity in root
                        .list("Entities")
                        .unwrap_or_default()
                        .iter()
                        .filter_map(Tag::as_compound)
                    {
                        *counts
                            .entry(entity.string("id").unwrap_or("?").to_owned())
                            .or_default() += 1;
                    }
                }
            }
        }
    }
    for (kind, expected) in RICH_SUMMONS {
        let found = counts.get(kind).copied().unwrap_or(0);
        assert!(
            found >= expected,
            "{name}: {found} of {expected} {kind}; entity types: {counts:?}"
        );
    }
    println!("{name}: summons present: {counts:?}");
}

/// Whether any fluid tick of `root` is `fluid`.
fn has_fluid_tick(root: &Compound, fluid: &str) -> bool {
    root.list("fluid_ticks")
        .unwrap_or_default()
        .iter()
        .filter_map(plank_nbt::Tag::as_compound)
        .any(|tick| tick.string("i") == Some(fluid))
}

/// Applies `patch` to the first chunk record of the world and writes it back; true when one
/// was patched.
fn patch_first_chunk(world: &Path, mut patch: impl FnMut(&mut Compound) -> bool) -> bool {
    use plank_anvil::RegionCompression;
    use plank_anvil::region::{MAX_DECOMPRESSED_BYTES, OpenMode, RegionFile, SlotState};

    for (_, dir) in dimensions(world) {
        let region_dir = dir.join("region");
        if !region_dir.is_dir() {
            continue;
        }
        let mut files: Vec<PathBuf> = std::fs::read_dir(&region_dir)
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "mca"))
            .collect();
        files.sort();
        for file in files {
            let mut region = RegionFile::open(&file, OpenMode::ReadWrite)
                .unwrap()
                .unwrap();
            for pos in region.occupied() {
                if region.slot_state(pos) != SlotState::Present {
                    continue;
                }
                let Some(record) = region.read(pos).unwrap() else {
                    continue;
                };
                let (bytes, _) = record.decompress_prefix(MAX_DECOMPRESSED_BYTES);
                let Ok((_, mut root, _)) = plank_nbt::from_file_prefix(&bytes) else {
                    continue;
                };
                if !patch(&mut root) {
                    continue;
                }
                let raw = plank_nbt::to_file_bytes("", &root).unwrap();
                let compressed = RegionCompression::Zlib.compress(&raw).unwrap();
                let timestamp = region.timestamp(pos);
                region
                    .write(pos, RegionCompression::Zlib, &compressed, timestamp)
                    .unwrap();
                region.sync().unwrap();
                return true;
            }
        }
    }
    false
}

/// Makes sure the saved 26.3 world really holds each input of the 5023 -> 5136 fixes: a proto
/// chunk, a below-zero retrogen with blending data, and flowing water and lava ticks. The
/// 26.3 server writes most of them by itself; what it does not is patched into the saved
/// record (the same world is then upgraded by both sides).
fn ensure_26_3_inputs(world: &Path) -> Vec<&'static str> {
    let chunks = chunk_roots(world);
    let mut patched = Vec::new();
    if !chunks
        .iter()
        .any(|chunk| stored_status(chunk) != "minecraft:full")
        && patch_first_chunk(world, |root| {
            root.insert("Status", "minecraft:light");
            true
        })
    {
        patched.push("a proto chunk (Status light)");
    }
    let has_retrogen = chunks.iter().any(|chunk| {
        chunk.contains_key("below_zero_retrogen") || chunk.contains_key("blending_data")
    });
    if !has_retrogen
        && patch_first_chunk(world, |root| {
            root.insert(
                "below_zero_retrogen",
                Compound::new().with("target_status", "minecraft:full"),
            );
            root.insert(
                "blending_data",
                Compound::new()
                    .with("min_section", -4i32)
                    .with("max_section", 20i32),
            );
            true
        })
    {
        patched.push("below-zero retrogen and blending data");
    }
    let has_water = chunks
        .iter()
        .any(|chunk| has_fluid_tick(chunk, "minecraft:flowing_water"));
    let has_lava = chunks
        .iter()
        .any(|chunk| has_fluid_tick(chunk, "minecraft:flowing_lava"));
    if (!has_water || !has_lava)
        && patch_first_chunk(world, |root| {
            let mut ticks = root.list("fluid_ticks").unwrap_or_default().to_vec();
            for (fluid, x) in [
                ("minecraft:flowing_water", 9),
                ("minecraft:flowing_lava", 9),
            ] {
                if !ticks
                    .iter()
                    .filter_map(plank_nbt::Tag::as_compound)
                    .any(|tick| tick.string("i") == Some(fluid))
                {
                    ticks.push(Tag::Compound(
                        Compound::new()
                            .with("i", fluid)
                            .with("x", x)
                            .with("y", -59)
                            .with("z", 9)
                            .with("t", 0)
                            .with("p", 0),
                    ));
                }
            }
            root.insert("fluid_ticks", Tag::List(ticks));
            true
        })
    {
        patched.push("flowing water and lava ticks");
    }
    patched
}

/// Removes the 5125 default sound fields from every equippable and consumable component,
/// counting them.
fn strip_component_sounds(tag: &mut plank_nbt::Tag, stripped: &mut usize) {
    match tag {
        plank_nbt::Tag::Compound(compound) => {
            if let Some(components) = compound.compound_mut("components") {
                if let Some(equippable) = components.compound_mut("minecraft:equippable") {
                    *stripped += usize::from(equippable.remove("equip_sound").is_some());
                    *stripped += usize::from(equippable.remove("shearing_sound").is_some());
                }
                if let Some(consumable) = components.compound_mut("minecraft:consumable") {
                    *stripped += usize::from(consumable.remove("sound").is_some());
                }
            }
            let keys: Vec<String> = compound.iter().map(|(key, _)| key.to_owned()).collect();
            for key in keys {
                if let Some(mut value) = compound.remove(&key) {
                    strip_component_sounds(&mut value, stripped);
                    compound.insert(key, value);
                }
            }
        }
        plank_nbt::Tag::List(items) => {
            for item in items {
                strip_component_sounds(item, stripped);
            }
        }
        _ => {}
    }
}

/// Removes the default sound fields from every equippable and consumable component in the
/// world (region records and player files): the 26.3 codec fills them on save, and the 5125
/// fix's input is a component without them. Returns how many components were stripped.
fn strip_item_sounds(world: &Path) -> usize {
    use plank_anvil::RegionCompression;
    use plank_anvil::region::{MAX_DECOMPRESSED_BYTES, OpenMode, RegionFile, SlotState};

    let mut stripped = 0;
    for (_, dir) in dimensions(world) {
        for folder in ["region", "entities"] {
            let region_dir = dir.join(folder);
            if !region_dir.is_dir() {
                continue;
            }
            let mut files: Vec<PathBuf> = std::fs::read_dir(&region_dir)
                .unwrap()
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.extension().is_some_and(|ext| ext == "mca"))
                .collect();
            files.sort();
            for file in files {
                let mut region = RegionFile::open(&file, OpenMode::ReadWrite)
                    .unwrap()
                    .unwrap();
                for pos in region.occupied() {
                    if region.slot_state(pos) != SlotState::Present {
                        continue;
                    }
                    let Some(record) = region.read(pos).unwrap() else {
                        continue;
                    };
                    let (bytes, _) = record.decompress_prefix(MAX_DECOMPRESSED_BYTES);
                    let Ok((_, root, _)) = plank_nbt::from_file_prefix(&bytes) else {
                        continue;
                    };
                    let before = stripped;
                    strip_component_sounds(
                        &mut plank_nbt::Tag::Compound(root.clone()),
                        &mut stripped,
                    );
                    if stripped == before {
                        continue;
                    }
                    let mut tag = plank_nbt::Tag::Compound(root);
                    strip_component_sounds(&mut tag, &mut 0);
                    let plank_nbt::Tag::Compound(root) = tag else {
                        unreachable!()
                    };
                    let raw = plank_nbt::to_file_bytes("", &root).unwrap();
                    let compressed = RegionCompression::Zlib.compress(&raw).unwrap();
                    let timestamp = region.timestamp(pos);
                    region
                        .write(pos, RegionCompression::Zlib, &compressed, timestamp)
                        .unwrap();
                }
                region.sync().unwrap();
            }
        }
    }
    for file in player_files(world) {
        let Ok(Some(player)) = plank_anvil::nbt_file::read_gzip_nbt(&file) else {
            continue;
        };
        let before = stripped;
        strip_component_sounds(&mut plank_nbt::Tag::Compound(player.clone()), &mut stripped);
        if stripped == before {
            continue;
        }
        let mut tag = plank_nbt::Tag::Compound(player);
        strip_component_sounds(&mut tag, &mut 0);
        let plank_nbt::Tag::Compound(player) = tag else {
            unreachable!()
        };
        let bytes = plank_anvil::nbt_file::encode_gzip_nbt(&player).unwrap();
        plank_anvil::nbt_file::write_atomic(&file, &bytes).unwrap();
    }
    stripped
}

/// Component payloads stored as opaque NBT, which no data fixer looks inside.
const OPAQUE_COMPONENTS: [&str; 2] = ["minecraft:custom_data", "minecraft:bucket_entity_data"];

/// Calls `f` on every item stack's `components` compound in an NBT tree, except inside
/// opaque component payloads.
fn walk_components(tag: &plank_nbt::Tag, f: &mut impl FnMut(&Compound)) {
    match tag {
        plank_nbt::Tag::Compound(compound) => {
            if let Some(components) = compound.compound("components") {
                f(components);
            }
            for (key, value) in compound.iter() {
                if OPAQUE_COMPONENTS.contains(&key) {
                    continue;
                }
                walk_components(value, f);
            }
        }
        plank_nbt::Tag::List(items) => {
            for item in items {
                walk_components(item, f);
            }
        }
        _ => {}
    }
}

/// Each of the four real fixes between 5023 and 5136 has its input in the 26.3 world and its
/// output in Plank's upgraded copy.
#[allow(clippy::too_many_lines, reason = "each fix asserted in turn")]
fn assert_upgrade_fixes(source: &Path, upgraded: &Path) {
    let source_chunks = chunk_roots(source);
    let upgraded_chunks = chunk_roots(upgraded);
    assert!(
        source_chunks
            .iter()
            .any(|chunk| stored_status(chunk) == "minecraft:full"),
        "the 26.3 world has a full chunk"
    );
    assert!(
        source_chunks
            .iter()
            .any(|chunk| stored_status(chunk) != "minecraft:full"),
        "the 26.3 world has a proto chunk"
    );

    // 5116: statuses and noise biomes.
    assert!(
        upgraded_chunks
            .iter()
            .all(|chunk| !chunk.contains_key("Status")),
        "the 26.3 status key is gone"
    );
    assert!(
        upgraded_chunks
            .iter()
            .any(|chunk| stored_status(chunk) == "minecraft:noise_biomes"),
        "a chunk waits for its biomes"
    );
    assert!(
        upgraded_chunks.iter().any(|chunk| chunk
            .compound("retrogen")
            .is_some_and(|retrogen| retrogen.contains_key("target_status")
                && retrogen.contains_key("statuses_to_rerun"))),
        "a retrogen record"
    );
    assert!(
        upgraded_chunks.iter().any(|chunk| chunk
            .list("sections")
            .unwrap_or_default()
            .iter()
            .filter_map(plank_nbt::Tag::as_compound)
            .any(|section| section.contains_key("noise_biomes"))),
        "a section noise-biome container"
    );

    // 5122: blending data.
    assert!(
        upgraded_chunks
            .iter()
            .any(|chunk| chunk.contains_key("blending_data")),
        "blending data after the upgrade"
    );

    // 5123: flowing fluid names.
    for (fluid, what) in [
        ("minecraft:flowing_water", "flowing water"),
        ("minecraft:flowing_lava", "flowing lava"),
    ] {
        assert!(
            source_chunks
                .iter()
                .any(|chunk| has_fluid_tick(chunk, fluid)),
            "the 26.3 world has a {what} tick"
        );
        assert!(
            !upgraded_chunks
                .iter()
                .any(|chunk| has_fluid_tick(chunk, fluid)),
            "{what} was renamed"
        );
    }
    assert!(
        upgraded_chunks
            .iter()
            .any(|chunk| has_fluid_tick(chunk, "minecraft:water")),
        "the water tick remains"
    );
    assert!(
        upgraded_chunks
            .iter()
            .any(|chunk| has_fluid_tick(chunk, "minecraft:lava")),
        "the lava tick remains"
    );

    // 5125: every equippable and consumable has its default sounds after the fix.
    let mut roots = upgraded_chunks;
    roots.extend(entity_roots(upgraded));
    for file in player_files(upgraded) {
        if let Ok(Some(player)) = plank_anvil::nbt_file::read_gzip_nbt(&file) {
            roots.push(player);
        }
    }
    let mut equippable = 0;
    let mut consumable = 0;
    for root in &roots {
        walk_components(&plank_nbt::Tag::Compound(root.clone()), &mut |components| {
            if let Some(component) = components.compound("minecraft:equippable") {
                equippable += 1;
                assert!(
                    component.contains_key("equip_sound")
                        && component.contains_key("shearing_sound"),
                    "equippable sounds: {component:?}"
                );
            }
            if let Some(component) = components.compound("minecraft:consumable") {
                consumable += 1;
                assert!(
                    component.contains_key("sound"),
                    "consumable sound: {component:?}"
                );
            }
        });
    }
    assert!(
        equippable >= 4,
        "equippable items in the chest, a frame, the armor stand and the player: {equippable}"
    );
    assert!(consumable >= 4, "consumable items: {consumable}");
}

// --- the official data fixer as the oracle -------------------------------------------------

/// Every region record of `dir`, by position, as decoded NBT.
fn record_roots(dir: &Path) -> BTreeMap<ChunkPos, Compound> {
    world_scan::chunk_records(dir)
        .unwrap()
        .into_iter()
        .filter_map(|(pos, record)| record.nbt().map(|nbt| (pos, nbt.clone())))
        .collect()
}

/// Compares the official fixer's output tree with Plank's upgraded world, record by record.
///
/// `source` is the 26.3 world both started from: every record of it must appear in the
/// official output and in Plank's copy, so nothing is skipped silently.
fn compare_with_official(
    source: &Path,
    official: &Path,
    plank: &Path,
    allowed: &AllowedDifferences,
) {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                out.push(path.strip_prefix(root).unwrap().to_path_buf());
            }
        }
    }
    let mut counts = Counts::default();
    let mut files = Vec::new();
    walk(official, official, &mut files);
    files.sort();
    for relative in files {
        let official_file = official.join(&relative);
        let path = relative.display().to_string();
        if std::path::Path::new(&path)
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("mca"))
        {
            let dir = official_file.parent().unwrap();
            let official_records = record_roots(dir);
            let source_records = record_roots(&source.join(dir.strip_prefix(official).unwrap()));
            let plank_records = record_roots(&plank.join(dir.strip_prefix(official).unwrap()));
            assert_eq!(
                official_records.len(),
                source_records.len(),
                "{path}: every source record was fixed"
            );
            println!("{path}: {} records", official_records.len());
            for (pos, root) in &official_records {
                let other = plank_records
                    .get(pos)
                    .unwrap_or_else(|| panic!("{path}: {pos:?} is missing from Plank's copy"));
                let expected =
                    canonical_record(&plank_nbt::Tag::Compound(root.clone()), allowed.chunk);
                let actual =
                    canonical_record(&plank_nbt::Tag::Compound(other.clone()), allowed.chunk);
                assert_eq!(expected, actual, "{path}: {pos:?}");
                counts.chunks += 1;
                counts.block_entities += root.list("block_entities").map_or(0, <[Tag]>::len);
                counts.entities += root.list("Entities").map_or(0, <[Tag]>::len);
                let mut items = 0;
                count_items(&plank_nbt::Tag::Compound(root.clone()), &mut items);
                counts.items += items;
            }
        } else if std::path::Path::new(&path)
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("dat"))
        {
            let read = |file: &Path| {
                plank_anvil::nbt_file::read_gzip_nbt(file)
                    .unwrap()
                    .unwrap_or_else(|| panic!("{} is not NBT", file.display()))
            };
            let mut official_root = read(&official_file);
            let mut plank_root = read(&plank.join(&relative));
            if path != "level.dat" {
                // The stored DataVersion is a stamp the server writes on save, not content:
                // the official fixer leaves the old one in its output.
                official_root.remove("DataVersion");
                plank_root.remove("DataVersion");
            }
            if path == "level.dat" {
                // The official LEVEL schema materializes empty saved-data stubs at the root
                // (`dragon_fight={}`, `world_gen_settings={}`, ...); the values they stand for
                // live in `Data` and in the saved-data files, which are compared below. Only
                // the version stamps of `Data` are allowed to differ.
                counts.saved_data += 1;
                let data = |root: &Compound| {
                    canonical_record(
                        &plank_nbt::Tag::Compound(root.compound("Data").unwrap().clone()),
                        allowed.level,
                    )
                };
                assert_eq!(data(&official_root), data(&plank_root), "{path}");
                continue;
            }
            let allowed_keys = if path.starts_with("players/") || path.starts_with("playerdata/") {
                counts.player_files += 1;
                allowed.player
            } else {
                counts.saved_data += 1;
                allowed.saved_data
            };
            assert_eq!(
                canonical_record(&plank_nbt::Tag::Compound(official_root), allowed_keys),
                canonical_record(&plank_nbt::Tag::Compound(plank_root), allowed_keys),
                "{path}"
            );
        }
    }
    println!("official comparison counts: {counts:?}");
}

/// The official 26.4 data fixer applied offline to the same rich 26.3 world, compared with
/// Plank's upgrade record by record and key by key. No server runs, so nothing ticks and no
/// allowed difference is needed beyond the version stamp of `level.dat`.
#[test]
fn the_official_data_fixer_and_the_plank_upgrade_agree() {
    let scratch = tempfile::tempdir().unwrap();
    let rich = scratch.path().join("rich-26.3");
    rich_26_3_world(&rich);
    let patched = ensure_26_3_inputs(&rich);
    let stripped = strip_item_sounds(&rich);
    println!("patched the 26.3 world: {patched:?}; stripped {stripped} default component sounds");

    let plank = TempWorld::copy_from(&rich).unwrap();
    let report = plank_anvil::upgrade::upgrade_world(
        plank.path(),
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    )
    .expect("the rich world upgrades");
    println!("upgrade report: {report:?}");

    let official = scratch.path().join("official");
    std::fs::create_dir_all(&official).unwrap();
    plank_testkit::vanilla_probe::run_probe(
        plank_data::GameVersion::V26_4,
        "WorldUpgradeProbe.java",
        &[(&rich, "/world", false), (&official, "/out", false)],
        &["/world", "/out"],
    )
    .expect("the official fixer runs");

    compare_with_official(&rich, &official, plank.path(), &EXACT_ALLOWED);

    // The opaque custom_data item is really in the world, and what the upgrader does to it
    // is visible (the official fixer only works on typed positions).
    let source_text = player_files(&rich)
        .iter()
        .filter_map(|file| plank_anvil::nbt_file::read_gzip_nbt(file).ok().flatten())
        .map(|root| canonical_value(&plank_nbt::Tag::Compound(root)))
        .collect::<String>();
    assert!(
        source_text.contains("minecraft:custom_data"),
        "the custom_data edge case is in the player file"
    );
}

// --- edge cases patched into the 26.3 world (C) ---------------------------------------------

/// Every chunk generation status of 26.4, in order.
const STATUSES: [&str; 11] = [
    "minecraft:empty",
    "minecraft:structure_starts",
    "minecraft:structure_references",
    "minecraft:noise_biomes",
    "minecraft:biomes",
    "minecraft:terrain",
    "minecraft:features",
    "minecraft:initialize_light",
    "minecraft:light",
    "minecraft:spawn",
    "minecraft:full",
];

/// Applies `patch` to every chunk record of every dimension, writing back each changed one;
/// returns how many records changed.
fn patch_all_chunks(world: &Path, mut patch: impl FnMut(&str, &mut Compound) -> bool) -> usize {
    use plank_anvil::RegionCompression;
    use plank_anvil::region::{MAX_DECOMPRESSED_BYTES, OpenMode, RegionFile, SlotState};

    let mut changed = 0;
    for (_, dir) in dimensions(world) {
        let region_dir = dir.join("region");
        if !region_dir.is_dir() {
            continue;
        }
        let mut files: Vec<PathBuf> = std::fs::read_dir(&region_dir)
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "mca"))
            .collect();
        files.sort();
        for file in files {
            let mut region = RegionFile::open(&file, OpenMode::ReadWrite)
                .unwrap()
                .unwrap();
            for pos in region.occupied() {
                if region.slot_state(pos) != SlotState::Present {
                    continue;
                }
                let Some(record) = region.read(pos).unwrap() else {
                    continue;
                };
                let (bytes, _) = record.decompress_prefix(MAX_DECOMPRESSED_BYTES);
                let Ok((_, mut root, _)) = plank_nbt::from_file_prefix(&bytes) else {
                    continue;
                };
                if !patch(&dimension_id(world, &dir), &mut root) {
                    continue;
                }
                let raw = plank_nbt::to_file_bytes("", &root).unwrap();
                let compressed = RegionCompression::Zlib.compress(&raw).unwrap();
                let timestamp = region.timestamp(pos);
                region
                    .write(pos, RegionCompression::Zlib, &compressed, timestamp)
                    .unwrap();
                changed += 1;
            }
            region.sync().unwrap();
        }
    }
    changed
}

/// The dimension id of a world folder: `dimensions/<namespace>/<name>` is
/// `<namespace>:<name>`, anything else is the overworld.
fn dimension_id(world: &Path, dir: &Path) -> String {
    if let Ok(rest) = dir.strip_prefix(world.join("dimensions")) {
        let parts: Vec<String> = rest
            .components()
            .map(|component| component.as_os_str().to_string_lossy().into_owned())
            .collect();
        if parts.len() >= 2 {
            return format!("{}:{}", parts[0], parts[1]);
        }
    }
    "minecraft:overworld".to_owned()
}

/// Applies `patch` to every entity record of every dimension; returns how many changed.
fn patch_all_entities(world: &Path, mut patch: impl FnMut(&mut Compound) -> bool) -> usize {
    use plank_anvil::RegionCompression;
    use plank_anvil::region::{MAX_DECOMPRESSED_BYTES, OpenMode, RegionFile, SlotState};

    let mut changed = 0;
    for (_, dir) in dimensions(world) {
        let entities_dir = dir.join("entities");
        if !entities_dir.is_dir() {
            continue;
        }
        let mut files: Vec<PathBuf> = std::fs::read_dir(&entities_dir)
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "mca"))
            .collect();
        files.sort();
        for file in files {
            let mut region = RegionFile::open(&file, OpenMode::ReadWrite)
                .unwrap()
                .unwrap();
            for pos in region.occupied() {
                if region.slot_state(pos) != SlotState::Present {
                    continue;
                }
                let Some(record) = region.read(pos).unwrap() else {
                    continue;
                };
                let (bytes, _) = record.decompress_prefix(MAX_DECOMPRESSED_BYTES);
                let Ok((_, mut root, _)) = plank_nbt::from_file_prefix(&bytes) else {
                    continue;
                };
                if !patch(&mut root) {
                    continue;
                }
                let raw = plank_nbt::to_file_bytes("", &root).unwrap();
                let compressed = RegionCompression::Zlib.compress(&raw).unwrap();
                let timestamp = region.timestamp(pos);
                region
                    .write(pos, RegionCompression::Zlib, &compressed, timestamp)
                    .unwrap();
                changed += 1;
            }
            region.sync().unwrap();
        }
    }
    changed
}

/// An item stack with `id` and a `components` compound of `component`.
fn component_item(id: &str, component: &str, value: impl Into<Tag>) -> Tag {
    Tag::Compound(
        Compound::new()
            .with("id", id)
            .with("count", 1i32)
            .with("components", Compound::new().with(component, value)),
    )
}

/// The edge cases the official fixer must agree on (C):
/// * a chunk of every status, half of them with a below-zero retrogen, across the three
///   dimensions, plus one chunk without a status and one with an un-namespaced status;
/// * `UpgradeData` with pending neighbour block and fluid ticks;
/// * equippable/consumable items inside a container component, a bundle, a shulker box, a
///   villager's offers, an item display, a thrown item and `level.dat`'s player;
/// * item-looking data inside `minecraft:custom_data` and command storage, which the official
///   fixer must leave alone (it works on typed positions only).
#[allow(clippy::too_many_lines, reason = "each edge case patched in turn")]
fn patch_edge_cases(world: &Path) -> Vec<&'static str> {
    let mut done = Vec::new();
    let mut per_dimension: BTreeMap<String, usize> = BTreeMap::new();
    let mut index = 0;
    let changed = patch_all_chunks(world, |dimension, root| {
        let slot = *per_dimension.entry(dimension.to_owned()).or_insert(0);
        if slot < STATUSES.len() * 2 {
            let status = STATUSES[slot % STATUSES.len()];
            root.insert("Status", status);
            if slot % 2 == 1 {
                // `target_status` may not be empty in 26.4's RetroGen codec.
                root.insert(
                    "below_zero_retrogen",
                    Compound::new().with("target_status", "minecraft:full"),
                );
            }
            per_dimension.insert(dimension.to_owned(), slot + 1);
            return true;
        }
        if per_dimension.len() < 3
            || per_dimension
                .values()
                .any(|&count| count < STATUSES.len() * 2)
        {
            return false;
        }
        match index {
            // One chunk without a status key, one with the status written without namespace.
            22 => {
                root.remove("Status");
                index += 1;
                true
            }
            23 => {
                root.insert("Status", "full");
                index += 1;
                true
            }
            // UpgradeData with pending neighbour ticks.
            24 => {
                root.insert(
                    "UpgradeData",
                    Compound::new()
                        .with("Sides", 15i8)
                        .with(
                            "neighbor_block_ticks",
                            Tag::List(vec![Tag::Compound(
                                Compound::new()
                                    .with("i", "minecraft:repeater")
                                    .with("x", 20)
                                    .with("y", -60)
                                    .with("z", 20)
                                    .with("t", 2)
                                    .with("p", 0),
                            )]),
                        )
                        .with(
                            "neighbor_fluid_ticks",
                            Tag::List(vec![Tag::Compound(
                                Compound::new()
                                    .with("i", "minecraft:flowing_water")
                                    .with("x", 20)
                                    .with("y", -60)
                                    .with("z", 21)
                                    .with("t", 1)
                                    .with("p", 0),
                            )]),
                        ),
                );
                index += 1;
                true
            }
            _ => false,
        }
    });
    if changed > 0 {
        done.push("statuses, retrogen, UpgradeData and component items");
    }

    // Villager offers, an item display and a thrown item in the entity records.
    let changed = patch_all_entities(world, |root| {
        let Some(Tag::List(entities)) = root.get_mut("Entities") else {
            return false;
        };
        let mut changed = false;
        for entity in entities.iter_mut() {
            let Tag::Compound(entity) = entity else {
                continue;
            };
            match entity.string("id") {
                Some("minecraft:villager") if !changed => {
                    entity.insert(
                        "Offers",
                        Compound::new().with(
                            "Recipes",
                            Tag::List(vec![Tag::Compound(
                                Compound::new()
                                    .with(
                                        "buy",
                                        component_item(
                                            "minecraft:emerald",
                                            "minecraft:equippable",
                                            Compound::new().with("slot", "head"),
                                        ),
                                    )
                                    .with(
                                        "sell",
                                        component_item(
                                            "minecraft:bread",
                                            "minecraft:consumable",
                                            Compound::new().with("consume_seconds", 1.0f32),
                                        ),
                                    )
                                    .with("maxUses", 8i32),
                            )]),
                        ),
                    );
                    changed = true;
                }
                _ => {}
            }
        }
        if changed {
            entities.push(Tag::Compound(
                Compound::new()
                    .with("id", "minecraft:item_display")
                    .with(
                        "item",
                        component_item(
                            "minecraft:leather_boots",
                            "minecraft:equippable",
                            Compound::new().with("slot", "head"),
                        ),
                    )
                    .with("UUID", Tag::IntArray(vec![11, 12, 13, 14]))
                    .with(
                        "Pos",
                        Tag::List(vec![
                            Tag::Double(30.0),
                            Tag::Double(-60.0),
                            Tag::Double(30.0),
                        ]),
                    ),
            ));
            entities.push(Tag::Compound(
                Compound::new()
                    .with("id", "minecraft:item")
                    .with(
                        "Item",
                        component_item(
                            "minecraft:bread",
                            "minecraft:consumable",
                            Compound::new().with("consume_seconds", 1.0f32),
                        ),
                    )
                    .with("UUID", Tag::IntArray(vec![21, 22, 23, 24]))
                    .with(
                        "Pos",
                        Tag::List(vec![
                            Tag::Double(31.0),
                            Tag::Double(-60.0),
                            Tag::Double(31.0),
                        ]),
                    ),
            ));
        }
        changed
    });
    if changed > 0 {
        done.push("villager offers, item display and thrown item");
    }
    // The player in level.dat, and command storage with item-looking data.
    let level_path = world.join("level.dat");
    let mut level = plank_anvil::nbt_file::read_gzip_nbt(&level_path)
        .unwrap()
        .unwrap();
    let player = level.compound_entry("Data").compound_entry("Player");
    if !player.contains_key("Inventory") {
        player.insert(
            "Inventory",
            Tag::List(vec![component_item(
                "minecraft:leather_boots",
                "minecraft:equippable",
                Compound::new().with("slot", "head"),
            )]),
        );
        let bytes = plank_anvil::nbt_file::encode_gzip_nbt(&level).unwrap();
        plank_anvil::nbt_file::write_atomic(&level_path, &bytes).unwrap();
        done.push("level.dat player inventory");
    }
    let storage =
        world.join("dimensions/minecraft/overworld/data/minecraft/command_storage_minecraft.dat");
    if let Some(parent) = storage.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    let fake = Compound::new().with(
        "opaque",
        Compound::new()
            .with("id", "minecraft:stone")
            .with("count", 1i32)
            .with(
                "components",
                Compound::new().with("minecraft:equippable", Compound::new().with("slot", "head")),
            ),
    );
    let document = Compound::new()
        .with("DataVersion", 5023i32)
        .with("data", fake);
    let bytes = plank_anvil::nbt_file::encode_gzip_nbt(&document).unwrap();
    std::fs::write(&storage, bytes).unwrap();
    done.push("command storage with item-looking data");
    // The inputs really are there: the probe would otherwise compare nothing.
    for expected in [
        "statuses, retrogen, UpgradeData and component items",
        "villager offers, item display and thrown item",
        "level.dat player inventory",
        "command storage with item-looking data",
    ] {
        assert!(done.contains(&expected), "{expected} missing: {done:?}");
    }
    done
}

// --- the 26.3 -> 26.4 upgrade proof in Docker (a-d) ------------------------------------------

/// The one chunk removed from the proof world's file.
const PROOF_HOLE: ChunkPos = ChunkPos::new(5, 5);
/// The radius in chunks of the played area around chunk (0, 0), which the proof compares.
const PROOF_PLAYED_RADIUS: i32 = 6;

/// The overworld region folder of a saved world.
fn proof_region_dir(world: &Path) -> PathBuf {
    let dimensions = world.join("dimensions/minecraft/overworld/region");
    if dimensions.is_dir() {
        dimensions
    } else {
        world.join("region")
    }
}

/// Removes the stored record of `pos` from the overworld region file.
fn remove_chunk_record(world: &Path, pos: ChunkPos) {
    use plank_anvil::region::{OpenMode, RegionFile};

    let path = proof_region_dir(world).join(plank_anvil::region::region_file_name(pos));
    let mut region = RegionFile::open(&path, OpenMode::ReadWrite)
        .unwrap()
        .unwrap();
    let timestamp = region.timestamp(pos);
    region.clear(pos, timestamp).unwrap();
    region.close().unwrap();
}

/// Keeps only the stored chunks in the square `-6..=6` around the origin (the played area
/// with the build, the biomes and their neighbours), clearing the server's untouched
/// generation margin outside it.
fn crop_proof_world(world: &Path) {
    use plank_anvil::region::{OpenMode, RegionFile};

    let records = world_scan::chunk_records(&proof_region_dir(world)).unwrap();
    let mut by_file: BTreeMap<PathBuf, Vec<ChunkPos>> = BTreeMap::new();
    for pos in records.keys().copied() {
        if pos.x.abs() > 8 || pos.z.abs() > 8 {
            by_file
                .entry(proof_region_dir(world).join(plank_anvil::region::region_file_name(pos)))
                .or_default()
                .push(pos);
        }
    }
    for (file, positions) in by_file {
        let mut region = RegionFile::open(&file, OpenMode::ReadWrite)
            .unwrap()
            .unwrap();
        for pos in positions {
            let timestamp = region.timestamp(pos);
            region.clear(pos, timestamp).unwrap();
        }
        region.close().unwrap();
    }
}

/// Makes the real 26.3 world for the upgrade proof: Paper 26.3 generates it, a player joins,
/// several biomes and a biome border, chests, signs, entities, scheduled ticks and something
/// built are placed, then it is saved and copied to `dest`.
#[allow(
    clippy::too_many_lines,
    reason = "the proof world's content in one place"
)]
fn proof_26_3_world(dest: &Path) {
    let empty = TempWorld::empty().unwrap();
    let props = PaperProps::flat(6)
        .with("region-file-compression", "deflate")
        .with("spawn-monsters", "false")
        .with("spawn-animals", "false")
        .with("spawn-npcs", "false")
        .with("difficulty", "peaceful");
    let server = ThrowawayPaper::start(empty.path(), &props).expect("start the 26.3 server");
    let runtime = runtime();
    let session = runtime.block_on(async {
        let mut session = Session::join(server.addr(), "Oracle").await.unwrap();
        session.wait_ready().await.unwrap();
        session
    });
    let reply = server.rcon("forceload add -80 -80 80 80").unwrap();
    println!("forceload add: {reply}");
    assert!(!reply.contains("Unknown"), "forceload: {reply:?}");
    for pos in [
        ChunkPos::new(0, 0),
        ChunkPos::new(4, 0),
        ChunkPos::new(1, 1),
        PROOF_HOLE,
    ] {
        wait_for_loaded_chunk(&server, "minecraft:overworld", pos);
    }
    rcon_all(
        &server,
        &[
            ("setblock 2 -60 2 chest", "Changed the block"),
            (
                r#"data merge block 2 -60 2 {Items:[{Slot:0b,id:"minecraft:diamond_sword",count:1},{Slot:1b,id:"minecraft:bread",count:3}]}"#,
                "Modified block data",
            ),
            (
                r#"setblock 11 -60 11 oak_sign{front_text:{messages:["Line one","Line two","",""]}}"#,
                "Changed the block",
            ),
            (
                r#"summon minecraft:villager 1 -60 1 {NoAI:1b,NoGravity:1b,Silent:1b,VillagerData:{profession:"minecraft:cleric",level:1,type:"minecraft:plains"}}"#,
                "Summoned new Cleric",
            ),
            (
                r"summon minecraft:wolf 3 -60 3 {NoAI:1b,NoGravity:1b,Tame:1b,Owner:[I;1,2,3,4]}",
                "Summoned new Wolf",
            ),
            (
                r"summon minecraft:armor_stand 6 -60 6 {NoGravity:1b,ShowArms:1b}",
                "Summoned new Armor Stand",
            ),
            ("setblock 9 -60 9 water", "Changed the block"),
            ("setblock 9 -60 8 lava", "Changed the block"),
            ("setblock 10 -61 10 stone", "Changed the block"),
            ("setblock 10 -60 10 repeater[delay=2]", "Changed the block"),
            // Something built in the chunk at the east edge of a view-distance 2 square:
            // a block replacing the ground and a sign and chest above it.
            ("setblock 66 -61 2 minecraft:bricks", "Changed the block"),
            (
                r#"setblock 66 -60 2 minecraft:oak_sign{front_text:{messages:["Built","here","",""]}}"#,
                "Changed the block",
            ),
            ("setblock 67 -60 2 minecraft:chest", "Changed the block"),
            (
                r"summon minecraft:villager 67.5 -60 2.5 {NoAI:1b,NoGravity:1b,Silent:1b}",
                "Summoned new Villager",
            ),
        ],
    );
    // One interior quart-cell patch per chunk: every chunk keeps its edge cells on plains so
    // a finished neighbour answers the same biome as its stored noise at a chunk border, while
    // the patches still border plains inside the chunks.
    for (x0, z0, x1, z1, biome, border) in [
        (4, 4, 7, 7, "minecraft:desert", false),
        (20, 20, 23, 23, "minecraft:swamp", false),
        (20, 4, 23, 7, "minecraft:jungle", false),
        (4, 20, 7, 23, "minecraft:badlands", false),
        (68, 4, 71, 7, "minecraft:taiga", false),
    ] {
        for (y0, y1) in [(-64, 63), (64, 191), (192, 319)] {
            let command = format!("fillbiome {x0} {y0} {z0} {x1} {y1} {z1} {biome}");
            let reply = server.rcon(&command).unwrap();
            assert!(!reply.contains("Unknown"), "{command}: {reply:?}");
            assert!(!reply.contains("Too many"), "{command}: {reply:?}");
            if !border && y0 == -64 {
                println!("{command} -> {reply}");
            }
        }
    }
    rcon_all(
        &server,
        &[("forceload remove all", "Unmarked"), STOP_RANDOM_TICKS],
    );
    wait_for_block_states_to_rest(&server);
    freeze_until_confirmed(|command| server.rcon(command));
    runtime.block_on(session.disconnect()).unwrap();
    server.save_all().unwrap();
    server.stop_and_copy_world(dest).unwrap();
}

/// The props of the official 26.4 server at `view` (the vanilla server jar).
fn official_26_4_props_for(view: u8) -> (PaperProps, plank_testkit::auth_server::FakeServices) {
    let (dir, jar) = plank_testkit::vanilla::runtime(plank_data::GameVersion::V26_4);
    let props = PaperProps::flat(view)
        .with("region-file-compression", "deflate")
        .with("difficulty", "peaceful")
        .with("spawn-monsters", "false")
        .with_vanilla(&dir, &jar);
    with_local_services(props)
}

/// Pumps `session` until its client has every chunk of the square of `radius` around chunk
/// (0, 0). A server sends a chunk only once it is full, so each of them is complete; the
/// chunks a comparison reads must all be, and a player who leaves earlier leaves the far ones
/// unfinished (measured: heightmaps absent at the edge of the played area, or a chunk the
/// view alone held never loaded at all). `None` waits for nothing.
async fn receive_square(
    session: &mut Session,
    radius: Option<i32>,
    server: &str,
) -> anyhow::Result<()> {
    let Some(radius) = radius else {
        return Ok(());
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(180);
    loop {
        let received = session.chunk_positions();
        let missing: Vec<(i32, i32)> = (-radius..=radius)
            .flat_map(|x| (-radius..=radius).map(move |z| (x, z)))
            .filter(|pos| !received.contains(pos))
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        assert!(
            std::time::Instant::now() < deadline,
            "{server} did not send {} chunks of the compared area in time: {missing:?}",
            missing.len()
        );
        session.pump_for(Duration::from_millis(250)).await?;
    }
}

/// Joins a 26.4 server, waits for its spawn area, holds the player for `idle` so the chunks
/// around it load and until it has every chunk within `area` ([`receive_square`]), and
/// leaves.
fn join_26_4_for(addr: SocketAddr, idle: Duration, area: Option<i32>) -> usize {
    let login = LoginOptions::for_version(addr, plank_data::GameVersion::V26_4);
    runtime()
        .block_on(async {
            let mut session = Session::join_login(addr, "Oracle", &login).await?;
            session.wait_ready().await?;
            session.pump_for(idle).await?;
            receive_square(&mut session, area, "Plank").await?;
            let chunks = session.trace().chunks;
            session.disconnect().await?;
            Ok::<usize, anyhow::Error>(chunks)
        })
        .expect("join the 26.4 server")
}

/// Sends `tick freeze` until the server confirms it, then checks `tick query` reports a
/// frozen game.
///
/// A remote console command can fail while a loaded machine runs many servers at once (the
/// upgrade proof runs beside other Docker tests); the old code ignored that error, and the
/// player then joined an unfrozen server that ticked every loaded entity for the whole
/// session (a sheep moved and a chicken's `EggLayTime` was 41 ticks apart in one run).
/// Joining only after the confirmation makes the session start frozen.
fn freeze_until_confirmed(mut command: impl FnMut(&str) -> anyhow::Result<String>) -> String {
    for attempt in 1..=120 {
        match command("tick freeze") {
            Ok(reply) if reply.to_ascii_lowercase().contains("frozen") => {
                let query = command("tick query").unwrap_or_default();
                assert!(
                    query.to_ascii_lowercase().contains("frozen"),
                    "tick query after the freeze: {query:?}"
                );
                return reply;
            }
            Ok(reply) => println!("tick freeze answered {reply:?} (attempt {attempt}), retrying"),
            Err(error) => println!("tick freeze failed ({error:#}) (attempt {attempt}), retrying"),
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    panic!("the server did not confirm tick freeze");
}

/// [`freeze_until_confirmed`] retries a failed command and only returns once frozen.
#[test]
fn freeze_waits_for_the_confirmation() {
    let mut calls = 0;
    let reply = freeze_until_confirmed(|command| {
        calls += 1;
        match command {
            "tick freeze" if calls < 3 => anyhow::bail!("connecting to RCON timed out"),
            "tick freeze" => Ok("The game is frozen".to_owned()),
            "tick query" => Ok("The game is frozen. Target tick rate: 20.0 per second.".to_owned()),
            other => panic!("unexpected command {other:?}"),
        }
    });
    assert_eq!(reply, "The game is frozen");
    assert_eq!(calls, 4, "two failed freezes, the freeze, the query");
}

/// Starts Plank in 26.4 mode on a copy of `source` at `view`, joins a player for `idle`, and
/// stops cleanly. Returns the saved world.
fn start_plank_26_4_frozen(source: &Path, view: u8) -> (PlankUnderTest, Rcon) {
    let world = TempWorld::copy_from(source).unwrap();
    let config = reference_world(world.path());
    let mut plank = PlankConfig::default();
    plank.world.game_version = plank_data::GameVersion::V26_4;
    let mut settings = reference_settings();
    settings.view_distance = view;
    settings.simulation_distance = view;
    settings.spawn_protection = 0;
    let mut launch = launch_config_with(&world, settings, config, Some(256), plank).unwrap();
    launch.rcon = Some(RconSettings {
        bind: "127.0.0.1:0".parse().unwrap(),
        password: THROWAWAY_RCON_PASSWORD.to_owned(),
    });
    let server = start_plank_launch(world, launch).expect("Plank starts in 26.4 mode");
    let target = RconTarget::new(server.rcon_addr().unwrap(), THROWAWAY_RCON_PASSWORD);
    let mut rcon = target.wait_ready(Duration::from_secs(60)).unwrap();
    let (command, expected) = STOP_RANDOM_TICKS;
    let reply = rcon.command(command).unwrap();
    assert!(reply.contains(expected), "{command}: {reply:?}");
    let reply = freeze_until_confirmed(|command| rcon.command(command));
    println!("Plank 26.4 frozen: {reply}");
    (server, rcon)
}

fn plank_26_4_run(source: &Path, view: u8, idle: Duration, area: Option<i32>) -> TempWorld {
    let (plank, _rcon) = start_plank_26_4_frozen(source, view);
    let chunks = join_26_4_for(plank.local_addr(), idle, area);
    println!("Plank 26.4 (view {view}): {chunks} chunks arrived");
    plank.shutdown()
}

/// Opens `source` with the official 26.4 server at `view`, joins a player, waits until it
/// has every chunk within `area` ([`receive_square`], for a world compared afterwards) and
/// for `wait_chunks`, checks `markers` (each `execute if ...` must see its block or entity)
/// while the player is online, saves and copies the world to `dest`.
///
/// A far chunk is held by the player's view alone: one that was not full when the player left
/// is never loaded (measured: a player leaving at once, chunk (4, 0) never loaded).
#[allow(clippy::too_many_arguments, reason = "the oracle's path and checks")]
fn official_26_4_run(
    source: &Path,
    dest: &Path,
    view: u8,
    allow_datafix: bool,
    wait_chunks: &[ChunkPos],
    markers: &[&str],
    area: Option<i32>,
) {
    let copy = TempWorld::copy_from(source).unwrap();
    let (props, _services) = official_26_4_props_for(view);
    let server = ThrowawayPaper::start(copy.path(), &props).expect("start the official 26.4");
    let reply = freeze_until_confirmed(|command| server.rcon(command));
    println!("official 26.4 frozen: {reply}");
    rcon_all(&server, &[STOP_RANDOM_TICKS]);
    let login = LoginOptions::for_version(server.addr(), plank_data::GameVersion::V26_4);
    let chunks = runtime()
        .block_on(async {
            let mut session = Session::join_login(server.addr(), "Oracle", &login).await?;
            session.wait_ready().await?;
            session.pump_for(Duration::from_secs(2)).await?;
            receive_square(&mut session, area, "the official 26.4 server").await?;
            let deadline = std::time::Instant::now() + Duration::from_secs(120);
            for &pos in wait_chunks {
                while !chunk_is_loaded(&server, "minecraft:overworld", pos) {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "{pos:?} was not loaded in time"
                    );
                    session.pump_for(Duration::from_millis(250)).await?;
                }
            }
            for marker in markers {
                let command = format!("{marker} run seed");
                let reply = server.rcon(&command).unwrap();
                assert!(
                    reply.contains("Seed"),
                    "{command}: expected the condition to hold, got {reply:?}"
                );
            }
            let chunks = session.trace().chunks;
            session.disconnect().await?;
            Ok::<usize, anyhow::Error>(chunks)
        })
        .expect("join the official 26.4 server");
    println!("official 26.4 (view {view}): {chunks} chunks arrived");
    assert_clean_oracle_log(&server, allow_datafix);
    server.save_all().unwrap();
    server.stop_and_copy_world(dest).unwrap();
}

/// Clears the chunk, entity and POI records outside `lo..=hi` in both axes from every
/// dimension of `world` (in place, on a copy): outside a server's forced area the stored
/// records are a generated margin of proto chunks at whatever generation step each server
/// reached, and the joining player's view area is generated by one server only, so those
/// records are generation progress, not stored content. Their content is compared against
/// the original world in the upgrade comparison.
fn crop_world_records(world: &Path, lo: i32, hi: i32) {
    use plank_anvil::region::{OpenMode, RegionFile};

    let mut dirs = vec![world.to_path_buf()];
    if let Ok(namespaces) = std::fs::read_dir(world.join("dimensions")) {
        for namespace in namespaces.flatten() {
            if let Ok(dimensions) = std::fs::read_dir(namespace.path()) {
                for dimension in dimensions.flatten() {
                    if dimension.path().is_dir() {
                        dirs.push(dimension.path());
                    }
                }
            }
        }
    }
    for dir in dirs {
        for folder in ["region", "entities", "poi"] {
            let folder_path = dir.join(folder);
            let Ok(entries) = std::fs::read_dir(&folder_path) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().is_none_or(|extension| extension != "mca") {
                    continue;
                }
                let mut region = RegionFile::open(&path, OpenMode::ReadWrite)
                    .unwrap()
                    .unwrap();
                for pos in region.occupied() {
                    if pos.x < lo || pos.x > hi || pos.z < lo || pos.z > hi {
                        let timestamp = region.timestamp(pos);
                        region.clear(pos, timestamp).unwrap();
                    }
                }
                region.close().unwrap();
            }
        }
    }
}

/// Copies only the overworld's chunk, entity and POI records in `-6..=6` from `source` into
/// `dest`, so the proof comparison looks at the played area and not at a server's generated
/// margin or paper-style metadata.
fn proof_copy_played_area(source: &Path, dest: &Path) {
    use plank_anvil::region::{OpenMode, RegionFile};

    fn copy_dir(from: &Path, to: &Path) {
        if !from.is_dir() {
            return;
        }
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap().flatten() {
            let path = entry.path();
            if path.is_file() {
                std::fs::copy(&path, to.join(entry.file_name())).unwrap();
            }
        }
    }
    std::fs::create_dir_all(dest).unwrap();
    if source.join("level.dat").is_file() {
        std::fs::copy(source.join("level.dat"), dest.join("level.dat")).unwrap();
    }
    let dimension = if source
        .join("dimensions/minecraft/overworld/region")
        .is_dir()
    {
        source.join("dimensions/minecraft/overworld")
    } else {
        source.to_path_buf()
    };
    for folder in ["region", "entities", "poi"] {
        let from = dimension.join(folder);
        if !from.is_dir() {
            continue;
        }
        let to = dest.join(folder);
        copy_dir(&from, &to);
        let mut files: Vec<PathBuf> = std::fs::read_dir(&to)
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "mca"))
            .collect();
        files.sort();
        for file in files {
            let mut region = RegionFile::open(&file, OpenMode::ReadWrite)
                .unwrap()
                .unwrap();
            for pos in region.occupied() {
                if pos == PROOF_HOLE
                    || pos.x.abs() > PROOF_PLAYED_RADIUS
                    || pos.z.abs() > PROOF_PLAYED_RADIUS
                {
                    let timestamp = region.timestamp(pos);
                    region.clear(pos, timestamp).unwrap();
                }
            }
            region.close().unwrap();
        }
    }
}

/// Compares the overworld chunk records of `before` and `after` in the played area.
fn proof_compare(name: &str, before: &Path, after: &Path, allowed: &AllowedDifferences) {
    let left = tempfile::tempdir().unwrap();
    let right = tempfile::tempdir().unwrap();
    let left_world = left.path().join("world");
    let right_world = right.path().join("world");
    proof_copy_played_area(before, &left_world);
    proof_copy_played_area(after, &right_world);
    compare_worlds(name, &left_world, &right_world, allowed);
}

/// Counts the stored chunk forms in the overworld of `world`: kept form (`features` or the
/// older `biomes` with noise and record), still owing (`noise_biomes` with record), full, and
/// anything else.
fn proof_chunk_forms(world: &Path) -> (usize, usize, usize, usize) {
    let records = world_scan::chunk_records(&proof_region_dir(world)).unwrap();
    let mut kept = 0;
    let mut owed = 0;
    let mut full = 0;
    let mut other = 0;
    let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
    for record in records.values() {
        let Some(root) = record.nbt() else {
            other += 1;
            continue;
        };
        let status = stored_status(root);
        let has_record = root.contains_key("retrogen");
        let has_noise = root
            .list("sections")
            .unwrap_or_default()
            .iter()
            .filter_map(Tag::as_compound)
            .any(|section| section.contains_key("noise_biomes"));
        *kinds
            .entry(format!("{status}|record={has_record}|noise={has_noise}"))
            .or_default() += 1;
        match (status.as_str(), has_record, has_noise) {
            ("minecraft:biomes" | "minecraft:features", true, true) => kept += 1,
            ("minecraft:noise_biomes", true, true) => owed += 1,
            ("minecraft:full", false, false) => full += 1,
            _ => other += 1,
        }
    }
    println!("chunk forms: {kinds:?}");
    (kept, owed, full, other)
}

/// Whether every stored chunk in the played area `-6..=6` is FULL in `world`.
fn proof_played_area_complete(world: &Path) -> bool {
    world_scan::chunk_records(&proof_region_dir(world))
        .unwrap()
        .iter()
        .filter(|(pos, _)| pos.x.abs() <= PROOF_PLAYED_RADIUS && pos.z.abs() <= PROOF_PLAYED_RADIUS)
        .all(|(_, record)| {
            record
                .nbt()
                .is_some_and(|root| stored_status(root) == "minecraft:full")
        })
}

/// The comparison of two upgraded worlds: only ticking and Paper's session metadata on
/// entities (kept verbatim by Plank, dropped by the official server) and the documented
/// blending gap for old chunks beside newly generated ones may differ.
const PROOF_UPGRADE_ALLOWED: AllowedDifferences = AllowedDifferences {
    chunk: &[
        (
            "LastUpdate",
            "the wall-clock time of each oracle run's save",
        ),
        (
            "InhabitedTime",
            "the chunk accumulates inhabited time while each server runs",
        ),
        (
            "blending_data",
            "the documented gap: old chunks are not blended into newly generated neighbours",
        ),
        (
            "Heightmaps",
            "compared separately below, where every block state of the chunk is equal",
        ),
        (
            "block_ticks",
            "pending ticks fire at different times in two runs",
        ),
        (
            "fluid_ticks",
            "pending ticks fire at different times in two runs",
        ),
        (
            "sections",
            "the light arrays are recomputed; block states, biomes and noise biomes are compared decoded",
        ),
    ],
    block_entity: &[],
    entity: &[
        (
            "Motion",
            "the entity ticks between the oracle's save and Plank's; its Pos is compared",
        ),
        (
            "LastGossipDecay",
            "a villager's gossip decay advances with the game time",
        ),
        (
            "OnGround",
            "the entity settles onto the ground during the session; its Pos is compared",
        ),
        ("Bukkit.Aware", "Paper's activation state, session metadata"),
        (
            "Bukkit.MaxDomestication",
            "Paper's own horse key, kept verbatim by Plank from the Paper-made source world and dropped by the official server",
        ),
        (
            "Bukkit.updateLevel",
            "Paper's session metadata, kept verbatim by Plank and dropped by the official server",
        ),
        (
            "Paper.Origin",
            "Paper's session metadata, kept verbatim by Plank and dropped by the official server",
        ),
        (
            "Paper.OriginWorld",
            "Paper's session metadata, kept verbatim by Plank and dropped by the official server",
        ),
        (
            "Paper.SpawnReason",
            "Paper's session metadata, kept verbatim by Plank and dropped by the official server",
        ),
        (
            "WorldUUIDMost",
            "Paper's session metadata, kept verbatim by Plank and dropped by the official server",
        ),
        (
            "WorldUUIDLeast",
            "Paper's session metadata, kept verbatim by Plank and dropped by the official server",
        ),
        (
            "Spigot.ticksLived",
            "Paper's session metadata, kept verbatim by Plank and dropped by the official server",
        ),
        (
            "item_based_steering",
            "26.4's default pig steering component, written by the official entity codec and read as default when absent",
        ),
    ],
    player: &[],
    saved_data: &[],
    level: &[],
    saved_data_skips: &[],
    records: true,
    fluids_may_flow: true,
    strip_component_sounds: false,
    normalize_tick_delays: true,
    normalize_light: true,
    light_must_match: false,
    normalize_counters: true,
    allow_missing: false,
    must_compare_all: true,
};

/// One stored chunk of `world` in the kept form.
fn proof_kept_chunk(world: &Path) -> ChunkPos {
    world_scan::chunk_records(&proof_region_dir(world))
        .unwrap()
        .iter()
        .find_map(|(pos, record)| {
            let root = record.nbt()?;
            let has_noise = root
                .list("sections")
                .unwrap_or_default()
                .iter()
                .filter_map(Tag::as_compound)
                .any(|section| section.contains_key("noise_biomes"));
            (matches!(
                stored_status(root).as_str(),
                "minecraft:features" | "minecraft:biomes"
            ) && root.contains_key("retrogen")
                && has_noise)
                .then_some(*pos)
        })
        .expect("a chunk in the kept form")
}

/// Builds a world saved at `pos` in the kept form and opens it with Plank at view 2, where a
/// player places `block` at `build`; returns the stopped world and checks the kept form is
/// still on disk with the block in it.
fn plank_builds_in_kept_chunk(source: &Path, pos: ChunkPos, build: &str, block: &str) -> TempWorld {
    let (server, mut rcon) = start_plank_26_4_frozen(source, 2);
    let addr = server.local_addr();
    let login = LoginOptions::for_version(addr, plank_data::GameVersion::V26_4);
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let player = std::thread::spawn(move || {
        runtime()
            .block_on(async {
                let mut session = Session::join_login(addr, "Oracle", &login).await?;
                session.wait_ready().await?;
                let _ = ready_tx.send(());
                session.pump_for(Duration::from_secs(8)).await?;
                session.disconnect().await?;
                Ok::<(), anyhow::Error>(())
            })
            .expect("the building player stays online");
    });
    ready_rx
        .recv_timeout(Duration::from_secs(60))
        .expect("the building player loaded");
    std::thread::sleep(Duration::from_secs(4));
    let reply = rcon.command(&format!("setblock {build} {block}")).unwrap();
    assert!(
        reply.contains("Changed the block"),
        "setblock {build}: {reply}"
    );
    let reply = rcon
        .command(&format!("execute if block {build} {block} run seed"))
        .unwrap();
    assert!(
        reply.contains("Seed"),
        "the build is in the loaded kept chunk: {reply:?}"
    );
    let reply = rcon.command("save-all flush").unwrap();
    assert!(reply.contains("Saved"), "save-all flush: {reply}");
    player.join().unwrap();
    let saved = server.shutdown();
    let forms = proof_chunk_forms(saved.path());
    println!("kept form after building: {forms:?}");
    assert!(forms.0 > 0, "a kept-form chunk is on disk");
    let saved_records = world_scan::chunk_records(&proof_region_dir(saved.path())).unwrap();
    let root_status = saved_records
        .get(&pos)
        .and_then(|record| record.nbt())
        .and_then(|root| root.string("status"));
    assert_eq!(
        root_status,
        Some("minecraft:features"),
        "the edited chunk is still in the kept form"
    );
    saved
}

/// The upgrade proof in Docker: a real 26.3 world upgrades to equal 26.4 worlds through Plank
/// and the official 26.4 server, Plank and the official server each finish what the other
/// stopped halfway, and a player's build in a kept-form chunk survives the official finish.
#[test]
#[allow(clippy::too_many_lines, reason = "the four proof phases in order")]
fn the_26_3_upgrade_proof() {
    let scratch = tempfile::tempdir().unwrap();
    let source = scratch.path().join("source-26.3");
    proof_26_3_world(&source);
    assert!(
        world_scan::chunk_records(&proof_region_dir(&source))
            .unwrap()
            .contains_key(&ChunkPos::new(4, 0)),
        "the source has the chunk with the build"
    );
    crop_proof_world(&source);
    remove_chunk_record(&source, PROOF_HOLE);
    {
        let records = world_scan::chunk_records(&proof_region_dir(&source)).unwrap();
        assert_eq!(
            records.len(),
            17 * 17 - 1,
            "the cropped source has one hole"
        );
        let proto = records
            .iter()
            .filter(|(pos, _)| pos.x.abs() <= 6 && pos.z.abs() <= 6)
            .filter(|(_, record)| {
                record
                    .nbt()
                    .is_some_and(|root| stored_status(root) != "minecraft:full")
            })
            .count();
        assert_eq!(proto, 0, "the played area is stored full");
        println!("source chunks: {}", records.len());
    }

    let marker_commands = [
        "execute if block 66 -61 2 minecraft:bricks",
        "execute if block 66 -60 2 minecraft:oak_sign",
        "execute if block 67 -60 2 minecraft:chest",
        "execute if block 2 -60 2 minecraft:chest",
        "execute if block 11 -60 11 minecraft:oak_sign",
        "execute if entity @e[type=minecraft:villager]",
        "execute if entity @e[type=minecraft:wolf]",
        "execute if entity @e[type=minecraft:armor_stand]",
    ];
    let marker_chunks = [
        ChunkPos::new(4, 0),
        ChunkPos::new(0, 0),
        ChunkPos::new(0, 0),
    ];

    // a. Plank upgrades the whole world in 26.4 mode; the official 26.4 server opens the same
    // 26.3 copy and upgrades it too. Biomes and everything else agree.
    println!("phase a: complete upgrades");
    let upgraded_a = TempWorld::copy_from(&source).unwrap();
    let report = plank_anvil::upgrade::upgrade_world(
        upgraded_a.path(),
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    )
    .unwrap();
    println!("upgrade report: {report:?}");
    let a_plank = plank_26_4_run(
        upgraded_a.path(),
        10,
        Duration::from_secs(30),
        Some(PROOF_PLAYED_RADIUS),
    );
    let forms = proof_chunk_forms(a_plank.path());
    println!("a Plank forms (kept, owed, full, other): {forms:?}");
    assert!(
        proof_played_area_complete(a_plank.path()),
        "Plank completed the upgrade of the played area"
    );
    assert!(forms.2 > 0, "Plank stored full chunks");
    let a_official = scratch.path().join("a-official");
    official_26_4_run(
        &source,
        &a_official,
        10,
        true,
        &marker_chunks,
        &marker_commands,
        Some(PROOF_PLAYED_RADIUS),
    );
    let allowed = PROOF_UPGRADE_ALLOWED;
    proof_compare(
        "official 26.4 complete to Plank complete",
        &a_official,
        a_plank.path(),
        &allowed,
    );

    // b. Plank stops halfway with chunks in the kept form; the official 26.4 server opens it
    // and finishes, accepted, without making a chunk anew, equal to a.
    println!("phase b: Plank half, official finishes");
    let upgraded_b = TempWorld::copy_from(&source).unwrap();
    plank_anvil::upgrade::upgrade_world(
        upgraded_b.path(),
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    )
    .unwrap();
    let b_half = plank_26_4_run(upgraded_b.path(), 2, Duration::from_secs(5), None);
    let forms = proof_chunk_forms(b_half.path());
    println!("b half forms (kept, owed, full, other): {forms:?}");
    assert!(forms.0 > 0, "Plank stopped with chunks in the kept form");
    assert!(forms.2 > 0, "Plank finished some chunks");
    let kept_pos = proof_kept_chunk(b_half.path());
    println!("a kept chunk: {kept_pos:?}");
    let b_official = scratch.path().join("b-official");
    official_26_4_run(
        b_half.path(),
        &b_official,
        10,
        false,
        &marker_chunks[..1],
        &marker_commands[..4],
        Some(PROOF_PLAYED_RADIUS),
    );
    proof_compare(
        "official finishing Plank's half to a",
        &a_official,
        &b_official,
        &allowed,
    );

    // c. The official server stops halfway; Plank finishes and agrees with a.
    println!("phase c: official half, Plank finishes");
    let upgraded_c = TempWorld::copy_from(&source).unwrap();
    plank_anvil::upgrade::upgrade_world(
        upgraded_c.path(),
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    )
    .unwrap();
    let c_half = scratch.path().join("c-half");
    official_26_4_run(upgraded_c.path(), &c_half, 2, false, &[], &[], None);
    let forms = proof_chunk_forms(&c_half);
    println!("c half forms (kept, owed, full, other): {forms:?}");
    assert!(forms.1 > 0, "the official server left chunks for later");
    assert!(forms.2 > 0, "the official server finished some chunks");
    let c_plank = plank_26_4_run(
        &c_half,
        10,
        Duration::from_secs(30),
        Some(PROOF_PLAYED_RADIUS),
    );
    let forms = proof_chunk_forms(c_plank.path());
    println!("c Plank forms: {forms:?}");
    assert!(
        proof_played_area_complete(c_plank.path()),
        "Plank finished the rest of the played area"
    );
    proof_compare(
        "Plank finishing the official half to a",
        a_plank.path(),
        c_plank.path(),
        &allowed,
    );

    // d. A player's build in a kept-form chunk survives the official server finishing it.
    println!("phase d: a build in a kept-form chunk survives the official finish");
    let build_x = kept_pos.x * 16 + 2;
    let build_z = kept_pos.z * 16 + 2;
    let build = format!("{build_x} -61 {build_z}");
    let built =
        plank_builds_in_kept_chunk(b_half.path(), kept_pos, &build, "minecraft:lapis_block");
    let d_official = scratch.path().join("d-official");
    let marker = format!("execute if block {build_x} -61 {build_z} minecraft:lapis_block");
    official_26_4_run(
        built.path(),
        &d_official,
        6,
        false,
        &[kept_pos],
        &[&marker],
        None,
    );
}

/// A throwaway Paper 26.4 on a new flat world from `generator_settings`. Flight is allowed
/// here and on Plank's side, as in the 26.3 twin: an empty layer list leaves no floor.
fn start_paper_26_4_flat(generator_settings: &str) -> (ThrowawayPaper, Rcon) {
    ensure_paper_26_4().expect("the Paper 26.4 reference container (runtime source)");
    let world = TempWorld::empty().unwrap();
    let props = paper_26_4_props(4)
        .with("generator-settings", generator_settings)
        .with("allow-flight", "true");
    let paper = ThrowawayPaper::start(world.path(), &props).expect("start a throwaway Paper 26.4");
    let rcon = paper
        .rcon_target()
        .wait_ready(Duration::from_secs(60))
        .expect("Paper RCON");
    (paper, rcon)
}

/// Plank 26.4 on a new flat world from `generator_settings`.
fn start_plank_26_4_flat(generator_settings: &str) -> (PlankUnderTest, Rcon) {
    let world = TempWorld::empty().unwrap();
    let mut settings = reference_settings();
    settings.view_distance = 4;
    settings.simulation_distance = 4;
    settings.spawn_protection = 0;
    settings.allow_flight = true;
    let config = plank_server::WorldConfig {
        allow_end: true,
        generator_settings: generator_settings.to_owned(),
        ..reference_world(world.path())
    };
    let mut plank = PlankConfig::default();
    plank.world.game_version = plank_data::GameVersion::V26_4;
    let mut launch = launch_config_with(&world, settings, config, Some(256), plank).unwrap();
    launch.rcon = Some(RconSettings {
        bind: "127.0.0.1:0".parse().unwrap(),
        password: THROWAWAY_RCON_PASSWORD.to_owned(),
    });
    let server = start_plank_launch(world, launch).unwrap();
    let target = RconTarget::new(server.rcon_addr().unwrap(), THROWAWAY_RCON_PASSWORD);
    let rcon = target.wait_ready(Duration::from_secs(60)).unwrap();
    (server, rcon)
}

/// The overworld generator stored in a stopped world (`world_gen_settings`), as text.
fn stored_flat_generator(world: &Path) -> String {
    for file in [
        world.join("dimensions/minecraft/overworld/data/minecraft/world_gen_settings.dat"),
        world.join("data/minecraft/world_gen_settings.dat"),
    ] {
        if file.exists() {
            let root = plank_anvil::nbt_file::read_gzip_nbt(&file)
                .unwrap()
                .expect("saved data");
            let data = root.compound("data").expect("data compound");
            let (_, stems) = plank_anvil::level::parse_world_gen_settings(data).unwrap();
            return format!("{:?}", stems[0].1);
        }
    }
    "missing world_gen_settings".to_owned()
}

const FLAT_PARTIAL_CASES_26_4: [(&str, &str); 6] = [
    (
        "unknown block",
        r#"{"layers":[{"block":"minecraft:bedrock","height":1},{"block":"minecraft:no_such_block","height":5},{"block":"minecraft:stone","height":3}],"biome":"minecraft:plains","features":false,"lakes":false,"structure_overrides":[]}"#,
    ),
    (
        "height 5000",
        r#"{"layers":[{"block":"minecraft:bedrock","height":1},{"block":"minecraft:stone","height":5000}],"biome":"minecraft:plains","features":false,"lakes":false,"structure_overrides":[]}"#,
    ),
    (
        "sum past 4064",
        r#"{"layers":[{"block":"minecraft:stone","height":4000},{"block":"minecraft:dirt","height":65}],"biome":"minecraft:plains","features":false,"lakes":false,"structure_overrides":[]}"#,
    ),
    (
        "lakes string",
        r#"{"layers":[{"block":"minecraft:bedrock","height":1},{"block":"minecraft:stone","height":3}],"biome":"minecraft:plains","features":false,"lakes":"true","structure_overrides":[]}"#,
    ),
    (
        "features number",
        r#"{"layers":[{"block":"minecraft:bedrock","height":1},{"block":"minecraft:stone","height":3}],"biome":"minecraft:plains","features":1,"lakes":false,"structure_overrides":[]}"#,
    ),
    (
        "empty layers",
        r#"{"layers":[],"biome":"minecraft:plains","features":false,"lakes":false,"structure_overrides":[]}"#,
    ),
];

/// `generator-settings` the flat codec only partly reads, on 26.4: the same stored
/// generator and first position on Paper 26.4 and on Plank, chunk [3, 3] equal whole and the
/// spawn chunk equal in contents (the 26.3 twin is
/// `flat_generator_settings_partial_differential`).
#[test]
fn flat_generator_settings_partial_differential_26_4() {
    let join = |addr: SocketAddr| {
        runtime().block_on(async {
            let options = LoginOptions::for_version(addr, plank_data::GameVersion::V26_4);
            let mut session = Session::join_with_login(addr, "Alpha", KnownPacks::Echo, &options)
                .await
                .expect("join the 26.4 server");
            session.wait_ready().await.unwrap();
            let arrived = session
                .pump_until(Duration::from_secs(30), &mut |trace| {
                    let chunks = chunk_positions(trace);
                    chunks.contains(&(0, 0)) && chunks.contains(&(3, 3))
                })
                .await
                .unwrap();
            assert!(arrived, "chunks (0, 0) and (3, 3) arrived on {addr}");
            let position = session.position().expect("the spawn teleport");
            let trace = session.disconnect().await.unwrap();
            (trace, position)
        })
    };
    let mut failures = Vec::new();
    for (name, json) in FLAT_PARTIAL_CASES_26_4 {
        println!("== {name}");
        let (paper, mut paper_rcon) = start_paper_26_4_flat(json);
        for rule in ["gamerule respawn_radius 0", "gamerule spawn_mobs false"] {
            paper_rcon.command(rule).unwrap();
        }
        let (paper_trace, paper_position) = join(paper.addr());
        let scratch = tempfile::tempdir().unwrap();
        let captured = scratch.path().join("captured");
        paper.stop_and_copy_world(&captured).unwrap();
        let paper_stored = stored_flat_generator(&captured);

        let (plank, mut plank_rcon) = start_plank_26_4_flat(json);
        for rule in ["gamerule respawn_radius 0", "gamerule spawn_mobs false"] {
            plank_rcon.command(rule).unwrap();
        }
        let (plank_trace, plank_position) = join(plank.local_addr());
        let plank_world = plank.shutdown();
        let plank_stored = stored_flat_generator(plank_world.path());

        let login = |trace: &JoinTrace| {
            decode_in(
                plank_data::GameVersion::V26_4,
                trace
                    .first_named(State::Play, "minecraft:login")
                    .expect("the play login packet"),
            )
            .unwrap()
        };
        let chunk_at = |trace: &JoinTrace, pos: (i32, i32)| {
            trace
                .in_state(State::Play)
                .filter(|packet| {
                    packet.name_for(trace.version) == "minecraft:level_chunk_with_light"
                })
                .find_map(|packet| {
                    let chunk: LevelChunkWithLight = decode(packet).ok()?;
                    ((chunk.x, chunk.z) == pos)
                        .then(|| ChunkView::from_packet(&chunk, OVERWORLD_SECTIONS).unwrap())
                })
                .expect("the compared chunk")
        };
        let mut problems = login_diff(&login(&paper_trace), &login(&plank_trace));
        if paper_position.map(f64::to_bits) != plank_position.map(f64::to_bits) {
            problems.push(format!(
                "spawn position: paper {paper_position:?}, plank {plank_position:?}"
            ));
        }
        if paper_stored != plank_stored {
            problems.push(format!(
                "stored generator: paper {paper_stored}, plank {plank_stored}"
            ));
        }
        // Which chunk is compared how: see the 26.3 twin's helper.
        let (paper_spawn, plank_spawn) = (
            chunk_at(&paper_trace, (0, 0)),
            chunk_at(&plank_trace, (0, 0)),
        );
        let (paper_new, plank_new) = (
            chunk_at(&paper_trace, (3, 3)),
            chunk_at(&plank_trace, (3, 3)),
        );
        problems.extend(partial_flat_chunk_differences(
            (&paper_spawn, &plank_spawn),
            (&paper_new, &plank_new),
        ));
        if !problems.is_empty() {
            failures.push(format!("{name}:\n  {}", problems.join("\n  ")));
        }
    }
    assert!(
        failures.is_empty(),
        "partial flat settings differ on 26.4:\n{}",
        failures.join("\n")
    );
}

// ---------------------------------------------------------------------------------------------
// Late joiner pairing against the official 26.4 server (tracking review 1 and 2)
// ---------------------------------------------------------------------------------------------

/// The UUIDs the pairing scenes give their own boat and cow: the scenes look their
/// entities up by UUID only, never by type, so no other entity of the world can stand in.
const SCENE_BOAT: uuid::Uuid = uuid::Uuid::from_u128(0x1a7e_0000_0000_4000_8000_0000_0000_b0a7);
const SCENE_COW: uuid::Uuid = uuid::Uuid::from_u128(0x1a7e_0000_0000_4000_8000_0000_0000_0c03);

/// A UUID as the int array of entity data.
fn uuid_ints(uuid: uuid::Uuid) -> String {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap,
        reason = "the four big-endian quarters of a UUID as signed ints"
    )]
    let quarter = |shift: u32| ((uuid.as_u128() >> shift) as u32) as i32;
    format!(
        "[I;{},{},{},{}]",
        quarter(96),
        quarter(64),
        quarter(32),
        quarter(0)
    )
}

/// Turns natural spawning off and removes what is there, by commands of an operator, so
/// that both servers build a pairing scene in the same conditions.
async fn quiet_world(operator: &mut Session) -> anyhow::Result<()> {
    for command in [
        "gamerule spawn_mobs false",
        "gamerule spawn_monsters false",
        "gamerule mob_drops false",
        "kill @e[type=!minecraft:player]",
    ] {
        operator.run_command(command).await?;
    }
    // Killed mobs are removed after their 20-tick death animation, and a slime splits then.
    for _ in 0..2 {
        operator.pump_for(Duration::from_secs(2)).await?;
        operator
            .run_command("kill @e[type=!minecraft:player]")
            .await?;
    }
    Ok(())
}

/// What the late joiner was told about the leash and the boat ride, in role terms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LatePairingFacts {
    leash: bool,
    boat_pairing: bool,
    player_pairing: bool,
}

/// Alpha (an operator) leashes a cow to himself and rides a boat; Bravo joins afterwards
/// and must still see the lead and the rider seated. Packets are matched by name, so the
/// same script runs against the official 26.4 server and Plank in 26.4 mode.
async fn late_joiner_pairing_26_4(addr: SocketAddr) -> anyhow::Result<LatePairingFacts> {
    use anyhow::Context as _;
    let login = LoginOptions::for_version(addr, plank_data::GameVersion::V26_4);
    let mut alpha = Session::join_op_login(addr, "Alpha", 4, &login).await?;
    alpha.pump_for(Duration::from_millis(700)).await?;
    let spawn = alpha.position().context("Alpha has no position")?;
    // Silent when the saved player is already creative.
    alpha
        .run_unanswered_command("gamemode creative Alpha")
        .await?;
    quiet_world(&mut alpha).await?;
    alpha
        .run_command(&format!(
            "summon minecraft:oak_boat {} {} {} {{UUID:{}}}",
            spawn[0] + 2.5,
            spawn[1],
            spawn[2],
            uuid_ints(SCENE_BOAT)
        ))
        .await?;
    alpha
        .run_command("ride Alpha mount @e[type=minecraft:oak_boat,limit=1,sort=nearest]")
        .await?;
    alpha
        .run_command(&format!(
            "summon minecraft:cow {} {} {} {{PersistenceRequired:1b,Silent:1b,NoAI:1b,UUID:{},leash:{{UUID:{}}}}}",
            spawn[0] - 2.5,
            spawn[1],
            spawn[2],
            uuid_ints(SCENE_COW),
            uuid_ints(plank_types::offline_uuid("Alpha"))
        ))
        .await?;
    alpha.pump_for(Duration::from_secs(2)).await?;
    let mut bravo = Session::join_login(addr, "Bravo", &login).await?;
    bravo.wait_ready().await?;
    for _ in 0..2 {
        alpha.pump_for(Duration::from_millis(500)).await?;
        bravo.pump_for(Duration::from_millis(500)).await?;
    }
    let facts = late_pairing_facts_26_4(bravo.trace())?;
    alpha.disconnect().await?;
    Ok(facts)
}

fn late_pairing_facts_26_4(trace: &JoinTrace) -> anyhow::Result<LatePairingFacts> {
    use anyhow::Context as _;
    let version = plank_data::GameVersion::V26_4;
    let named = |name: &str| {
        trace
            .in_state(State::Play)
            .filter(move |packet| packet.name_for(version) == name)
            .collect::<Vec<_>>()
    };
    let find_add = |uuid: uuid::Uuid| -> Option<i32> {
        named("minecraft:add_entity").iter().find_map(|packet| {
            let add: AddEntity = decode_in(version, packet).ok()?;
            (add.uuid == uuid).then_some(add.entity_id.0)
        })
    };
    let alpha_id = find_add(plank_types::offline_uuid("Alpha")).context("no Alpha")?;
    let boat_id = find_add(SCENE_BOAT).context("no boat")?;
    let cow_id = find_add(SCENE_COW).context("no cow")?;
    let leash = named("minecraft:set_entity_link").iter().any(|packet| {
        decode_in::<SetEntityLink>(version, packet)
            .is_ok_and(|link| link.source == cow_id && link.dest == alpha_id)
    });
    let play: Vec<_> = trace.in_state(State::Play).collect();
    let mut bundles: Vec<Vec<&Captured>> = Vec::new();
    let mut current: Option<Vec<&Captured>> = None;
    for packet in &play {
        if packet.name_for(version) == "minecraft:bundle_delimiter" {
            match current.take() {
                Some(bundle) => bundles.push(bundle),
                None => current = Some(Vec::new()),
            }
        } else if let Some(bundle) = &mut current {
            bundle.push(packet);
        }
    }
    let bundle_link = |bundle: &[&Captured], paired: i32| -> bool {
        let has_add = bundle.iter().any(|packet| {
            packet.name_for(version) == "minecraft:add_entity"
                && decode_in::<AddEntity>(version, packet).is_ok_and(|a| a.entity_id.0 == paired)
        });
        let has_link = bundle.iter().any(|packet| {
            packet.name_for(version) == "minecraft:set_passengers"
                && decode_in::<SetPassengers>(version, packet).is_ok_and(|sp| {
                    sp.vehicle.0 == boat_id && sp.passengers.iter().map(|v| v.0).eq([alpha_id])
                })
        });
        has_add && has_link
    };
    Ok(LatePairingFacts {
        leash,
        boat_pairing: bundles.iter().any(|b| bundle_link(b, boat_id)),
        player_pairing: bundles.iter().any(|b| bundle_link(b, alpha_id)),
    })
}

/// The late joiner pairing of `late_joiner_pairing_26_4`: the official vanilla 26.4 server
/// and Plank in 26.4 mode both send Bravo the cow's leash link and the boat ride links in
/// the pairing bundles.
#[test]
fn late_joiner_pairing_matches_vanilla_26_4() {
    let (dir, jar) = plank_testkit::vanilla::runtime(plank_data::GameVersion::V26_4);
    let world = TempWorld::empty().unwrap();
    let props = PaperProps::flat(4).with_vanilla(&dir, &jar);
    let extras =
        ThrowawayExtras::default().file("ops.json", operators_json(&["Alpha"], 4).as_bytes());
    let server = ThrowawayPaper::start_with(world.path(), &props, &extras).expect("vanilla 26.4");
    let vanilla = runtime()
        .block_on(late_joiner_pairing_26_4(server.addr()))
        .expect("vanilla script");
    drop(server);

    let world = TempWorld::empty().unwrap();
    std::fs::write(
        world.server_dir().join("ops.json"),
        operators_json(&["Alpha"], 4),
    )
    .unwrap();
    let mut plank_config = PlankConfig::default();
    plank_config.world.game_version = plank_data::GameVersion::V26_4;
    let mut settings = reference_settings();
    settings.view_distance = 4;
    settings.simulation_distance = 4;
    let config = launch_config_with(
        &world,
        settings,
        reference_world(world.path()),
        Some(256),
        plank_config,
    )
    .expect("plank launch config");
    let plank_server = start_plank_launch(world, config).expect("start Plank 26.4");
    let plank = runtime()
        .block_on(late_joiner_pairing_26_4(plank_server.local_addr()))
        .expect("plank script");
    plank_server.shutdown();

    for (name, facts) in [("vanilla 26.4", &vanilla), ("Plank", &plank)] {
        assert!(
            facts.leash && facts.boat_pairing && facts.player_pairing,
            "{name}: the late joiner missed a pairing link: {facts:?}"
        );
    }
    assert_eq!(vanilla, plank, "vanilla and Plank pairing facts differ");
}

// `/fillbiome` on 26.4: fills blocks, is read back over the wire and through
// `/execute`, and is still there after a clean restart on the same world (the 26.3
// half is in differential_commands; one version per test binary)
// ---------------------------------------------------------------------------------------------

fn start_fillbiome_plank_26_4(world: TempWorld) -> PlankUnderTest {
    let mut settings = reference_settings();
    settings.view_distance = 2;
    settings.simulation_distance = 2;
    let config = reference_world(world.path());
    let mut plank_config = PlankConfig::default();
    plank_config.world.game_version = plank_data::GameVersion::V26_4;
    let mut launch = launch_config_with(&world, settings, config, None, plank_config).unwrap();
    launch.rcon = Some(RconSettings {
        bind: SocketAddr::from(([127, 0, 0, 1], 0)),
        password: THROWAWAY_RCON_PASSWORD.to_owned(),
    });
    start_plank_launch(world, launch).unwrap()
}

/// One paletted biome container's 4096 values, read off the wire.
fn read_biome_values_26_4(data: &mut &[u8]) -> Vec<u32> {
    let bits = u8::decode(data).unwrap();
    if bits == 0 {
        let value = u32::try_from(VarInt::decode(data).unwrap().0).unwrap();
        return vec![value; 4096];
    }
    let palette: Vec<u32> = if bits <= 8 {
        let len = usize::try_from(VarInt::decode(data).unwrap().0).unwrap();
        (0..len)
            .map(|_| u32::try_from(VarInt::decode(data).unwrap().0).unwrap())
            .collect()
    } else {
        Vec::new()
    };
    let per_word = 64 / usize::from(bits);
    let words = 4096_usize.div_ceil(per_word);
    let packed: Vec<u64> = (0..words).map(|_| u64::decode(data).unwrap()).collect();
    let mask = (1u64 << bits) - 1;
    (0..4096)
        .map(|i| {
            let raw = u32::try_from(
                (packed[i / per_word] >> ((i % per_word) * usize::from(bits))) & mask,
            )
            .unwrap();
            palette
                .get(usize::try_from(raw).unwrap())
                .copied()
                .unwrap_or(raw)
        })
        .collect()
}

/// One paletted block container's values, skipped (4096 entries, indirect max 8 bits).
fn skip_block_values_26_4(data: &mut &[u8]) {
    let _ = read_biome_values_26_4(data);
}

async fn join_fillbiome_client_26_4(addr: SocketAddr) -> Session {
    let options = LoginOptions::for_version(addr, plank_data::GameVersion::V26_4);
    let mut session = Session::join_with_login(addr, "Alpha", KnownPacks::Echo, &options)
        .await
        .expect("join the fillbiome server");
    session.wait_ready().await.expect("ready");
    let arrived = session
        .pump_until(Duration::from_secs(30), &mut |trace| {
            trace.packets.iter().any(|p| {
                p.name_for(plank_data::GameVersion::V26_4) == "minecraft:level_chunk_with_light"
            })
        })
        .await
        .expect("pump until the first chunk");
    assert!(arrived, "a level chunk arrived (26.4)");
    session
}

async fn assert_biome_readback_26_4(session: &mut Session) {
    session
        .send_command("execute if biome 6 -58 6 minecraft:desert run say biome-found")
        .await
        .expect("send the readback");
    let found = session
        .pump_until(Duration::from_secs(10), &mut |trace| {
            trace
                .packets
                .iter()
                .any(|p| p.body.windows(11).any(|w| w == b"biome-found"))
        })
        .await
        .expect("pump for the readback");
    assert!(found, "execute if biome reads desert back (26.4)");
}

async fn fillbiome_phase_26_4(plank: &PlankUnderTest, fill: bool) {
    let version = plank_data::GameVersion::V26_4;
    let target = BlockPos::new(6, -58, 6);
    let entry = {
        let (x, y, z) = (
            usize::try_from(target.x & 15).unwrap_or(0),
            usize::try_from(target.y & 15).unwrap_or(0),
            usize::try_from(target.z & 15).unwrap_or(0),
        );
        (y << 8) | (z << 4) | x
    };
    let section_index = usize::try_from(target.y.div_euclid(16) + 4).unwrap_or(0);
    let desert = plank_data::registry::synced_registry_for(version, "minecraft:worldgen/biome")
        .and_then(|registry| registry.id_of("minecraft:desert"))
        .expect("desert in 26.4");
    let addr = plank.local_addr();
    let mut rcon = RconTarget::new(
        plank.rcon_addr().expect("rcon bound"),
        THROWAWAY_RCON_PASSWORD,
    )
    .wait_ready(Duration::from_secs(60))
    .unwrap();
    let mut session = join_fillbiome_client_26_4(addr).await;
    rcon.command("op Alpha").unwrap();
    session.pump_for(Duration::from_millis(500)).await.unwrap();
    if fill {
        let answer = rcon
            .command("fillbiome 0 -60 0 11 -49 11 minecraft:desert")
            .unwrap();
        println!("[26.4] fillbiome answer: {answer}");
        assert_biome_readback_26_4(&mut session).await;
        session.pump_for(Duration::from_millis(1000)).await.unwrap();
        let resend = session
            .trace()
            .packets
            .iter()
            .rev()
            .find(|p| p.name_for(version) == "minecraft:chunks_biomes")
            .expect("a chunks_biomes resend");
        let packet: ChunksBiomes = decode_in(version, resend).expect("decode the resend");
        assert_eq!(packet.chunks.len(), 1);
        assert_eq!(packet.chunks[0].pos, ChunkPos::new(0, 0));
        let mut data = packet.chunks[0].buffer.0.as_slice();
        let mut sections = Vec::new();
        while !data.is_empty() {
            sections.push(read_biome_values_26_4(&mut data));
        }
        assert_eq!(
            sections[section_index][entry], desert,
            "the resent biome at {target} (26.4)"
        );
    } else {
        let chunk_packet = session
            .trace()
            .packets
            .iter()
            .filter(|p| p.name_for(version) == "minecraft:level_chunk_with_light")
            .find_map(|p| {
                let packet: LevelChunkWithLight = decode_in(version, p).ok()?;
                (packet.x == 0 && packet.z == 0).then_some(packet)
            })
            .expect("the level chunk of (0, 0) after the restart");
        let mut data = chunk_packet.chunk.sections.0.as_slice();
        let mut sections = Vec::new();
        while !data.is_empty() {
            data = &data[4.min(data.len())..];
            skip_block_values_26_4(&mut data);
            sections.push(read_biome_values_26_4(&mut data));
        }
        assert_eq!(
            sections[section_index][entry], desert,
            "the saved chunk data at {target} (26.4)"
        );
        assert_biome_readback_26_4(&mut session).await;
    }
    session.disconnect().await.unwrap();
}

fn fillbiome_restart_26_4() {
    let world = TempWorld::empty().unwrap();
    let plank = start_fillbiome_plank_26_4(world);
    runtime().block_on(fillbiome_phase_26_4(&plank, true));
    let world = plank.shutdown();
    let plank = start_fillbiome_plank_26_4(world);
    runtime().block_on(fillbiome_phase_26_4(&plank, false));
    plank.shutdown();
}

#[test]
#[ignore = "differential: needs Docker (an in-process Plank)"]
fn fillbiome_restart_26_4_test() {
    fillbiome_restart_26_4();
}

// =============================================================================================
// /advancement commands
// =============================================================================================

/// Runs `command` over RCON and reads the session until it is quiet.
async fn rcon_command(rcon: &mut Rcon, session: &mut Session, command: &str) -> anyhow::Result<()> {
    rcon.command(command)?;
    session
        .pump_until_quiet(Duration::from_millis(300), Duration::from_secs(8))
        .await?;
    Ok(())
}

/// The system chat lines `trace` received since `from`.
fn system_chats_since(trace: &JoinTrace, from: usize) -> Vec<String> {
    trace
        .packets
        .iter()
        .skip(from)
        .filter(|packet| packet.state == State::Play)
        .filter(|packet| packet.name_for(trace.version) == "minecraft:system_chat")
        .filter_map(|packet| SystemMessage::from_body(&packet.body).ok())
        .map(|message| format!("chat {:?}", message.component))
        .collect()
}

/// Whether an advancement update since `from` adds `id` or sends its progress.
fn advancement_since(trace: &JoinTrace, from: usize, id: &str) -> bool {
    trace
        .play_since_name(from, "minecraft:update_advancements")
        .filter_map(|packet| decode::<UpdateAdvancements>(packet).ok())
        .any(|update| {
            update.added.iter().any(|added| added.id.to_string() == id)
                || update
                    .progress
                    .iter()
                    .any(|entry| entry.id.to_string() == id)
        })
}

/// Runs an advancement command and waits for the update that names `id`.
async fn advancement_command(
    rcon: &mut Rcon,
    session: &mut Session,
    command: &str,
    id: &str,
) -> anyhow::Result<()> {
    let from = session.mark();
    rcon.command(command)?;
    let seen = session
        .pump_until(Duration::from_secs(30), &mut |trace| {
            advancement_since(trace, from, id)
        })
        .await?;
    anyhow::ensure!(seen, "{command}: no advancement update named {id} in 30 s");
    session
        .pump_until_quiet(Duration::from_millis(300), Duration::from_secs(8))
        .await?;
    Ok(())
}

/// The advancement its every-tick trigger grants to every player.
const CRAFTING_TABLE_RECIPE: &str = "minecraft:recipes/decorations/crafting_table";

/// Revokes everything and waits until the crafting table recipe, which its every-tick
/// trigger grants again in a later tick, was sent again: its update belongs to this step.
async fn revoke_everything(rcon: &mut Rcon, session: &mut Session) -> anyhow::Result<()> {
    advancement_command(
        rcon,
        session,
        "advancement revoke Adv264 everything",
        CRAFTING_TABLE_RECIPE,
    )
    .await
}

/// The `/advancement` command rows of one 26.4 server: grant everything's toast flag, a
/// grant of a done advancement, and the progress entries of newly visible advancements.
#[allow(
    clippy::too_many_lines,
    reason = "one linear session script, step by step"
)]
async fn advancement_command_rows(
    addr: SocketAddr,
    rcon: &mut Rcon,
) -> anyhow::Result<Vec<(String, String)>> {
    let login = LoginOptions::for_version(addr, plank_data::GameVersion::V26_4);
    let mut session = Session::join_login(addr, "Adv264", &login).await?;
    session.wait_ready().await?;
    let mut rows: Vec<(String, String)> = Vec::new();
    // The join's own update names the crafting table recipe too: it must not be taken for
    // the answer to the first revoke.
    let joined = session
        .pump_until(Duration::from_secs(30), &mut |trace| {
            advancement_since(trace, 0, CRAFTING_TABLE_RECIPE)
        })
        .await?;
    anyhow::ensure!(
        joined,
        "the join sent no update naming {CRAFTING_TABLE_RECIPE}"
    );
    revoke_everything(rcon, &mut session).await?;

    // `grant ... everything` is silent: the mass update carries no toasts.
    let from = session.mark();
    advancement_command(
        rcon,
        &mut session,
        "advancement grant Adv264 everything",
        "minecraft:story/root",
    )
    .await?;
    let toasts = {
        let trace = session.trace();
        trace
            .play_since_name(from, "minecraft:update_advancements")
            .filter_map(|packet| decode::<UpdateAdvancements>(packet).ok())
            .map(|update| update.show_advancements.to_string())
            .collect::<Vec<_>>()
            .join(",")
    };
    rows.push(("command: grant everything update toasts".to_owned(), toasts));

    // A grant of an advancement already done fails and changes nothing.
    rcon_command(
        rcon,
        &mut session,
        "advancement grant Adv264 only minecraft:adventure/kill_a_mob minecraft:zombie",
    )
    .await?;
    let from = session.mark();
    rcon_command(
        rcon,
        &mut session,
        "advancement grant Adv264 only minecraft:adventure/kill_a_mob",
    )
    .await?;
    let value = {
        let trace = session.trace();
        let updates = trace
            .play_since_name(from, "minecraft:update_advancements")
            .filter_map(|packet| decode::<UpdateAdvancements>(packet).ok())
            .count();
        format!(
            "updates {updates} | {}",
            system_chats_since(trace, from).join(" | ")
        )
    };
    rows.push(("command: already-done grant".to_owned(), value));

    // A newly visible advancement gets its (empty) progress entry in the same packet.
    revoke_everything(rcon, &mut session).await?;
    let from = session.mark();
    advancement_command(
        rcon,
        &mut session,
        "advancement grant Adv264 only minecraft:story/root",
        "minecraft:story/root",
    )
    .await?;
    let value = {
        let trace = session.trace();
        let updates: Vec<UpdateAdvancements> = trace
            .play_since_name(from, "minecraft:update_advancements")
            .filter_map(|packet| decode::<UpdateAdvancements>(packet).ok())
            .collect();
        let added: usize = updates.iter().map(|update| update.added.len()).sum();
        let progress: usize = updates.iter().map(|update| update.progress.len()).sum();
        let mut missing: Vec<String> = updates
            .iter()
            .flat_map(|update| {
                update
                    .added
                    .iter()
                    .filter(|added| !update.progress.iter().any(|entry| entry.id == added.id))
                    .map(|added| added.id.to_string())
            })
            .collect();
        missing.sort();
        for (index, update) in updates.iter().enumerate() {
            println!(
                "visibility progress update {index}: added {:?}, progress {:?}",
                update
                    .added
                    .iter()
                    .map(|a| a.id.to_string())
                    .collect::<Vec<_>>(),
                update
                    .progress
                    .iter()
                    .map(|p| p.id.to_string())
                    .collect::<Vec<_>>()
            );
        }
        format!(
            "added {added} progress {progress} missing [{}]",
            missing.join(", ")
        )
    };
    rows.push(("command: visibility progress".to_owned(), value));
    let _ = session.disconnect().await;
    Ok(rows)
}

/// The `/advancement` command rows (grant everything, already-done grant, visibility
/// progress) of a throwaway Paper 26.4 and Plank 26.4 are equal.
#[test]
fn advancement_commands_match_paper_26_4() {
    let (paper, mut paper_rcon) = start_paper_26_4(2);
    let (plank, mut plank_rcon) = start_plank_26_4(2);
    let paper_rows = runtime()
        .block_on(advancement_command_rows(paper.addr(), &mut paper_rcon))
        .expect("Paper 26.4 advancement commands");
    let plank_rows = runtime()
        .block_on(advancement_command_rows(
            plank.local_addr(),
            &mut plank_rcon,
        ))
        .expect("Plank 26.4 advancement commands");
    assert_eq!(paper_rows, plank_rows);
}

// ---------------------------------------------------------------------------------------------
// The scoreboard package against the official 26.4 server, by RCON answers (stored
// results are read back from a command storage so the values themselves are compared).
// ---------------------------------------------------------------------------------------------

/// The scoreboard script both servers run; every answer is compared.
const SCOREBOARD_26_4: &[&str] = &[
    "scoreboard objectives add points dummy",
    "scoreboard objectives add menu trigger",
    "scoreboard objectives add hp health",
    "team add red",
    "team modify red color red",
    "bossbar add test:bar Test",
    "scoreboard players set Alpha points 5",
    "execute store result storage test:s r int 1 run scoreboard players get Alpha points",
    "data get storage test:s r",
    "scoreboard players set @a points 7",
    "scoreboard players add Alpha points 3",
    "execute store result storage test:s r int 1 run scoreboard players add Alpha points 2",
    "data get storage test:s r",
    "execute store result storage test:s r int 1 run scoreboard players remove Alpha points 4",
    "data get storage test:s r",
    "execute store result storage test:s r int 1 run scoreboard players operation Alpha points = Alpha points",
    "data get storage test:s r",
    "execute store result storage test:s r int 1 run bossbar get test:bar value",
    "data get storage test:s r",
    "bossbar set test:bar value 42",
    "execute store result storage test:s r int 1 run bossbar get test:bar value",
    "data get storage test:s r",
    "execute store result storage test:s r int 1 run bossbar get test:bar max",
    "data get storage test:s r",
    "execute store result storage test:s r int 1 run bossbar set test:bar max 33",
    "data get storage test:s r",
    "scoreboard players enable Alpha menu",
    "scoreboard players get Alpha menu",
    "scoreboard players set Alpha hp 3",
    "execute store result score Alpha hp run setblock 0 -60 0 minecraft:stone",
    "scoreboard players get Alpha hp",
    "team join red Alpha",
    "execute store success storage test:s flag int 1 run execute as @a[team=red] run setblock 1 -60 1 minecraft:stone",
    "data get storage test:s flag",
];

fn run_scoreboard_26_4(rcon: &mut Rcon) -> Vec<String> {
    SCOREBOARD_26_4
        .iter()
        .map(|command| {
            let answer = rcon.command(command).unwrap();
            format!("{command}\n  -> {answer}")
        })
        .collect()
}

#[test]
#[ignore = "differential: needs Docker (official 26.4 server and an in-process Plank)"]
fn scoreboard_commands_26_4() {
    let (dir, jar) = plank_testkit::vanilla::runtime(plank_data::GameVersion::V26_4);
    let world = TempWorld::empty().unwrap();
    let vanilla =
        ThrowawayPaper::start(world.path(), &PaperProps::flat(2).with_vanilla(&dir, &jar))
            .expect("start the official 26.4 server");
    let mut vanilla_rcon = vanilla
        .rcon_target()
        .wait_ready(Duration::from_secs(120))
        .expect("vanilla RCON");
    let vanilla_answers = run_scoreboard_26_4(&mut vanilla_rcon);

    let (_plank, mut plank_rcon) = start_plank_26_4(2);
    let plank_answers = run_scoreboard_26_4(&mut plank_rcon);

    let mut problems = Vec::new();
    for (vanilla, plank) in vanilla_answers.iter().zip(&plank_answers) {
        if vanilla != plank {
            problems.push(format!("vanilla: {vanilla}\n  plank:   {plank}"));
        }
    }
    assert!(
        problems.is_empty(),
        "{} differing answers:\n{}",
        problems.len(),
        problems.join("\n")
    );
}
