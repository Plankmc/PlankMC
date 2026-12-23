//! The `plank` binary killed during its first start, before the spawn search has stored a
//! result: the next start searches and the world gets the spawn an undisturbed start gives.

#![allow(clippy::unwrap_used, clippy::expect_used)] // test setup fails loudly

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_plank");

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
    let version = plank_mojang::version::game_version(version.name()).unwrap();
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

/// Starts the server and reads its output until a line holds `marker`.
fn start_until(dir: &Path, version: plank_data::GameVersion, marker: &str) -> Child {
    let mut child = Command::new(BIN)
        .args(["--nogui", "--game-version", version.name(), "--dir"])
        .arg(dir)
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    let mut seen = String::new();
    loop {
        line.clear();
        if output.read_line(&mut line).unwrap() == 0 {
            panic!("the server ended without {marker:?}:\n{seen}");
        }
        seen.push_str(&line);
        if line.contains(marker) {
            break;
        }
    }
    // Keep the pipe drained so the server never blocks on it.
    std::thread::spawn(move || std::io::copy(&mut output, &mut std::io::sink()));
    child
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

fn killed_start_is_searched_again(version: plank_data::GameVersion) {
    let dir = server_dir(version);
    let mut first = start_until(dir.path(), version, "Selecting global world spawn");
    first.kill().unwrap();
    first.wait().unwrap();
    assert_eq!(mark(dir.path()), (false, vec![0, 64, 0]));

    let mut second = start_until(dir.path(), version, "Done (");
    second.stdin.take().unwrap().write_all(b"stop\n").unwrap();
    assert!(second.wait().unwrap().success());
    // The spawn of an undisturbed start, not the placeholder a player would be buried at.
    assert_eq!(mark(dir.path()), (true, vec![0, 90, 16]));
}

#[test]
fn a_server_killed_before_its_spawn_search_searches_on_the_next_start_in_26_3() {
    killed_start_is_searched_again(plank_data::GameVersion::V26_3);
}

#[test]
fn a_server_killed_before_its_spawn_search_searches_on_the_next_start_in_26_4() {
    killed_start_is_searched_again(plank_data::GameVersion::V26_4);
}
