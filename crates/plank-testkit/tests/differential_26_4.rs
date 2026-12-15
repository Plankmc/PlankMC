//! 26.4 checks: the headless client speaks protocol 778 to the real vanilla/Paper 26.4
//! servers and to an in-process Plank running in 26.4 mode.

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing traces are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use std::path::PathBuf;

use plank_protocol::State;
use plank_protocol::packets::login::v26_4;
use plank_testkit::client::{JoinTrace, Kicked, KnownPacks, LoginOptions, Session, TestClient};
use plank_testkit::fixtures::workspace_root;
use plank_testkit::harness::{
    TempWorld, ensure_paper_26_4, ensure_paper_26_4_online, start_plank_for_version,
};
use plank_testkit::paper::{PaperProps, ThrowawayPaper};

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
