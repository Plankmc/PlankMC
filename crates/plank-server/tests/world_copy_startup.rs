//! The `plank` binary's data-pack guard: a world with packs is refused without being
//! touched, and with `--world-copy=yes` the server starts on a cleaned copy.

#![allow(clippy::unwrap_used, clippy::expect_used)] // test setup fails loudly

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use plank_anvil::{AnvilOptions, NewWorldOptions, WorldPreset, open_world};
use plank_ports::FlatSettings;
use plank_types::{Difficulty, GameMode};

const BIN: &str = env!("CARGO_BIN_EXE_plank");

/// A server folder that starts offline (the auth discovery points nowhere).
fn server_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("server.properties"),
        "level-name=world\nonline-mode=false\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("plank.toml"),
        "[auth]\ndiscovery-url = \"http://127.0.0.1:1/minecraft/client\"\n",
    )
    .unwrap();
    dir
}

/// Creates a real flat world with Plank's own opener (and releases its lock).
fn create_world(dir: &Path) {
    let options = AnvilOptions::new(
        dir.join("world"),
        "world".to_owned(),
        NewWorldOptions {
            seed: 1,
            game_mode: GameMode::Survival,
            difficulty: Difficulty::Normal,
            hardcore: false,
            preset: WorldPreset::Flat(FlatSettings::classic()),
            generate_structures: false,
            spawn_y: -60,
        },
    );
    drop(open_world(options).unwrap());
}

/// Adds a data pack folder to the world.
fn add_pack(dir: &Path) {
    let pack = dir.join("world").join("datapacks").join("MyPack");
    fs::create_dir_all(&pack).unwrap();
    fs::write(pack.join("pack.mcmeta"), b"{}").unwrap();
}

/// Runs the binary. With `stop`, a `stop` line is already waiting on stdin, so the server
/// stops by itself (the world is still opened before the stop takes effect).
fn run(dir: &Path, args: &[&str], stop: bool) -> Output {
    let mut child = Command::new(BIN)
        .arg("--dir")
        .arg(dir)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    if stop {
        stdin.write_all(b"stop\n").unwrap();
    }
    drop(stdin);
    child.wait_with_output().unwrap()
}

/// Every file under `root` with its bytes, sorted by path.
fn snapshot(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    fn walk(dir: &Path, out: &mut Vec<(PathBuf, Vec<u8>)>) {
        let mut entries: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        entries.sort();
        for path in entries {
            if path.is_dir() {
                walk(&path, out);
            } else {
                out.push((path.clone(), fs::read(&path).unwrap()));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, &mut out);
    out
}

#[test]
fn a_world_with_data_packs_is_refused_untouched() {
    let dir = server_dir();
    create_world(dir.path());
    add_pack(dir.path());
    let before = snapshot(&dir.path().join("world"));

    let output = run(dir.path(), &["--world-copy=no"], false);
    assert!(
        !output.status.success(),
        "the server must not start: {output:?}"
    );
    assert_eq!(snapshot(&dir.path().join("world")), before);
    assert!(!dir.path().join("world_v2").exists());
    let props = fs::read_to_string(dir.path().join("server.properties")).unwrap();
    assert!(props.contains("level-name=world"), "{props}");
}

#[test]
fn a_world_with_data_packs_starts_on_a_copy_when_accepted() {
    let dir = server_dir();
    create_world(dir.path());
    add_pack(dir.path());
    let before = snapshot(&dir.path().join("world"));

    let output = run(dir.path(), &["--world-copy=yes", "--port", "0"], true);
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Preparing level \"world_v2\""), "{stdout}");

    // The original is untouched, the copy has no packs.
    assert_eq!(snapshot(&dir.path().join("world")), before);
    assert!(dir.path().join("world_v2/level.dat").is_file());
    assert_eq!(
        fs::read_dir(dir.path().join("world_v2/datapacks"))
            .unwrap()
            .count(),
        0
    );
    let props = fs::read_to_string(dir.path().join("server.properties")).unwrap();
    assert!(props.contains("level-name=world_v2"), "{props}");
}
