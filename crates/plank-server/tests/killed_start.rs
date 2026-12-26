//! The `plank` binary killed during its first start, before the spawn search has stored a
//! result: the next start searches and the world gets the spawn an undisturbed start gives.

#![allow(clippy::unwrap_used, clippy::expect_used)] // test setup fails loudly

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::Duration;

const BIN: &str = env!("CARGO_BIN_EXE_plank");

/// The longest silence of a server this test waits for.
const LIMIT: Duration = Duration::from_secs(300);

/// A server folder for an amplified world of seed -777, whose surface at (0, 0) and
/// searched spawn lie well above the placeholder height.
fn server_dir(version: plank_data::GameVersion) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("server.properties"),
        "online-mode=false\nserver-ip=127.0.0.1\nserver-port=0\nlevel-seed=-777\n\
         level-type=minecraft\\:amplified\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("plank.toml"),
        "[auth]\ndiscovery-url = \"http://127.0.0.1:1/minecraft/client\"\n",
    )
    .unwrap();
    fs::write(dir.path().join("eula.txt"), "eula=true\n").unwrap();
    copy_jar_cache(dir.path(), version);
    dir
}

/// Copies the test host's verified official server jar into the server folder's `cache/`.
fn copy_jar_cache(into: &Path, version: plank_data::GameVersion) {
    let cache = plank_mojang::testing::cache_dir();
    let version = plank_mojang::version::game_version(version.release_name()).unwrap();
    plank_mojang::cache::Assets::ensure(version, &cache).expect("official server jar");
    let target = into.join("cache");
    fs::create_dir_all(&target).unwrap();
    for name in [
        format!("mojang_{}.jar", version.id),
        format!("mojang_{}.server.jar", version.id),
    ] {
        if cache.join(&name).exists() {
            fs::copy(cache.join(&name), target.join(&name)).unwrap();
        }
    }
}

/// A running server and the lines it prints.
struct Server {
    child: Child,
    lines: Receiver<String>,
}

impl Server {
    fn start(dir: &Path, version: plank_data::GameVersion) -> Self {
        let mut child = Command::new(BIN)
            // A developer's own variable must not decide the EULA for a test.
            .env_remove("EULA")
            .args(["--nogui", "--game-version", version.family(), "--dir"])
            .arg(dir)
            .current_dir(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        let (sender, lines) = channel();
        // Reads to the end, so the server never blocks on a full pipe.
        std::thread::spawn(move || {
            for line in output.lines().map_while(Result::ok) {
                let _ = sender.send(line);
            }
        });
        Self { child, lines }
    }

    /// Waits for a line holding `marker`, or for the end of the output with `None`. A server
    /// silent for [`LIMIT`] is killed and fails the test.
    fn wait_for(&mut self, marker: Option<&str>) {
        loop {
            match self.lines.recv_timeout(LIMIT) {
                Ok(line) if marker.is_some_and(|marker| line.contains(marker)) => return,
                Ok(_) => {}
                Err(RecvTimeoutError::Disconnected) if marker.is_none() => return,
                Err(error) => {
                    let _ = self.child.kill();
                    panic!("waiting for {marker:?}: {error}");
                }
            }
        }
    }
}

/// The `initialized` flag and spawn of the world's `level.dat`.
fn mark(dir: &Path) -> (bool, Vec<i32>) {
    let root = plank_anvil::nbt_file::read_gzip_nbt(&dir.join("world/level.dat"))
        .unwrap()
        .unwrap();
    let data = root.compound("Data").unwrap();
    let pos = data.compound("spawn").and_then(|s| s.int_array("pos"));
    (data.boolean("initialized").unwrap(), pos.unwrap().to_vec())
}

#[allow(clippy::print_stderr, reason = "says when a run had nothing to resume")]
fn killed_start_is_searched_again(version: plank_data::GameVersion) {
    let dir = server_dir(version);
    let mut first = Server::start(dir.path(), version);
    first.wait_for(Some("Selecting global world spawn"));
    first.child.kill().unwrap();
    first.child.wait().unwrap();
    // The spawn of an undisturbed start.
    let searched = vec![0, 90, 16];
    let (initialized, spawn) = mark(dir.path());
    if initialized {
        // The search was faster than the kill: there is nothing to resume, but the world
        // must not be marked without the searched spawn.
        eprintln!("the first start stored its spawn before the kill");
        assert_eq!(spawn, searched);
    } else {
        assert_eq!(spawn, [0, 64, 0]);
    }

    let mut second = Server::start(dir.path(), version);
    second.wait_for(Some("Done ("));
    second
        .child
        .stdin
        .take()
        .unwrap()
        .write_all(b"stop\n")
        .unwrap();
    second.wait_for(None);
    assert!(second.child.wait().unwrap().success());
    // Not the placeholder a player would be buried at.
    assert_eq!(mark(dir.path()), (true, searched));
}

#[test]
fn a_server_killed_before_its_spawn_search_searches_on_the_next_start_in_26_3() {
    killed_start_is_searched_again(plank_data::GameVersion::V26_3);
}

#[test]
fn a_server_killed_before_its_spawn_search_searches_on_the_next_start_in_26_4() {
    killed_start_is_searched_again(plank_data::GameVersion::V26_4);
}
