//! 26.4 reference-side checks: the headless client speaks protocol 778 to the real
//! vanilla/Paper 26.4 servers. No Plank comparison here until the server-side 26.4 login
//! lands (MV-A4 part 2).

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing traces are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use plank_protocol::State;
use plank_testkit::client::{Kicked, KnownPacks, LoginOptions, TestClient};
use plank_testkit::harness::{ensure_paper_26_4, ensure_paper_26_4_online};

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
