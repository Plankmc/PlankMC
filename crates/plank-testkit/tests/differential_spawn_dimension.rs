//! A world spawn in the nether or the end, handed between the servers (26.3 and 26.4).
//!
//! Each step opens a copy of one world on Paper (the control) and on Plank, lets a new player
//! join (and die without a bed), saves and stops. A third step opens each result on Paper
//! again. Compared in every step: what is stored about the world spawn (`level.dat`'s `spawn`
//! and `paperSpawnDimension`, every level's `paper/level_overrides`) and what the player
//! receives (the level of `login` and `respawn`, the position, the default spawn packet).
//!
//! The worlds: one Paper made with `/setworldspawn` in the nether and in the end, one Paper
//! made with the default spawn on which `/setworldspawn` is then run, and one the official
//! vanilla server made (no Paper data) with the spawn in the nether. For 26.4 also the 26.3
//! worlds, upgraded by Plank.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_spawn_dimension::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::panic::Location;
use std::path::Path;
use std::time::Duration;

use plank_anvil::nbt_file::read_gzip_nbt;
use plank_config::PlankConfig;
use plank_data::GameVersion;
use plank_nbt::Compound;
use plank_net::RconSettings;
use plank_protocol::packets::play::{Login, PlayerPosition, Respawn, SetDefaultSpawnPosition};
use plank_testkit::client::{Captured, LoginOptions, Session, decode};
use plank_testkit::fixtures::copy_tree;
use plank_testkit::harness::{
    PlankUnderTest, TempWorld, ensure_paper_26_4, launch_config_with, paper_26_4_props,
    reference_settings, reference_world, start_plank_launch, with_dimensions,
};
use plank_testkit::paper::{PaperProps, THROWAWAY_RCON_PASSWORD, ThrowawayPaper};
use plank_testkit::rcon::{Rcon, RconTarget};

use crate::local_services::with_local_services;

const VIEW_DISTANCE: u8 = 4;
const FLAT_ALL: &str = "minecraft:flat_all_dimensions";
const DIMENSIONS: [&str; 3] = [
    "minecraft:overworld",
    "minecraft:the_nether",
    "minecraft:the_end",
];
const QUIET: Duration = Duration::from_millis(1200);
const MAX: Duration = Duration::from_secs(20);
/// The longest wait for the `respawn` packet after a death.
const RESPAWN: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Paper,
    Plank,
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn paper_props(version: GameVersion) -> PaperProps {
    let base = if version == GameVersion::V26_4 {
        paper_26_4_props(VIEW_DISTANCE)
    } else {
        PaperProps::flat(VIEW_DISTANCE).with("generate-structures", "false")
    };
    PaperProps {
        level_type: FLAT_ALL.to_owned(),
        ..base
    }
    .with_dimensions()
    .with_jvm_prop("paper.disableMigrationDelay", "true")
}

fn plank_start(version: GameVersion, world: TempWorld) -> PlankUnderTest {
    let mut settings = reference_settings();
    settings.view_distance = VIEW_DISTANCE;
    settings.simulation_distance = VIEW_DISTANCE;
    let mut config = with_dimensions(reference_world(world.path()));
    FLAT_ALL.clone_into(&mut config.level_type);
    let mut plank = PlankConfig::default();
    plank.world.game_version = version;
    let mut launch = launch_config_with(&world, settings, config, None, plank).unwrap();
    launch.rcon = Some(RconSettings {
        bind: SocketAddr::from(([127, 0, 0, 1], 0)),
        password: THROWAWAY_RCON_PASSWORD.to_owned(),
    });
    start_plank_launch(world, launch).unwrap()
}

/// A short name for a dimension id.
fn short(id: &str) -> &str {
    id.strip_prefix("minecraft:").unwrap_or(id)
}

fn spawn_text(spawn: Option<&Compound>) -> String {
    let Some(spawn) = spawn else {
        return "-".to_owned();
    };
    format!(
        "{} {:?} yaw {:?} pitch {:?}",
        spawn.string("dimension").map_or("", short),
        spawn.get("pos"),
        spawn.float("yaw"),
        spawn.float("pitch")
    )
}

/// The `game_time` of `dimension`'s `paper/level_overrides`.
fn game_time(world: &Path, dimension: &str) -> Option<i64> {
    let path = world
        .join("dimensions/minecraft")
        .join(short(dimension))
        .join("data/paper/level_overrides.dat");
    read_gzip_nbt(&path)
        .unwrap()?
        .compound("data")?
        .long("game_time")
}

/// Whether each level's game time went on from the world a run started with (the value
/// itself moves with the run).
fn game_times(before: Option<&Path>, after: &Path) -> Vec<(String, String)> {
    DIMENSIONS
        .iter()
        .map(|id| {
            let value = match (
                before.and_then(|world| game_time(world, id)),
                game_time(after, id),
            ) {
                (_, None) => "-".to_owned(),
                (Some(old), Some(new)) if new < old => format!("went back from {old} to {new}"),
                _ => "not smaller".to_owned(),
            };
            (format!("stored {} overrides game_time", short(id)), value)
        })
        .collect()
}

/// What the world stores about its spawn.
fn stored(world: &Path) -> Vec<(String, String)> {
    let root = read_gzip_nbt(&world.join("level.dat")).unwrap().unwrap();
    let data = root.compound("Data").unwrap();
    let mut rows = vec![
        (
            "level.dat spawn".to_owned(),
            spawn_text(data.compound("spawn")),
        ),
        (
            "level.dat paperSpawnDimension".to_owned(),
            data.string("paperSpawnDimension")
                .map_or("-", short)
                .to_owned(),
        ),
    ];
    for id in DIMENSIONS {
        let path = world
            .join("dimensions/minecraft")
            .join(short(id))
            .join("data/paper/level_overrides.dat");
        let overrides = read_gzip_nbt(&path).unwrap();
        let data = overrides.as_ref().and_then(|root| root.compound("data"));
        rows.push((
            format!("{} overrides spawn", short(id)),
            spawn_text(data.and_then(|data| data.compound("spawn"))),
        ));
        let state = data.map_or_else(
            || "-".to_owned(),
            |data| {
                format!(
                    "initialized {:?} game_type {:?}",
                    data.boolean("initialized"),
                    data.int("game_type")
                )
            },
        );
        rows.push((format!("{} overrides state", short(id)), state));
        let difficulty = data
            .and_then(|data| data.compound("difficulty_settings"))
            .map_or_else(
                || "-".to_owned(),
                |settings| {
                    format!(
                        "{:?} hardcore {:?} locked {:?}",
                        settings.string("difficulty"),
                        settings.boolean("hardcore"),
                        settings.boolean("locked")
                    )
                },
            );
        rows.push((format!("{} overrides difficulty", short(id)), difficulty));
    }
    rows
}

/// Prints every level's `paper/level_overrides` as stored.
fn dump(label: &str, world: &Path) {
    for id in DIMENSIONS {
        let path = world
            .join("dimensions/minecraft")
            .join(short(id))
            .join("data/paper/level_overrides.dat");
        let overrides = read_gzip_nbt(&path).unwrap();
        println!(
            "DOC [{label}] {}: {:?}",
            short(id),
            overrides.as_ref().and_then(|root| root.compound("data"))
        );
    }
}

/// The rows of what a client received about levels and the spawn from `from` on: the last of
/// each kind (Paper repeats the level info).
fn seen(session: &Session, from: usize) -> Vec<(String, String)> {
    let mut login = None;
    let mut position = None;
    let mut spawn = None;
    let packets: &[Captured] = &session.trace().packets[from..];
    for packet in packets {
        if packet.state != plank_protocol::State::Play {
            continue;
        }
        match packet.name().trim_start_matches("minecraft:") {
            "login" => {
                let p: Login = packet.decode_spawn_form().unwrap();
                login = Some(("login level", p.spawn.dimension.to_string()));
            }
            "respawn" => {
                let p: Respawn = packet.decode_spawn_form().unwrap();
                // A join is told by its `login`, whatever follows it.
                if !matches!(login, Some(("login level", _))) {
                    login = Some(("respawn level", p.spawn.dimension.to_string()));
                }
            }
            "player_position" if position.is_none() => {
                let p: PlayerPosition = decode(packet).unwrap();
                position = Some(format!(
                    "{} {} {} yaw {} pitch {}",
                    p.x, p.y, p.z, p.yaw, p.pitch
                ));
            }
            "set_default_spawn_position" => {
                let p: SetDefaultSpawnPosition = decode(packet).unwrap();
                spawn = Some(format!(
                    "{} {:?} yaw {} pitch {}",
                    p.dimension, p.pos, p.yaw, p.pitch
                ));
            }
            _ => {}
        }
    }
    let mut rows: Vec<(String, String)> =
        login.map(|(k, v)| (k.to_owned(), v)).into_iter().collect();
    rows.extend(position.map(|v| ("position".to_owned(), v)));
    rows.extend(spawn.map(|v| ("default spawn".to_owned(), v)));
    rows
}

/// The packets received since `mark`, counted by name and the most frequent first: what kept
/// a drain from getting quiet.
fn noisy(session: &Session, mark: usize) -> String {
    let mut counts = BTreeMap::<&str, usize>::new();
    for packet in &session.trace().packets[mark..] {
        *counts.entry(packet.name()).or_default() += 1;
    }
    let mut counts: Vec<_> = counts.into_iter().collect();
    counts.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    format!("{counts:?}")
}

/// Reads until nothing but periodic packets and block changes arrived for [`QUIET`]; fails,
/// naming the calling line, when that does not happen within [`MAX`].
///
/// Block changes are the exception: in the nether the lava flows on for minutes, so
/// `block_update` and `section_blocks_update` never stop on either server.
#[track_caller]
fn settle(session: &mut Session) -> impl Future<Output = ()> + '_ {
    let step = Location::caller();
    async move {
        let mark = session.mark();
        let quiet = session
            .pump_until_signal_quiet(QUIET, MAX, &mut |p| {
                !matches!(
                    p.name().trim_start_matches("minecraft:"),
                    "keep_alive" | "set_time" | "ping" | "block_update" | "section_blocks_update"
                )
            })
            .await
            .unwrap();
        assert!(
            quiet,
            "{step}: not quiet within {MAX:?}: {}",
            noisy(session, mark)
        );
    }
}

/// The player `name` joins; then the console runs `commands`; then, when `die`, the player is
/// killed and respawns.
async fn play(
    version: GameVersion,
    addr: SocketAddr,
    rcon: &mut Rcon,
    name: &str,
    commands: &[String],
    die: bool,
) -> Vec<(String, String)> {
    let login = LoginOptions::for_version(addr, version);
    let mut session = Session::join_login(addr, name, &login).await.unwrap();
    session.wait_ready().await.unwrap();
    settle(&mut session).await;
    let mut rows: Vec<(String, String)> = seen(&session, 0)
        .into_iter()
        .map(|(k, v)| (format!("join {k}"), v))
        .collect();
    for command in commands {
        let mark = session.mark();
        let reply = rcon.command(command).unwrap();
        settle(&mut session).await;
        rows.push((format!("reply to {command}"), reply.trim().to_owned()));
        for (k, v) in seen(&session, mark) {
            rows.push((format!("after command {k}"), v));
        }
    }
    if die {
        // A player is invulnerable until its client has loaded the level (or 60 ticks).
        session.pump_for(Duration::from_secs(4)).await.unwrap();
        let mark = session.mark();
        let reply = rcon.command(&format!("kill {name}")).unwrap();
        rows.push(("death kill".to_owned(), reply.trim().to_owned()));
        // The client asks to respawn as soon as it is told it died; the server answers once the
        // chunks of the spawn are ready.
        let back = session
            .pump_until(RESPAWN, &mut |t| {
                t.packets
                    .get(mark..)
                    .unwrap_or_default()
                    .iter()
                    .any(|p| p.name().trim_start_matches("minecraft:") == "respawn")
            })
            .await
            .unwrap();
        assert!(back, "no respawn packet for {name} within {RESPAWN:?}");
        settle(&mut session).await;
        let death = seen(&session, mark);
        assert!(
            death.iter().any(|(k, _)| *k == "respawn level"),
            "no respawn for {name}: {death:?}"
        );
        for (k, v) in death {
            rows.push((format!("death {k}"), v));
        }
    }
    rows
}

fn connect(target: &RconTarget) -> Rcon {
    target.wait_ready(Duration::from_secs(60)).unwrap()
}

/// One server run on a copy of `world` (a new world when `None`): `setup` commands, the
/// player, a save and a stop. Returns what the player saw and what was stored afterwards, and
/// the resulting world.
fn run(
    kind: Kind,
    props: &PaperProps,
    version: GameVersion,
    world: Option<&Path>,
    setup: &[String],
    player: Option<(&str, &[String], bool)>,
) -> (Vec<(String, String)>, tempfile::TempDir) {
    let out = tempfile::tempdir().unwrap();
    let dest = out.path().join("world");
    let mut rows;
    match kind {
        Kind::Paper => {
            let (props, _services) = with_local_services(props.clone());
            let scratch = tempfile::tempdir().unwrap();
            let dir = scratch.path().join("world");
            if let Some(world) = world {
                copy_tree(world, &dir).unwrap();
            }
            let paper = ThrowawayPaper::start(&dir, &props).unwrap();
            for line in paper.log().unwrap().lines() {
                let lower = line.to_lowercase();
                if lower.contains("spawn") || lower.contains("respawn dimension") {
                    println!("  server log: {line}");
                }
            }
            let mut rcon = connect(&paper.rcon_target());
            for command in setup {
                println!(
                    "  setup {command}: {}",
                    rcon.command(command).unwrap().trim()
                );
            }
            rows = player.map_or_else(Vec::new, |(name, commands, die)| {
                runtime().block_on(play(version, paper.addr(), &mut rcon, name, commands, die))
            });
            std::thread::sleep(Duration::from_secs(1));
            paper.save_all().unwrap();
            let failures: Vec<String> = paper
                .log()
                .unwrap()
                .lines()
                .filter(|line| line.contains("Failed to parse saved data"))
                .map(|line| {
                    line.split_once("]: ")
                        .map_or(line, |(_, text)| text)
                        .to_owned()
                })
                .collect();
            if !failures.is_empty() {
                rows.push(("log parse failures".to_owned(), failures.join("; ")));
            }
            if player.is_some_and(|(name, _, _)| name == "Cara") {
                let searched = paper.log().unwrap().lines().any(|line| {
                    line.contains("Selecting spawn point for level 'minecraft:overworld'")
                });
                rows.push(("log overworld search".to_owned(), searched.to_string()));
            }
            paper.stop_and_copy_world(&dest).unwrap();
        }
        Kind::Plank => {
            let temp = TempWorld::empty().unwrap();
            std::fs::remove_dir(temp.path()).unwrap();
            copy_tree(world.expect("Plank opens a world"), temp.path()).unwrap();
            let plank = plank_start(version, temp);
            let target = RconTarget::new(plank.rcon_addr().unwrap(), THROWAWAY_RCON_PASSWORD);
            let mut rcon = connect(&target);
            for command in setup {
                println!(
                    "  setup {command}: {}",
                    rcon.command(command).unwrap().trim()
                );
            }
            rows = player.map_or_else(Vec::new, |(name, commands, die)| {
                runtime().block_on(play(
                    version,
                    plank.local_addr(),
                    &mut rcon,
                    name,
                    commands,
                    die,
                ))
            });
            std::thread::sleep(Duration::from_secs(1));
            let saved = rcon.command("save-all").unwrap();
            assert!(saved.contains("Saved the game"), "save-all: {saved:?}");
            std::thread::sleep(Duration::from_secs(2));
            let stopped = plank.shutdown();
            copy_tree(stopped.path(), &dest).unwrap();
        }
    }
    rows.extend(
        stored(&dest)
            .into_iter()
            .map(|(k, v)| (format!("stored {k}"), v)),
    );
    rows.extend(game_times(world, &dest));
    (rows, out)
}

/// Differences the scene shows but does not judge, as `(step, row)` parts.
const KNOWN: &[(&str, &str)] = &[
    // On its import of a vanilla world, Paper searches a spawn for the levels the world
    // spawn is not in; Plank writes them not initialised and leaves the search to Paper.
    ("vanilla nether: open", "stored overworld overrides"),
    ("vanilla nether: open", "stored the_end overrides"),
    ("vanilla overworld: open", "stored the_nether overrides"),
    ("vanilla overworld: open", "stored the_end overrides"),
    // Where the world spawn was in the nether and Plank left it, Paper searches the
    // overworld when it opens Plank's save; the control searched it before.
    ("vanilla nether: Paper after", "log overworld search"),
    // The same world with the spawn set back in the overworld on each server: the other
    // levels are Paper's to search, and Plank keeps no nether spawn of the old world.
    // known-differences: `Stored spawn of a level the world spawn has left`.
    ("back over vanilla: open", "stored the_"),
    (
        "back over vanilla: Paper after",
        "stored the_nether overrides spawn",
    ),
];

/// Prints both columns of a step and records the differences.
fn compare(
    step: &str,
    paper: &[(String, String)],
    plank: &[(String, String)],
    failures: &mut Vec<String>,
) {
    let mut keys: Vec<&String> = paper.iter().map(|(k, _)| k).collect();
    for (k, _) in plank {
        if !keys.contains(&k) {
            keys.push(k);
        }
    }
    let value = |rows: &[(String, String)], key: &str| {
        rows.iter()
            .filter(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
            .collect::<Vec<_>>()
            .join(" | ")
    };
    for key in keys {
        let (a, b) = (value(paper, key), value(plank, key));
        let known = KNOWN
            .iter()
            .any(|(s, k)| step.contains(s) && key.contains(k));
        let mark = match (a == b, known) {
            (true, _) => "same",
            (false, true) => "KNOWN",
            (false, false) => "DIFF",
        };
        println!("TABLE {mark} [{step}] {key}: paper={a} plank={b}");
        if mark == "DIFF" {
            failures.push(format!("[{step}] {key}: paper={a} plank={b}"));
        }
    }
}

/// Opens `world` on Paper and on Plank (each plays the same), then each result on Paper.
fn hand_over(
    label: &str,
    version: GameVersion,
    world: &Path,
    plank_world: &Path,
    commands: &[String],
    failures: &mut Vec<String>,
) {
    let props = paper_props(version);
    let first = Some(("Bea", commands, true));
    let (paper, paper_world) = run(Kind::Paper, &props, version, Some(world), &[], first);
    let (plank, result) = run(Kind::Plank, &props, version, Some(plank_world), &[], first);
    compare(&format!("{label}: open"), &paper, &plank, failures);
    dump(
        &format!("{label}: Paper"),
        &paper_world.path().join("world"),
    );
    dump(&format!("{label}: Plank"), &result.path().join("world"));
    let again = Some(("Cara", &[] as &[String], false));
    let (paper, _a) = run(
        Kind::Paper,
        &props,
        version,
        Some(&paper_world.path().join("world")),
        &[],
        again,
    );
    let (plank, _b) = run(
        Kind::Paper,
        &props,
        version,
        Some(&result.path().join("world")),
        &[],
        again,
    );
    compare(&format!("{label}: Paper after"), &paper, &plank, failures);
}

/// The commands that set the world spawn in `dimension`.
fn set_spawn(dimension: &str) -> String {
    format!("execute in {dimension} run setworldspawn 40 4 40 90 10")
}

fn quiet_rules() -> Vec<String> {
    DIMENSIONS
        .iter()
        .flat_map(|level| {
            [
                "spawn_mobs false",
                "spawn_monsters false",
                "respawn_radius 0",
            ]
            .iter()
            .map(move |rule| format!("execute in {level} run gamerule {rule}"))
        })
        .collect()
}

/// A world the server of `props` makes, after the quiet rules and `extra` commands.
fn make_world(props: &PaperProps, extra: &[String]) -> tempfile::TempDir {
    let mut setup = quiet_rules();
    setup.extend_from_slice(extra);
    let out = tempfile::tempdir().unwrap();
    let dest = out.path().join("world");
    let (props, _services) = with_local_services(props.clone());
    let scratch = tempfile::tempdir().unwrap();
    let paper = ThrowawayPaper::start(&scratch.path().join("world"), &props).unwrap();
    let mut rcon = connect(&paper.rcon_target());
    for command in &setup {
        println!(
            "  setup {command}: {}",
            rcon.command(command).unwrap().trim()
        );
    }
    std::thread::sleep(Duration::from_secs(2));
    paper.save_all().unwrap();
    paper.stop_and_copy_world(&dest).unwrap();
    out
}

/// The official vanilla server's world, with its spawn in `dimension`.
fn make_vanilla_world(version: GameVersion, dimension: &str) -> tempfile::TempDir {
    let (dir, jar) = plank_testkit::vanilla::runtime(version);
    let props = PaperProps {
        level_type: FLAT_ALL.to_owned(),
        ..PaperProps::flat(VIEW_DISTANCE)
    }
    .with_dimensions()
    .with_vanilla(&dir, &jar);
    make_world(&props, &[set_spawn(dimension)])
}

/// A vanilla world with the spawn in the nether, on which each server then runs
/// `/setworldspawn` in the overworld: Paper must keep that place when it opens the result.
fn back_over_vanilla(
    label: &str,
    version: GameVersion,
    world: &Path,
    plank_world: &Path,
    failures: &mut Vec<String>,
) {
    let command = "execute in minecraft:overworld run setworldspawn -30 4 -30 90 10".to_owned();
    hand_over(label, version, world, plank_world, &[command], failures);
}

/// `vanilla nether` or `vanilla overworld`.
fn vanilla_label(dimension: &str) -> String {
    format!("vanilla {}", short(dimension).trim_start_matches("the_"))
}

fn finish(failures: &[String]) {
    assert!(
        failures.is_empty(),
        "{} differences:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
#[ignore = "Docker: a world spawn outside the overworld, Paper, vanilla and Plank 26.3"]
fn spawn_dimension_26_3() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let version = GameVersion::V26_3;
    let mut failures = Vec::new();
    for dimension in ["minecraft:the_nether", "minecraft:the_end"] {
        let name = short(dimension);
        let world = make_world(&paper_props(version), &[set_spawn(dimension)]);
        let world = world.path().join("world");
        for (k, v) in stored(&world) {
            println!("TABLE made [{name}] {k}: {v}");
        }
        hand_over(name, version, &world, &world, &[], &mut failures);
    }
    let world = make_world(&paper_props(version), &[]);
    let world = world.path().join("world");
    hand_over(
        "setworldspawn in the nether",
        version,
        &world,
        &world,
        &[set_spawn("minecraft:the_nether")],
        &mut failures,
    );
    for dimension in ["minecraft:the_nether", "minecraft:overworld"] {
        let label = vanilla_label(dimension);
        let world = make_vanilla_world(version, dimension);
        let world = world.path().join("world");
        for (k, v) in stored(&world) {
            println!("TABLE made [{label}] {k}: {v}");
        }
        hand_over(&label, version, &world, &world, &[], &mut failures);
    }
    let world = make_vanilla_world(version, "minecraft:the_nether");
    let world = world.path().join("world");
    back_over_vanilla(
        "setworldspawn back over vanilla",
        version,
        &world,
        &world,
        &mut failures,
    );
    finish(&failures);
}

/// A copy of the 26.3 `world`, upgraded by Plank.
fn upgraded(world: &Path) -> TempWorld {
    let copy = TempWorld::copy_from(world).unwrap();
    plank_anvil::upgrade::upgrade_world(copy.path(), GameVersion::V26_3, GameVersion::V26_4)
        .expect("the world upgrades");
    copy
}

#[test]
#[ignore = "Docker: a world spawn outside the overworld, Paper, vanilla and Plank 26.4"]
fn spawn_dimension_26_4() {
    plank_mojang::testing::install_registries().expect("official server jar");
    ensure_paper_26_4().expect("Paper 26.4 reference server");
    let version = GameVersion::V26_4;
    let mut failures = Vec::new();
    for dimension in ["minecraft:the_nether", "minecraft:the_end"] {
        let name = short(dimension);
        let world = make_world(&paper_props(version), &[set_spawn(dimension)]);
        let world = world.path().join("world");
        hand_over(name, version, &world, &world, &[], &mut failures);
    }
    let old = make_world(
        &paper_props(GameVersion::V26_3),
        &[set_spawn("minecraft:the_nether")],
    );
    let old = old.path().join("world");
    let plank = upgraded(&old);
    hand_over(
        "upgraded nether",
        version,
        &old,
        plank.path(),
        &[],
        &mut failures,
    );
    for dimension in ["minecraft:the_nether", "minecraft:overworld"] {
        let label = format!("upgraded {}", vanilla_label(dimension));
        let old = make_vanilla_world(GameVersion::V26_3, dimension);
        let old = old.path().join("world");
        let plank = upgraded(&old);
        hand_over(&label, version, &old, plank.path(), &[], &mut failures);
    }
    let old = make_vanilla_world(GameVersion::V26_3, "minecraft:the_nether");
    let old = old.path().join("world");
    let plank = upgraded(&old);
    back_over_vanilla(
        "upgraded setworldspawn back over vanilla",
        version,
        &old,
        plank.path(),
        &mut failures,
    );
    finish(&failures);
}
