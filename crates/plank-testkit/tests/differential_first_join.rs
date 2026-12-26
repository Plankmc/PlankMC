//! The first position of a new player (26.3 and 26.4), Plank against Paper.
//!
//! Both servers run the same commands (blocks, world spawn, rules), then new players join and
//! the position each is sent first is compared exactly. Where the search walks a square, the
//! blocks leave one column of it valid, so every random start ends there.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_first_join::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use std::net::SocketAddr;
use std::time::Duration;

use plank_config::PlankConfig;
use plank_data::GameVersion;
use plank_net::RconSettings;
use plank_protocol::packets::play::PlayerPosition;
use plank_testkit::client::{KnownPacks, LoginOptions, Session, decode};
use plank_testkit::harness::{
    PlankUnderTest, TempWorld, ensure_paper_26_4, launch_config_with, paper_26_4_props,
    reference_settings, reference_world, start_plank_launch, with_dimensions,
};
use plank_testkit::paper::{PaperProps, THROWAWAY_RCON_PASSWORD, ThrowawayPaper};
use plank_testkit::rcon::{Rcon, RconTarget};
use plank_types::GameMode;

const VIEW_DISTANCE: u8 = 4;

/// A position as sent.
type Pos = (f64, f64, f64);

fn paper_props(version: GameVersion, mode: GameMode) -> PaperProps {
    let base = if version == GameVersion::V26_4 {
        paper_26_4_props(VIEW_DISTANCE)
    } else {
        PaperProps::flat(VIEW_DISTANCE)
            .with("generate-structures", "false")
            .with("spawn-protection", "0")
    };
    base.with_dimensions().with("gamemode", mode.name())
}

fn plank_start(version: GameVersion, mode: GameMode) -> PlankUnderTest {
    let world = TempWorld::empty().unwrap();
    let mut settings = reference_settings();
    settings.view_distance = VIEW_DISTANCE;
    settings.simulation_distance = VIEW_DISTANCE;
    settings.spawn_protection = 0;
    settings.game_mode = mode;
    let config = with_dimensions(reference_world(world.path()));
    let mut plank = PlankConfig::default();
    plank.world.game_version = version;
    let mut launch = launch_config_with(&world, settings, config, Some(256), plank).unwrap();
    launch.rcon = Some(RconSettings {
        bind: SocketAddr::from(([127, 0, 0, 1], 0)),
        password: THROWAWAY_RCON_PASSWORD.to_owned(),
    });
    start_plank_launch(world, launch).unwrap()
}

/// One of the two servers.
struct Side {
    who: &'static str,
    addr: SocketAddr,
    rcon: Rcon,
    version: GameVersion,
    joined: u32,
}

impl Side {
    fn run(&mut self, command: &str) -> String {
        let answer = self.rcon.command(command).unwrap();
        println!("{}: {command} -> {}", self.who, answer.trim());
        answer
    }

    /// Keeps the chunks of the box in `level` loaded. A search over columns nothing else holds
    /// can be answered by the reference from an unloaded one (measured once: a nether join at
    /// y 1), so the places compared are always read from loaded terrain.
    fn load(&mut self, level: &str, from: (i32, i32), to: (i32, i32)) {
        let marked = self.run(&format!(
            "execute in {level} run forceload add {} {} {} {}",
            from.0, from.1, to.0, to.1
        ));
        let deadline = std::time::Instant::now() + Duration::from_secs(120);
        for x in (from.0 >> 4)..=(to.0 >> 4) {
            for z in (from.1 >> 4)..=(to.1 >> 4) {
                let probe = format!(
                    "execute in {level} if loaded {} 0 {} run seed",
                    x * 16,
                    z * 16
                );
                // Not through `run`: a probe every 200 ms would bury the log.
                while !self.rcon.command(&probe).unwrap().contains("Seed") {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "{}: chunk {x} {z} of {level} was not loaded in time after: {marked}",
                        self.who
                    );
                    std::thread::sleep(Duration::from_millis(200));
                }
            }
        }
    }

    /// [`Side::fill_in`] in the overworld, by name: the console's own level follows the world
    /// spawn's on Plank.
    fn fill(&mut self, from: (i32, i32, i32), to: (i32, i32, i32), block: &str) {
        self.fill_in(OVERWORLD, from, to, block);
    }

    /// Fills the box in `level` with `block`, once its chunks are loaded.
    fn fill_in(&mut self, level: &str, from: (i32, i32, i32), to: (i32, i32, i32), block: &str) {
        self.load(level, (from.0, from.2), (to.0, to.2));
        let command = format!(
            "execute in {level} run fill {} {} {} {} {} {} {block}",
            from.0, from.1, from.2, to.0, to.1, to.2
        );
        for _ in 0..100 {
            if self.run(&command).contains("Successfully filled") {
                return;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        panic!("{}: {command} never succeeded", self.who);
    }

    /// Sets `respawn_radius` and the world spawn in `level`.
    fn spawn(&mut self, level: &str, radius: i32, at: (i32, i32, i32)) {
        self.run(&format!(
            "execute in {level} run gamerule respawn_radius {radius}"
        ));
        let answer = self.run(&format!(
            "execute in {level} run setworldspawn {} {} {}",
            at.0, at.1, at.2
        ));
        assert!(
            answer.contains("Set the world spawn"),
            "{}: {answer}",
            self.who
        );
    }

    /// A new player joins; the position it is sent first.
    fn join(&mut self) -> Pos {
        self.joined += 1;
        let name = format!("New{}", self.joined);
        let (addr, version) = (self.addr, self.version);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let position = runtime.block_on(async {
            let options = LoginOptions::for_version(addr, version);
            let mut session =
                Session::join_with_login(addr, &name, KnownPacks::Echo, &options).await?;
            session
                .pump_until(Duration::from_secs(60), &mut |trace| {
                    trace
                        .play_since_name(0, "minecraft:player_position")
                        .next()
                        .is_some()
                })
                .await?;
            let position = session
                .trace()
                .play_since_name(0, "minecraft:player_position")
                .find_map(|packet| decode::<PlayerPosition>(packet).ok())
                .expect("the join position");
            session.disconnect().await?;
            anyhow::Ok((position.x, position.y, position.z))
        });
        let position = position.unwrap_or_else(|error| panic!("{}: {error:#}", self.who));
        println!("{}: {name} joined at {position:?}", self.who);
        position
    }
}

/// Starts both servers with the default game mode `mode` and runs `body` on each, Paper
/// first; returns what each gave.
fn both<T>(version: GameVersion, mode: GameMode, body: impl Fn(&mut Side) -> T) -> (T, T) {
    if version == GameVersion::V26_4 {
        ensure_paper_26_4().expect("the Paper 26.4 reference container (runtime source)");
    }
    let world = TempWorld::empty().unwrap();
    let paper = ThrowawayPaper::start(world.path(), &paper_props(version, mode))
        .expect("start the Paper server");
    let mut side = Side {
        who: "Paper",
        addr: paper.addr(),
        rcon: paper
            .rcon_target()
            .wait_ready(Duration::from_secs(60))
            .expect("Paper RCON"),
        version,
        joined: 0,
    };
    let paper_result = body(&mut side);
    drop(side);
    drop(paper);

    let plank = plank_start(version, mode);
    let mut side = Side {
        who: "Plank",
        addr: plank.local_addr(),
        rcon: RconTarget::new(plank.rcon_addr().unwrap(), THROWAWAY_RCON_PASSWORD)
            .wait_ready(Duration::from_secs(60))
            .expect("Plank RCON"),
        version,
        joined: 0,
    };
    let plank_result = body(&mut side);
    drop(side);
    plank.shutdown();
    (paper_result, plank_result)
}

/// The places of one server under a survival default game mode.
#[derive(Debug)]
struct Survival {
    buried: Pos,
    air: Pos,
    ocean: Pos,
    nether: Pos,
    square: Pos,
    nether_square: Pos,
    border: Pos,
}

const OVERWORLD: &str = "minecraft:overworld";
const NETHER: &str = "minecraft:the_nether";

fn survival(side: &mut Side) -> Survival {
    side.run("gamerule spawn_mobs false");

    side.fill((1000, -60, 1000), (1000, -57, 1000), "stone");
    side.spawn(OVERWORLD, 0, (1000, -59, 1000));
    let buried = side.join();

    side.load(OVERWORLD, (1100, 1100), (1100, 1100));
    side.spawn(OVERWORLD, 0, (1100, -30, 1100));
    let air = side.join();

    // Water over the whole square but one stone column.
    side.fill((1190, -60, 1190), (1210, -60, 1210), "water");
    side.fill((1204, -60, 1193), (1204, -60, 1193), "stone");
    side.spawn(OVERWORLD, 10, (1200, -62, 1200));
    let square = side.join();

    side.fill((1290, -60, 1290), (1310, -58, 1310), "water");
    side.spawn(OVERWORLD, 3, (1300, -60, 1300));
    let ocean = side.join();

    side.load(NETHER, (90, 90), (110, 110));
    side.spawn(NETHER, 0, (100, 70, 100));
    let nether = side.join();
    // Lava under the whole square, open air up to where the column scan starts, and one
    // stone block in the lava.
    side.fill_in(NETHER, (90, 57, 90), (110, 57, 110), "lava");
    side.fill_in(NETHER, (90, 58, 90), (110, 69, 110), "air");
    side.fill_in(NETHER, (103, 57, 96), (103, 57, 96), "stone");
    side.spawn(NETHER, 10, (100, 70, 100));
    let nether_square = side.join();

    // Fences on eight of the nine columns of the 3×3 walk, the spawn column among them.
    side.fill((1399, -60, 1399), (1401, -60, 1401), "oak_fence");
    side.fill((1401, -60, 1399), (1401, -60, 1399), "air");
    side.spawn(OVERWORLD, 0, (1400, -60, 1400));
    side.run("execute in minecraft:overworld run worldborder center 1400 1400");
    side.run("execute in minecraft:overworld run worldborder set 2");
    let border = side.join();

    Survival {
        buried,
        air,
        ocean,
        nether,
        square,
        nether_square,
        border,
    }
}

fn first_join(version: GameVersion) {
    plank_mojang::testing::install_registries().expect("official server jar");

    let (paper, plank) = both(version, GameMode::Survival, survival);
    println!("paper: {paper:?}\nplank: {plank:?}");
    assert_eq!(plank.buried, paper.buried, "buried spawn");
    assert_eq!(plank.air, paper.air, "spawn in the air");
    assert_eq!(plank.ocean, paper.ocean, "spawn over water");
    assert_eq!(plank.nether, paper.nether, "nether spawn at radius 0");
    // The one column each prepared square leaves.
    let one = [
        (
            "radius 10",
            paper.square,
            plank.square,
            (1204.5, -59.0, 1193.5),
        ),
        (
            "nether radius 10",
            paper.nether_square,
            plank.nether_square,
            (103.5, 58.0, 96.5),
        ),
        (
            "near border",
            paper.border,
            plank.border,
            (1401.5, -60.0, 1399.5),
        ),
    ];
    for (case, paper, plank, expected) in one {
        assert_eq!(paper, expected, "Paper, {case}");
        assert_eq!(plank, paper, "{case}");
    }

    let (paper, plank) = both(version, GameMode::Adventure, |side| {
        side.fill((1000, -60, 1000), (1000, -55, 1000), "stone");
        side.spawn(OVERWORLD, 10, (1000, -60, 1000));
        side.join()
    });
    assert_eq!(paper, (1000.5, -54.0, 1000.5), "Paper, adventure default");
    assert_eq!(plank, paper, "adventure default");

    let (paper, plank) = both(version, GameMode::Spectator, |side| {
        side.fill((1000, -60, 1000), (1000, -57, 1000), "stone");
        side.spawn(OVERWORLD, 0, (1000, -59, 1000));
        side.join()
    });
    assert_eq!(plank, paper, "spectator default");
}

#[test]
#[ignore = "Docker: the first position of new players, Paper and Plank 26.3"]
fn first_join_26_3() {
    first_join(GameVersion::V26_3);
}

#[test]
#[ignore = "Docker: the first position of new players, Paper and Plank 26.4"]
fn first_join_26_4() {
    first_join(GameVersion::V26_4);
}
