//! M6 W3: commands end to end on an in-process Plank with RCON enabled (no Docker).
//!
//! The same paths as `differential_commands.rs` (RCON listener, game loop, admin list files,
//! login checks, packets to clients), pinned to the values Paper showed there, so a
//! regression is caught without a Paper container.

// Test code: panicking on failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::net::SocketAddr;
use std::time::Duration;

use plank_config::PlankConfig;
use plank_net::RconSettings;
use plank_testkit::client::{Kicked, Session};
use plank_testkit::harness::{
    PlankUnderTest, TempWorld, launch_config_with, reference_settings, reference_world,
    start_plank_launch,
};
use plank_testkit::rcon::{Rcon, RconTarget};
use plank_types::offline_uuid;

const PASSWORD: &str = "e2e-secret";
const QUIET: Duration = Duration::from_millis(500);
const MAX: Duration = Duration::from_secs(5);

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

/// Plank on a fresh world with RCON on 127.0.0.1 and the given files in the server folder.
fn start(files: &[(&str, String)]) -> (PlankUnderTest, Rcon) {
    let world = TempWorld::empty().unwrap();
    for (name, text) in files {
        std::fs::write(world.server_dir().join(name), text).unwrap();
    }
    let mut settings = reference_settings();
    settings.view_distance = 2;
    settings.simulation_distance = 2;
    let config = reference_world(world.path());
    let mut launch =
        launch_config_with(&world, settings, config, None, PlankConfig::default()).unwrap();
    launch.rcon = Some(RconSettings {
        bind: SocketAddr::from(([127, 0, 0, 1], 0)),
        password: PASSWORD.to_owned(),
    });
    let plank = start_plank_launch(world, launch).unwrap();
    let rcon = RconTarget::new(plank.rcon_addr().expect("RCON is enabled"), PASSWORD)
        .wait_ready(Duration::from_secs(30))
        .unwrap();
    (plank, rcon)
}

async fn join(addr: SocketAddr, name: &str) -> Session {
    let mut session = Session::join(addr, name).await.unwrap();
    session.wait_ready().await.unwrap();
    session.pump_until_quiet(QUIET, MAX).await.unwrap();
    session
}

#[test]
fn rcon_op_resends_the_permission_level_and_tree_and_tells_other_operators() {
    let ops = serde_json::json!([{
        "uuid": offline_uuid("Bravo").to_string(), "name": "Bravo", "level": 2,
        "bypassesPlayerLimit": false,
    }]);
    let (plank, mut rcon) = start(&[("ops.json", ops.to_string())]);
    runtime().block_on(async {
        let mut alpha = join(plank.local_addr(), "Alpha").await;
        let mut bravo = join(plank.local_addr(), "Bravo").await;
        assert_eq!(alpha.trace().permission_level().unwrap(), Some(0));
        assert_eq!(bravo.trace().permission_level().unwrap(), Some(2));
        let trees = alpha.trace().commands_trees().unwrap().len();
        let bravo_mark = bravo.mark();

        assert_eq!(
            rcon.command("op Alpha").unwrap(),
            "Made Alpha a server operator"
        );
        alpha.pump_until_quiet(QUIET, MAX).await.unwrap();
        bravo.pump_until_quiet(QUIET, MAX).await.unwrap();
        assert_eq!(alpha.trace().permission_level().unwrap(), Some(4));
        assert_eq!(alpha.trace().commands_trees().unwrap().len(), trees + 1);
        let seen = bravo.trace().system_chats_since(bravo_mark).unwrap();
        assert_eq!(seen.len(), 1, "{seen:?}");
        assert_eq!(seen[0].translate_key(), Some("chat.type.admin"));
        assert!(
            seen[0].plain().contains("Rcon") && seen[0].plain().contains("commands.op.success"),
            "{}",
            seen[0].plain()
        );

        // Alpha's own feedback, and the broadcast to Bravo.
        let bravo_mark = bravo.mark();
        let own = alpha.run_command("gamemode creative").await.unwrap();
        bravo.pump_until_quiet(QUIET, MAX).await.unwrap();
        assert_eq!(own.len(), 1, "{own:?}");
        assert_eq!(
            own[0].translate_key(),
            Some("commands.gamemode.success.self")
        );
        let seen = bravo.trace().system_chats_since(bravo_mark).unwrap();
        assert_eq!(seen.len(), 1, "{seen:?}");
        assert!(seen[0].plain().starts_with("chat.type.admin[Alpha"));

        // `/tick` reaches every client.
        assert!(rcon.command("tick freeze").unwrap().contains("frozen"));
        bravo.pump_until_quiet(QUIET, MAX).await.unwrap();
        let state = bravo.trace().ticking_states().unwrap().pop().unwrap();
        assert!(state.frozen);
        rcon.command("tick unfreeze").unwrap();
        bravo.pump_until_quiet(QUIET, MAX).await.unwrap();
        assert!(
            !bravo
                .trace()
                .ticking_states()
                .unwrap()
                .pop()
                .unwrap()
                .frozen
        );

        // `deop` sends level 0 and the level-0 tree again.
        rcon.command("deop Alpha").unwrap();
        alpha.pump_until_quiet(QUIET, MAX).await.unwrap();
        assert_eq!(alpha.trace().permission_level().unwrap(), Some(0));
        let all = alpha.trace().commands_trees().unwrap();
        assert_eq!(all.first(), all.last());
        alpha.disconnect().await.unwrap();
        bravo.disconnect().await.unwrap();
    });
}

#[test]
fn bans_kick_refuse_and_are_written_to_the_files() {
    let (plank, mut rcon) = start(&[]);
    runtime().block_on(async {
        let mut carl = join(plank.local_addr(), "Carl").await;
        assert_eq!(
            rcon.command("ban Carl Griefing").unwrap(),
            "Banned Carl: Griefing"
        );
        let error = carl.pump_until_quiet(QUIET, MAX).await.unwrap_err();
        let kicked = error.downcast_ref::<Kicked>().unwrap();
        assert_eq!(kicked.reason, "multiplayer.disconnect.banned");

        let error = Session::join(plank.local_addr(), "Carl")
            .await
            .err()
            .unwrap();
        let refused = error.downcast_ref::<Kicked>().unwrap();
        assert_eq!(
            refused.reason,
            "multiplayer.disconnect.banned.reason[Griefing]"
        );

        assert!(rcon.command("whitelist on").unwrap().contains("on"));
        let error = Session::join(plank.local_addr(), "Zed")
            .await
            .err()
            .unwrap();
        let refused = error.downcast_ref::<Kicked>().unwrap();
        assert_eq!(refused.reason, "You are not whitelisted on this server!");
    });
    // A clean stop waits for the admin list writer.
    let world = plank.shutdown();
    let banned = std::fs::read_to_string(world.server_dir().join("banned-players.json")).unwrap();
    let entries: serde_json::Value = serde_json::from_str(&banned).unwrap();
    assert_eq!(entries[0]["name"], "Carl");
    assert_eq!(entries[0]["source"], "Rcon");
    assert_eq!(entries[0]["expires"], "forever");
    assert_eq!(entries[0]["reason"], "Griefing");
}
