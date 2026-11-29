//! M12 DL: the nether, the end and the level types on a throwaway Paper 26.3 and on Plank,
//! driven by the same inputs (plan section 5, items 1, 4, 5 and 6; the portal items 2 and 3 are
//! `#[ignore]`d stubs for the portal work).
//!
//! Paper runs with the nether and the end enabled for this suite only
//! ([`PaperProps::with_dimensions`]), so the other suites keep their startup time. The movement
//! tests use `minecraft:flat_all_dimensions`, whose three levels are superflat: the terrain is
//! deterministic on both sides and only the level handling is compared. Every server action is
//! an RCON command or a packet of a test client; what the clients receive is rendered as rows
//! ([`rows`]) and compared row by row.
//!
//! * [`saved_nether_and_end_players_join`]: players Paper saved in the nether and in the end
//!   join Paper and Plank again: `login` (levels, dimension, flags), the first position, the
//!   world spawn packet and the chunks sent.
//! * [`execute_in_and_cross_level_tp`]: `/execute in <dim> run tp`, `/tp` to a player of another
//!   level, relative coordinates under `execute in`, and the answers of the console.
//! * [`death_and_respawn_from_the_nether`]: a death in the nether and the respawn that follows.
//! * [`bed_explodes_in_the_nether_and_the_end`]: using a bed outside the overworld.
//! * [`level_types_differential`]: the level types of `server.properties`: login flags, world
//!   spawn and first position, and for the debug world every chunk in view, exactly.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_dimensions::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Each test is one linear script.
#![allow(clippy::too_many_lines)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use plank_anvil::nbt_file::read_gzip_nbt;
use plank_config::PlankConfig;
use plank_net::RconSettings;
use plank_protocol::packets::play::{
    BlockUpdate, ClientCommand, ClientCommandAction, Explode, GameEvent, InitializeBorder,
    InteractionHand, PlayerPosition, Respawn, SetDefaultSpawnPosition,
};
use plank_protocol::types::direction;
use plank_testkit::client::{Captured, JoinTrace, Session, decode};
use plank_testkit::compare::{self, OVERWORLD_SECTIONS};
use plank_testkit::fixtures::copy_tree;
use plank_testkit::harness::{
    PlankUnderTest, TempWorld, launch_config_with, reference_settings, reference_world,
    start_plank_launch,
};
use plank_testkit::interaction::face_centre;
use plank_testkit::paper::{PaperProps, THROWAWAY_RCON_PASSWORD, ThrowawayPaper};
use plank_testkit::rcon::{Rcon, RconTarget};
use plank_types::BlockPos;

// Paper never serves less than 3 chunks (it sends 3 for 2), so the tests stay above that.
const VIEW_DISTANCE: u8 = 4;
const FLAT_ALL: &str = "minecraft:flat_all_dimensions";
/// No packet a row shows for this long means an action's packets are complete.
const QUIET: Duration = Duration::from_millis(900);
/// The longest one drain reads (a level change streams a whole view of chunks).
const MAX: Duration = Duration::from_secs(12);
const NETHER: &str = "minecraft:the_nether";
const END: &str = "minecraft:the_end";

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

// ---------------------------------------------------------------------------------------------
// The servers
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Paper,
    Plank,
}

enum Server {
    Paper(ThrowawayPaper),
    Plank(PlankUnderTest),
}

fn paper_props(level_type: &str) -> PaperProps {
    PaperProps {
        level_type: level_type.to_owned(),
        ..PaperProps::flat(VIEW_DISTANCE)
    }
    .with_dimensions()
}

fn plank_launch(world: &TempWorld, level_type: &str) -> plank_server::LaunchConfig {
    let mut settings = reference_settings();
    settings.view_distance = VIEW_DISTANCE;
    settings.simulation_distance = VIEW_DISTANCE;
    let mut config = reference_world(world.path());
    level_type.clone_into(&mut config.level_type);
    let mut launch =
        launch_config_with(world, settings, config, None, PlankConfig::default()).unwrap();
    launch.rcon = Some(RconSettings {
        bind: SocketAddr::from(([127, 0, 0, 1], 0)),
        password: THROWAWAY_RCON_PASSWORD.to_owned(),
    });
    launch
}

impl Server {
    /// A server on a new world of `level_type`, or on a copy of `world` when given.
    fn start(kind: Kind, level_type: &str, world: Option<&Path>) -> Self {
        match kind {
            Kind::Paper => {
                let scratch = tempfile::tempdir().unwrap();
                let dir = world.map_or_else(|| scratch.path().join("new"), Path::to_path_buf);
                let paper = ThrowawayPaper::start(&dir, &paper_props(level_type)).unwrap();
                println!("Paper build: {}", paper.build());
                Self::Paper(paper)
            }
            Kind::Plank => {
                let temp = TempWorld::empty().unwrap();
                if let Some(world) = world {
                    std::fs::remove_dir(temp.path()).unwrap();
                    copy_tree(world, temp.path()).unwrap();
                }
                let launch = plank_launch(&temp, level_type);
                Self::Plank(start_plank_launch(temp, launch).unwrap())
            }
        }
    }

    fn addr(&self) -> SocketAddr {
        match self {
            Self::Paper(paper) => paper.addr(),
            Self::Plank(plank) => plank.local_addr(),
        }
    }

    fn connect(&self) -> Rcon {
        let target = match self {
            Self::Paper(paper) => paper.rcon_target(),
            Self::Plank(plank) => {
                RconTarget::new(plank.rcon_addr().unwrap(), THROWAWAY_RCON_PASSWORD)
            }
        };
        target.wait_ready(Duration::from_secs(60)).unwrap()
    }

    /// The rules both servers need for a quiet comparison.
    fn quiet_rules(&self) {
        let mut rcon = self.connect();
        for rule in [
            "gamerule spawn_mobs false",
            "gamerule spawn_monsters false",
            "gamerule mob_drops false",
            "gamerule respawn_radius 0",
        ] {
            rcon.command(rule).unwrap();
        }
    }
}

/// Runs `half` for Paper and for Plank at the same time and returns `(paper, plank)`.
fn on_both<T: Send>(half: impl Fn(Kind) -> T + Sync) -> (T, T) {
    let half = &half;
    std::thread::scope(|scope| {
        let spawn = |kind: Kind| {
            std::thread::Builder::new()
                .name(format!("{kind:?}"))
                .spawn_scoped(scope, move || half(kind))
                .unwrap()
        };
        let plank = spawn(Kind::Plank);
        let paper = spawn(Kind::Paper);
        match (paper.join(), plank.join()) {
            (Ok(paper), Ok(plank)) => (paper, plank),
            (Err(panic), _) | (_, Err(panic)) => std::panic::resume_unwind(panic),
        }
    })
}

// ---------------------------------------------------------------------------------------------
// Rows
// ---------------------------------------------------------------------------------------------

/// Packets a row shows. Everything else (chunks, time, keep-alives, entities) is left out.
const SHOWN: &[&str] = &[
    "respawn",
    "player_position",
    "game_event",
    "set_default_spawn_position",
    "initialize_border",
    "explode",
    "block_update",
    "player_combat_kill",
    "player_abilities",
    "set_experience",
    "set_health",
];

/// The packet's name without the `minecraft:` namespace.
fn short_name(packet: &Captured) -> &'static str {
    let name = packet.name();
    name.strip_prefix("minecraft:").unwrap_or(name)
}

/// One shown packet as a line.
fn row(packet: &Captured) -> String {
    match short_name(packet) {
        "respawn" => {
            let r: Respawn = decode(packet).unwrap();
            let s = &r.spawn;
            format!(
                "respawn {} type {} seed {} mode {} prev {:?} debug {} flat {} death {:?} \
                 cooldown {} sea {} keep {}",
                s.dimension,
                s.dimension_type.0,
                s.hashed_seed,
                s.game_mode.0,
                s.previous_game_mode,
                s.is_debug,
                s.is_flat,
                s.last_death_location,
                s.portal_cooldown.0,
                s.sea_level.0,
                r.data_to_keep
            )
        }
        "player_position" => {
            let p: PlayerPosition = decode(packet).unwrap();
            format!(
                "position {} {} {} yaw {} pitch {} relative {}",
                p.x, p.y, p.z, p.yaw, p.pitch, p.relative
            )
        }
        "game_event" => {
            let e: GameEvent = decode(packet).unwrap();
            format!("game_event {} {}", e.event, e.param)
        }
        "set_default_spawn_position" => {
            let s: SetDefaultSpawnPosition = decode(packet).unwrap();
            format!(
                "default_spawn {} {:?} yaw {} pitch {}",
                s.dimension, s.pos, s.yaw, s.pitch
            )
        }
        "initialize_border" => {
            let b: InitializeBorder = decode(packet).unwrap();
            format!(
                "border center {} {} size {} -> {} lerp {} max {} warn {} {}",
                b.center_x,
                b.center_z,
                b.old_size,
                b.new_size,
                b.lerp_time.0,
                b.absolute_max_size.0,
                b.warning_blocks.0,
                b.warning_time.0
            )
        }
        // The destroyed blocks are random, so only the explosion itself is compared.
        "explode" => {
            let e: Explode = decode(packet).unwrap();
            format!(
                "explode at ({}, {}, {}) r {} sound {}",
                e.center.x, e.center.y, e.center.z, e.radius, e.play_sound
            )
        }
        "block_update" => {
            let b: BlockUpdate = decode(packet).unwrap();
            format!(
                "block_update {} {} {} {}",
                b.pos.x, b.pos.y, b.pos.z, b.state.0
            )
        }
        other => other.to_owned(),
    }
}

/// The rows of the packets received at or after `from`.
fn rows(trace: &JoinTrace, from: usize) -> Vec<String> {
    trace.packets[from..]
        .iter()
        .filter(|p| p.state == plank_protocol::State::Play && SHOWN.contains(&short_name(p)))
        .map(row)
        .collect()
}

/// Reads until nothing but periodic packets arrived for [`QUIET`].
async fn settle(session: &mut Session) {
    session
        .pump_until_signal_quiet(QUIET, MAX, &mut |p| {
            !matches!(short_name(p), "keep_alive" | "set_time" | "ping")
        })
        .await
        .unwrap();
}

/// Compares what two runs recorded and fails listing every difference.
fn assert_same(paper: &[(String, String)], plank: &[(String, String)]) {
    let paper: BTreeMap<&str, &str> = paper
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let plank: BTreeMap<&str, &str> = plank
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let mut out = String::new();
    for key in paper.keys().chain(plank.keys()).collect::<BTreeSet<_>>() {
        let (a, b) = (paper.get(key), plank.get(key));
        if a != b {
            let _ = write!(
                out,
                "\n[{key}]\n  paper: {}\n  plank: {}",
                a.map_or("<none>", |s| *s).replace('\n', "\n         "),
                b.map_or("<none>", |s| *s).replace('\n', "\n         ")
            );
        }
    }
    assert!(out.is_empty(), "Paper and Plank differ:{out}");
}

// ---------------------------------------------------------------------------------------------
// 1. Saved nether and end players
// ---------------------------------------------------------------------------------------------

/// A saved player of the nether and one of the end join again, on Paper and on Plank.
#[test]
fn saved_nether_and_end_players_join() {
    // Pass 1: Paper saves the two players in their levels.
    let scratch = tempfile::tempdir().unwrap();
    let paper = ThrowawayPaper::start(&scratch.path().join("new"), &paper_props(FLAT_ALL)).unwrap();
    let players = [
        (
            "DimNether",
            "execute in minecraft:the_nether run tp DimNether 24.5 100.0 24.5",
        ),
        (
            "DimEnd",
            "execute in minecraft:the_end run tp DimEnd 100.5 80.0 0.5",
        ),
    ];
    for (name, command) in players {
        paper.rcon("gamerule respawn_radius 0").unwrap();
        runtime().block_on(async {
            let mut session = Session::join(paper.addr(), name).await.unwrap();
            session.wait_ready().await.unwrap();
            paper.rcon(&format!("gamemode creative {name}")).unwrap();
            paper.rcon(command).unwrap();
            settle(&mut session).await;
            session.disconnect().await.unwrap();
        });
    }
    let captured = scratch.path().join("captured");
    paper.stop_and_copy_world(&captured).unwrap();
    for (name, _) in players {
        let file = captured
            .join("players/data")
            .join(format!("{}.dat", plank_types::offline_uuid(name)));
        let saved = read_gzip_nbt(&file).unwrap().expect("the player file");
        assert!(
            saved
                .string("Dimension")
                .is_some_and(|d| d == NETHER || d == END),
            "{name} was not saved outside the overworld: {:?}",
            saved.string("Dimension")
        );
    }

    // Pass 2: both servers open the saved world and the players join.
    let (paper, plank) = on_both(|kind| {
        let server = Server::start(kind, FLAT_ALL, Some(&captured));
        let mut out = Vec::new();
        for (name, _) in players {
            let trace = runtime().block_on(async {
                let mut session = Session::join(server.addr(), name).await.unwrap();
                session.wait_ready().await.unwrap();
                settle(&mut session).await;
                session.disconnect().await.unwrap()
            });
            let login = compare::first_login(&trace).unwrap();
            out.push((
                format!("{name} login"),
                format!(
                    "levels {:?}\ndimension {} type {}\nflat {} debug {} sea {} mode {}\ncooldown {}",
                    login.levels,
                    login.spawn.dimension,
                    login.spawn.dimension_type.0,
                    login.spawn.is_flat,
                    login.spawn.is_debug,
                    login.spawn.sea_level.0,
                    login.spawn.game_mode.0,
                    login.spawn.portal_cooldown.0
                ),
            ));
            out.push((format!("{name} rows"), rows(&trace, 0).join("\n")));
            out.push((
                format!("{name} chunks"),
                format!("{:?}", plank_testkit::client::chunk_positions(&trace)),
            ));
        }
        out
    });
    for (key, value) in &paper {
        println!("paper {key}: {value}");
    }
    assert_same(&paper, &plank);
}

// ---------------------------------------------------------------------------------------------
// 4. execute in and cross-level tp
// ---------------------------------------------------------------------------------------------

/// One scripted step of a player scenario: console commands, then what the clients see.
async fn step(
    rcon: &mut Rcon,
    label: &str,
    command: &str,
    players: &mut [(&str, Session)],
    out: &mut Vec<(String, String)>,
) {
    step_many(rcon, label, &[command], players, out).await;
}

/// Like [`step`] with several commands sent back to back, before anything settles.
async fn step_many(
    rcon: &mut Rcon,
    label: &str,
    commands: &[&str],
    players: &mut [(&str, Session)],
    out: &mut Vec<(String, String)>,
) {
    let marks: Vec<usize> = players.iter().map(|(_, s)| s.mark()).collect();
    let replies: Vec<String> = commands
        .iter()
        .map(|c| rcon.command(c).unwrap().trim().to_owned())
        .collect();
    out.push((format!("{label} reply"), replies.join("
")));
    for ((name, session), mark) in players.iter_mut().zip(marks) {
        settle(session).await;
        out.push((
            format!("{label} {name}"),
            rows(session.trace(), mark).join("
"),
        ));
    }
}

/// `/execute in`, relative coordinates under it, cross-level `/tp` and the console's answers.
#[test]
fn execute_in_and_cross_level_tp() {
    let run = |kind: Kind| {
        let server = Server::start(kind, FLAT_ALL, None);
        server.quiet_rules();
        let mut rcon = server.connect();
        let mut out = Vec::new();
        runtime().block_on(async {
            let mut players = vec![
                (
                    "Alpha",
                    Session::join(server.addr(), "Alpha").await.unwrap(),
                ),
                ("Beta", Session::join(server.addr(), "Beta").await.unwrap()),
            ];
            for (_, session) in &mut players {
                session.wait_ready().await.unwrap();
            }
            rcon.command("gamemode creative Alpha").unwrap();
            rcon.command("gamemode creative Beta").unwrap();
            for (_, session) in &mut players {
                settle(session).await;
            }
            for (label, command) in [
                (
                    "1 alpha to the nether",
                    "execute in minecraft:the_nether run tp Alpha 5.5 100.0 5.5",
                ),
                (
                    "1b setblock in the nether",
                    "execute in minecraft:the_nether run setblock 1 100 1 minecraft:stone",
                ),
                (
                    "2 beta to the end",
                    "execute in minecraft:the_end run tp Beta 10.5 80.0 10.5",
                ),
                ("3 alpha to beta across levels", "tp Alpha Beta"),
                (
                    "4 beta to the overworld",
                    "execute in minecraft:overworld run tp Beta 0.5 100.0 0.5",
                ),
                (
                    "6 unknown dimension",
                    "execute in minecraft:nowhere run say hello",
                ),
                (
                    "7 relative position under execute in",
                    "execute in minecraft:the_nether run tp Alpha ~ ~ ~",
                ),
                ("8 beta to alpha across levels", "tp Beta Alpha"),
                (
                    "9 the same level",
                    "execute in minecraft:the_nether run tp Alpha 1.5 101.0 1.5",
                ),
            ] {
                step(&mut rcon, label, command, &mut players, &mut out).await;
            }
            for (_, session) in players {
                session.disconnect().await.unwrap();
            }
        });
        out
    };
    let (paper, plank) = on_both(run);
    for (key, value) in &paper {
        println!("paper {key}: {value}");
    }
    assert_same(&paper, &plank);
}

// ---------------------------------------------------------------------------------------------
// 5. Death and the bed
// ---------------------------------------------------------------------------------------------

/// A player dies in the nether, sees the death screen and respawns.
#[test]
fn death_and_respawn_from_the_nether() {
    let run = |kind: Kind| {
        let server = Server::start(kind, FLAT_ALL, None);
        server.quiet_rules();
        let mut rcon = server.connect();
        let mut out = Vec::new();
        runtime().block_on(async {
            let mut alpha = Session::join(server.addr(), "Alpha").await.unwrap();
            alpha.wait_ready().await.unwrap();
            rcon.command("gamemode creative Alpha").unwrap();
            settle(&mut alpha).await;
            let mut players = [("Alpha", alpha)];
            step(
                &mut rcon,
                "1 into the nether",
                "execute in minecraft:the_nether run tp Alpha 5.5 100.0 5.5",
                &mut players,
                &mut out,
            )
            .await;
            // Back to back: a survival player left floating is kicked for flying.
            step_many(
                &mut rcon,
                "2 survival and kill",
                &["gamemode survival Alpha", "kill Alpha"],
                &mut players,
                &mut out,
            )
            .await;
            // The death screen's button.
            let mark = players[0].1.mark();
            players[0]
                .1
                .send(&ClientCommand {
                    action: ClientCommandAction::PerformRespawn,
                })
                .await
                .unwrap();
            settle(&mut players[0].1).await;
            out.push((
                "3 respawn".to_owned(),
                rows(players[0].1.trace(), mark).join("\n"),
            ));
            // Dying in the end respawns in the overworld too.
            step_many(
                &mut rcon,
                "4 into the end and kill",
                &[
                    "execute in minecraft:the_end run tp Alpha 100.5 80.0 0.5",
                    "kill Alpha",
                ],
                &mut players,
                &mut out,
            )
            .await;
            let mark = players[0].1.mark();
            players[0]
                .1
                .send(&ClientCommand {
                    action: ClientCommandAction::PerformRespawn,
                })
                .await
                .unwrap();
            settle(&mut players[0].1).await;
            out.push((
                "6 respawn".to_owned(),
                rows(players[0].1.trace(), mark).join("\n"),
            ));
            let [(_, alpha)] = players;
            alpha.disconnect().await.unwrap();
        });
        out
    };
    let (paper, plank) = on_both(run);
    for (key, value) in &paper {
        println!("paper {key}: {value}");
    }
    assert_same(&paper, &plank);
}

/// Using a bed in the nether and in the end blows it up (power 5, with fire): the bed is gone,
/// the explosion is where and as big as Paper's. The blocks it destroys are random and not
/// compared.
#[test]
fn bed_explodes_in_the_nether_and_the_end() {
    let run = |kind: Kind| {
        let server = Server::start(kind, FLAT_ALL, None);
        server.quiet_rules();
        let mut rcon = server.connect();
        let mut out = Vec::new();
        runtime().block_on(async {
            let mut alpha = Session::join(server.addr(), "Alpha").await.unwrap();
            alpha.wait_ready().await.unwrap();
            rcon.command("gamemode creative Alpha").unwrap();
            settle(&mut alpha).await;
            let mut players = [("Alpha", alpha)];
            for (label, dimension, x) in [("nether", NETHER, 8), ("end", END, 108)] {
                step(
                    &mut rcon,
                    &format!("{label} 1 go"),
                    &format!("execute in {dimension} run tp Alpha {x}.5 100.0 6.5"),
                    &mut players,
                    &mut out,
                )
                .await;
                for (part, z) in [("foot", 8), ("head", 9)] {
                    rcon.command(&format!(
                        "execute in {dimension} run setblock {x} 100 {z} \
                         minecraft:red_bed[facing=south,part={part}]"
                    ))
                    .unwrap();
                }
                settle(&mut players[0].1).await;
                let mark = players[0].1.mark();
                players[0]
                    .1
                    .use_item_on(
                        InteractionHand::MainHand,
                        BlockPos::new(x, 100, 9),
                        direction::UP,
                        face_centre(direction::UP),
                    )
                    .await
                    .unwrap();
                settle(&mut players[0].1).await;
                let shown: Vec<String> = rows(players[0].1.trace(), mark)
                    .into_iter()
                    .filter(|r| {
                        r.starts_with("explode")
                            || r.starts_with(&format!("block_update {x} 100 8 "))
                            || r.starts_with(&format!("block_update {x} 100 9 "))
                    })
                    .collect();
                out.push((format!("{label} 2 use the bed"), shown.join("\n")));
            let [(_, alpha)] = players;
            alpha.disconnect().await.unwrap();
        });
        out
    };
    let (paper, plank) = on_both(run);
    for (key, value) in &paper {
        println!("paper {key}: {value}");
    }
    assert_same(&paper, &plank);
}

// ---------------------------------------------------------------------------------------------
// 6. Level types
// ---------------------------------------------------------------------------------------------

/// What a level type shows a joining player: the login flags, the world spawn, the first
/// position and, for the debug world, every chunk in view exactly.
#[test]
fn level_types_differential() {
    for level_type in [
        "minecraft:normal",
        "minecraft:amplified",
        "minecraft:large_biomes",
        "minecraft:single_biome_surface",
        FLAT_ALL,
        "minecraft:debug_all_block_states",
    ] {
        println!("== {level_type}");
        let (paper, plank) = on_both(|kind| {
            let server = Server::start(kind, level_type, None);
            runtime().block_on(async {
                let mut session = Session::join(server.addr(), "DimLevel").await.unwrap();
                session.wait_ready().await.unwrap();
                settle(&mut session).await;
                session.disconnect().await.unwrap()
            })
        });
        let differences = compare::login_diff(
            &compare::first_login(&paper).unwrap(),
            &compare::first_login(&plank).unwrap(),
        );
        assert!(
            differences.is_empty(),
            "{level_type}: {}",
            differences.join("\n")
        );
        let paper_rows = rows(&paper, 0);
        let plank_rows = rows(&plank, 0);
        assert_eq!(
            paper_rows, plank_rows,
            "{level_type}: world spawn and position"
        );
        if level_type.ends_with("debug_all_block_states") {
            let paper_views = compare::chunk_views(&paper, OVERWORLD_SECTIONS).unwrap();
            let plank_views = compare::chunk_views(&plank, OVERWORLD_SECTIONS).unwrap();
            assert_eq!(
                paper_views.keys().collect::<Vec<_>>(),
                plank_views.keys().collect::<Vec<_>>(),
                "debug world: chunks sent"
            );
            let mut problems = Vec::new();
            for (pos, view) in &paper_views {
                for diff in compare::diff_chunk(view, &plank_views[pos]) {
                    problems.push(format!("{pos:?}: {diff}"));
                }
            }
            assert!(
                problems.is_empty(),
                "debug world chunks differ:\n{}",
                problems[..problems.len().min(20)].join("\n")
            );
        }
    }
}

// ---------------------------------------------------------------------------------------------
// 2 and 3. Portals (stubs for the portal work)
// ---------------------------------------------------------------------------------------------

/// Item 2: a nether portal round trip on `flat_all_dimensions`.
///
/// TODO(Q2): enable once nether portal travel merges. Plan: build an obsidian frame with
/// `/fill` and light it, stand in it for the portal delay, then compare the `respawn` fields,
/// the arrival position, a block dump of the created portal area (`/data get block` or a chunk
/// view), the return through the same portal and an item thrown through it. The scaffolding to
/// reuse is [`Server`], [`step`], [`rows`] and [`assert_same`].
#[test]
#[ignore = "waiting for nether portal travel (Q2)"]
fn nether_portal_round_trip() {}

/// Item 3: the end portal.
///
/// TODO(Q2): enable once end portal travel merges. Plan: fill a portal frame with
/// `minecraft:end_portal` blocks with `/fill`, step in from the overworld and compare the
/// arrival at (100, 50, 0) and the obsidian platform; then step into an end portal inside the
/// end and compare the credits game event and the respawn position.
#[test]
#[ignore = "waiting for end portal travel (Q2)"]
fn end_portal_arrival_and_credits() {}
