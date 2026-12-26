//! The real `plank` binary in its own process, joined by a real client: the product must
//! install every hook it needs itself, without the test kit's process-wide hooks. An item
//! with components travels through the give command and must not be dropped.

#![allow(clippy::unwrap_used, clippy::expect_used)] // test setup fails loudly

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use plank_protocol::State;
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_testkit::client::{Session, operators_json};

const BIN: &str = env!("CARGO_BIN_EXE_plank");

fn copy_cache(source: &Path, dest: &Path) {
    if !source.is_dir() {
        return;
    }
    fs::create_dir_all(dest).unwrap();
    for entry in fs::read_dir(source).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        let target = dest.join(entry.file_name());
        if path.is_dir() {
            copy_cache(&path, &target);
        } else if let Err(e) = fs::copy(&path, &target) {
            // The tests run at once and share the cache: a temporary file in it can be
            // renamed away between its listing and its copy.
            assert_eq!(
                e.kind(),
                std::io::ErrorKind::NotFound,
                "{}: {e}",
                path.display()
            );
        }
    }
}

fn stop(mut child: Child) {
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(b"stop\n");
    }
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if child.try_wait().unwrap().is_some() {
            return;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn a_separate_server_process_serves_a_session_with_item_components() {
    // The in-process client below decodes and translates the session's item stacks.
    plank_mojang::testing::install_registries().expect("official server jar");
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("server.properties"),
        "server-ip=127.0.0.1\nserver-port=0\nonline-mode=false\nlevel-type=minecraft:flat\n\
         level-name=world\nview-distance=2\nsimulation-distance=2\nspawn-protection=0\n",
    )
    .unwrap();
    fs::write(dir.path().join("ops.json"), operators_json(&["Tester"], 4)).unwrap();
    fs::write(dir.path().join("eula.txt"), "eula=true\n").unwrap();
    // The binary reads the official jar from its server folder's cache; copy the test host's
    // verified copy so the process needs no network access.
    let _ = plank_mojang::testing::assets();
    copy_cache(
        &plank_mojang::testing::cache_dir(),
        &dir.path().join("cache"),
    );

    let child = Command::new(BIN)
        // A developer's own variable must not decide the EULA for a test.
        .env_remove("EULA")
        .arg("--dir")
        .arg(dir.path())
        .args(["--port", "0"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let log_path = dir.path().join("logs").join("latest.log");
    let deadline = Instant::now() + Duration::from_secs(120);
    let addr = loop {
        if Instant::now() >= deadline {
            let log = fs::read_to_string(&log_path).unwrap_or_default();
            stop(child);
            panic!("the server did not start: {log}");
        }
        if let Ok(log) = fs::read_to_string(&log_path)
            && log.contains("Done (")
            && let Some(line) = log.lines().find(|line| line.contains("Listening on "))
            && let Some(address) = line.split("Listening on ").nth(1)
            && let Ok(addr) = address.trim().parse()
        {
            break addr;
        }
        std::thread::sleep(Duration::from_millis(100));
    };

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let result = runtime.block_on(async {
        let mut session = Session::join_op(addr, "Tester", 4).await?;
        session
            .run_command("give Tester minecraft:diamond_sword[custom_name='Blade']")
            .await?;
        session.disconnect().await
    });
    stop(child);
    let trace = result.unwrap();
    let log = fs::read_to_string(&log_path).unwrap();
    assert!(
        !log.contains(plank_net::DROPPED_PACKET_LOG),
        "the separate server process dropped a packet:\n{log}"
    );
    let got_stack = trace
        .in_state(State::Play)
        .any(|packet| packet.id == cb::SET_PLAYER_INVENTORY || packet.id == cb::CONTAINER_SET_SLOT);
    assert!(
        got_stack,
        "the client got no inventory packet for the given item; trace: {:?}",
        trace
            .in_state(State::Play)
            .map(|packet| packet.name_for(trace.version))
            .collect::<Vec<_>>()
    );
}
