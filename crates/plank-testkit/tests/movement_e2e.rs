//! M4 W1-B end to end: server-side movement validation seen by a real client (`Session`) on
//! in-process Plank (M4 design D18).
//!
//! The cases live in `plank_testkit::movement_cases`, so the differential tests run the same
//! cases against a throwaway Paper (`differential_multiplayer.rs`).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::net::SocketAddr;

use anyhow::Result;
use plank_app::ServerSettings;
use plank_testkit::harness::{
    PlankUnderTest, TempWorld, reference_settings, reference_world, start_plank_in,
};
use plank_testkit::movement_cases::{self as cases, FLYING, INVALID_MOVEMENT, RelativeTeleport};
use plank_types::GameMode;

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn start(settings: ServerSettings) -> PlankUnderTest {
    let world = TempWorld::empty().unwrap();
    // The delayed-teleport-echo case runs its gamemode and teleport commands as this
    // operator; listing it harms no other case (they join under other names).
    std::fs::write(
        world.server_dir().join("ops.json"),
        plank_testkit::client::operators_json(&["DelayedEcho"], 4),
    )
    .unwrap();
    let config = reference_world(world.path());
    start_plank_in(world, settings, config, None).unwrap()
}

/// Runs `case` against a fresh Plank with `settings` and returns its outcome.
fn on_plank<F, T>(settings: ServerSettings, case: impl FnOnce(SocketAddr) -> F) -> T
where
    F: std::future::Future<Output = Result<T>>,
{
    let plank = start(settings);
    let result = runtime().block_on(case(plank.local_addr()));
    plank.shutdown();
    result.unwrap()
}

#[test]
fn eleven_blocks_in_one_tick_are_corrected() {
    let corrections = on_plank(reference_settings(), cases::eleven_blocks);
    assert_eq!(corrections, [RelativeTeleport::BACK_TO_SPAWN]);
}

#[test]
fn ten_blocks_in_one_tick_are_accepted() {
    let teleports = on_plank(reference_settings(), cases::ten_blocks);
    assert!(teleports.is_empty(), "{teleports:?}");
}

#[test]
fn a_nan_position_kicks() {
    assert_eq!(
        on_plank(reference_settings(), cases::nan_kick),
        INVALID_MOVEMENT
    );
}

#[test]
fn two_positions_without_client_tick_end_kick() {
    assert_eq!(
        on_plank(reference_settings(), cases::two_positions_kick),
        INVALID_MOVEMENT
    );
}

#[test]
fn floating_survival_players_are_kicked_for_flying() {
    let (reason, after) = on_plank(reference_settings(), cases::floating_kick);
    assert_eq!(reason, FLYING, "after {after:?}");
}

#[test]
fn a_teleport_echo_confirmed_after_gamemode_survival_kicks() {
    let reason = on_plank(reference_settings(), cases::delayed_teleport_echo_kick);
    assert_eq!(reason, FLYING);
}

#[test]
fn creative_players_are_not_kicked_for_flying() {
    let settings = ServerSettings {
        game_mode: GameMode::Creative,
        ..reference_settings()
    };
    on_plank(settings, cases::floating_allowed);
}

#[test]
fn allow_flight_keeps_floating_players() {
    let settings = ServerSettings {
        allow_flight: true,
        ..reference_settings()
    };
    on_plank(settings, cases::floating_allowed);
}
