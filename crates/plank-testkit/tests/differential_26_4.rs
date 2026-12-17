//! 26.4 checks: the headless client speaks protocol 778 to the real vanilla/Paper 26.4
//! servers and to an in-process Plank running in 26.4 mode.

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing traces are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use plank_config::PlankConfig;
use plank_items::ItemStack;
use plank_net::RconSettings;
use plank_protocol::State;
use plank_protocol::packets::configuration::{SelectKnownPacksRequest, UpdateEnabledFeatures};
use plank_protocol::packets::login::v26_4;
use plank_protocol::packets::play::{
    BlockUpdate, ClickType, InteractionHand, LevelChunkWithLight, Login, OpenScreen,
    PlayerPosition, Respawn, SetHealth,
};
use plank_protocol::types::direction;
use plank_testkit::client::{
    JoinTrace, Kicked, KnownPacks, LoginOptions, Session, SystemMessage, TestClient,
    chunk_positions, decode, decode_in,
};
use plank_testkit::compare::{
    ChunkView, OVERWORLD_SECTIONS, diff_chunk, login_diff, position_diff,
};
use plank_testkit::fixtures::workspace_root;
use plank_testkit::harness::{
    PlankUnderTest, TempWorld, ensure_paper, ensure_paper_26_4, ensure_paper_26_4_online,
    launch_config_with, paper_26_4_props, reference_settings, reference_world,
    start_plank_for_version, start_plank_launch,
};
use plank_testkit::interaction::Click;
use plank_testkit::inventory_cases::{MAX, QUIET};
use plank_testkit::paper::{PaperProps, THROWAWAY_RCON_PASSWORD, ThrowawayPaper};
use plank_testkit::rcon::{Rcon, RconTarget};
use plank_testkit::{stacks, trace};
use plank_types::BlockPos;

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

/// Pins Paper's wrong-version disconnect bodies for both references (26.3 and 26.4): the
/// 26.3 server sends its configured sentences, the 26.4 server the translation keys.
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
            "26.4 older",
            paper_26_4,
            777,
            r#"packet 0: {"translate":"multiplayer.disconnect.outdated_client","with":["26.4"]}"#,
        ),
        (
            "26.4 newer",
            paper_26_4,
            779,
            r#"packet 0: {"translate":"multiplayer.disconnect.outdated_server","with":["26.4"]}"#,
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

/// The cached 26.4 server jar (`cargo xtask extract-templates --version 26.4`) or
/// `PLANK_VANILLA_JAR`.
fn vanilla_26_4_jar() -> PathBuf {
    if let Some(path) = std::env::var_os("PLANK_VANILLA_JAR").filter(|v| !v.is_empty()) {
        return PathBuf::from(path);
    }
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map_or_else(|| workspace_root().join("target"), PathBuf::from);
    target.join("xtask-cache/mojang-26.4/server.jar")
}

#[test]
fn vanilla_26_4_reference_join() {
    let jar = vanilla_26_4_jar();
    assert!(
        jar.is_file(),
        "no cached 26.4 server jar at {}: run `cargo xtask extract-templates --version 26.4` or set PLANK_VANILLA_JAR",
        jar.display()
    );
    let world = TempWorld::empty().unwrap();
    let props = PaperProps::flat(4).with_vanilla(
        jar.parent().unwrap(),
        jar.file_name().unwrap().to_str().unwrap(),
    );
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
fn start_plank_26_4(view_distance: u8) -> (PlankUnderTest, Rcon) {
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
fn start_paper_26_4(view_distance: u8) -> (ThrowawayPaper, Rcon) {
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
            [("minecraft".to_owned(), "core".to_owned(), "26.4".to_owned())],
            "the configuration offers the 26.4 core pack"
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
    session.pump_until_quiet(QUIET, MAX).await.unwrap();
    let placed = block_update_at(session.trace(), mark, target)
        .expect("the server acknowledged the placed block");
    assert_ne!(placed, 0, "placing left a block");
    assert_eq!(
        plank_data::blocks::block_of_state(u16::try_from(placed).unwrap()).map(|b| b.name),
        Some("minecraft:stone"),
        "the placed state is stone"
    );
    let mark = session.mark();
    session.start_dig(target, direction::NORTH).await.unwrap();
    session.pump_until_quiet(QUIET, MAX).await.unwrap();
    let broken = block_update_at(session.trace(), mark, target)
        .expect("the server acknowledged the broken block");
    assert_eq!(broken, 0, "breaking leaves air");

    // Inventory: a shift click in window 0 moves the dirt from the hotbar to the first
    // free main-inventory slot, and both servers answer with the changed slots.
    rcon.command("gamemode survival Alpha").unwrap();
    rcon.command("clear Alpha").unwrap();
    rcon.command("item replace entity Alpha hotbar.0 with minecraft:dirt 5")
        .unwrap();
    session.pump_until_quiet(QUIET, MAX).await.unwrap();
    let dirt = stacks::stack("dirt", 5).unwrap();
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
    session.pump_until_quiet(QUIET, MAX).await.unwrap();
    let open: OpenScreen = decode(
        session
            .trace()
            .play_since_name(mark, "minecraft:open_screen")
            .next()
            .expect("the chest opened"),
    )
    .unwrap();
    // The chest menu holds 27 chest slots, then the main inventory, then the hotbar at 54.
    session
        .click(&Click::pickup(open.container_id.0, 54, 0).input(ClickType::QuickMove))
        .await
        .unwrap();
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
    session.pump_until_quiet(QUIET, MAX).await.unwrap();
    session
        .use_item(InteractionHand::MainHand, -90.0, 10.0)
        .await
        .unwrap();
    session.pump_for(Duration::from_millis(1500)).await.unwrap();
    let ice_ball_golem_health = rcon
        .command("data get entity @e[type=minecraft:iron_golem,limit=1] Health")
        .unwrap();
    assert!(
        !ice_ball_golem_health.contains("100.0f"),
        "the ice ball hurt the golem: {ice_ball_golem_health}"
    );
    rcon.command("kill @e[type=minecraft:iron_golem]").unwrap();

    // The frostbite spawn egg places a frostbite (full 24 health), and twenty killed
    // frostbites drop their loot table's items: over enough kills the set of drops is the same
    // on both servers (the counts are random, the set is not).
    // Midnight: a frostbite is a zombie and burns in the day, which would change its health.
    rcon.command("time set 18000").unwrap();
    rcon.command("setblock 2 -60 2 minecraft:stone").unwrap();
    rcon.command("item replace entity Alpha weapon.mainhand with minecraft:frostbite_spawn_egg")
        .unwrap();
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
    session.pump_until_quiet(QUIET, MAX).await.unwrap();
    let frostbite_spawn_health = rcon
        .command("data get entity @e[type=minecraft:frostbite,limit=1] Health")
        .unwrap();
    assert!(
        frostbite_spawn_health.contains("24.0f"),
        "the spawn egg placed a frostbite: {frostbite_spawn_health}"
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
    session.pump_for(Duration::from_millis(2000)).await.unwrap();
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
        plank_data::GameVersion::V26_4.name(),
        "Plank's status advertises 26.4"
    );
    assert_eq!(
        plank_facts.status_protocol,
        plank_data::GameVersion::V26_4.protocol(),
        "Plank's status advertises protocol 778"
    );
}
