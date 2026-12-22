//! `worldlab edits`: the light edits script (M8, design §3 W5-S, LT §6.5 item 4).
//!
//! The same list of `/setblock` and `/fill` commands ([`edit_commands`]: light sources next
//! to chunk borders, a roof placed over a light and removed again, a bottom slab and a stair
//! next to light, a pit carved under the sky, a water pool, a wall along a chunk border) is
//! sent over RCON to a throwaway Paper and to Plank started in-process, one command at a
//! time, both on the classic flat world with the same view distance V. Light is then compared
//! three ways:
//!
//! * **disk**: `save-all flush` on both, then the square of radius `compare_radius` around
//!   the edited chunk E is read from both Anvil worlds. Plank runs with `[light]
//!   write-trusted` unless told otherwise; without it its light reads as unknown
//!   ([`crate::known::WRITE_TRUSTED_DEFAULT`]).
//! * **rejoin** (`net` in the report): a fresh client joins after the edits and the chunk
//!   packets of the same square are compared. Both servers still hold the chunks in memory,
//!   so like is compared with like (no `Init`-zero vs `Uninit` normalisation is needed).
//! * **border**: a client standing in chunk (0, 0) holds E = (V + 1, 0) as a border chunk
//!   (one of E's neighbours is not sent to it), so both servers send it `light_update`s
//!   (spike S6) while a second client standing in E (for which E is interior) keeps the area
//!   loaded and lit. The border client's whole trace is folded ([`crate::net::fold_trace`])
//!   and the square of radius 1 around E is compared by content
//!   ([`crate::known::LIGHT_BY_CONTENT`]). The stream itself is checked too: E must be a
//!   border chunk on both servers, the chunks that received `light_update`s during the edits
//!   must be the same, the interior client must receive none (or the same on both), and per
//!   edit the order of the first `light_update` and the first block update must be equal or
//!   as [`LIGHT_TIMING`] pins it (Plank one tick after the block update, D35). Failed checks
//!   are errors of the run.
//!
//! Players are positioned with RCON `tp` on both servers; game rules stop mob spawning and
//! random ticks first, so nothing but the edits changes blocks. Each edit gets
//! [`STEP_WAIT`] before the next command (Paper lights on worker threads).
//!
//! **Owner: M8 W5-S.**

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use plank_app::ServerSettings;
use plank_config::{LightConfig, PlankConfig};
use plank_net::RconSettings;
use plank_protocol::types::VarInt;
use plank_protocol::{Decode, State, ids_26_3 as ids};
use plank_testkit::client::JoinTrace;
use plank_testkit::harness::{
    PlankUnderTest, TempWorld, launch_config_with, reference_world, start_plank_launch,
};
use plank_testkit::rcon::{Rcon, RconTarget};
use plank_testkit::session::{PlaySession, chunk_pos};
use plank_types::GameMode;

use crate::diff::{Expectations, Scope, diff_worlds_expecting};
use crate::known::{KnownDifferences, LIGHT_BY_CONTENT, LIGHT_TIMING, LightTiming};
use crate::model::{ChunkCoord, NormalizedWorld, SourceInfo, SourceKind};
use crate::net;
use crate::paper::PaperContainer;
use crate::report::{NamedDiff, RunReport, StageInfo};
use crate::settings::{
    ColumnPos, DEFAULT_SEED, DiffOptions, LevelType, OVERWORLD, PaperOptions, WorldSpec,
};

/// The client for which the edited chunk is a border chunk.
pub const BORDER_PLAYER: &str = "LightBorder";
/// The client standing in the edited chunk.
pub const ANCHOR_PLAYER: &str = "LightAnchor";
/// The client that joins after the edits.
pub const REJOIN_PLAYER: &str = "LightRejoin";
/// Time given to each edit before the next command.
pub const STEP_WAIT: Duration = Duration::from_millis(600);
/// Time for the servers to light the chunks around the anchor before the edits.
const SETTLE: Duration = Duration::from_secs(3);
/// Time after the last edit for late light.
const DRAIN: Duration = Duration::from_secs(2);
/// How long a client waits for its square of chunks without receiving any chunk (see
/// [`net::SQUARE_LIMIT`] for the longest wait).
const SQUARE_TIMEOUT: Duration = net::SQUARE_TIMEOUT;
/// One pumping slice per session while several are online.
const SLICE: Duration = Duration::from_millis(25);
/// Plank's RCON password.
const PLANK_RCON_PASSWORD: &str = "worldlab-edits";
/// Game rules set on both servers before anyone joins.
const SETUP: [&str; 4] = [
    "gamerule spawn_mobs false",
    "gamerule spawn_monsters false",
    "gamerule respawn_radius 0",
    "gamerule random_tick_speed 0",
];

/// `worldlab edits`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditsOptions {
    /// Paper container settings; `view_distance` is used for both servers.
    pub paper: PaperOptions,
    /// Differ options.
    pub diff: DiffOptions,
    /// Run Plank with `[light] write-trusted` (D36).
    pub write_trusted: bool,
    /// Radius of the square around the edited chunk compared on disk and after the rejoin.
    pub compare_radius: u32,
    /// Where both worlds' region files are copied.
    pub out_dir: PathBuf,
}

/// The edited chunk for view distance `view_distance`: a border chunk of a player standing
/// in chunk (0, 0).
pub fn edit_chunk(view_distance: u8) -> ChunkCoord {
    ChunkCoord::new(i32::from(view_distance) + 1, 0)
}

/// The edits, in order, inside `chunk` of the classic flat world (surface block at y -61).
pub fn edit_commands(chunk: ChunkCoord) -> Vec<String> {
    let (x, z) = (chunk.x * 16, chunk.z * 16);
    let at = |dx: i32, y: i32, dz: i32| format!("{} {y} {}", x + dx, z + dz);
    let setblock = |dx, y, dz, block: &str| format!("setblock {} {block}", at(dx, y, dz));
    let fill = |from: (i32, i32, i32), to: (i32, i32, i32), block: &str| {
        format!(
            "fill {} {} {block}",
            at(from.0, from.1, from.2),
            at(to.0, to.1, to.2)
        )
    };
    vec![
        setblock(8, -60, 8, "minecraft:glowstone"),
        // Next to the -X border: block light into the neighbour chunk.
        setblock(1, -60, 6, "minecraft:torch"),
        // Next to the +X and -Z borders.
        setblock(14, -60, 1, "minecraft:sea_lantern"),
        // A roof over the glowstone: sky light decrease.
        fill((3, -56, 3), (12, -56, 12), "minecraft:stone"),
        setblock(8, -59, 8, "minecraft:smooth_stone_slab[type=bottom]"),
        setblock(2, -60, 6, "minecraft:oak_stairs[facing=east]"),
        // A pit to the bedrock, partly under the roof: sky light increase.
        fill((12, -63, 12), (14, -61, 14), "minecraft:air"),
        // A pool: water dampens sky light.
        fill((4, -63, 12), (6, -61, 14), "minecraft:water"),
        // Light removed under the roof, then the roof removed.
        setblock(8, -60, 8, "minecraft:air"),
        fill((3, -56, 3), (12, -56, 12), "minecraft:air"),
        setblock(13, -63, 13, "minecraft:glowstone"),
        // A wall along the -Z border.
        fill((0, -60, 0), (15, -58, 0), "minecraft:stone"),
    ]
}

/// A server the script runs on.
trait Target {
    fn addr(&self) -> SocketAddr;
    fn command(&mut self, command: &str) -> Result<String>;
}

struct PaperTarget<'a>(&'a PaperContainer);

impl Target for PaperTarget<'_> {
    fn addr(&self) -> SocketAddr {
        self.0.game_addr()
    }

    fn command(&mut self, command: &str) -> Result<String> {
        self.0.command(command)
    }
}

struct PlankTarget {
    server: PlankUnderTest,
    rcon: Rcon,
}

impl Target for PlankTarget {
    fn addr(&self) -> SocketAddr {
        self.server.local_addr()
    }

    fn command(&mut self, command: &str) -> Result<String> {
        self.rcon
            .command(command)
            .with_context(|| format!("RCON `{command}` on Plank"))
    }
}

/// What one edit did on one server.
#[derive(Debug, Clone)]
struct Step {
    reply: String,
    /// Packet indices of the border client's trace received during the step.
    border: Range<usize>,
}

/// Everything one server's run of the script produced.
struct Capture {
    border: JoinTrace,
    anchor: JoinTrace,
    rejoin: JoinTrace,
    /// Packet indices of the border and anchor traces when the edits began.
    start: (usize, usize),
    steps: Vec<Step>,
    notes: Vec<String>,
}

/// `worldlab edits` (see the module documentation): runs the script on Paper, then on
/// Plank, and compares.
pub fn run_edits(options: &EditsOptions, known: &KnownDifferences) -> Result<RunReport> {
    let out = std::path::absolute(&options.out_dir)?;
    std::fs::create_dir_all(&out).with_context(|| format!("creating {}", out.display()))?;
    let view_distance = options.paper.view_distance;
    ensure!(
        view_distance >= 3,
        "the edits script needs a view distance of at least 3"
    );
    let chunk = edit_chunk(view_distance);
    let commands = edit_commands(chunk);
    let square = WorldSpec {
        version: "26.3".to_owned(),
        level_type: LevelType::Flat,
        seed: DEFAULT_SEED,
        generator_settings: None,
        structures: false,
        center: chunk,
        radius: options.compare_radius,
    };
    let mut report = RunReport::new("World lab: light edits");
    report.spec = Some(square.clone());
    let runtime = crate::util::runtime()?;

    println!("[edits] Paper: starting a container");
    let started = Instant::now();
    let container = PaperContainer::start_ready(&square, &options.paper, false)?;
    let paper = (|| {
        let mut target = PaperTarget(&container);
        let capture = scenario(&mut target, &runtime, view_distance, &commands, &square)?;
        let world = out.join("paper").join("world");
        container.copy_region_dir(OVERWORLD, &world.join("region"))?;
        anyhow::Ok((capture, world))
    })();
    // Caches the version for `info`.
    container.paper_version().ok();
    report.paper = Some(container.info());
    let removed = container.remove();
    let (paper, paper_world) = paper.context("the script on Paper")?;
    if let Err(e) = removed {
        report
            .errors
            .push(format!("removing the Paper container: {e:#}"));
    }
    report.stages.push(stage("paper", started, &paper));

    println!(
        "[edits] Plank: starting in-process (write-trusted {})",
        options.write_trusted
    );
    let started = Instant::now();
    let mut target = start_plank(view_distance, options.write_trusted)?;
    let plank = scenario(&mut target, &runtime, view_distance, &commands, &square);
    let world = target.server.shutdown();
    let plank = plank.context("the script on Plank")?;
    let plank_world = out.join("plank").join("world");
    copy_regions(
        &crate::anvil::region_dir(world.path(), OVERWORLD),
        &plank_world.join("region"),
    )?;
    drop(world);
    report.stages.push(stage("plank", started, &plank));
    report.plank = Some(SourceInfo {
        kind: SourceKind::PlankAnvil,
        label: crate::plank_source::LABEL.to_owned(),
        details: [
            ("light.write_trusted", options.write_trusted.to_string()),
            ("view_distance", view_distance.to_string()),
            ("world", plank_world.display().to_string()),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect(),
    });

    let started = Instant::now();
    compare(
        &mut report,
        options,
        known,
        (&paper, &plank),
        (&paper_world, &plank_world),
        &square,
    )?;
    let (notes, failures) =
        compare_streams(&stream(&paper, chunk), &stream(&plank, chunk), &commands);
    if let Some(border) = report.extra.first_mut() {
        border.diff.notes.extend(notes);
        border
            .diff
            .notes
            .extend(paper.notes.iter().map(|n| format!("paper: {n}")));
        border
            .diff
            .notes
            .extend(plank.notes.iter().map(|n| format!("plank: {n}")));
    }
    report.errors.extend(failures);
    report.stages.push(StageInfo {
        name: "compare".to_owned(),
        seconds: started.elapsed().as_secs_f64(),
        ok: true,
        detail: None,
    });
    Ok(report)
}

fn stage(name: &str, started: Instant, capture: &Capture) -> StageInfo {
    StageInfo {
        name: name.to_owned(),
        seconds: started.elapsed().as_secs_f64(),
        ok: true,
        detail: Some(format!(
            "{} edits; border client {} packets, anchor {}, rejoin {}",
            capture.steps.len(),
            capture.border.packets.len(),
            capture.anchor.packets.len(),
            capture.rejoin.packets.len()
        )),
    }
}

/// Plank in-process on a fresh classic flat world with RCON, the given view distance and
/// `[light] write-trusted`.
fn start_plank(view_distance: u8, write_trusted: bool) -> Result<PlankTarget> {
    let world = TempWorld::empty()?;
    let config = reference_world(world.path());
    let settings = ServerSettings {
        online_mode: false,
        enforce_secure_profile: false,
        seed: DEFAULT_SEED,
        view_distance,
        simulation_distance: view_distance,
        game_mode: GameMode::Survival,
        white_list: false,
        ..ServerSettings::default()
    };
    // `launch` applies `[light]` over the settings.
    let plank = PlankConfig {
        light: LightConfig {
            write_trusted,
            ..LightConfig::default()
        },
        ..PlankConfig::default()
    };
    let mut launch = launch_config_with(&world, settings, config, Some(256), plank)?;
    launch.rcon = Some(RconSettings {
        bind: SocketAddr::from(([127, 0, 0, 1], 0)),
        password: PLANK_RCON_PASSWORD.to_owned(),
    });
    let server = start_plank_launch(world, launch).context("starting Plank in-process")?;
    let addr = server.rcon_addr().context("Plank's RCON is not enabled")?;
    let rcon = RconTarget::new(addr, PLANK_RCON_PASSWORD).wait_ready(Duration::from_secs(30))?;
    Ok(PlankTarget { server, rcon })
}

/// Pumps every session in turn for `duration`.
fn pump(
    runtime: &tokio::runtime::Runtime,
    sessions: &mut [&mut PlaySession],
    duration: Duration,
) -> Result<()> {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        for session in sessions.iter_mut() {
            runtime.block_on(session.pump_for(SLICE))?;
        }
    }
    Ok(())
}

/// Whether a trace holds every chunk of the square of `radius` around `center`.
fn has_square(trace: &JoinTrace, center: ChunkCoord, radius: u32) -> bool {
    let id = ids::play::clientbound::LEVEL_CHUNK_WITH_LIGHT;
    let received: BTreeSet<(i32, i32)> = trace
        .in_state(State::Play)
        .filter(|p| p.id == id)
        .filter_map(chunk_pos)
        .collect();
    net::square(center, radius).is_subset(&received)
}

/// Pumps `sessions[main]` until it holds the square (pumping the others meanwhile); fails
/// once it received no chunk for [`SQUARE_TIMEOUT`], or after [`net::SQUARE_LIMIT`].
fn await_square(
    runtime: &tokio::runtime::Runtime,
    sessions: &mut [&mut PlaySession],
    main: usize,
    center: ChunkCoord,
    radius: u32,
) -> Result<()> {
    let started = Instant::now();
    let mut last_chunk = started;
    let mut chunks = sessions[main].chunk_packets().count();
    while !has_square(sessions[main].trace(), center, radius) {
        let now = Instant::now();
        let received = sessions[main].chunk_packets().count();
        if received != chunks {
            chunks = received;
            last_chunk = now;
        }
        if now >= last_chunk + SQUARE_TIMEOUT || now >= started + net::SQUARE_LIMIT {
            bail!(
                "the chunks within {radius} of {center} did not arrive within {:.0} s",
                now.duration_since(started).as_secs_f64()
            );
        }
        pump(runtime, sessions, SLICE)?;
    }
    Ok(())
}

/// Joins `name` and waits for its join teleport.
fn join(runtime: &tokio::runtime::Runtime, addr: SocketAddr, name: &str) -> Result<PlaySession> {
    let mut session = net::join_retrying(runtime, addr, name)?;
    ensure!(
        runtime.block_on(net::wait_spawned(&mut session))?,
        "{name} got no join teleport"
    );
    Ok(session)
}

/// Teleports a player with RCON `tp` to the centre of a block column.
fn teleport(target: &mut dyn Target, name: &str, column: ColumnPos, feet_y: i32) -> Result<()> {
    let (x, z) = net::block_center(column);
    let reply = target.command(&format!("tp {name} {x} {feet_y} {z}"))?;
    ensure!(
        reply.contains("Teleported"),
        "`tp {name}` answered `{}`",
        reply.trim()
    );
    Ok(())
}

/// The centre column of a chunk.
fn chunk_center(chunk: ChunkCoord) -> ColumnPos {
    ColumnPos {
        x: chunk.x * 16 + 8,
        z: chunk.z * 16 + 8,
    }
}

/// Runs the script on one server (see the module documentation).
fn scenario(
    target: &mut dyn Target,
    runtime: &tokio::runtime::Runtime,
    view_distance: u8,
    commands: &[String],
    square: &WorldSpec,
) -> Result<Capture> {
    let mut notes = Vec::new();
    for rule in SETUP {
        let reply = target.command(rule)?;
        notes.push(format!("`{rule}`: {}", reply.trim()));
    }
    let feet_y = net::feet_y(square)?;
    let edited = square.center;
    let view = u32::from(view_distance.saturating_sub(1));
    let addr = target.addr();

    let mut border = join(runtime, addr, BORDER_PLAYER)?;
    teleport(
        target,
        BORDER_PLAYER,
        chunk_center(ChunkCoord::new(0, 0)),
        feet_y,
    )?;
    await_square(runtime, &mut [&mut border], 0, ChunkCoord::new(0, 0), view)?;
    let mut anchor = join(runtime, addr, ANCHOR_PLAYER)?;
    teleport(target, ANCHOR_PLAYER, chunk_center(edited), feet_y)?;
    await_square(runtime, &mut [&mut anchor, &mut border], 0, edited, view)?;
    // The edited chunk itself must have reached the border client.
    await_square(runtime, &mut [&mut border, &mut anchor], 0, edited, 0)?;
    pump(runtime, &mut [&mut border, &mut anchor], SETTLE)?;

    let start = (border.trace().packets.len(), anchor.trace().packets.len());
    let mut steps = Vec::with_capacity(commands.len());
    for (i, command) in commands.iter().enumerate() {
        let before = border.trace().packets.len();
        let reply = target.command(command)?;
        let wait = if i + 1 == commands.len() {
            STEP_WAIT + DRAIN
        } else {
            STEP_WAIT
        };
        pump(runtime, &mut [&mut border, &mut anchor], wait)?;
        steps.push(Step {
            reply: reply.trim().to_owned(),
            border: before..border.trace().packets.len(),
        });
    }

    let mut rejoin = join(runtime, addr, REJOIN_PLAYER)?;
    teleport(target, REJOIN_PLAYER, chunk_center(edited), feet_y)?;
    let mut sessions = [&mut rejoin, &mut border, &mut anchor];
    await_square(runtime, &mut sessions, 0, edited, square.radius)?;
    pump(runtime, &mut sessions, Duration::from_secs(1))?;
    let saved = target.command("save-all flush")?;
    ensure!(
        saved.contains("Saved the game"),
        "`save-all flush` answered `{}`",
        saved.trim()
    );
    Ok(Capture {
        border: border.into_trace(),
        anchor: anchor.into_trace(),
        rejoin: rejoin.into_trace(),
        start,
        steps,
        notes,
    })
}

/// Copies the region files of `from` into `to`.
fn copy_regions(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to).with_context(|| format!("creating {}", to.display()))?;
    for entry in std::fs::read_dir(from).with_context(|| format!("listing {}", from.display()))? {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            std::fs::copy(entry.path(), to.join(entry.file_name()))
                .with_context(|| format!("copying {}", entry.path().display()))?;
        }
    }
    Ok(())
}

/// The three comparisons (disk, rejoin, border) into the report.
fn compare(
    report: &mut RunReport,
    options: &EditsOptions,
    known: &KnownDifferences,
    (paper, plank): (&Capture, &Capture),
    (paper_world, plank_world): (&Path, &Path),
    square: &WorldSpec,
) -> Result<()> {
    let required: BTreeSet<ChunkCoord> = square.chunks().into_iter().collect();
    let expect = Expectations {
        required: required.clone(),
        ..Expectations::default()
    };
    let read = |world: &Path, label: &str, kind: SourceKind| -> Result<NormalizedWorld> {
        let mut normalized = crate::disk::read_world(world, OVERWORLD, Some(square), label)?;
        normalized.source.kind = kind;
        Ok(normalized)
    };
    let paper_disk = read(paper_world, crate::disk::PAPER_LABEL, SourceKind::PaperDisk)?;
    let plank_disk = read(
        plank_world,
        crate::plank_source::LABEL,
        SourceKind::PlankAnvil,
    )?;
    let disk_known = known.clone().for_light_trust(options.write_trusted);
    let mut disk = diff_worlds_expecting(
        &paper_disk,
        &plank_disk,
        Scope::Disk,
        "Disk after the edits: Paper vs Plank",
        &options.diff,
        &disk_known,
        &expect,
    );
    disk.notes.push(area_note(square));
    report.disk = Some(disk);

    let rejoined = |capture: &Capture, kind: SourceKind, label: &str| {
        let mut world = net::normalize_trace(&capture.rejoin, kind, label, &[])?;
        world.retain_square(square);
        anyhow::Ok(world)
    };
    let mut rejoin = diff_worlds_expecting(
        &rejoined(paper, SourceKind::PaperNet, "paper")?,
        &rejoined(plank, SourceKind::PlankNet, crate::plank_source::LABEL)?,
        Scope::Net,
        "Rejoin after the edits: chunk packets",
        &options.diff,
        known,
        &expect,
    );
    rejoin.notes.push(area_note(square));
    report.net = Some(rejoin);

    let around = WorldSpec {
        version: "26.3".to_owned(),
        radius: 1,
        ..square.clone()
    };
    let folded = |capture: &Capture, kind: SourceKind, label: &str| {
        let mut world = net::fold_trace(&capture.border, kind, label)?;
        world.retain_square(&around);
        anyhow::Ok(world)
    };
    let (paper_border, plank_border) = (
        folded(paper, SourceKind::PaperNet, "paper")?,
        folded(plank, SourceKind::PlankNet, crate::plank_source::LABEL)?,
    );
    let mut border = diff_worlds_expecting(
        &paper_border,
        &plank_border,
        Scope::Net,
        "Border view: chunk packets with light and block updates folded",
        &options.diff,
        known,
        &Expectations {
            required: BTreeSet::from([square.center]),
            ..Expectations::default()
        },
    );
    border.notes.push(format!(
        "the border client ({BORDER_PLAYER}, chunk (0, 0)) holds the chunks within 1 of the \
         edited chunk {} that it was sent; compared by content ({})",
        square.center, LIGHT_BY_CONTENT.reason
    ));
    for world in [&paper_border, &plank_border] {
        let detail = |key: &str| world.source.details.get(key).map_or("?", String::as_str);
        border.notes.push(format!(
            "{}: {} light updates ({} applied), {} block updates ({} applied) in the whole trace",
            world.source.label,
            detail("light_updates"),
            detail("light_updates_applied"),
            detail("block_updates"),
            detail("block_updates_applied"),
        ));
    }
    report.extra.push(NamedDiff {
        name: "border".to_owned(),
        diff: border,
    });
    Ok(())
}

fn area_note(square: &WorldSpec) -> String {
    format!(
        "compared area: {} chunks within {} of the edited chunk {}",
        square.chunk_count(),
        square.radius,
        square.center
    )
}

/// The `light_update` stream of one server as the border and anchor clients saw it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Stream {
    /// Per edit: the RCON reply.
    pub replies: Vec<String>,
    /// Per edit: the border client's first `light_update` against its first block update.
    pub timings: Vec<LightTiming>,
    /// Chunks the border client got `light_update`s for during the edits.
    pub border_chunks: BTreeSet<ChunkCoord>,
    /// `light_update` packets the border client got during the edits.
    pub border_packets: usize,
    /// Chunks the anchor client (for which the edits are interior) got `light_update`s for.
    pub anchor_chunks: BTreeSet<ChunkCoord>,
    /// Whether the edited chunk was a border chunk of the border client.
    pub edited_is_border: bool,
}

fn stream(capture: &Capture, edited: ChunkCoord) -> Stream {
    let edits = |trace: &JoinTrace, from: usize| light_chunks(trace, from..trace.packets.len());
    let (border_chunks, border_packets) = edits(&capture.border, capture.start.0);
    Stream {
        replies: capture
            .steps
            .iter()
            .map(|step| step.reply.clone())
            .collect(),
        timings: capture
            .steps
            .iter()
            .map(|step| timing(&capture.border, step.border.clone()))
            .collect(),
        border_chunks,
        border_packets,
        anchor_chunks: edits(&capture.anchor, capture.start.1).0,
        edited_is_border: sent_chunks(&capture.border, capture.start.0)
            .is_some_and(|sent| is_border(&sent, edited)),
    }
}

/// The `light_update` chunks of a range of a trace, and the packet count.
fn light_chunks(trace: &JoinTrace, range: Range<usize>) -> (BTreeSet<ChunkCoord>, usize) {
    let mut chunks = BTreeSet::new();
    let mut packets = 0;
    for packet in trace.packets.get(range).unwrap_or_default() {
        if packet.state == State::Play && packet.id == ids::play::clientbound::LIGHT_UPDATE {
            packets += 1;
            let mut body = packet.body.as_slice();
            if let (Ok(x), Ok(z)) = (VarInt::decode(&mut body), VarInt::decode(&mut body)) {
                chunks.insert(ChunkCoord::new(x.0, z.0));
            }
        }
    }
    (chunks, packets)
}

/// The first `light_update` of a range against its first block update.
fn timing(trace: &JoinTrace, range: Range<usize>) -> LightTiming {
    let packets = trace.packets.get(range).unwrap_or_default();
    let first = |wanted: &[i32]| {
        packets
            .iter()
            .position(|p| p.state == State::Play && wanted.contains(&p.id))
    };
    let light = first(&[ids::play::clientbound::LIGHT_UPDATE]);
    let blocks = first(&[
        ids::play::clientbound::BLOCK_UPDATE,
        ids::play::clientbound::SECTION_BLOCKS_UPDATE,
    ]);
    match (light, blocks) {
        (None, _) => LightTiming::NoLight,
        (Some(_), None) => LightTiming::LightOnly,
        (Some(light), Some(blocks)) if light < blocks => LightTiming::BeforeBlocks,
        _ => LightTiming::AfterBlocks,
    }
}

/// The chunks a client holds after the first `until` packets (sent and not forgotten);
/// `None` when a `forget_level_chunk` cannot be read.
fn sent_chunks(trace: &JoinTrace, until: usize) -> Option<BTreeSet<ChunkCoord>> {
    let mut sent = BTreeSet::new();
    for packet in trace.packets.get(..until).unwrap_or_default() {
        if packet.state != State::Play {
            continue;
        }
        if packet.id == ids::play::clientbound::LEVEL_CHUNK_WITH_LIGHT {
            let (x, z) = chunk_pos(packet)?;
            sent.insert(ChunkCoord::new(x, z));
        } else if packet.id == ids::play::clientbound::FORGET_LEVEL_CHUNK {
            // `ChunkPos.toLong` as a big-endian long: z in the high 32 bits, x in the low.
            let z = i32::from_be_bytes(packet.body.get(..4)?.try_into().ok()?);
            let x = i32::from_be_bytes(packet.body.get(4..8)?.try_into().ok()?);
            sent.remove(&ChunkCoord::new(x, z));
        }
    }
    Some(sent)
}

/// Whether `chunk` is sent and has a neighbour that is not (vanilla's border rule).
fn is_border(sent: &BTreeSet<ChunkCoord>, chunk: ChunkCoord) -> bool {
    sent.contains(&chunk)
        && (-1..=1).any(|dz| {
            (-1..=1).any(|dx| !sent.contains(&ChunkCoord::new(chunk.x + dx, chunk.z + dz)))
        })
}

/// Checks the two streams (see the module documentation): `(notes, failures)`.
pub fn compare_streams(
    paper: &Stream,
    plank: &Stream,
    commands: &[String],
) -> (Vec<String>, Vec<String>) {
    let mut notes = Vec::new();
    let mut failures = Vec::new();
    for (label, side) in [("Paper", paper), ("Plank", plank)] {
        if !side.edited_is_border {
            failures.push(format!(
                "light_update: the edited chunk is not a border chunk of {BORDER_PLAYER} on \
                 {label}, so the border path was not exercised"
            ));
        }
    }
    if paper.border_chunks.is_empty() {
        failures.push(format!(
            "light_update: Paper sent {BORDER_PLAYER} no light_update during the edits"
        ));
    }
    let show = |set: &BTreeSet<ChunkCoord>| {
        set.iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(" ")
    };
    if paper.border_chunks == plank.border_chunks {
        notes.push(format!(
            "light_update.chunks: both sent {BORDER_PLAYER} light for {}",
            show(&paper.border_chunks)
        ));
    } else {
        failures.push(format!(
            "light_update.chunks: {BORDER_PLAYER} got light for Paper [{}], Plank [{}]",
            show(&paper.border_chunks),
            show(&plank.border_chunks)
        ));
    }
    if paper.anchor_chunks == plank.anchor_chunks {
        notes.push(format!(
            "light_update.interior: {ANCHOR_PLAYER} (the edits are interior) got light for [{}] \
             on both",
            show(&paper.anchor_chunks)
        ));
    } else {
        failures.push(format!(
            "light_update.interior: {ANCHOR_PLAYER} got light for Paper [{}], Plank [{}]",
            show(&paper.anchor_chunks),
            show(&plank.anchor_chunks)
        ));
    }
    notes.push(format!(
        "{}: Paper sent {} light_update packets, Plank {} ({})",
        LIGHT_BY_CONTENT.category,
        paper.border_packets,
        plank.border_packets,
        LIGHT_BY_CONTENT.status
    ));
    let mut known = 0;
    for (i, command) in commands.iter().enumerate() {
        let (Some(&p), Some(&q)) = (paper.timings.get(i), plank.timings.get(i)) else {
            failures.push(format!(
                "edit {i} (`{command}`) did not run on both servers"
            ));
            continue;
        };
        if !LIGHT_TIMING.accepts(p, q) {
            failures.push(format!(
                "{}: edit {i} (`{command}`): Paper {}, Plank {}",
                LIGHT_TIMING.pin.category,
                p.name(),
                q.name()
            ));
        } else if p != q {
            known += 1;
        }
        if let (Some(a), Some(b)) = (paper.replies.get(i), plank.replies.get(i))
            && a != b
        {
            notes.push(format!(
                "edit {i} (`{command}`) replies differ: Paper `{a}`, Plank `{b}`"
            ));
        }
    }
    let tally = |side: &Stream| {
        let mut counts = std::collections::BTreeMap::new();
        for timing in &side.timings {
            *counts.entry(timing.name()).or_insert(0) += 1;
        }
        counts
            .iter()
            .map(|(name, n)| format!("{n} {name}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    notes.push(format!(
        "{}: Paper {}; Plank {}; {known} edits differ as pinned (known: {} — {})",
        LIGHT_TIMING.pin.category,
        tally(paper),
        tally(plank),
        LIGHT_TIMING.pin.reason,
        LIGHT_TIMING.pin.status
    ));
    (notes, failures)
}

#[cfg(test)]
mod tests {
    use plank_testkit::client::Captured;

    use super::*;

    fn packet(id: i32, body: Vec<u8>) -> Captured {
        Captured {
            state: State::Play,
            id,
            body,
            version: plank_data::GameVersion::V26_3,
        }
    }

    fn light_update(x: i32, z: i32) -> Captured {
        let mut body = Vec::new();
        plank_protocol::Encode::encode(&VarInt(x), &mut body).unwrap();
        plank_protocol::Encode::encode(&VarInt(z), &mut body).unwrap();
        packet(ids::play::clientbound::LIGHT_UPDATE, body)
    }

    fn chunk(x: i32, z: i32) -> Captured {
        let mut body = x.to_be_bytes().to_vec();
        body.extend(z.to_be_bytes());
        packet(ids::play::clientbound::LEVEL_CHUNK_WITH_LIGHT, body)
    }

    fn forget(x: i32, z: i32) -> Captured {
        let packed = plank_types::ChunkPos::new(x, z).pack();
        packet(
            ids::play::clientbound::FORGET_LEVEL_CHUNK,
            packed.to_be_bytes().to_vec(),
        )
    }

    fn block_update() -> Captured {
        packet(ids::play::clientbound::BLOCK_UPDATE, vec![0; 9])
    }

    fn trace(packets: Vec<Captured>) -> JoinTrace {
        JoinTrace {
            packets,
            version: plank_data::GameVersion::V26_3,
            uuid: None,
            chunks: 0,
        }
    }

    #[test]
    fn edits_stay_in_the_edited_chunk() {
        let commands = edit_commands(edit_chunk(4));
        assert_eq!(edit_chunk(4), ChunkCoord::new(5, 0));
        assert_eq!(commands.len(), 12);
        assert_eq!(commands[0], "setblock 88 -60 8 minecraft:glowstone");
        assert_eq!(commands[3], "fill 83 -56 3 92 -56 12 minecraft:stone");
        for command in &commands {
            let numbers: Vec<i32> = command
                .split(' ')
                .filter_map(|word| word.parse().ok())
                .collect();
            for xyz in numbers.chunks(3) {
                assert_eq!(ChunkCoord::of_block(xyz[0], xyz[2]), ChunkCoord::new(5, 0));
                assert!((-63..=-56).contains(&xyz[1]), "{command}");
            }
        }
    }

    #[test]
    fn timing_follows_the_first_packets() {
        let t = trace(vec![
            light_update(5, 0),
            block_update(),
            block_update(),
            light_update(5, 1),
            chunk(0, 0),
        ]);
        assert_eq!(timing(&t, 0..5), LightTiming::BeforeBlocks);
        assert_eq!(timing(&t, 1..5), LightTiming::AfterBlocks);
        assert_eq!(timing(&t, 3..5), LightTiming::LightOnly);
        assert_eq!(timing(&t, 4..5), LightTiming::NoLight);
        assert_eq!(timing(&t, 1..3), LightTiming::NoLight);
        let (chunks, packets) = light_chunks(&t, 0..5);
        assert_eq!(packets, 2);
        assert_eq!(
            chunks,
            BTreeSet::from([ChunkCoord::new(5, 0), ChunkCoord::new(5, 1)])
        );
        assert_eq!(light_chunks(&t, 1..3).1, 0);
    }

    #[test]
    fn border_chunks_have_an_unsent_neighbour() {
        let mut packets: Vec<Captured> = net::square(ChunkCoord::new(0, 0), 2)
            .into_iter()
            .map(|(x, z)| chunk(x, z))
            .collect();
        packets.push(forget(-2, -2));
        packets.push(forget(-3, 7));
        let t = trace(packets);
        let sent = sent_chunks(&t, t.packets.len()).unwrap();
        assert_eq!(sent.len(), 24);
        assert!(!sent.contains(&ChunkCoord::new(-2, -2)));
        assert!(is_border(&sent, ChunkCoord::new(2, 0)));
        assert!(!is_border(&sent, ChunkCoord::new(0, 0)));
        // The forgotten corner makes its inner neighbour a border chunk.
        assert!(is_border(&sent, ChunkCoord::new(-1, -1)));
        assert!(!is_border(&sent, ChunkCoord::new(1, 1)));
        assert!(!is_border(&sent, ChunkCoord::new(3, 0)));
        // Only the packets before `until` count.
        assert_eq!(sent_chunks(&t, 1).unwrap().len(), 1);
    }

    #[test]
    fn streams_are_compared_against_the_pins() {
        use LightTiming::{AfterBlocks, BeforeBlocks, NoLight};
        let commands = vec!["a".to_owned(), "b".to_owned()];
        let paper = Stream {
            replies: vec!["ok".to_owned(), "ok".to_owned()],
            timings: vec![BeforeBlocks, AfterBlocks],
            border_chunks: BTreeSet::from([ChunkCoord::new(5, 0)]),
            border_packets: 3,
            anchor_chunks: BTreeSet::new(),
            edited_is_border: true,
        };
        let plank = Stream {
            timings: vec![AfterBlocks, AfterBlocks],
            border_packets: 2,
            ..paper.clone()
        };
        let (notes, failures) = compare_streams(&paper, &plank, &commands);
        assert!(failures.is_empty(), "{failures:?}");
        assert!(notes.iter().any(|n| n.contains("1 edits differ as pinned")));
        assert!(
            notes
                .iter()
                .any(|n| n.contains("Paper sent 3 light_update packets, Plank 2"))
        );

        // Plank ahead of Paper, a missing update, other chunks, interior light, no border.
        let bad = Stream {
            replies: vec!["ok".to_owned(), "Could not set the block".to_owned()],
            timings: vec![BeforeBlocks, NoLight],
            border_chunks: BTreeSet::from([ChunkCoord::new(5, 1)]),
            border_packets: 1,
            anchor_chunks: BTreeSet::from([ChunkCoord::new(5, 0)]),
            edited_is_border: false,
        };
        let (notes, failures) = compare_streams(&plank, &bad, &commands);
        assert_eq!(failures.len(), 5, "{failures:#?}");
        assert!(failures[0].contains("on Plank"));
        assert!(
            failures
                .iter()
                .any(|f| f.starts_with("light_update.chunks"))
        );
        assert!(
            failures
                .iter()
                .any(|f| f.starts_with("light_update.interior"))
        );
        assert!(failures.iter().any(|f| {
            f.contains("edit 0 (`a`): Paper light after blocks, Plank light before blocks")
        }));
        assert!(failures.iter().any(|f| f.contains("edit 1 (`b`)")));
        assert!(notes.iter().any(|n| n.contains("replies differ")));
    }
}
