//! M4 W1-D: two players on Plank and on a throwaway Paper 26.3 (flat, view distance 4,
//! survival, seed 1234567890) see the same join and quit sequences, movement relay, chat and
//! movement checks (M4 design D7, D8, D12-D15, D18).
//!
//! Every test runs one script against an in-process Plank and against one throwaway Paper,
//! normalises what each client received and compares. Paper is never frozen (`tick freeze`
//! disables its speed check); instead mob spawning is off, leftover entities are killed and
//! `respawn_radius` is 0 so both players spawn at the world spawn, like Plank's.
//!
//! Normalisation: entity ids become player names, positions are relative to the viewer's (or
//! the mover's) join teleport, latency-only tab list updates are dropped (their timing follows
//! a server-wide 601-tick counter), latency values are zeroed, chat timestamps are zeroed and
//! chat global indices start at 0.

#![cfg(feature = "docker")]
// Test code: panicking on failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use std::collections::HashMap;
use std::fmt::Debug;
use std::fmt::Write as _;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use anyhow::{Context, Result};
use plank_app::ServerSettings;
use plank_nbt::Tag;
use plank_net::RconSettings;
use plank_protocol::Encode;
use plank_protocol::State;
use plank_protocol::ids_26_3::play::{clientbound as cb, serverbound as sb};
use plank_protocol::packets::play::{
    AddEntity, Chat, ClientTickEnd, EntityPositionSync, LastSeenUpdate, Login, MoveEntityPos,
    MoveEntityPosRot, MovePlayerPos, PlayerChat, PlayerInfoRemove, PlayerInfoUpdate,
    PlayerPosition, PositionPath, RemoveEntities, SetEntityLink, SetPassengers, VecDelta, Waypoint,
    WaypointData, WaypointIcon, WaypointId, WaypointOperation, move_flags,
};
use plank_protocol::types::{BoundedString, LpVec3};
use plank_testkit::client::{Captured, JoinTrace, Session, decode, operators_json};
use plank_testkit::harness::{
    TempWorld, launch_config, reference_settings, reference_world, start_plank_in,
    start_plank_launch,
};
use plank_testkit::movement_cases::{self as cases, RelativeTeleport};
use plank_testkit::paper::{PaperProps, THROWAWAY_RCON_PASSWORD, ThrowawayExtras, ThrowawayPaper};
use plank_testkit::rcon::{Rcon, RconTarget};
use plank_types::offline_uuid;
use tracing_subscriber::fmt::MakeWriter;
use uuid::Uuid;

const VIEW_DISTANCE: u8 = 4;
/// How long without a new chunk counts as "the view is complete".
const CHUNKS_QUIET: Duration = Duration::from_millis(700);
/// The longest [`settle_chunks`] waits for the chunks to stop arriving.
const CHUNKS_MAX: Duration = Duration::from_secs(60);

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

// ---------------------------------------------------------------------------------------------
// Servers and logs
// ---------------------------------------------------------------------------------------------

/// A throwaway Paper with the flat reference settings at view distance 4, no mobs and no
/// spawn spread, and no entity left in the world.
fn start_paper() -> ThrowawayPaper {
    let empty = tempfile::tempdir().unwrap();
    // The delayed-teleport-echo case runs its gamemode and teleport commands as this
    // operator; listing it harms no other case (they join under other names).
    let extras = ThrowawayExtras::default().file("ops.json", operators_json(&["DelayedEcho"], 4));
    let paper = ThrowawayPaper::start_with(
        &empty.path().join("new"),
        &PaperProps::flat(VIEW_DISTANCE),
        &extras,
    )
    .unwrap();
    for rule in [
        "gamerule spawn_mobs false",
        "gamerule spawn_monsters false",
        "gamerule mob_drops false",
        "gamerule respawn_radius 0",
    ] {
        paper.rcon(rule).unwrap();
    }
    paper.rcon("kill @e[type=!minecraft:player]").unwrap();
    // Killed mobs are removed after their 20-tick death animation.
    std::thread::sleep(Duration::from_secs(2));
    paper.rcon("kill @e[type=!minecraft:player]").unwrap();
    paper
}

fn plank_settings() -> ServerSettings {
    ServerSettings {
        view_distance: VIEW_DISTANCE,
        simulation_distance: VIEW_DISTANCE,
        ..reference_settings()
    }
}

/// Runs `script` against Paper (returning its result and `latest.log` of the run) and against
/// an in-process Plank (returning its result and every INFO-or-above message it logged).
fn on_both<F, T>(script: impl Fn(SocketAddr) -> F) -> ((T, String), (T, String))
where
    F: std::future::Future<Output = Result<T>>,
{
    let paper = start_paper();
    let paper_out = runtime()
        .block_on(script(paper.addr()))
        .context("on Paper")
        .unwrap();
    // Paper writes its log asynchronously.
    std::thread::sleep(Duration::from_secs(1));
    let paper_log = paper.log().unwrap();
    drop(paper);

    let (plank_out, plank_log) = capture_logs(|| {
        let world = TempWorld::empty().unwrap();
        std::fs::write(
            world.server_dir().join("ops.json"),
            operators_json(&["DelayedEcho"], 4),
        )
        .unwrap();
        let config = reference_world(world.path());
        let plank = start_plank_in(world, plank_settings(), config, None).unwrap();
        let out = runtime().block_on(script(plank.local_addr()));
        plank.shutdown();
        out
    });
    (
        (paper_out, paper_log),
        (plank_out.context("on Plank").unwrap(), plank_log),
    )
}

/// [`on_both`] with each server's RCON console handed to the script (Plank runs with its
/// remote console enabled).
fn on_both_rcon<F, T>(script: impl Fn(SocketAddr, Rcon) -> F) -> ((T, String), (T, String))
where
    F: std::future::Future<Output = Result<T>>,
{
    let paper = start_paper();
    let paper_rcon = paper
        .rcon_target()
        .wait_ready(Duration::from_secs(60))
        .unwrap();
    let paper_out = runtime()
        .block_on(script(paper.addr(), paper_rcon))
        .context("on Paper")
        .unwrap();
    // Paper writes its log asynchronously.
    std::thread::sleep(Duration::from_secs(1));
    let paper_log = paper.log().unwrap();
    drop(paper);

    let (plank_out, plank_log) = capture_logs(|| {
        let world = TempWorld::empty().unwrap();
        let config = reference_world(world.path());
        let mut launch = launch_config(&world, plank_settings(), config, None).unwrap();
        launch.rcon = Some(RconSettings {
            bind: SocketAddr::from(([127, 0, 0, 1], 0)),
            password: THROWAWAY_RCON_PASSWORD.to_owned(),
        });
        let plank = start_plank_launch(world, launch).unwrap();
        let target = RconTarget::new(plank.rcon_addr().unwrap(), THROWAWAY_RCON_PASSWORD);
        let rcon = target.wait_ready(Duration::from_secs(60)).unwrap();
        let out = runtime().block_on(script(plank.local_addr(), rcon));
        plank.shutdown();
        out
    });
    (
        (paper_out, paper_log),
        (plank_out.context("on Plank").unwrap(), plank_log),
    )
}

/// Log output shared between the capturing subscriber and the test.
#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Logs {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for Logs {
    type Writer = Self;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// Runs `f` with a subscriber capturing the bare messages of INFO and above on this thread
/// (and on the threads the server propagates it to).
fn capture_logs<T>(f: impl FnOnce() -> T) -> (T, String) {
    let logs = Logs::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(logs.clone())
        .with_ansi(false)
        .without_time()
        .with_level(false)
        .with_target(false)
        .with_max_level(tracing::Level::INFO)
        .finish();
    let out = tracing::subscriber::with_default(subscriber, f);
    let text = String::from_utf8_lossy(&logs.0.lock().unwrap_or_else(PoisonError::into_inner))
        .into_owned();
    (out, text)
}

/// The messages of Paper's `latest.log` (`[HH:MM:SS LEVEL]: message`).
fn paper_messages(log: &str) -> Vec<String> {
    log.lines()
        .filter_map(|line| line.split_once("]: ").map(|(_, m)| m.trim_end().to_owned()))
        .collect()
}

/// The messages Plank logged.
fn plank_messages(log: &str) -> Vec<String> {
    log.lines().map(|line| line.trim().to_owned()).collect()
}

/// The join, spawn, quit and chat lines of D8, in order, with the address and entity id of the
/// spawn line removed.
fn social_lines(messages: &[String]) -> Vec<String> {
    messages
        .iter()
        .filter_map(|m| {
            if let (Some(open), Some(at)) = (m.find('['), m.find("] logged in with entity id ")) {
                let place = m[at..].find(" at (").map(|i| &m[at + i..])?;
                return Some(format!("{} logged in{place}", &m[..open]));
            }
            let keep = m.ends_with(" joined the game")
                || m.ends_with(" left the game")
                || m.contains(" lost connection: ")
                || m.starts_with("[Not Secure] ")
                || m.contains(" moved too quickly! ");
            keep.then(|| m.clone())
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Sessions
// ---------------------------------------------------------------------------------------------

/// Joins as `name` and reads until the teleport is confirmed and the chunks stopped arriving.
async fn join_settled(addr: SocketAddr, name: &str) -> Result<Session> {
    let mut session = Session::join(addr, name).await?;
    session.wait_ready().await?;
    settle_chunks(&mut session).await?;
    Ok(session)
}

async fn settle_chunks(session: &mut Session) -> Result<()> {
    let deadline = std::time::Instant::now() + CHUNKS_MAX;
    loop {
        let seen = session.trace().chunks;
        session.pump_for(CHUNKS_QUIET).await?;
        if seen > 0 && session.trace().chunks == seen {
            return Ok(());
        }
        if std::time::Instant::now() >= deadline {
            anyhow::bail!(
                "settle_chunks: {} chunks, still arriving after {CHUNKS_MAX:?}",
                session.trace().chunks
            );
        }
    }
}

/// Reads both sessions alternately, `slice` at a time, for about `total`.
async fn pump_both(
    a: &mut Session,
    b: &mut Session,
    total: Duration,
    slice: Duration,
) -> Result<()> {
    let mut elapsed = Duration::ZERO;
    while elapsed < total {
        a.pump_for(slice).await?;
        b.pump_for(slice).await?;
        elapsed += slice * 2;
    }
    Ok(())
}

/// Alpha settled, then Bravo settled, then both read for 2 s.
async fn two_players(addr: SocketAddr) -> Result<(Session, Session)> {
    let mut alpha = join_settled(addr, "Alpha").await?;
    alpha.pump_for(Duration::from_secs(1)).await?;
    let mut bravo = Session::join(addr, "Bravo").await?;
    bravo.wait_ready().await?;
    settle_chunks(&mut bravo).await?;
    pump_both(
        &mut alpha,
        &mut bravo,
        Duration::from_secs(2),
        Duration::from_millis(100),
    )
    .await?;
    Ok((alpha, bravo))
}

fn play(trace: &JoinTrace) -> Vec<&Captured> {
    trace.in_state(State::Play).collect()
}

fn login(trace: &JoinTrace) -> Result<Login> {
    decode(trace.first(State::Play, cb::LOGIN).context("no login")?)
}

fn spawn_of(trace: &JoinTrace) -> Result<[f64; 3]> {
    let p: PlayerPosition = decode(
        trace
            .first(State::Play, cb::PLAYER_POSITION)
            .context("no teleport")?,
    )?;
    Ok([p.x, p.y, p.z])
}

/// Entity ids of the players, by name.
#[derive(Debug, Default, Clone)]
struct Names(HashMap<i32, &'static str>);

impl Names {
    fn of(sessions: &[(&'static str, &Session)]) -> Result<Self> {
        let mut names = HashMap::new();
        for (name, session) in sessions {
            names.insert(login(session.trace())?.entity_id, *name);
        }
        Ok(Self(names))
    }

    fn name(&self, id: i32) -> Option<&'static str> {
        self.0.get(&id).copied()
    }

    fn id(&self, name: &str) -> Option<i32> {
        self.0.iter().find(|(_, n)| **n == name).map(|(id, _)| *id)
    }
}

// ---------------------------------------------------------------------------------------------
// Normalised packets
// ---------------------------------------------------------------------------------------------

/// A waypoint position relative to the viewer's spawn block (or chunk).
#[derive(Debug, Clone, Copy, PartialEq)]
enum RelativeWaypoint {
    Empty,
    Block([i32; 3]),
    Chunk([i32; 2]),
    Azimuth(f32),
}

/// The chat, tab list, pairing and waypoint packets (D12, D13, D16), normalised.
#[derive(Debug, Clone, PartialEq)]
enum Social {
    SystemChat {
        content: Tag,
        overlay: bool,
    },
    InfoUpdate(PlayerInfoUpdate),
    InfoRemove(Vec<Uuid>),
    Bundle,
    AddEntity {
        who: String,
        entity_type: i32,
        offset: [f64; 3],
        velocity: LpVec3,
        pitch: i8,
        yaw: i8,
        head_yaw: i8,
        data: i32,
    },
    RemoveEntities(Vec<String>),
    Waypoint {
        operation: WaypointOperation,
        id: WaypointId,
        icon: WaypointIcon,
        data: RelativeWaypoint,
    },
}

#[allow(clippy::cast_possible_truncation, reason = "block coordinates")]
fn block_of(spawn: [f64; 3]) -> [i32; 3] {
    spawn.map(|v| v.floor() as i32)
}

/// The social packets of `packets` seen by a viewer whose spawn is `spawn`. Only player
/// entities count: `add_entity` of a player (and the bundle around it) and the players' ids in
/// `remove_entities`.
fn social(packets: &[&Captured], names: &Names, spawn: [f64; 3]) -> Result<Vec<Social>> {
    let players = [offline_uuid("Alpha"), offline_uuid("Bravo")];
    let name_of = |id: i32| {
        names
            .name(id)
            .map_or_else(|| format!("?{id}"), str::to_owned)
    };
    let block = block_of(spawn);
    let mut out = Vec::new();
    let mut in_bundle = false;
    let mut keep_bundle = false;
    for (i, packet) in packets.iter().enumerate() {
        match packet.id {
            cb::SYSTEM_CHAT => {
                let (tag, used) = plank_nbt::from_network_bytes(&packet.body)?;
                out.push(Social::SystemChat {
                    content: tag.context("empty system chat")?,
                    overlay: packet.body.get(used).copied() == Some(1),
                });
            }
            cb::PLAYER_INFO_UPDATE => {
                let mut update: PlayerInfoUpdate = decode(packet)?;
                if update.actions == 0x10 {
                    continue;
                }
                for entry in &mut update.entries {
                    entry.latency = 0;
                }
                out.push(Social::InfoUpdate(update));
            }
            cb::PLAYER_INFO_REMOVE => {
                let remove: PlayerInfoRemove = decode(packet)?;
                out.push(Social::InfoRemove(remove.profile_ids));
            }
            cb::BUNDLE_DELIMITER => {
                if in_bundle {
                    in_bundle = false;
                    if keep_bundle {
                        out.push(Social::Bundle);
                    }
                } else {
                    in_bundle = true;
                    keep_bundle = packets.get(i + 1).is_some_and(|next| {
                        next.id == cb::ADD_ENTITY
                            && decode::<AddEntity>(next).is_ok_and(|a| players.contains(&a.uuid))
                    });
                    if keep_bundle {
                        out.push(Social::Bundle);
                    }
                }
            }
            cb::ADD_ENTITY => {
                let add: AddEntity = decode(packet)?;
                if players.contains(&add.uuid) {
                    out.push(Social::AddEntity {
                        who: name_of(add.entity_id.0),
                        entity_type: add.entity_type.0,
                        offset: [add.x - spawn[0], add.y - spawn[1], add.z - spawn[2]],
                        velocity: add.velocity,
                        pitch: add.pitch,
                        yaw: add.yaw,
                        head_yaw: add.head_yaw,
                        data: add.data.0,
                    });
                }
            }
            cb::REMOVE_ENTITIES => {
                let remove: RemoveEntities = decode(packet)?;
                let gone: Vec<String> = remove
                    .entity_ids
                    .iter()
                    .filter_map(|id| names.name(id.0).map(str::to_owned))
                    .collect();
                if !gone.is_empty() {
                    out.push(Social::RemoveEntities(gone));
                }
            }
            cb::WAYPOINT => {
                let waypoint: Waypoint = decode(packet)?;
                let data = match waypoint.waypoint.data {
                    WaypointData::Empty => RelativeWaypoint::Empty,
                    WaypointData::Vec3i { x, y, z } => {
                        RelativeWaypoint::Block([x - block[0], y - block[1], z - block[2]])
                    }
                    WaypointData::Chunk { x, z } => {
                        RelativeWaypoint::Chunk([x - (block[0] >> 4), z - (block[2] >> 4)])
                    }
                    WaypointData::Azimuth(angle) => RelativeWaypoint::Azimuth(angle),
                };
                out.push(Social::Waypoint {
                    operation: waypoint.operation,
                    id: waypoint.waypoint.id,
                    icon: waypoint.waypoint.icon,
                    data,
                });
            }
            _ => {}
        }
    }
    Ok(out)
}

/// Compares two sequences, appending a readable report to `out` when they differ.
fn compare_seq<T: PartialEq + Debug>(what: &str, paper: &[T], plank: &[T], out: &mut Vec<String>) {
    if paper == plank {
        return;
    }
    let mut report = format!("{what} differ:\n");
    for i in 0..paper.len().max(plank.len()) {
        let a = paper.get(i);
        let b = plank.get(i);
        let mark = if a == b { "  " } else { "!=" };
        let _ = write!(
            report,
            "  {mark} #{i}\n     paper: {a:?}\n     plank: {b:?}\n"
        );
    }
    out.push(report);
}

fn assert_no_differences(differences: &[String]) {
    assert!(
        differences.is_empty(),
        "Plank differs from Paper:\n{}",
        differences.join("\n")
    );
}

// ---------------------------------------------------------------------------------------------
// 1. Join and quit
// ---------------------------------------------------------------------------------------------

struct JoinQuit {
    alpha_join: Vec<Social>,
    bravo_join: Vec<Social>,
    alpha_quit: Vec<Social>,
}

async fn join_and_quit(addr: SocketAddr) -> Result<JoinQuit> {
    let (mut alpha, bravo) = two_players(addr).await?;
    let names = Names::of(&[("Alpha", &alpha), ("Bravo", &bravo)])?;
    let alpha_spawn = spawn_of(alpha.trace())?;
    let bravo_spawn = spawn_of(bravo.trace())?;
    let alpha_join = social(&play(alpha.trace()), &names, alpha_spawn)?;
    let bravo_join = social(&play(bravo.trace()), &names, bravo_spawn)?;

    let mark = play(alpha.trace()).len();
    bravo.disconnect().await?;
    alpha.pump_for(Duration::from_secs(2)).await?;
    let alpha_quit = social(&play(alpha.trace())[mark..], &names, alpha_spawn)?;
    alpha.disconnect().await?;
    Ok(JoinQuit {
        alpha_join,
        bravo_join,
        alpha_quit,
    })
}

#[test]
fn join_and_quit_sequences_match_paper() {
    let ((paper, paper_log), (plank, plank_log)) = on_both(join_and_quit);
    println!("Paper, Alpha: {:#?}", paper.alpha_join);
    println!("Paper, Bravo: {:#?}", paper.bravo_join);
    println!("Paper, Alpha after Bravo quit: {:#?}", paper.alpha_quit);
    // The comparison is only worth something if Paper's sequences hold what D12 and D13 name.
    let spawned = |seq: &[Social], who: &str| {
        seq.iter()
            .any(|s| matches!(s, Social::AddEntity { who: w, .. } if w == who))
    };
    let count = |seq: &[Social], f: fn(&Social) -> bool| seq.iter().filter(|s| f(s)).count();
    assert!(
        spawned(&paper.alpha_join, "Bravo"),
        "Paper: Alpha never saw Bravo"
    );
    assert!(
        spawned(&paper.bravo_join, "Alpha"),
        "Paper: Bravo never saw Alpha"
    );
    assert_eq!(
        count(&paper.alpha_join, |s| matches!(
            s,
            Social::SystemChat { .. }
        )),
        2
    );
    assert!(count(&paper.bravo_join, |s| matches!(s, Social::Waypoint { .. })) > 0);
    assert_eq!(
        count(&paper.alpha_quit, |s| matches!(
            s,
            Social::RemoveEntities(_) | Social::InfoRemove(_) | Social::SystemChat { .. }
        )),
        3
    );
    let mut differences = Vec::new();
    compare_seq(
        "Alpha's join sequence",
        &paper.alpha_join,
        &plank.alpha_join,
        &mut differences,
    );
    compare_seq(
        "Bravo's join sequence",
        &paper.bravo_join,
        &plank.bravo_join,
        &mut differences,
    );
    compare_seq(
        "Alpha's quit sequence",
        &paper.alpha_quit,
        &plank.alpha_quit,
        &mut differences,
    );
    compare_seq(
        "join and quit log lines",
        &social_lines(&paper_messages(&paper_log)),
        &social_lines(&plank_messages(&plank_log)),
        &mut differences,
    );
    assert_no_differences(&differences);
}

// ---------------------------------------------------------------------------------------------
// 2. Movement relay
// ---------------------------------------------------------------------------------------------

/// A movement packet about Bravo received by Alpha, positions relative to Bravo's spawn.
#[derive(Debug, Clone, PartialEq)]
enum Relay {
    Pos {
        delta: VecDelta,
        on_ground: bool,
    },
    PosRot {
        delta: VecDelta,
        yaw: i8,
        pitch: i8,
        on_ground: bool,
    },
    Sync {
        /// `(offset, tick offset)` per step; a linear path is one step with tick offset -1.
        path: Vec<([f64; 3], i32)>,
        yaw: f32,
        pitch: f32,
        on_ground: bool,
    },
}

fn moves(delta: &VecDelta) -> bool {
    match delta {
        VecDelta::Linear { xa, ya, za } => (*xa, *ya, *za) != (0, 0, 0),
        VecDelta::Stepped { steps, .. } => steps.iter().any(|s| (s.xa, s.ya, s.za) != (0, 0, 0)),
    }
}

/// The movement packets about entity `id` in `packets`. Zero deltas (the tracker's periodic
/// resend, whose timing is not part of the script) are left out.
fn relays(packets: &[&Captured], id: i32, spawn: [f64; 3]) -> Result<Vec<Relay>> {
    let mut out = Vec::new();
    for packet in packets {
        match packet.id {
            cb::MOVE_ENTITY_POS => {
                let m: MoveEntityPos = decode(packet)?;
                if m.entity_id.0 == id && moves(&m.delta) {
                    out.push(Relay::Pos {
                        delta: m.delta,
                        on_ground: m.on_ground,
                    });
                }
            }
            cb::MOVE_ENTITY_POS_ROT => {
                let m: MoveEntityPosRot = decode(packet)?;
                if m.entity_id.0 == id {
                    out.push(Relay::PosRot {
                        delta: m.delta,
                        yaw: m.yaw,
                        pitch: m.pitch,
                        on_ground: m.on_ground,
                    });
                }
            }
            cb::ENTITY_POSITION_SYNC => {
                let s: EntityPositionSync = decode(packet)?;
                if s.entity_id.0 == id {
                    let relative =
                        |p: plank_types::Vec3| [p.x - spawn[0], p.y - spawn[1], p.z - spawn[2]];
                    let path = match &s.position {
                        PositionPath::Linear(p) => vec![(relative(*p), -1)],
                        PositionPath::Stepped { steps, .. } => steps
                            .iter()
                            .map(|step| (relative(step.position), step.tick_offset.0))
                            .collect(),
                    };
                    out.push(Relay::Sync {
                        path,
                        yaw: s.yaw,
                        pitch: s.pitch,
                        on_ground: s.on_ground,
                    });
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

fn landed(trace: &JoinTrace, id: i32) -> bool {
    trace
        .in_state(State::Play)
        .filter(|p| p.id == cb::ENTITY_POSITION_SYNC)
        .filter_map(|p| decode::<EntityPositionSync>(p).ok())
        .any(|s| s.entity_id.0 == id && s.on_ground)
}

async fn movement_relay(addr: SocketAddr) -> Result<Vec<Relay>> {
    let (mut alpha, mut bravo) = two_players(addr).await?;
    let names = Names::of(&[("Alpha", &alpha), ("Bravo", &bravo)])?;
    let bravo_id = names.id("Bravo").context("Bravo's id")?;
    let spawn = spawn_of(bravo.trace())?;

    // Both stand at the world spawn, where Paper's entity pushing (`LivingEntity.pushEntities`,
    // not in Plank yet) moves them apart and syncs their velocity on odd ticks. Alpha steps 3
    // blocks away first, so the boxes no longer overlap.
    alpha.move_tick(spawn[0], spawn[1], spawn[2] - 3.0).await?;
    // Bravo reports standing on the ground at the spawn; Alpha sees it land.
    bravo.move_tick(spawn[0], spawn[1], spawn[2]).await?;
    for _ in 0..50 {
        if landed(alpha.trace(), bravo_id) {
            break;
        }
        pump_both(
            &mut alpha,
            &mut bravo,
            Duration::from_millis(200),
            Duration::from_millis(100),
        )
        .await?;
    }
    pump_both(
        &mut alpha,
        &mut bravo,
        Duration::from_secs(1),
        Duration::from_millis(100),
    )
    .await?;

    // Four client ticks of 0.3 blocks, about seven server ticks apart.
    let mark = play(alpha.trace()).len();
    for step in 1..=4 {
        let x = spawn[0] + 0.3 * f64::from(step);
        bravo.move_tick(x, spawn[1], spawn[2]).await?;
        pump_both(
            &mut alpha,
            &mut bravo,
            Duration::from_millis(360),
            Duration::from_millis(60),
        )
        .await?;
    }
    pump_both(
        &mut alpha,
        &mut bravo,
        Duration::from_secs(1),
        Duration::from_millis(100),
    )
    .await?;
    let out = relays(&play(alpha.trace())[mark..], bravo_id, spawn)?;
    bravo.disconnect().await?;
    alpha.disconnect().await?;
    Ok(out)
}

#[test]
fn movement_relay_matches_paper() {
    let ((paper, _), (plank, _)) = on_both(movement_relay);
    assert!(
        paper
            .iter()
            .filter(|r| matches!(r, Relay::Pos { .. }))
            .count()
            >= 4,
        "Paper relayed {paper:?}"
    );
    let mut differences = Vec::new();
    compare_seq(
        "Bravo's moves seen by Alpha",
        &paper,
        &plank,
        &mut differences,
    );
    assert_no_differences(&differences);
}

// ---------------------------------------------------------------------------------------------
// 3. Chat
// ---------------------------------------------------------------------------------------------

fn chat_body(text: &str) -> Vec<u8> {
    let mut body = Vec::new();
    Chat {
        message: BoundedString(text.to_owned()),
        timestamp: 1_700_000_000_000,
        salt: 0,
        signature: None,
        last_seen: LastSeenUpdate::default(),
    }
    .encode(&mut body)
    .unwrap();
    body
}

/// The `player_chat` packets of `trace`, timestamps zeroed and global indices from 0.
fn chats(trace: &JoinTrace) -> Result<Vec<PlayerChat>> {
    let mut out: Vec<PlayerChat> = trace
        .in_state(State::Play)
        .filter(|p| p.id == cb::PLAYER_CHAT)
        .map(decode)
        .collect::<Result<_>>()?;
    let first = out.first().map_or(0, |c| c.global_index.0);
    for chat in &mut out {
        chat.global_index.0 -= first;
        chat.body.timestamp = 0;
    }
    Ok(out)
}

struct ChatSeen {
    alpha: Vec<PlayerChat>,
    bravo: Vec<PlayerChat>,
}

async fn chat_hello(addr: SocketAddr) -> Result<ChatSeen> {
    let (mut alpha, mut bravo) = two_players(addr).await?;
    bravo.send_raw(sb::CHAT, &chat_body("hello")).await?;
    let has_chat = |t: &JoinTrace| t.first(State::Play, cb::PLAYER_CHAT).is_some();
    for _ in 0..50 {
        if has_chat(alpha.trace()) && has_chat(bravo.trace()) {
            break;
        }
        pump_both(
            &mut alpha,
            &mut bravo,
            Duration::from_millis(200),
            Duration::from_millis(100),
        )
        .await?;
    }
    pump_both(
        &mut alpha,
        &mut bravo,
        Duration::from_millis(500),
        Duration::from_millis(100),
    )
    .await?;
    let seen = ChatSeen {
        alpha: chats(alpha.trace())?,
        bravo: chats(bravo.trace())?,
    };
    bravo.disconnect().await?;
    alpha.disconnect().await?;
    Ok(seen)
}

#[test]
fn chat_matches_paper() {
    let ((paper, paper_log), (plank, plank_log)) = on_both(chat_hello);
    assert_eq!(paper.alpha.len(), 1, "{:?}", paper.alpha);
    let mut differences = Vec::new();
    compare_seq("Alpha's chat", &paper.alpha, &plank.alpha, &mut differences);
    compare_seq("Bravo's chat", &paper.bravo, &plank.bravo, &mut differences);
    let chat_lines = |messages: Vec<String>| -> Vec<String> {
        social_lines(&messages)
            .into_iter()
            .filter(|m| m.starts_with("[Not Secure] "))
            .collect()
    };
    let paper_lines = chat_lines(paper_messages(&paper_log));
    assert_eq!(paper_lines, ["[Not Secure] <Bravo> hello"]);
    compare_seq(
        "chat console lines",
        &paper_lines,
        &chat_lines(plank_messages(&plank_log)),
        &mut differences,
    );
    assert_no_differences(&differences);
}

// ---------------------------------------------------------------------------------------------
// 4. Movement checks
// ---------------------------------------------------------------------------------------------

#[derive(Debug, PartialEq)]
struct Checks {
    eleven: Vec<RelativeTeleport>,
    ten: Vec<RelativeTeleport>,
    nan: String,
    double: String,
    flying: String,
    delayed_echo: String,
}

/// One move up from the ground: no kick (`playerStandsOnSomething` is still true for a freshly
/// spawned player, so the move does not count as floating).
#[derive(Debug, PartialEq)]
struct SingleFloat(Option<String>);

async fn movement_checks(addr: SocketAddr) -> Result<Checks> {
    Ok(Checks {
        eleven: cases::eleven_blocks(addr).await.context("+11")?,
        ten: cases::ten_blocks(addr).await.context("+10")?,
        nan: cases::nan_kick(addr).await.context("NaN")?,
        double: cases::two_positions_kick(addr)
            .await
            .context("two positions")?,
        flying: cases::floating_kick(addr).await.context("floating")?.0,
        delayed_echo: cases::delayed_teleport_echo_kick(addr)
            .await
            .context("delayed teleport echo")?,
    })
}

async fn movement_checks_and_single_float(addr: SocketAddr) -> Result<(Checks, SingleFloat)> {
    let checks = movement_checks(addr).await?;
    let single = cases::single_float_kicked(addr)
        .await
        .context("single float")?;
    Ok((checks, SingleFloat(single)))
}

#[test]
fn movement_checks_match_paper() {
    let (((paper, paper_single), paper_log), ((plank, plank_single), plank_log)) =
        on_both(movement_checks_and_single_float);
    assert_eq!(paper_single, SingleFloat(None), "Paper");
    assert_eq!(plank_single, SingleFloat(None), "Plank");
    assert_eq!(paper.eleven, [RelativeTeleport::BACK_TO_SPAWN], "Paper");
    assert_eq!(paper.delayed_echo, cases::FLYING, "Paper");
    assert_eq!(plank.delayed_echo, cases::FLYING, "Plank");
    let mut differences = Vec::new();
    compare_seq(
        "movement check outcomes",
        &[&paper],
        &[&plank],
        &mut differences,
    );
    let warn_lines = |messages: Vec<String>| -> Vec<String> {
        messages
            .into_iter()
            .filter(|m| m.contains(" moved too quickly! "))
            .collect()
    };
    let paper_lines = warn_lines(paper_messages(&paper_log));
    assert_eq!(paper_lines.len(), 1, "{paper_lines:?}");
    compare_seq(
        "moved too quickly lines",
        &paper_lines,
        &warn_lines(plank_messages(&plank_log)),
        &mut differences,
    );
    assert_no_differences(&differences);
}

// ---------------------------------------------------------------------------------------------
// Late joiner pairing (tracking review 1 and 2)
// ---------------------------------------------------------------------------------------------

/// A throwaway Paper like [`start_paper`], with Alpha seeded as an operator so the script
/// can send commands from his client.
fn start_paper_ops() -> ThrowawayPaper {
    let empty = tempfile::tempdir().unwrap();
    let extras =
        ThrowawayExtras::default().file("ops.json", operators_json(&["Alpha"], 4).as_bytes());
    let paper = ThrowawayPaper::start_with(
        &empty.path().join("new"),
        &PaperProps::flat(VIEW_DISTANCE),
        &extras,
    )
    .unwrap();
    for rule in [
        "gamerule spawn_mobs false",
        "gamerule spawn_monsters false",
        "gamerule mob_drops false",
        "gamerule respawn_radius 0",
    ] {
        paper.rcon(rule).unwrap();
    }
    paper.rcon("kill @e[type=!minecraft:player]").unwrap();
    std::thread::sleep(Duration::from_secs(2));
    paper.rcon("kill @e[type=!minecraft:player]").unwrap();
    paper
}

/// [`on_both`] with Alpha seeded as an operator on both servers.
fn on_both_ops<F, T>(script: impl Fn(SocketAddr) -> F) -> (T, T)
where
    F: std::future::Future<Output = Result<T>>,
{
    let paper = start_paper_ops();
    let paper_out = runtime()
        .block_on(script(paper.addr()))
        .context("on Paper")
        .unwrap();
    drop(paper);
    let plank_out = capture_logs(|| {
        let world = TempWorld::empty().unwrap();
        std::fs::write(
            world.server_dir().join("ops.json"),
            operators_json(&["Alpha"], 4),
        )
        .unwrap();
        let config = reference_world(world.path());
        let plank = start_plank_in(world, plank_settings(), config, None).unwrap();
        let out = runtime().block_on(script(plank.local_addr()));
        plank.shutdown();
        out
    })
    .0
    .context("on Plank")
    .unwrap();
    (paper_out, plank_out)
}

/// The UUIDs the pairing scenes give their own boat and cow: the scenes look their
/// entities up by UUID only, never by type, so no other entity of the world can stand in.
const SCENE_BOAT: Uuid = Uuid::from_u128(0x1a7e_0000_0000_4000_8000_0000_0000_b0a7);
const SCENE_COW: Uuid = Uuid::from_u128(0x1a7e_0000_0000_4000_8000_0000_0000_0c03);

/// A UUID as the int array of entity data.
fn uuid_ints(uuid: Uuid) -> String {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap,
        reason = "the four big-endian quarters of a UUID as signed ints"
    )]
    let quarter = |shift: u32| ((uuid.as_u128() >> shift) as u32) as i32;
    format!(
        "[I;{},{},{},{}]",
        quarter(96),
        quarter(64),
        quarter(32),
        quarter(0)
    )
}

/// Turns natural spawning off and removes what is there, by commands of an operator, so
/// that both servers build a pairing scene in the same conditions.
async fn quiet_world(operator: &mut Session) -> Result<()> {
    for command in [
        "gamerule spawn_mobs false",
        "gamerule spawn_monsters false",
        "gamerule mob_drops false",
        "kill @e[type=!minecraft:player]",
    ] {
        operator.run_command(command).await?;
    }
    // Killed mobs are removed after their 20-tick death animation, and a slime splits then.
    for _ in 0..2 {
        operator.pump_for(Duration::from_secs(2)).await?;
        operator
            .run_command("kill @e[type=!minecraft:player]")
            .await?;
    }
    Ok(())
}

/// What the late joiner was told about the leash and the boat ride, in role terms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LateFacts {
    /// `set_entity_link` of the cow to Alpha reached Bravo.
    leash: bool,
    /// The boat's pairing bundle named Alpha as its passenger.
    boat_pairing: bool,
    /// Alpha's own pairing bundle named the boat as his vehicle.
    player_pairing: bool,
}

/// Alpha leashes a cow to himself and rides a boat; Bravo joins afterwards and must still
/// see the lead and the rider seated (pairing bundles carry both links).
async fn late_joiner_pairing(addr: SocketAddr) -> Result<LateFacts> {
    let mut alpha = Session::join_op(addr, "Alpha", 4).await?;
    settle_chunks(&mut alpha).await?;
    let spawn = spawn_of(alpha.trace())?;
    alpha.run_command("gamemode creative Alpha").await?;
    quiet_world(&mut alpha).await?;
    alpha
        .run_command(&format!(
            "summon minecraft:oak_boat {} {} {} {{UUID:{}}}",
            spawn[0] + 2.5,
            spawn[1],
            spawn[2],
            uuid_ints(SCENE_BOAT)
        ))
        .await?;
    alpha
        .run_command("ride Alpha mount @e[type=minecraft:oak_boat,limit=1,sort=nearest]")
        .await?;
    alpha
        .run_command(&format!(
            "summon minecraft:cow {} {} {} {{PersistenceRequired:1b,Silent:1b,NoAI:1b,UUID:{},leash:{{UUID:{}}}}}",
            spawn[0] - 2.5,
            spawn[1],
            spawn[2],
            uuid_ints(SCENE_COW),
            uuid_ints(offline_uuid("Alpha"))
        ))
        .await?;
    alpha.pump_for(Duration::from_secs(2)).await?;
    let mut bravo = join_settled(addr, "Bravo").await?;
    pump_both(
        &mut alpha,
        &mut bravo,
        Duration::from_secs(2),
        Duration::from_millis(100),
    )
    .await?;
    let facts = late_facts(bravo.trace())?;
    alpha.disconnect().await?;
    Ok(facts)
}

fn late_facts(trace: &JoinTrace) -> Result<LateFacts> {
    let packets = play(trace);
    let find_add = |uuid: Uuid| -> Result<Option<i32>> {
        for packet in &packets {
            if packet.id == cb::ADD_ENTITY {
                let add: AddEntity = decode(packet)?;
                if add.uuid == uuid {
                    return Ok(Some(add.entity_id.0));
                }
            }
        }
        Ok(None)
    };
    let alpha_id = find_add(offline_uuid("Alpha"))?.context("no Alpha")?;
    let boat_id = find_add(SCENE_BOAT)?.context("no boat")?;
    let cow_id = find_add(SCENE_COW)?.context("no cow")?;
    let leash = packets.iter().any(|packet| {
        packet.id == cb::SET_ENTITY_LINK
            && decode::<SetEntityLink>(packet)
                .is_ok_and(|link| link.source == cow_id && link.dest == alpha_id)
    });
    // The bundles Bravo received, as packet lists between delimiter pairs.
    let mut bundles: Vec<Vec<&Captured>> = Vec::new();
    let mut current: Option<Vec<&Captured>> = None;
    for packet in &packets {
        if packet.id == cb::BUNDLE_DELIMITER {
            match current.take() {
                Some(bundle) => bundles.push(bundle),
                None => current = Some(Vec::new()),
            }
        } else if let Some(bundle) = &mut current {
            bundle.push(packet);
        }
    }
    let bundle_link = |bundle: &[&Captured], paired: i32| -> bool {
        let has_add = bundle.iter().any(|packet| {
            packet.id == cb::ADD_ENTITY
                && decode::<AddEntity>(packet).is_ok_and(|a| a.entity_id.0 == paired)
        });
        let has_link = bundle.iter().any(|packet| {
            packet.id == cb::SET_PASSENGERS
                && decode::<SetPassengers>(packet).is_ok_and(|sp| {
                    sp.vehicle.0 == boat_id && sp.passengers.iter().map(|v| v.0).eq([alpha_id])
                })
        });
        has_add && has_link
    };
    Ok(LateFacts {
        leash,
        boat_pairing: bundles.iter().any(|b| bundle_link(b, boat_id)),
        player_pairing: bundles.iter().any(|b| bundle_link(b, alpha_id)),
    })
}

#[test]
fn late_joiner_pairing_matches_paper() {
    let (paper, plank) = on_both_ops(late_joiner_pairing);
    for (name, facts) in [("Paper", &paper), ("Plank", &plank)] {
        assert!(
            facts.leash && facts.boat_pairing && facts.player_pairing,
            "{name}: the late joiner missed a pairing link: {facts:?}"
        );
    }
    assert_eq!(paper, plank, "Paper and Plank pairing facts differ");
}

/// What the late third viewer was told about the two boat riders, in role terms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TwoRiderFacts {
    /// The boat's pairing bundle named both riders.
    boat_pairing: bool,
    /// Alpha's pairing bundle named the boat with both passengers.
    alpha_pairing: bool,
    /// Bravo's pairing bundle named the boat with both passengers.
    bravo_pairing: bool,
}

/// Alpha and Bravo ride one boat; Charlie joins afterwards and must still see both
/// riders seated: every pairing bundle that names the boat carries the vehicle's full
/// passenger list (`sendPairingData` builds the packet from the vehicle).
async fn two_riders_pairing(addr: SocketAddr) -> Result<TwoRiderFacts> {
    let mut alpha = Session::join_op(addr, "Alpha", 4).await?;
    settle_chunks(&mut alpha).await?;
    let spawn = spawn_of(alpha.trace())?;
    alpha.run_command("gamemode creative Alpha").await?;
    quiet_world(&mut alpha).await?;
    alpha
        .run_command(&format!(
            "summon minecraft:oak_boat {} {} {} {{UUID:{}}}",
            spawn[0] + 2.5,
            spawn[1],
            spawn[2],
            uuid_ints(SCENE_BOAT)
        ))
        .await?;
    let mut bravo = join_settled(addr, "Bravo").await?;
    alpha
        .run_command("ride Alpha mount @e[type=minecraft:oak_boat,limit=1,sort=nearest]")
        .await?;
    alpha
        .run_command("ride Bravo mount @e[type=minecraft:oak_boat,limit=1,sort=nearest]")
        .await?;
    pump_both(
        &mut alpha,
        &mut bravo,
        Duration::from_secs(2),
        Duration::from_millis(100),
    )
    .await?;
    let mut charlie = join_settled(addr, "Charlie").await?;
    pump_both(
        &mut alpha,
        &mut charlie,
        Duration::from_secs(2),
        Duration::from_millis(100),
    )
    .await?;
    pump_both(
        &mut bravo,
        &mut charlie,
        Duration::from_secs(2),
        Duration::from_millis(100),
    )
    .await?;
    let facts = two_rider_facts(charlie.trace())?;
    alpha.disconnect().await?;
    Ok(facts)
}

fn two_rider_facts(trace: &JoinTrace) -> Result<TwoRiderFacts> {
    let packets = play(trace);
    let by_uuid = |uuid: Uuid| -> Result<Option<i32>> {
        for packet in &packets {
            if packet.id == cb::ADD_ENTITY {
                let add: AddEntity = decode(packet)?;
                if add.uuid == uuid {
                    return Ok(Some(add.entity_id.0));
                }
            }
        }
        Ok(None)
    };
    let alpha_id = by_uuid(offline_uuid("Alpha"))
        .context("no Alpha")?
        .context("no Alpha")?;
    let bravo_id = by_uuid(offline_uuid("Bravo"))
        .context("no Bravo")?
        .context("no Bravo")?;
    let boat_id = by_uuid(SCENE_BOAT).context("no boat")?.context("no boat")?;
    // The bundles Charlie received, as packet lists between delimiter pairs.
    let mut bundles: Vec<Vec<&Captured>> = Vec::new();
    let mut current: Option<Vec<&Captured>> = None;
    for packet in &packets {
        if packet.id == cb::BUNDLE_DELIMITER {
            match current.take() {
                Some(bundle) => bundles.push(bundle),
                None => current = Some(Vec::new()),
            }
        } else if let Some(bundle) = &mut current {
            bundle.push(packet);
        }
    }
    let full_link = |bundle: &[&Captured], paired: i32| -> bool {
        let has_add = bundle.iter().any(|packet| {
            packet.id == cb::ADD_ENTITY
                && decode::<AddEntity>(packet).is_ok_and(|a| a.entity_id.0 == paired)
        });
        let has_link = bundle.iter().any(|packet| {
            packet.id == cb::SET_PASSENGERS
                && decode::<SetPassengers>(packet).is_ok_and(|sp| {
                    sp.vehicle.0 == boat_id
                        && sp.passengers.iter().map(|v| v.0).eq([alpha_id, bravo_id])
                })
        });
        has_add && has_link
    };
    Ok(TwoRiderFacts {
        boat_pairing: bundles.iter().any(|b| full_link(b, boat_id)),
        alpha_pairing: bundles.iter().any(|b| full_link(b, alpha_id)),
        bravo_pairing: bundles.iter().any(|b| full_link(b, bravo_id)),
    })
}

#[test]
fn two_riders_pairing_matches_paper() {
    let (paper, plank) = on_both_ops(two_riders_pairing);
    for (name, facts) in [("Paper", &paper), ("Plank", &plank)] {
        assert!(
            facts.boat_pairing && facts.alpha_pairing && facts.bravo_pairing,
            "{name}: a pairing bundle did not name both riders: {facts:?}"
        );
    }
    assert_eq!(paper, plank, "Paper and Plank pairing facts differ");
}

// 5. Game rules the movement and waypoint code read
// ---------------------------------------------------------------------------------------------

/// With `player_movement_check` off, +11 blocks in one tick is accepted; on again, it is
/// corrected back to the spawn, as on Paper.
async fn movement_check_rule(
    addr: SocketAddr,
    mut rcon: Rcon,
) -> Result<(Vec<RelativeTeleport>, Vec<RelativeTeleport>)> {
    rcon.command("gamerule player_movement_check false")?;
    let off = cases::eleven_blocks_unchecked(addr).await?;
    rcon.command("gamerule player_movement_check true")?;
    let on = cases::eleven_blocks(addr).await?;
    Ok((off, on))
}

#[test]
fn movement_check_rule_matches_paper() {
    let ((paper, _), (plank, _)) = on_both_rcon(movement_check_rule);
    assert!(paper.0.is_empty(), "Paper: {:?}", paper.0);
    assert_eq!(plank.0, paper.0, "checks off: no correction");
    assert_eq!(paper.1, [RelativeTeleport::BACK_TO_SPAWN], "Paper");
    assert_eq!(plank.1, paper.1, "checks on: the same correction");
}

/// The waypoint packets Alpha and Bravo receive after `locator_bar` is turned off and Bravo
/// moves: none, as on Paper (turning it off drops the links).
async fn locator_bar_rule(addr: SocketAddr, mut rcon: Rcon) -> Result<(Vec<Social>, Vec<Social>)> {
    let (mut alpha, mut bravo) = two_players(addr).await?;
    let names = Names::of(&[("Alpha", &alpha), ("Bravo", &bravo)])?;
    let alpha_spawn = spawn_of(alpha.trace())?;
    let bravo_spawn = spawn_of(bravo.trace())?;
    rcon.command("gamerule locator_bar false")?;
    pump_both(
        &mut alpha,
        &mut bravo,
        Duration::from_secs(1),
        Duration::from_millis(100),
    )
    .await?;
    let mark_alpha = play(alpha.trace()).len();
    let mark_bravo = play(bravo.trace()).len();
    // Bravo moves: with the bar off no waypoint follows.
    bravo
        .send(&MovePlayerPos {
            x: bravo_spawn[0] + 2.0,
            y: bravo_spawn[1],
            z: bravo_spawn[2],
            flags: move_flags::ON_GROUND,
        })
        .await?;
    bravo.send(&ClientTickEnd).await?;
    pump_both(
        &mut alpha,
        &mut bravo,
        Duration::from_secs(1),
        Duration::from_millis(100),
    )
    .await?;
    let waypoints = |packets: Vec<Social>| -> Vec<Social> {
        packets
            .into_iter()
            .filter(|packet| matches!(packet, Social::Waypoint { .. }))
            .collect()
    };
    Ok((
        waypoints(social(
            &play(alpha.trace())[mark_alpha..],
            &names,
            alpha_spawn,
        )?),
        waypoints(social(
            &play(bravo.trace())[mark_bravo..],
            &names,
            bravo_spawn,
        )?),
    ))
}

#[test]
fn locator_bar_rule_matches_paper() {
    let ((paper, _), (plank, _)) = on_both_rcon(locator_bar_rule);
    assert!(paper.0.is_empty() && paper.1.is_empty(), "Paper: {paper:?}");
    assert_eq!(plank.0, paper.0, "Alpha's waypoints with the bar off");
    assert_eq!(plank.1, paper.1, "Bravo's waypoints with the bar off");
}
