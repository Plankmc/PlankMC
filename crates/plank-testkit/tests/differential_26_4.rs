//! 26.4 reference-side checks: the headless client speaks protocol 778 to the real
//! vanilla/Paper 26.4 servers. No Plank comparison here until the server-side 26.4 login
//! lands (MV-A4 part 2).

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing traces are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use std::path::PathBuf;

use plank_protocol::State;
use plank_testkit::client::{Kicked, KnownPacks, LoginOptions, Session, TestClient};
use plank_testkit::fixtures::workspace_root;
use plank_testkit::harness::{TempWorld, ensure_paper_26_4, ensure_paper_26_4_online};
use plank_testkit::paper::{PaperProps, ThrowawayPaper};

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

#[test]
fn paper_26_4_reference_join() {
    let addr = ensure_paper_26_4().expect("Paper 26.4 reference server");
    let trace = runtime()
        .block_on(TestClient::join_26_4(addr, "Ref264", 1))
        .expect("join Paper 26.4");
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
    runtime()
        .block_on(async {
            let mut session = Session::join_login(addr, "Ref264Chat", &login).await?;
            let replies = session.run_command("list").await?;
            assert!(
                !replies.is_empty(),
                "the server answered the chat command with system chat"
            );
            let trace = session.disconnect().await?;
            assert_eq!(trace.version, plank_data::GameVersion::V26_4);
            Ok::<(), anyhow::Error>(())
        })
        .unwrap();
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
