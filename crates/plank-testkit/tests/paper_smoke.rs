//! Smoke test of the throwaway Paper harness (M3 design §7.4, work package W0-C).
//!
//! Run with `cargo nextest run -p plank-testkit --features docker --test docker --profile docker
//! -E 'test(/^paper_smoke::/)'`.
//! The Paper runtime is copied from the long-lived `plank-paper-reference` container (started
//! with `docker compose -f docker/paper/compose.yml up -d --wait`), which is only read.

#![cfg(feature = "docker")]
// Test code: panicking on failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use plank_testkit::paper::{CLEAN_STOP_LINE, PaperProps, ThrowawayPaper, docker};
use plank_testkit::world_scan;

/// The address `docker port` reports right now.
fn published(paper: &ThrowawayPaper) -> SocketAddr {
    docker(["port", paper.id(), "25565"])
        .unwrap()
        .lines()
        .filter_map(|line| line.trim().parse::<SocketAddr>().ok())
        .find(SocketAddr::is_ipv4)
        .unwrap()
}

fn accepts_connections(addr: SocketAddr) -> bool {
    TcpStream::connect_timeout(&addr, Duration::from_secs(5)).is_ok()
}

#[test]
fn throwaway_lifecycle() {
    let scratch = tempfile::tempdir().unwrap();
    // A missing world directory starts a fresh world.
    let props = PaperProps::flat(2);
    let mut paper = ThrowawayPaper::start(&scratch.path().join("no-world"), &props).unwrap();
    let id = paper.id().to_owned();
    let volumes = paper.volumes().unwrap();
    assert!(
        !volumes.is_empty(),
        "the throwaway has an anonymous /data volume"
    );

    // start + addr: an ephemeral loopback port that accepts connections.
    let first = paper.addr();
    assert!(first.ip().is_loopback(), "{first}");
    assert_ne!(first.port(), 25565);
    assert_eq!(first, published(&paper));
    assert!(accepts_connections(first));

    // rcon: the server runs with the requested settings.
    let seed = paper.rcon("seed").unwrap();
    assert!(seed.contains("[1234567890]"), "{seed}");

    // freeze.
    paper.freeze().unwrap();
    let query = paper.rcon("tick query").unwrap();
    assert!(query.to_ascii_lowercase().contains("frozen"), "{query}");

    // restart: clean stop, new port mapping re-read, freeze re-issued.
    paper.restart().unwrap();
    let second = paper.addr();
    assert_eq!(
        second,
        published(&paper),
        "addr() is re-read after a restart"
    );
    assert!(accepts_connections(second));
    let query = paper.rcon("tick query").unwrap();
    assert!(
        query.to_ascii_lowercase().contains("frozen"),
        "freeze is re-issued after a restart: {query}"
    );
    let log = paper.log().unwrap();
    assert_eq!(
        log.matches("Starting minecraft server").count(),
        1,
        "log() starts at the last run"
    );
    assert!(
        !log.contains(CLEAN_STOP_LINE),
        "the current run has not stopped yet"
    );
    println!("ports: {first} then {second}");

    // Clean stop and world copy.
    let world = scratch.path().join("world");
    paper.stop_and_copy_world(&world).unwrap();
    assert!(world.join("level.dat").is_file());
    assert!(
        !world.join("session.lock").exists(),
        "the copy drops session.lock"
    );
    let region = world.join("dimensions/minecraft/overworld");
    assert!(region.is_dir(), "the overworld folder was copied");
    // The copied world is readable by the independent scanner.
    world_scan::chunk_records(&region.join("region")).unwrap();

    // Drop removed the container and its volume.
    assert!(
        docker(["inspect", id.as_str()]).is_err(),
        "container {id} still exists"
    );
    for volume in volumes {
        assert!(
            docker(["volume", "inspect", volume.as_str()]).is_err(),
            "volume {volume} still exists"
        );
    }
}
