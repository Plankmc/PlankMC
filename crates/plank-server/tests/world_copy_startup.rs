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
    write_server_files(dir.path());
    dir
}

fn write_server_files(dir: &Path) {
    fs::write(
        dir.join("server.properties"),
        "level-name=world\nonline-mode=false\n",
    )
    .unwrap();
    fs::write(
        dir.join("plank.toml"),
        "[auth]\ndiscovery-url = \"http://127.0.0.1:1/minecraft/client\"\n",
    )
    .unwrap();
    fs::write(dir.join("eula.txt"), "eula=true\n").unwrap();
}

/// Names `value` as the world container in `bukkit.yml`.
fn name_container(dir: &Path, value: &str) {
    fs::write(
        dir.join("bukkit.yml"),
        format!("settings:\n  world-container: '{value}'\n"),
    )
    .unwrap();
}

/// Creates a real flat world with Plank's own opener (and releases its lock).
fn create_world(dir: &Path) {
    // The classic flat preset reads the overworld dimension type from the jar.
    plank_mojang::testing::install_registries().expect("official server jar");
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

/// The game version the binary runs: `--game-version`, else the default (26.3).
fn game_version(args: &[&str]) -> plank_data::GameVersion {
    args.windows(2)
        .find(|pair| pair[0] == "--game-version")
        .and_then(|pair| pair[1].parse().ok())
        .unwrap_or_default()
}

/// Copies the test host's verified official server jars a server of `version` reads into the
/// server folder's `cache/`, where the binary looks for them: its own release's and the
/// canonical release's, which the 26.3 mode reads too.
fn copy_jar_cache(into: &Path, version: plank_data::GameVersion) {
    let cache = plank_mojang::testing::cache_dir();
    let target = into.join("cache");
    fs::create_dir_all(&target).unwrap();
    for release in [version, plank_data::translation::canonical_version()] {
        let release = plank_mojang::version::game_version(release.release_name()).unwrap();
        plank_mojang::cache::Assets::ensure(release, &cache).expect("official server jar");
        for name in [
            format!("mojang_{}.jar", release.id),
            format!("mojang_{}.server.jar", release.id),
        ] {
            // The outer jar is not needed when the inner one is right, so it may be absent.
            if cache.join(&name).exists() {
                fs::copy(cache.join(&name), target.join(&name)).unwrap();
            }
        }
    }
}

/// Runs the binary. With `stop`, a `stop` line is already waiting on stdin, so the server
/// stops by itself (the world is still opened before the stop takes effect).
fn run(dir: &Path, args: &[&str], stop: bool) -> Output {
    run_from(&std::env::current_dir().unwrap(), dir, args, stop)
}

/// [`run`] with the child's working directory set: `dir` is passed to `--dir` as given, so a
/// relative one resolves against `cwd` exactly as it does for a real start.
fn run_from(cwd: &Path, dir: &Path, args: &[&str], stop: bool) -> Output {
    // The binary caches the official server jars next to the server (`cache/`) and downloads
    // what is missing, which a waiting `stop` line cancels. Give it the test host's verified
    // copies.
    let server = if dir.is_absolute() {
        dir.to_path_buf()
    } else {
        cwd.join(dir)
    };
    copy_jar_cache(&server, game_version(args));
    let mut child = Command::new(BIN)
        .current_dir(cwd)
        // A developer's own variable must not accept the EULA for a test.
        .env_remove("EULA")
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

/// A `level-name` with a folder prefix keeps `eula.txt` (and the user cache) in the server
/// directory: the world lives in `maps/world`, the agreement next to `server.properties`,
/// as for the official server and Paper.
#[test]
fn a_nested_level_name_reads_the_eula_from_the_server_directory() {
    let dir = server_dir();
    fs::write(
        dir.path().join("server.properties"),
        "level-name=maps/world\nonline-mode=false\n",
    )
    .unwrap();
    create_world(dir.path());
    fs::create_dir_all(dir.path().join("maps")).unwrap();
    fs::rename(dir.path().join("world"), dir.path().join("maps/world")).unwrap();

    let output = run(dir.path(), &["--port", "0"], true);
    let text = text_of(&output);
    assert!(output.status.success(), "{text}");
    assert!(
        text.contains("Preparing level \"maps/world\""),
        "the server must open the nested world: {text}"
    );
    assert!(
        !dir.path().join("maps/eula.txt").exists(),
        "the EULA was read from the level folder's parent: {text}"
    );
    assert!(dir.path().join("eula.txt").is_file());
}

/// A copy is a sibling of its original, so the marker records the original's folder name:
/// a first start from inside the server folder (`--dir .`) and a second one from elsewhere
/// with the absolute folder still find the same copy.
#[test]
fn a_copy_is_found_from_a_different_working_directory() {
    let dir = server_dir();
    create_world(dir.path());
    add_pack(dir.path());

    let first = run_from(
        dir.path(),
        Path::new("."),
        &["--world", "world", "--world-copy=yes", "--port", "0"],
        true,
    );
    let text = text_of(&first);
    assert!(first.status.success(), "{text}");
    assert!(dir.path().join("world_v2/level.dat").is_file(), "{text}");

    let elsewhere = tempfile::tempdir().unwrap();
    let second = run_from(
        elsewhere.path(),
        dir.path(),
        &["--world", "world", "--world-copy=yes"],
        true,
    );
    let text = text_of(&second);
    assert!(
        !second.status.success(),
        "the second start must refuse, not copy again: {text}"
    );
    assert!(text.contains("world_v2"), "{text}");
    assert!(
        !dir.path().join("world_v3").exists(),
        "no silent second copy: {text}"
    );
}

/// Paper's launcher world options: `--world-dir` is the world container and `--world` the
/// level name, so the server opens `<dir>/maps/survival`; `-nogui` is accepted too.
#[test]
fn paper_world_options_select_the_world_folder() {
    let dir = server_dir();
    let output = run(
        dir.path(),
        &[
            "--world-dir",
            "maps",
            "--world",
            "survival",
            "-nogui",
            "--port",
            "0",
        ],
        true,
    );
    let text = text_of(&output);
    assert!(output.status.success(), "{text}");
    assert!(
        text.contains("Preparing level \"survival\""),
        "the server must open the selected level: {text}"
    );
    assert!(
        dir.path().join("maps/survival/level.dat").is_file(),
        "the world must live in the container: {text}"
    );
    assert!(
        !dir.path().join("world").exists(),
        "the server.properties level-name must be overridden: {text}"
    );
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

/// The EULA gate is the first thing at startup (the official server checks the agreement
/// before it touches world storage): with no accepted EULA a `--world-copy=yes` start
/// writes the default `eula.txt` and stops normally, without copying the world or
/// rewriting `level-name`.
#[test]
fn an_unaccepted_eula_stops_before_the_world_copy() {
    let dir = server_dir();
    fs::remove_file(dir.path().join("eula.txt")).unwrap();
    create_world(dir.path());
    add_pack(dir.path());

    let output = run(dir.path(), &["--world-copy=yes"], false);
    assert!(
        output.status.success(),
        "an unaccepted EULA is a normal stop: {output:?}"
    );
    let eula = fs::read_to_string(dir.path().join("eula.txt")).unwrap();
    assert!(eula.contains("eula=false"), "{eula}");
    assert!(
        !dir.path().join("world_v2").exists(),
        "the world was copied"
    );
    let props = fs::read_to_string(dir.path().join("server.properties")).unwrap();
    assert!(props.contains("level-name=world\n"), "{props}");
}

/// Runs the binary up to the EULA gate, with `variable` as `EULA` and `true` already
/// waiting on a piped stdin, which is no console and so must not count as an answer.
fn run_gate(dir: &Path, args: &[&str], variable: Option<&str>) -> Output {
    let mut command = Command::new(BIN);
    command.arg("--dir").arg(dir).args(args).env_remove("EULA");
    if let Some(value) = variable {
        command.env("EULA", value);
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // The server may have stopped already.
    let _ = child.stdin.take().unwrap().write_all(b"true\n");
    child.wait_with_output().unwrap()
}

#[test]
fn an_unattended_start_never_asks() {
    let dir = server_dir();
    let eula = dir.path().join("eula.txt");
    fs::remove_file(&eula).unwrap();

    let output = run_gate(dir.path(), &[], None);
    assert!(output.status.success(), "{output:?}");
    let shown = String::from_utf8_lossy(&output.stdout);
    assert!(shown.contains("You need to agree to the EULA"), "{shown}");
    assert!(!shown.contains("EULA="), "{shown}");
    let text = fs::read_to_string(&eula).unwrap();
    assert!(text.contains("eula=false"), "{text}");
}

#[test]
fn a_refusal_stops_a_start_whose_file_says_true() {
    let dir = server_dir();
    for (args, variable) in [
        (&["--eula", "false"][..], None),
        (&["--eula=false"][..], Some("true")),
        (&[][..], Some("FALSE")),
    ] {
        let output = run_gate(dir.path(), args, variable);
        assert!(output.status.success(), "{args:?} {variable:?}: {output:?}");
        assert!(!dir.path().join("world").exists(), "{args:?} {variable:?}");
        let text = fs::read_to_string(dir.path().join("eula.txt")).unwrap();
        assert_eq!(text, "eula=true\n");
    }
}

#[test]
fn the_eula_option_accepts_and_the_start_goes_on() {
    let dir = server_dir();
    let eula = dir.path().join("eula.txt");
    fs::remove_file(&eula).unwrap();

    let output = run(dir.path(), &["--eula", "true", "--port", "0"], true);
    assert!(output.status.success(), "{output:?}");
    assert!(dir.path().join("world").is_dir(), "{output:?}");
    let text = fs::read_to_string(&eula).unwrap();
    assert!(text.ends_with("\neula=true\n"), "{text}");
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

/// Rewrites `level.dat`'s `Data.DataVersion`.
fn set_data_version(world: &Path, version: i32) {
    let path = world.join("level.dat");
    let mut root = plank_anvil::nbt_file::read_gzip_nbt(&path)
        .unwrap()
        .unwrap();
    root.compound_entry("Data").insert("DataVersion", version);
    let bytes = plank_anvil::nbt_file::encode_gzip_nbt(&root).unwrap();
    plank_anvil::nbt_file::write_atomic(&path, &bytes).unwrap();
}

fn stored_data_version(world: &Path) -> Option<i32> {
    plank_anvil::nbt_file::read_gzip_nbt(&world.join("level.dat"))
        .unwrap()
        .unwrap()
        .compound("Data")
        .and_then(|data| data.int("DataVersion"))
}

#[test]
fn a_26_4_world_is_refused_in_26_3_mode() {
    let dir = server_dir();
    create_world(dir.path());
    set_data_version(&dir.path().join("world"), 5141);
    let before = snapshot(&dir.path().join("world"));

    let output = run(
        dir.path(),
        &["--game-version", "26.3", "--world-copy=no"],
        false,
    );
    assert!(!output.status.success(), "the server must not start");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(text.contains("never downgrades"), "{text}");
    // The original is untouched and no copy was made.
    assert_eq!(snapshot(&dir.path().join("world")), before);
    assert!(!dir.path().join("world_v2").exists());
}

#[test]
fn a_26_3_world_upgrades_on_a_copy_in_26_4_mode() {
    let dir = server_dir();
    create_world(dir.path());
    let before = snapshot(&dir.path().join("world"));

    let output = run(
        dir.path(),
        &["--game-version", "26.4", "--world-copy=yes", "--port", "0"],
        true,
    );
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Preparing level \"world_v2\""), "{stdout}");

    // The original keeps its 26.3 data, the copy is 26.4.
    assert_eq!(snapshot(&dir.path().join("world")), before);
    assert_eq!(stored_data_version(&dir.path().join("world")), Some(5023));
    assert_eq!(
        stored_data_version(&dir.path().join("world_v2")),
        Some(5141)
    );
    assert!(!dir.path().join("world_v2/.plank-upgrade").exists());
    let props = fs::read_to_string(dir.path().join("server.properties")).unwrap();
    assert!(props.contains("level-name=world_v2"), "{props}");
}

#[test]
fn an_interrupted_upgrade_is_refused() {
    let dir = server_dir();
    create_world(dir.path());
    fs::write(
        dir.path().join("world/.plank-upgrade"),
        "upgrade in progress\n",
    )
    .unwrap();
    let before = snapshot(&dir.path().join("world"));

    let output = run(
        dir.path(),
        &["--game-version", "26.4", "--world-copy=yes"],
        false,
    );
    assert!(!output.status.success(), "the server must not start");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(text.contains("interrupted"), "{text}");
    assert_eq!(snapshot(&dir.path().join("world")), before);
    assert!(!dir.path().join("world_v2").exists());
}

/// The output of a run, both streams.
fn text_of(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// Gates audit WF3: the 26.3 snapshots and release candidates (`DataVersion` 5016 to 5022)
/// store what the release stores. 26.3 mode opens such a world in place.
#[test]
fn gates_a_26_3_snapshot_world_opens_in_26_3_mode() {
    let dir = server_dir();
    create_world(dir.path());
    set_data_version(&dir.path().join("world"), 5020);

    let args = ["--game-version", "26.3", "--world-copy=no", "--port", "0"];
    let output = run(dir.path(), &args, true);
    assert!(output.status.success(), "{}", text_of(&output));
    assert!(!dir.path().join("world_v2").exists());
}

/// Gates audit WF3: 26.4 mode upgrades such a world on a copy, as `source_version` says.
#[test]
fn gates_a_26_3_snapshot_world_upgrades_on_a_copy_in_26_4_mode() {
    let dir = server_dir();
    create_world(dir.path());
    set_data_version(&dir.path().join("world"), 5020);

    let args = ["--game-version", "26.4", "--world-copy=yes", "--port", "0"];
    let output = run(dir.path(), &args, true);
    assert!(output.status.success(), "{}", text_of(&output));
    assert_eq!(
        stored_data_version(&dir.path().join("world_v2")),
        Some(5141)
    );
}

/// Gates audit WF5: a player who has not joined since an older Minecraft version leaves an old
/// file. Today it stops the whole upgrade. Whether it goes on or stops, it names the file and
/// leaves no half copy behind.
#[test]
fn gates_an_old_player_file_does_not_leave_a_broken_copy() {
    let dir = server_dir();
    create_world(dir.path());
    let name = "00000000-0000-0000-0000-00000000002a.dat";
    let file = dir.path().join("world/players/data").join(name);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    // Any document will do: only its version is read.
    let level = dir.path().join("world/level.dat");
    let mut player = plank_anvil::nbt_file::read_gzip_nbt(&level)
        .unwrap()
        .unwrap();
    player.insert("DataVersion", 4440i32);
    let bytes = plank_anvil::nbt_file::encode_gzip_nbt(&player).unwrap();
    plank_anvil::nbt_file::write_atomic(&file, &bytes).unwrap();

    let args = ["--game-version", "26.4", "--world-copy=yes", "--port", "0"];
    let output = run(dir.path(), &args, true);
    let text = text_of(&output);
    assert!(text.contains(name), "{text}");
    assert!(
        output.status.success() || !dir.path().join("world_v2").exists(),
        "a refused upgrade left its copy: {text}"
    );
    let left: Vec<String> = fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains("copying"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

/// Gates audit WF8: the upgraded copy has no data packs, and the operator is told which ones
/// are missing.
#[test]
fn gates_the_upgrade_names_the_data_packs_it_leaves_out() {
    let dir = server_dir();
    create_world(dir.path());
    add_pack(dir.path());

    let args = ["--game-version", "26.4", "--world-copy=yes", "--port", "0"];
    let output = run(dir.path(), &args, true);
    let text = text_of(&output);
    assert!(output.status.success(), "{text}");
    let packs = fs::read_dir(dir.path().join("world_v2/datapacks")).unwrap();
    assert_eq!(packs.count(), 0);
    assert!(text.contains("MyPack"), "{text}");
}

/// A world saved by 26.4 (`DataVersion` 5136) is upgraded on a numbered copy in 26.4 mode and
/// the original is left as it was.
#[test]
fn a_26_4_world_upgrades_on_a_copy_in_26_4_mode() {
    let dir = server_dir();
    create_world(dir.path());
    set_data_version(&dir.path().join("world"), 5136);
    let before = snapshot(&dir.path().join("world"));

    let args = [
        "--game-version",
        "26.4.1",
        "--world-copy=yes",
        "--port",
        "0",
    ];
    let output = run(dir.path(), &args, true);
    assert!(output.status.success(), "{}", text_of(&output));
    assert_eq!(snapshot(&dir.path().join("world")), before);
    assert_eq!(stored_data_version(&dir.path().join("world")), Some(5136));
    assert_eq!(
        stored_data_version(&dir.path().join("world_v2")),
        Some(5141)
    );
    assert!(!dir.path().join("world_v2/.plank-upgrade").exists());
}

/// A world newer than 26.4.1 is refused in 26.4 mode, whatever the copy policy says.
#[test]
fn a_world_newer_than_26_4_1_is_refused() {
    let dir = server_dir();
    create_world(dir.path());
    set_data_version(&dir.path().join("world"), 5142);
    let before = snapshot(&dir.path().join("world"));

    let args = ["--game-version", "26.4", "--world-copy=yes", "--port", "0"];
    let output = run(dir.path(), &args, false);
    assert!(!output.status.success(), "the server must not start");
    assert_eq!(snapshot(&dir.path().join("world")), before);
    assert!(!dir.path().join("world_v2").exists());
}

/// `settings.world-container` of `bukkit.yml`: the world, its settings scan and the copy of
/// a world with data packs are in that folder.
#[test]
fn the_world_container_of_bukkit_yml_is_followed() {
    let dir = server_dir();
    fs::write(
        dir.path().join("bukkit.yml"),
        "settings:\n  world-container: worlds\n",
    )
    .unwrap();
    fs::create_dir(dir.path().join("worlds")).unwrap();

    let first = run(dir.path(), &["--port", "0"], true);
    let text = text_of(&first);
    assert!(first.status.success(), "{text}");
    assert!(
        text.contains("settings.world-container in bukkit.yml"),
        "{text}"
    );
    assert!(
        dir.path().join("worlds/world/level.dat").is_file(),
        "{text}"
    );
    assert!(!dir.path().join("world").exists(), "{text}");

    fs::write(
        dir.path().join("worlds/world/paper-world.yml"),
        "chunks:\n  auto-save-interval: 100\n",
    )
    .unwrap();
    add_pack(&dir.path().join("worlds"));
    let second = run(dir.path(), &["--world-copy=yes", "--port", "0"], true);
    let text = text_of(&second);
    assert!(second.status.success(), "{text}");
    assert!(
        text.contains("paper-world.yml") && text.contains("chunks.auto-save-interval"),
        "{text}"
    );
    assert!(
        dir.path().join("worlds/world_v2/level.dat").is_file(),
        "{text}"
    );
    assert!(!dir.path().join("world_v2").exists(), "{text}");
    let props = fs::read_to_string(dir.path().join("server.properties")).unwrap();
    assert!(props.contains("level-name=world_v2"), "{props}");

    let third = run(dir.path(), &["--port", "0"], true);
    let text = text_of(&third);
    assert!(third.status.success(), "{text}");
    assert!(
        text.contains("Preparing level \"world_v2\"") && !dir.path().join("world_v2").exists(),
        "{text}"
    );
}

#[test]
fn a_missing_world_container_stops_the_binary_before_anything_is_made() {
    let dir = server_dir();
    fs::remove_file(dir.path().join("eula.txt")).unwrap();
    fs::write(
        dir.path().join("bukkit.yml"),
        "settings:\n  world-container: worlds\n",
    )
    .unwrap();
    let output = run(dir.path(), &["--port", "0"], true);
    let text = text_of(&output);
    assert!(!output.status.success(), "{text}");
    assert!(
        text.contains("Failed to start the server: stopping the server: settings.world-container"),
        "{text}"
    );
    assert!(!dir.path().join("worlds").exists(), "{text}");
    assert!(!dir.path().join("world").exists(), "{text}");
    assert!(!dir.path().join("eula.txt").exists(), "{text}");
}

/// A server without the key is silent about containers.
#[test]
fn a_default_start_says_nothing_of_a_world_container() {
    let dir = server_dir();
    fs::write(
        dir.path().join("bukkit.yml"),
        "settings:\n  allow-end: true\n",
    )
    .unwrap();
    let output = run(dir.path(), &["--port", "0"], true);
    let text = text_of(&output);
    assert!(output.status.success(), "{text}");
    assert!(!text.contains("container"), "{text}");
    assert!(dir.path().join("world/level.dat").is_file(), "{text}");
}

/// A ban list that cannot be read stops the start before the world is copied.
#[test]
fn an_unreadable_ban_list_stops_before_the_world_copy() {
    let dir = server_dir();
    create_world(dir.path());
    add_pack(dir.path());
    fs::create_dir(dir.path().join("banned-players.json")).unwrap();

    let output = run(dir.path(), &["--world-copy=yes", "--port", "0"], true);
    let text = text_of(&output);
    assert!(!output.status.success(), "{text}");
    assert!(text.contains("banned-players.json"), "{text}");
    assert!(!dir.path().join("world_v2").exists(), "{text}");
}

/// What the stop advises is followed to the letter, with a relative `--dir`: the old world is
/// opened, not a new one beside it.
#[test]
fn the_advice_of_the_stop_opens_the_old_world_with_a_relative_server_folder() {
    let parent = tempfile::tempdir().unwrap();
    let server = parent.path().join("myserver");
    fs::create_dir(&server).unwrap();
    write_server_files(&server);
    create_world(&server);
    name_container(&server, "worlds");
    fs::create_dir(server.join("worlds")).unwrap();
    let start = |args: &[&str]| run_from(parent.path(), Path::new("myserver"), args, true);

    let refused = start(&["--port", "0"]);
    let text = text_of(&refused);
    assert!(!refused.status.success(), "{text}");
    let advised = text
        .split_once("). Give ")
        .and_then(|(_, rest)| rest.split_once(" with --world-dir, or set "))
        .map_or_else(
            || panic!("no advice: {text}"),
            |(folder, _)| folder.to_owned(),
        );
    let opens_the_old_world = |output: Output| {
        let text = text_of(&output);
        assert!(output.status.success(), "{text}");
        assert!(!text.contains("Created a new world"), "{text}");
        assert!(!server.join("myserver").exists(), "{text}");
        assert!(!server.join("worlds/world").exists(), "{text}");
    };

    opens_the_old_world(start(&["--world-dir", &advised, "--port", "0"]));
    name_container(&server, &advised);
    opens_the_old_world(start(&["--port", "0"]));
}

#[test]
fn the_command_line_wins_over_the_container_in_the_program() {
    let dir = server_dir();
    name_container(dir.path(), "nowhere");
    let output = run(dir.path(), &["--world-dir", "maps", "--port", "0"], true);
    let text = text_of(&output);
    assert!(output.status.success(), "{text}");
    assert!(dir.path().join("maps/world/level.dat").is_file(), "{text}");
    assert!(!dir.path().join("nowhere").exists(), "{text}");
}

#[test]
fn a_level_name_of_the_command_line_is_looked_for_in_the_container() {
    let dir = server_dir();
    name_container(dir.path(), "worlds");
    fs::create_dir(dir.path().join("worlds")).unwrap();
    let output = run(dir.path(), &["--world", "lobby", "--port", "0"], true);
    let text = text_of(&output);
    assert!(output.status.success(), "{text}");
    assert!(
        dir.path().join("worlds/lobby/level.dat").is_file(),
        "{text}"
    );
    assert!(!dir.path().join("lobby").exists(), "{text}");
}

#[test]
fn a_world_in_the_container_upgrades_on_a_copy_there() {
    let dir = server_dir();
    name_container(dir.path(), "worlds");
    let worlds = dir.path().join("worlds");
    fs::create_dir(&worlds).unwrap();
    create_world(&worlds);
    let before = snapshot(&worlds.join("world"));

    let args = ["--game-version", "26.4", "--world-copy=yes", "--port", "0"];
    let output = run(dir.path(), &args, true);
    let text = text_of(&output);
    assert!(output.status.success(), "{text}");
    assert_eq!(snapshot(&worlds.join("world")), before);
    assert_eq!(stored_data_version(&worlds.join("world_v2")), Some(5141));
    assert!(!dir.path().join("world_v2").exists(), "{text}");
}

/// A link to nothing is a `bukkit.yml` the system refuses, for any user.
#[cfg(unix)]
#[test]
fn an_unreadable_bukkit_yml_beside_a_world_is_warned_about_once() {
    let dir = server_dir();
    create_world(dir.path());
    std::os::unix::fs::symlink("gone", dir.path().join("bukkit.yml")).unwrap();
    let output = run(dir.path(), &["--port", "0"], true);
    let text = text_of(&output);
    assert!(output.status.success(), "{text}");
    let warnings = text
        .matches("may name another folder for the worlds")
        .count();
    assert_eq!(warnings, 1, "{text}");
}

/// The old world in the server folder, while `bukkit.yml` names a folder that is not there.
fn missing_container() -> tempfile::TempDir {
    let dir = server_dir();
    create_world(dir.path());
    name_container(dir.path(), "worlds");
    dir
}

/// Runs the binary with `typed` waiting on a piped stdin, which is no console.
fn run_piped(dir: &Path, args: &[&str], typed: &str) -> Output {
    let mut child = Command::new(BIN)
        .env_remove("EULA")
        .arg("--dir")
        .arg(dir)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // The server may have stopped already.
    let _ = child.stdin.take().unwrap().write_all(typed.as_bytes());
    child.wait_with_output().unwrap()
}

#[test]
fn a_piped_input_is_never_asked_about_a_world_or_a_list() {
    let dir = missing_container();
    let output = run_piped(dir.path(), &["--port", "0"], "create\n");
    let text = text_of(&output);
    assert!(!output.status.success(), "{text}");
    assert!(!text.contains("Answer: "), "{text}");
    assert!(text.contains("--missing-world create"), "{text}");
    assert!(!dir.path().join("worlds").exists(), "{text}");

    let dir = server_dir();
    let list = dir.path().join("banned-players.json");
    fs::create_dir(&list).unwrap();
    let output = run_piped(dir.path(), &["--port", "0"], "continue\n");
    let text = text_of(&output);
    assert!(!output.status.success(), "{text}");
    assert!(!text.contains("Answer: "), "{text}");
    assert!(
        text.contains("or move it away to start with an empty list"),
        "{text}"
    );
    assert!(!dir.path().join("world").exists(), "{text}");
}

#[test]
fn the_missing_world_option_creates_or_stops() {
    let dir = missing_container();
    let old = snapshot(&dir.path().join("world"));
    for args in [
        &["--missing-world", "stop", "--port", "0"][..],
        &["-missing-world=stop", "--port", "0"][..],
    ] {
        let output = run(dir.path(), args, true);
        let text = text_of(&output);
        assert!(!output.status.success(), "{text}");
        assert!(text.contains("--missing-world create"), "{text}");
        assert!(!dir.path().join("worlds").exists(), "{text}");
    }

    let output = run(
        dir.path(),
        &["--missing-world", "create", "--port", "0"],
        true,
    );
    let text = text_of(&output);
    assert!(output.status.success(), "{text}");
    assert!(
        dir.path().join("worlds/world/level.dat").is_file(),
        "{text}"
    );
    assert!(text.contains("the next start"), "{text}");
    assert_eq!(snapshot(&dir.path().join("world")), old);

    // The folder holds a world now: an ordinary start.
    let output = run(dir.path(), &["--port", "0"], true);
    let text = text_of(&output);
    assert!(output.status.success(), "{text}");
    assert!(!text.contains("missing-world"), "{text}");
    assert_eq!(snapshot(&dir.path().join("world")), old);
}

/// An existing container without a world beside a world in the server folder, and the other
/// way round: the server folder is chosen and the world is elsewhere.
#[test]
fn create_makes_the_world_in_the_chosen_folder_only() {
    let dir = missing_container();
    fs::create_dir(dir.path().join("worlds")).unwrap();
    let old = snapshot(&dir.path().join("world"));
    let output = run(dir.path(), &["--missing-world=create", "--port", "0"], true);
    assert!(output.status.success(), "{}", text_of(&output));
    assert!(dir.path().join("worlds/world/level.dat").is_file());
    assert_eq!(snapshot(&dir.path().join("world")), old);

    // A converted Paper 26.4 folder started as 26.3: the server folder is chosen.
    let dir = server_dir();
    fs::create_dir(dir.path().join("config")).unwrap();
    fs::write(
        dir.path().join("config/paper-global.yml"),
        "_version: 32\nmisc:\n  world-container: merged\n",
    )
    .unwrap();
    fs::create_dir_all(dir.path().join("merged/world")).unwrap();
    fs::write(dir.path().join("merged/world/level.dat"), b"the old world").unwrap();
    let old = snapshot(&dir.path().join("merged"));
    let output = run(dir.path(), &["--missing-world=create", "--port", "0"], true);
    assert!(output.status.success(), "{}", text_of(&output));
    assert!(dir.path().join("world/level.dat").is_file());
    assert_eq!(snapshot(&dir.path().join("merged")), old);
}

/// The option answers only about a world that is missing.
#[test]
fn the_missing_world_option_leaves_other_stops_alone() {
    let dir = server_dir();
    name_container(dir.path(), "a-file");
    fs::write(dir.path().join("a-file"), b"").unwrap();
    let output = run(dir.path(), &["--missing-world=create", "--port", "0"], true);
    assert!(!output.status.success(), "{}", text_of(&output));
    assert!(!dir.path().join("world").exists());

    let dir = missing_container();
    fs::create_dir(dir.path().join("banned-players.json")).unwrap();
    let output = run(dir.path(), &["--missing-world=create", "--port", "0"], true);
    assert!(!output.status.success(), "{}", text_of(&output));
    assert!(!dir.path().join("worlds").exists(), "lists come first");
}

/// The words of the one line that says the world chose the version.
const FROM_THE_WORLD: &str = "so the server starts as Minecraft 26.4.1";

/// Writes `plank.toml` with a `[world]` table of `lines`.
fn world_table(dir: &Path, lines: &str) {
    write_server_files(dir);
    let path = dir.join("plank.toml");
    let text = fs::read_to_string(&path).unwrap();
    fs::write(path, format!("{text}[world]\n{lines}\n")).unwrap();
}

/// Makes a world with a 26.4.1 start of the server itself.
fn make_26_4_world(dir: &Path, args: &[&str]) {
    let mut all = vec!["--game-version", "26.4", "--port", "0"];
    all.extend_from_slice(args);
    let output = run(dir, &all, true);
    assert!(output.status.success(), "{}", text_of(&output));
}

/// A start without a version that the world moves to 26.4.1.
fn starts_as_26_4(dir: &Path, args: &[&str]) -> String {
    let mut all = args.to_vec();
    all.extend_from_slice(&["--port", "0"]);
    let output = run(dir, &all, true);
    let text = text_of(&output);
    assert!(output.status.success(), "{text}");
    assert_eq!(text.matches(FROM_THE_WORLD).count(), 1, "{text}");
    assert!(text.contains("for Minecraft 26.4.1"), "{text}");
    assert!(!text.contains("Created a new world"), "{text}");
    text
}

/// A start without a version that stays at 26.3 and says nothing of the choice.
fn starts_as_26_3(dir: &Path) {
    let output = run(dir, &["--port", "0"], true);
    let text = text_of(&output);
    assert!(output.status.success(), "{text}");
    assert!(!text.contains("starts as Minecraft"), "{text}");
    assert!(!text.contains("--game-version"), "{text}");
    assert!(text.contains("for Minecraft 26.3"), "{text}");
    assert_eq!(stored_data_version(&dir.join("world")), Some(5023));
}

#[test]
fn a_26_4_1_world_without_a_choice_starts_as_26_4_1() {
    let dir = server_dir();
    world_table(dir.path(), "# game-version = \"26.3\"");
    make_26_4_world(dir.path(), &[]);

    let text = starts_as_26_4(dir.path(), &[]);
    assert!(text.contains("was saved by Minecraft 26.4.1"), "{text}");
    assert_eq!(stored_data_version(&dir.path().join("world")), Some(5141));
}

#[test]
fn a_chosen_26_3_is_kept_and_the_refusal_names_the_way_out() {
    let dir = server_dir();
    make_26_4_world(dir.path(), &[]);
    let before = snapshot(&dir.path().join("world"));
    let refused = |args: &[&str]| {
        let output = run(dir.path(), args, true);
        let text = text_of(&output);
        assert!(!output.status.success(), "{text}");
        assert!(!text.contains("starts as Minecraft"), "{text}");
        assert!(text.contains("never downgrades"), "{text}");
        assert!(text.contains("--game-version 26.4.1"), "{text}");
        assert!(text.contains("game-version = \"26.4.1\""), "{text}");
        assert_eq!(snapshot(&dir.path().join("world")), before);
    };
    refused(&["--game-version", "26.3", "--port", "0"]);
    world_table(dir.path(), "game-version = \"26.3\"");
    refused(&["--port", "0"]);
}

#[test]
fn an_empty_folder_and_a_26_3_world_start_as_26_3_in_silence() {
    let dir = server_dir();
    starts_as_26_3(dir.path());
    starts_as_26_3(dir.path());
}

#[test]
fn a_world_only_where_one_paper_file_names_it_decides_the_version() {
    // Named by paper-global.yml, which only 26.4 follows.
    let dir = server_dir();
    fs::create_dir(dir.path().join("config")).unwrap();
    fs::write(
        dir.path().join("config/paper-global.yml"),
        "_version: 32\nmisc:\n  world-container: merged\n",
    )
    .unwrap();
    fs::create_dir(dir.path().join("merged")).unwrap();
    make_26_4_world(dir.path(), &[]);
    assert!(dir.path().join("merged/world/level.dat").is_file());
    starts_as_26_4(dir.path(), &[]);
    assert!(!dir.path().join("world").exists());

    // Named by bukkit.yml.
    let dir = server_dir();
    name_container(dir.path(), "worlds");
    fs::create_dir(dir.path().join("worlds")).unwrap();
    make_26_4_world(dir.path(), &[]);
    assert!(dir.path().join("worlds/world/level.dat").is_file());
    starts_as_26_4(dir.path(), &[]);
    assert!(!dir.path().join("world").exists());
}

#[test]
fn worlds_of_both_releases_in_two_folders_stop_the_start() {
    let dir = server_dir();
    create_world(dir.path());
    fs::create_dir(dir.path().join("config")).unwrap();
    fs::write(
        dir.path().join("config/paper-global.yml"),
        "_version: 32\nmisc:\n  world-container: merged\n",
    )
    .unwrap();
    let merged = dir.path().join("merged");
    create_world(&merged);
    set_data_version(&merged.join("world"), 5141);
    let old = snapshot(&dir.path().join("world"));
    let new = snapshot(&merged.join("world"));

    let output = run(dir.path(), &["--port", "0"], true);
    let text = text_of(&output);
    assert!(!output.status.success(), "{text}");
    for part in [
        "there is a world of Minecraft 26.3 at",
        "and one of Minecraft 26.4.1 at",
        "--game-version 26.3",
        "--game-version 26.4.1",
        "plank.toml",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert!(
        text.contains(&merged.join("world").display().to_string()),
        "{text}"
    );
    assert_eq!(snapshot(&dir.path().join("world")), old);
    assert_eq!(snapshot(&merged.join("world")), new);

    let output = run(dir.path(), &["--game-version", "26.3", "--port", "0"], true);
    assert!(output.status.success(), "{}", text_of(&output));
    assert_eq!(snapshot(&merged.join("world")), new);
}

#[test]
fn the_world_of_the_command_line_decides_the_version() {
    let dir = server_dir();
    let args = ["--world-dir", "maps", "--world", "survival"];
    make_26_4_world(dir.path(), &args);
    starts_as_26_4(dir.path(), &args);
    assert!(!dir.path().join("world").exists());
}

#[test]
fn an_older_newer_or_broken_world_is_refused_as_before() {
    for version in [Some(4903), Some(5200), None] {
        let dir = server_dir();
        create_world(dir.path());
        let world = dir.path().join("world");
        if let Some(version) = version {
            set_data_version(&world, version);
        } else {
            fs::write(world.join("level.dat"), b"broken").unwrap();
            let _ = fs::remove_file(world.join("level.dat_old"));
        }
        let output = run(dir.path(), &["--port", "0"], true);
        let text = text_of(&output);
        assert!(!output.status.success(), "{version:?}: {text}");
        assert!(!text.contains("starts as Minecraft"), "{version:?}: {text}");
        assert!(text.contains("for Minecraft 26.3"), "{version:?}: {text}");
        assert!(!dir.path().join("world_v2").exists(), "{version:?}: {text}");
    }
}

#[test]
fn a_26_4_world_found_by_itself_still_asks_for_its_copy() {
    let dir = server_dir();
    create_world(dir.path());
    set_data_version(&dir.path().join("world"), 5136);
    let text = starts_as_26_4(dir.path(), &["--world-copy=yes"]);
    assert!(text.contains("was saved by Minecraft 26.4,"), "{text}");
    assert_eq!(stored_data_version(&dir.path().join("world")), Some(5136));
    assert_eq!(
        stored_data_version(&dir.path().join("world_v2")),
        Some(5141)
    );
}

#[test]
fn the_start_after_an_upgrade_copy_needs_no_choice() {
    let dir = server_dir();
    create_world(dir.path());
    make_26_4_world(dir.path(), &["--world-copy=yes"]);
    let text = starts_as_26_4(dir.path(), &[]);
    assert!(text.contains("Preparing level \"world_v2\""), "{text}");
}

#[test]
fn a_resource_pack_warns_once_in_a_start_without_a_choice() {
    let dir = server_dir();
    fs::write(
        dir.path().join("server.properties"),
        "level-name=world\nonline-mode=false\nresource-pack=https://example.invalid/pack.zip\n",
    )
    .unwrap();
    let output = run(dir.path(), &["--port", "0"], true);
    let text = text_of(&output);
    assert!(output.status.success(), "{text}");
    for warning in ["without providing a sha1", "resource-pack-id missing"] {
        assert_eq!(text.matches(warning).count(), 1, "{warning}: {text}");
    }
}

#[test]
fn a_pre_release_world_is_named_as_one() {
    let dir = server_dir();
    create_world(dir.path());
    set_data_version(&dir.path().join("world"), 5137);
    // The waiting `stop` answers the question of the copy, which is not a yes.
    let output = run(dir.path(), &["--port", "0"], true);
    let text = text_of(&output);
    assert!(!output.status.success(), "{text}");
    assert!(
        text.contains("was saved by a Minecraft 26.4.1 pre-release, so the server"),
        "{text}"
    );
    assert!(!text.contains("Minecraft a "), "{text}");
    // The question of the copy.
    assert!(
        text.contains("upgrade it from a Minecraft 26.4.1 pre-release to"),
        "{text}"
    );

    let output = run(
        dir.path(),
        &["--game-version", "26.3", "--world-copy=no", "--port", "0"],
        true,
    );
    let text = text_of(&output);
    assert!(!output.status.success(), "{text}");
    assert!(
        text.contains("was saved by a Minecraft 26.4.1 pre-release (DataVersion 5137)"),
        "{text}"
    );
}

#[test]
fn a_26_3_side_that_cannot_be_read_leaves_the_version_alone() {
    let dir = server_dir();
    // Read by nobody: a folder where the level file belongs.
    fs::create_dir_all(dir.path().join("world/level.dat")).unwrap();
    fs::create_dir(dir.path().join("config")).unwrap();
    fs::write(
        dir.path().join("config/paper-global.yml"),
        "_version: 32\nmisc:\n  world-container: merged\n",
    )
    .unwrap();
    let merged = dir.path().join("merged");
    create_world(&merged);
    set_data_version(&merged.join("world"), 5141);
    let before = snapshot(&merged.join("world"));

    let output = run(dir.path(), &["--port", "0"], true);
    let text = text_of(&output);
    assert!(!output.status.success(), "{text}");
    assert!(!text.contains("starts as Minecraft"), "{text}");
    assert!(text.contains("for Minecraft 26.3"), "{text}");
    assert_eq!(snapshot(&merged.join("world")), before);
}

#[test]
fn a_26_4_world_with_only_its_old_level_file_starts_as_26_4_1() {
    let dir = server_dir();
    make_26_4_world(dir.path(), &[]);
    let world = dir.path().join("world");
    fs::rename(world.join("level.dat"), world.join("level.dat_old")).unwrap();
    starts_as_26_4(dir.path(), &[]);
}

/// The survey of a 26.4.1 world and the offer of a copy come as with a chosen version.
#[test]
fn a_26_4_1_world_with_26_3_chunks_found_by_itself_is_offered_its_copy() {
    let dir = server_dir();
    create_world(dir.path());
    let world = dir.path().join("world");
    set_data_version(&world, 5141);
    let region = world.join("dimensions/minecraft/overworld/region");
    fs::create_dir_all(&region).unwrap();
    let chunk = plank_nbt::Compound::new()
        .with("DataVersion", 5023i32)
        .with("xPos", 3i32)
        .with("zPos", 3i32)
        .with("Status", "minecraft:full");
    plank_anvil::inspect::write_raw_chunk_nbt(
        &region,
        plank_types::ChunkPos::new(3, 3),
        plank_anvil::RegionCompression::Zlib,
        &chunk,
    )
    .unwrap();

    let output = run(dir.path(), &["--world-copy=no", "--port", "0"], true);
    let text = text_of(&output);
    assert!(!output.status.success(), "{text}");
    assert!(text.contains(FROM_THE_WORLD), "{text}");
    assert!(text.contains("chunks 1"), "{text}");
    assert!(!dir.path().join("world_v2").exists(), "{text}");

    starts_as_26_4(dir.path(), &["--world-copy=yes"]);
    assert!(dir.path().join("world_v2/level.dat").is_file());
}

/// A folder with region files and no `level.dat` may be a damaged world: nothing is made in
/// it, with the option as at a console.
#[test]
fn a_folder_that_holds_files_gets_no_new_world() {
    for container_exists in [true, false] {
        let dir = server_dir();
        create_world(dir.path());
        name_container(dir.path(), "worlds");
        let world = if container_exists {
            dir.path().join("worlds").join("world")
        } else {
            // An absolute level name keeps its folder outside the missing container.
            let world = dir.path().join("damaged");
            fs::write(
                dir.path().join("server.properties"),
                format!(
                    "level-name={}\nonline-mode=false\n",
                    world.display().to_string().replace('\\', "\\\\") // a backslash escapes there
                ),
            )
            .unwrap();
            world
        };
        fs::create_dir_all(world.join("region")).unwrap();
        fs::write(world.join("region/r.0.0.mca"), b"old chunks").unwrap();
        let before = snapshot(&world);
        let output = run(
            dir.path(),
            &["--missing-world", "create", "--port", "0"],
            true,
        );
        let text = text_of(&output);
        assert!(!output.status.success(), "{text}");
        assert!(text.contains(&world.display().to_string()), "{text}");
        assert_eq!(snapshot(&world), before, "{text}");
    }
}

#[test]
fn a_wrong_value_of_the_missing_world_option_is_refused() {
    let dir = missing_container();
    let output = run_piped(dir.path(), &["--missing-world", "maybe"], "");
    let text = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{text}");
    assert!(text.contains("create") && text.contains("stop"), "{text}");
    assert!(!dir.path().join("worlds").exists(), "{text}");
}
