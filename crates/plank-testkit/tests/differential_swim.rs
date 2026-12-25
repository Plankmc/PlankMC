//! Swimming and crawling under thin blocks on a throwaway Paper 26.3 and on Plank: the server's
//! player pose (`Player.updatePlayerPose`, 0.6 tall while swimming or crawling, 1.5 crouching)
//! decides the box the move checks collide, so a sprint-swimming player under a lily pad, or a
//! player crawling in a one-block gap, must not be corrected.
//!
//! One scripted player (Alpha) and RCON on a running (not frozen) flat world. Each lane is built
//! with `setblock … strict`, Alpha is teleported into it and sends the moves a real client
//! would send, one `client_tick_end` per move:
//!
//! * water lanes (a pool three blocks deep, one thin block on the surface over x 4 to 8):
//!   sprint under water, rise to just below the surface, then swim along x below the blocks;
//! * dry lanes (a ceiling one block or one and a half above the floor over x 4 to 8): Alpha
//!   is teleported under the ceiling and walks back and forth.
//!
//! Each lane renders the corrective teleports (position relative to the lane's start) and the
//! sequence of poses and swimming flags Alpha's own entity data received, and those a second
//! player (Beta, on the shore) saw; the rows of both servers must be equal. Before the server
//! modelled the pose, Plank corrected every move of the water lanes at the blocks' edge and
//! every crawling move.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --profile docker --run-ignored all \
//!     -E 'test(/^differential_swim::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use std::fmt::Write as _;
use std::time::Duration;

use anyhow::{Context, Result};
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_protocol::packets::play::entity::player_data;
use plank_protocol::packets::play::{
    ClientTickEnd, EntityDataValue, MovePlayerPos, PlayerCommand, PlayerPosition, SetEntityData,
    move_flags, player_command_action,
};
use plank_protocol::types::VarInt;
use plank_protocol::{State, decode_exact};
use plank_testkit::client::Session;
use plank_testkit::tick_cases::{Kind, TickServer, TickSetup};

/// The swimming bit of the shared flags.
const FLAG_SWIMMING: u8 = 0x10;

/// The swimming pose in the synced data.
const POSE_SWIMMING: i32 = 3;

/// Feet height of a player standing on the flat world's grass.
const FLOOR: f64 = -60.0;

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

/// A lane: its z, whether it is a pool, and the block over x 4 to 8 (on the water surface, or
/// as the dry lane's ceiling).
struct Lane {
    label: &'static str,
    z: i32,
    water: bool,
    block: &'static str,
    /// The ceiling's y (dry lanes).
    ceiling: i32,
}

const LANES: [Lane; 9] = [
    Lane {
        label: "lily pad",
        z: 0,
        water: true,
        block: "minecraft:lily_pad",
        ceiling: 0,
    },
    Lane {
        label: "bottom slab",
        z: 4,
        water: true,
        block: "minecraft:smooth_stone_slab[type=bottom]",
        ceiling: 0,
    },
    Lane {
        label: "carpet",
        z: 8,
        water: true,
        block: "minecraft:white_carpet",
        ceiling: 0,
    },
    Lane {
        label: "bottom trapdoor",
        z: 12,
        water: true,
        block: "minecraft:oak_trapdoor[half=bottom,open=false]",
        ceiling: 0,
    },
    Lane {
        label: "snow layers 2",
        z: 16,
        water: true,
        block: "minecraft:snow[layers=2]",
        ceiling: 0,
    },
    Lane {
        label: "crawl under stone",
        z: 24,
        water: false,
        block: "minecraft:stone",
        ceiling: -59,
    },
    Lane {
        label: "crawl under bottom slab",
        z: 28,
        water: false,
        block: "minecraft:smooth_stone_slab[type=bottom]",
        ceiling: -59,
    },
    Lane {
        label: "crawl under bottom trapdoor",
        z: 32,
        water: false,
        block: "minecraft:oak_trapdoor[half=bottom,open=false]",
        ceiling: -59,
    },
    Lane {
        label: "crouch under top slab",
        z: 36,
        water: false,
        block: "minecraft:smooth_stone_slab[type=top]",
        ceiling: -59,
    },
];

fn build_commands() -> Vec<String> {
    let mut out = Vec::new();
    for lane in &LANES {
        let z = lane.z;
        if lane.water {
            out.push(format!(
                "fill -1 -63 {} 9 -61 {} minecraft:water",
                z - 1,
                z + 1
            ));
            for x in 4..=8 {
                out.push(format!("setblock {x} -60 {z} {} strict", lane.block));
            }
        } else {
            for x in 4..=8 {
                out.push(format!(
                    "setblock {x} {} {z} {} strict",
                    lane.ceiling, lane.block
                ));
            }
        }
    }
    out
}

/// The moves of a lane, absolute, with their ground flag.
fn lane_moves(lane: &Lane) -> Vec<([f64; 3], u8)> {
    let z = f64::from(lane.z) + 0.5;
    let mut moves = Vec::new();
    if lane.water {
        let (x, bottom, top) = (1.5, -62.5, -60.65);
        // Under water while the sprint starts.
        for _ in 0..6 {
            moves.push(([x, bottom, z], 0));
        }
        // Up to just below the surface.
        for step in 1..=10 {
            let y = bottom + (top - bottom) * f64::from(step) / 10.0;
            moves.push(([x, y, z], 0));
        }
        // Along x under the blocks (4 to 9).
        for step in 1..=30 {
            moves.push(([x + 0.2 * f64::from(step), top, z], 0));
        }
    } else {
        let x = 6.5;
        for _ in 0..6 {
            moves.push(([x, FLOOR, z], move_flags::ON_GROUND));
        }
        for step in 1..=18 {
            moves.push(([x - 0.1 * f64::from(step), FLOOR, z], move_flags::ON_GROUND));
        }
        for step in 1..=36 {
            moves.push((
                [x - 1.8 + 0.1 * f64::from(step), FLOOR, z],
                move_flags::ON_GROUND,
            ));
        }
    }
    moves
}

/// The lane's start (where Alpha is teleported).
fn lane_start(lane: &Lane) -> [f64; 3] {
    let z = f64::from(lane.z) + 0.5;
    if lane.water {
        [1.5, -62.5, z]
    } else {
        [6.5, FLOOR, z]
    }
}

async fn settle(session: &mut Session) -> Result<()> {
    session
        .pump_until_quiet(Duration::from_millis(700), Duration::from_secs(30))
        .await?;
    Ok(())
}

/// Reads until `own`'s synced pose since `mark` is the swimming one.
async fn wait_for_swim(session: &mut Session, mark: usize, own: i32) -> Result<()> {
    let limit = Duration::from_secs(5);
    let swimming = session
        .pump_until(limit, &mut |trace| {
            trace
                .play_since(mark, cb::SET_ENTITY_DATA)
                .filter_map(|p| decode_exact::<SetEntityData>(&p.body).ok())
                .filter(|data| data.entity_id.0 == own)
                .flat_map(|data| data.items)
                .any(|item| {
                    item.index == player_data::POSE
                        && matches!(item.value, EntityDataValue::Pose(POSE_SWIMMING))
                })
        })
        .await?;
    anyhow::ensure!(
        swimming,
        "RUN ERROR: no swimming pose within {limit:?} of the sprint"
    );
    Ok(())
}

/// Renders a lane's corrections since `mark` and the poses and swimming flags of `own` since
/// `data_mark` (before the lane's teleport: a crawl starts as soon as the player lands).
fn lane_rows(
    session: &Session,
    mark: usize,
    data_mark: usize,
    own: i32,
    start: [f64; 3],
) -> Result<Vec<String>> {
    let mut corrections = Vec::new();
    let mut poses: Vec<i32> = Vec::new();
    let mut swimming: Vec<bool> = Vec::new();
    for (index, packet) in session.trace().packets.iter().enumerate().skip(data_mark) {
        if packet.state != State::Play {
            continue;
        }
        if packet.id == cb::PLAYER_POSITION {
            if index < mark {
                continue;
            }
            let p: PlayerPosition = decode_exact(&packet.body)?;
            corrections.push(format!(
                "({:.3}, {:.3}, {:.3})",
                p.x - start[0],
                p.y - start[1],
                p.z - start[2]
            ));
        } else if packet.id == cb::SET_ENTITY_DATA {
            let data: SetEntityData = decode_exact(&packet.body)?;
            if data.entity_id.0 != own {
                continue;
            }
            for item in data.items {
                match (item.index, item.value) {
                    (player_data::POSE, EntityDataValue::Pose(pose)) => {
                        if poses.last() != Some(&pose) {
                            poses.push(pose);
                        }
                    }
                    (0, EntityDataValue::Byte(flags)) => {
                        let swim = flags & FLAG_SWIMMING != 0;
                        if swimming.last() != Some(&swim) {
                            swimming.push(swim);
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    Ok(vec![
        format!("corrections {}", corrections.join(" ")),
        format!("poses {poses:?}"),
        format!("swimming {swimming:?}"),
    ])
}

async fn script(server: &TickServer) -> Result<Vec<(String, String)>> {
    let mut rcon = server.connect()?;
    let mut session = Session::join(server.addr(), "Alpha").await?;
    session.wait_ready().await?;
    settle(&mut session).await?;
    let own = session.trace().own_entity_id().context("no entity id")?;
    // The lanes are built once Alpha keeps their chunks loaded.
    for command in build_commands() {
        let answer = rcon.command(&command)?;
        let lower = answer.to_ascii_lowercase();
        anyhow::ensure!(
            !(lower.contains("unknown")
                || lower.contains("incorrect")
                || lower.contains("not loaded")),
            "{:?} refused `{command}`: {answer}",
            server.kind()
        );
        session.pump_for(Duration::from_millis(20)).await?;
    }

    // Beta watches Alpha's pose and flags from the shore.
    let mut beta = Session::join(server.addr(), "Beta").await?;
    beta.wait_ready().await?;
    rcon.command("tp Beta 4.5 -60 -4.5 0 0")?;
    // Both keep reading (a settle of one would let the other time out).
    for _ in 0..20 {
        beta.pump_for(Duration::from_millis(150)).await?;
        session.pump_for(Duration::from_millis(150)).await?;
    }
    let mut rows = Vec::new();
    for lane in &LANES {
        let start = lane_start(lane);
        let data_mark = session.mark();
        beta.pump_for(Duration::from_millis(50)).await?;
        let beta_mark = beta.mark();
        rcon.command(&format!(
            "tp Alpha {} {} {} 0 0",
            start[0], start[1], start[2]
        ))?;
        session.pump_for(Duration::from_millis(600)).await?;
        let mark = session.mark();
        if lane.water {
            session
                .send(&PlayerCommand {
                    entity_id: VarInt(own),
                    action: VarInt(player_command_action::START_SPRINTING),
                    data: VarInt(0),
                })
                .await?;
            // Rising before the server saw the sprint under water meets the blocks standing.
            wait_for_swim(&mut session, mark, own)
                .await
                .with_context(|| format!("{} on {:?}", lane.label, server.kind()))?;
        }
        for (pos, flags) in lane_moves(lane) {
            session
                .send(&MovePlayerPos {
                    x: pos[0],
                    y: pos[1],
                    z: pos[2],
                    flags,
                })
                .await?;
            session.send(&ClientTickEnd).await?;
            session.pump_for(Duration::from_millis(50)).await?;
            beta.pump_for(Duration::from_millis(1)).await?;
        }
        session.pump_for(Duration::from_millis(800)).await?;
        beta.pump_for(Duration::from_millis(200)).await?;
        for row in lane_rows(&session, mark, data_mark, own, start)? {
            rows.push((lane.label.to_owned(), row));
        }
        for row in lane_rows(&beta, beta_mark, beta_mark, own, start)? {
            if !row.starts_with("corrections") {
                rows.push((lane.label.to_owned(), format!("seen by Beta: {row}")));
            }
        }
        if lane.water {
            session
                .send(&PlayerCommand {
                    entity_id: VarInt(own),
                    action: VarInt(player_command_action::STOP_SPRINTING),
                    data: VarInt(0),
                })
                .await?;
            session.pump_for(Duration::from_millis(200)).await?;
        }
        // Back to open ground, standing, before the next lane.
        rcon.command("tp Alpha 0.5 -60 -8.5 0 0")?;
        session.pump_for(Duration::from_millis(600)).await?;
    }
    session.disconnect().await?;
    beta.disconnect().await?;
    Ok(rows)
}

fn run(kind: Kind) -> Vec<(String, String)> {
    let server = TickServer::start(kind, &TickSetup::default()).unwrap();
    let result = runtime().block_on(script(&server));
    if let Some(paper) = server.paper() {
        std::thread::sleep(Duration::from_secs(1));
        for line in paper.log().unwrap_or_default().lines() {
            if line.contains("moved") || line.contains("Alpha") || line.contains("Beta") {
                println!("Paper log: {line}");
            }
        }
    }
    let rows = result.with_context(|| format!("on {kind:?}")).unwrap();
    for (label, row) in &rows {
        println!("{kind:?} {label}: {row}");
    }
    rows
}

#[test]
#[ignore = "needs Docker (throwaway Paper)"]
fn swimming_and_crawling_under_thin_blocks() {
    let _ = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::WARN)
        .try_init();
    let paper = run(Kind::Paper);
    let plank = run(Kind::Plank);
    let mut differences = String::new();
    for (index, (p, k)) in paper.iter().zip(&plank).enumerate() {
        if p != k {
            write!(differences, "\n#{index} Paper {p:?}\n    Plank {k:?}").unwrap();
        }
    }
    assert_eq!(paper.len(), plank.len(), "row counts differ");
    assert!(
        differences.is_empty(),
        "Paper and Plank differ:{differences}"
    );
    // The scenario itself: no lane is corrected on Paper.
    for (label, row) in &paper {
        if row.starts_with("corrections") {
            assert_eq!(row, "corrections ", "Paper corrected {label}");
        }
    }
}
