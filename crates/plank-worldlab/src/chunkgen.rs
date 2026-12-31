//! `worldlab chunkgen`: a like-for-like chunk generation timing benchmark of Plank and Paper.
//!
//! The server under test runs on this machine with a fresh world (started and stopped by the
//! caller, for example a shell script); the subcommands drive it over RCON and the game port
//! and write one JSON result each.
//!
//! # Two workloads
//!
//! * **`view`: cold generation for a player.** Both servers generate chunks on demand for
//!   players through their normal runtime pipeline (tickets, generation workers, light,
//!   sending), and no command exists on both that forces a square to full status: Plank has
//!   no `forceload`. So a test client does what a player arriving in new terrain does:
//!   `gamerule respawn_radius 0`, optionally `setworldspawn <x> 64 <z>` (a far region), then
//!   the client joins, asks for view distance `R` in `client_information` and receives
//!   chunks until no new chunk arrived for `quiet` seconds. The time is from the connection
//!   to the last new chunk; every chunk sent is a full, lit chunk, so the work counted is
//!   generation to full status of the view area plus its generation margin. Paper's per-player
//!   chunk rate limits (`chunk-loading-basic`, 100 loads and 75 sends per second by default)
//!   must be lifted (`-1`) by the caller, or the measure is Paper's pacing, not generation;
//!   Plank has no rate limit. After the stream, `save-all flush`.
//! * **`chunky` / `plank-pregen`: bulk throughput.** Each server's own bulk pregenerator on
//!   the `(2R+1)²` square around the spawn chunk: Paper with the Chunky plugin (`chunky spawn`
//!   gives the spawn, then the square is set on the spawn chunk; the time is from
//!   `chunky start` until `chunky progress` reports no task, plus `save-all flush`), Plank with
//!   `plank-pregen-radius` (light written trusted, so the chunks are lit like Paper's; the time
//!   is between its `Pregenerating` and `Time elapsed` log lines, read from a log whose lines
//!   the caller prefixed with a Unix time stamp).
//!
//! # Checks
//!
//! `scan` reads the stopped server's region files and adds to a result how many chunks are
//! stored per status, how many of the chunks the client received are full on disk, and the
//! full chunks in a square. `report` aggregates results per machine, workload and server
//! (mean and standard deviation) and checks that both servers sent the same chunk set and
//! stored the same full chunks. The content of the worlds is compared with `compare-stats`.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "durations and counts of a benchmark, far inside every range"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail, ensure};
use plank_testkit::client::{JoinTrace, KnownPacks};
use plank_testkit::rcon::{Rcon, RconTarget};
use plank_testkit::session::{PlaySession, chunk_pos};
use serde::{Deserialize, Serialize};

use crate::anvil;
use crate::model::ChunkCoord;
use crate::settings::OVERWORLD;

/// Player name of the test client.
pub const PLAYER_NAME: &str = "ChunkGen";
/// How long the server may take to answer RCON after start.
const RCON_READY: Duration = Duration::from_secs(600);
/// The longest RCON command (a `save-all flush` of thousands of chunks).
const RCON_TIMEOUT: Duration = Duration::from_secs(300);
/// Pause between the setup commands and the join, so start-up work has settled.
const SETTLE: Duration = Duration::from_secs(3);
/// How often the log is read for the end of Chunky's task.
const CHUNKY_POLL: Duration = Duration::from_millis(100);
/// The log line Chunky writes when its task completes.
const CHUNKY_FINISHED: &str = "[Chunky] Task finished for";
/// The longest Chunky task.
const CHUNKY_LIMIT: Duration = Duration::from_mins(30);
/// The quiet time that ends a stream that has not reached [`view_floor`] chunks yet: a server
/// may pause for seconds while it generates the margin of the next ring.
pub const STALL_QUIET: Duration = Duration::from_secs(60);
/// One pump of the client between two quiet checks.
const PUMP_SLICE: Duration = Duration::from_millis(250);

/// What a result measured.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    /// Chunks generated for a joining player.
    View,
    /// Paper's bulk pregeneration with Chunky.
    Chunky,
    /// Plank's start-up pregeneration.
    PlankPregen,
}

/// One measurement.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChunkgenResult {
    /// What was measured.
    pub kind: Kind,
    /// `plank` or `paper`.
    pub server: String,
    /// Machine label.
    pub machine: String,
    /// Workload label (for example `spawn-r16`).
    pub workload: String,
    /// Repetition label.
    pub rep: u32,
    /// View distance asked for (`view`) or pregeneration radius.
    pub radius: u32,
    /// The centre chunk (the client's chunk, or the pregenerated square's centre).
    pub center: Option<[i32; 2]>,
    /// Seconds of the measured work (to the last new chunk, or the pregeneration).
    pub seconds: f64,
    /// Seconds until the first chunk arrived (`view` only; written by current builds).
    #[serde(default)]
    pub first_seconds: Option<f64>,
    /// Seconds until half of the chunks had arrived (`view` only).
    pub half_seconds: Option<f64>,
    /// Chunks counted: distinct chunks received, or chunks in the pregenerated square.
    pub chunks: u64,
    /// `chunks / seconds`.
    pub chunks_per_second: f64,
    /// Seconds of the `save-all flush` after the measured work.
    pub flush_seconds: Option<f64>,
    /// Server process CPU seconds (user + system) during the measured window, if known.
    pub cpu_seconds: Option<f64>,
    /// The chunks received (`view` only), sorted.
    #[serde(default)]
    pub received: Vec<[i32; 2]>,
    /// What `scan` found on disk.
    #[serde(default)]
    pub disk: Option<DiskScan>,
    /// Unix time of the measurement.
    pub unix_time: u64,
}

/// Chunks stored on disk after a run.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DiskScan {
    /// Stored chunks per status.
    pub statuses: BTreeMap<String, u64>,
    /// Full chunks stored.
    pub full: u64,
    /// Received chunks that are full on disk.
    pub received_full: Option<u64>,
    /// Full chunks inside the square checked (`square_radius` around `center`).
    pub square_full: Option<u64>,
    /// Coordinates inside that square that are stored but not `minecraft:full`.
    #[serde(default)]
    pub square_missing: Option<u64>,
    /// Full chunks stored outside that square (the extras).
    #[serde(default)]
    pub full_outside: Option<u64>,
    /// Radius of that square.
    pub square_radius: Option<u32>,
    /// Bounding box of the full chunks, `[min_x, min_z, max_x, max_z]`.
    pub full_bounds: Option<[i32; 4]>,
}

/// Where the server is.
#[derive(Debug, Clone)]
pub struct Target {
    /// RCON address.
    pub rcon: SocketAddr,
    /// RCON password.
    pub password: String,
    /// Server process id, for its CPU time.
    pub pid: Option<u32>,
}

impl Target {
    fn connect(&self) -> Result<Rcon> {
        let mut rcon = RconTarget::new(self.rcon, self.password.clone()).wait_ready(RCON_READY)?;
        rcon.set_timeout(RCON_TIMEOUT)?;
        Ok(rcon)
    }

    fn cpu(&self) -> Option<f64> {
        self.pid.and_then(|pid| proc_cpu_seconds(pid).ok())
    }
}

/// Labels written into a result.
#[derive(Debug, Clone)]
pub struct Labels {
    /// `plank` or `paper`.
    pub server: String,
    /// Machine label.
    pub machine: String,
    /// Workload label.
    pub workload: String,
    /// Repetition.
    pub rep: u32,
}

/// Options of `chunkgen view`.
#[derive(Debug, Clone)]
pub struct ViewOptions {
    /// The server.
    pub target: Target,
    /// Game address.
    pub game: SocketAddr,
    /// Block column to move the world spawn to first, if any.
    pub spawn: Option<[i32; 2]>,
    /// View distance the client asks for (the server's `view-distance` must allow it).
    pub view_distance: u8,
    /// The stream is over when no new chunk arrived for this long, once at least
    /// [`view_floor`] chunks arrived (before that, [`STALL_QUIET`]).
    pub quiet: Duration,
    /// Give up after this long.
    pub limit: Duration,
    /// The release the client speaks.
    pub client_version: plank_data::GameVersion,
}

/// `chunkgen view`: see the module documentation.
pub fn view(options: &ViewOptions, labels: &Labels) -> Result<ChunkgenResult> {
    let mut rcon = options.target.connect()?;
    let mut commands = vec!["gamerule respawn_radius 0".to_owned()];
    if let Some([x, z]) = options.spawn {
        commands.push(format!("setworldspawn {x} 64 {z}"));
    }
    for command in &commands {
        let reply = rcon.command(command)?;
        println!("[chunkgen] `{command}`: {}", reply.trim());
        ensure!(
            !crate::entities::refused(&reply),
            "`{command}` answered `{}`",
            reply.trim()
        );
    }
    std::thread::sleep(SETTLE);

    let cpu_before = options.target.cpu();
    let started = Instant::now();
    let runtime = crate::util::runtime()?;
    let stream = runtime.block_on(receive(options, started))?;
    let cpu_after = options.target.cpu();
    ensure!(!stream.arrivals.is_empty(), "no chunk arrived");
    let last = stream.arrivals.last().copied().unwrap_or_default();
    let first = stream.arrivals.first().copied();
    let half = stream.arrivals[(stream.arrivals.len() - 1) / 2];
    let chunks = stream.arrivals.len() as u64;
    println!(
        "[chunkgen] {chunks} chunks in {last:.2} s ({:.1}/s), first by {:.2} s, half by {half:.2} s, centre {:?}",
        chunks as f64 / last,
        first.unwrap_or_default(),
        stream.center
    );

    let flush = Instant::now();
    rcon.command("save-all flush")?;
    let flush_seconds = flush.elapsed().as_secs_f64();
    Ok(ChunkgenResult {
        kind: Kind::View,
        server: labels.server.clone(),
        machine: labels.machine.clone(),
        workload: labels.workload.clone(),
        rep: labels.rep,
        radius: u32::from(options.view_distance),
        center: stream.center,
        seconds: last,
        first_seconds: first,
        half_seconds: Some(half),
        chunks,
        chunks_per_second: chunks as f64 / last,
        flush_seconds: Some(flush_seconds),
        cpu_seconds: cpu_before.zip(cpu_after).map(|(a, b)| b - a),
        received: stream.received.into_iter().map(|c| [c.x, c.z]).collect(),
        disk: None,
        unix_time: unix_time(),
    })
}

struct Stream {
    /// Seconds since the start at which each new chunk arrived.
    arrivals: Vec<f64>,
    received: BTreeSet<ChunkCoord>,
    center: Option<[i32; 2]>,
}

async fn receive(options: &ViewOptions, started: Instant) -> Result<Stream> {
    let mut session = PlaySession::join_as(
        options.game,
        PLAYER_NAME,
        KnownPacks::Echo,
        options.client_version,
    )
    .await
    .context("joining")?;
    session.set_view_distance(options.view_distance).await?;
    let mut received = BTreeSet::new();
    let mut arrivals = Vec::new();
    let mut seen = 0usize;
    let mut last_new = Instant::now();
    let chunk_id = plank_protocol::ids_26_3::play::clientbound::LEVEL_CHUNK_WITH_LIGHT;
    loop {
        let mut scan = |trace: &JoinTrace| {
            for packet in &trace.packets[seen..] {
                if packet.state == plank_protocol::State::Play
                    && packet.id == chunk_id
                    && let Some((x, z)) = chunk_pos(packet)
                    && received.insert(ChunkCoord::new(x, z))
                {
                    arrivals.push(started.elapsed().as_secs_f64());
                    last_new = Instant::now();
                }
            }
            seen = trace.packets.len();
            false
        };
        session.pump_until(PUMP_SLICE, &mut scan).await?;
        let quiet = if received.len() >= view_floor(options.view_distance) {
            options.quiet
        } else {
            STALL_QUIET
        };
        if !received.is_empty() && last_new.elapsed() >= quiet {
            break;
        }
        if started.elapsed() >= options.limit {
            println!(
                "[chunkgen] limit of {:?} reached with {} chunks",
                options.limit,
                received.len()
            );
            break;
        }
    }
    let center = session
        .position()
        .map(|[x, _, z]| [(x.floor() as i32) >> 4, (z.floor() as i32) >> 4]);
    Ok(Stream {
        arrivals,
        received,
        center,
    })
}

/// The fewest chunks a server sends for view distance `r`: `3 r²`, below the area of the
/// circle of radius `r` that vanilla's cylindrical view covers (about `π r²` and more), so a
/// stream past it is in its last ring.
pub fn view_floor(r: u8) -> usize {
    3 * usize::from(r) * usize::from(r)
}

/// `chunkgen chunky`: Paper's Chunky over the `(2R+1)²` square around the spawn chunk; `log` is
/// the server's console log, where Chunky reports the end of its task.
pub fn chunky(target: &Target, radius: u32, log: &Path, labels: &Labels) -> Result<ChunkgenResult> {
    let mut rcon = target.connect()?;
    let run = |rcon: &mut Rcon, command: &str| -> Result<String> {
        let reply = rcon.command(command)?;
        println!("[chunkgen] `{command}`: {}", reply.trim());
        ensure!(
            !reply.contains("Unknown or incomplete command"),
            "`{command}` is unknown: is Chunky installed?"
        );
        Ok(reply)
    };
    run(&mut rcon, "chunky world world")?;
    let reply = run(&mut rcon, "chunky spawn")?;
    let [sx, sz] =
        parse_center(&reply).with_context(|| format!("no centre in `{}`", reply.trim()))?;
    let center = [(sx.floor() as i32) >> 4, (sz.floor() as i32) >> 4];
    run(&mut rcon, "chunky shape square")?;
    run(
        &mut rcon,
        &format!(
            "chunky center {} {}",
            center[0] * 16 + 8,
            center[1] * 16 + 8
        ),
    )?;
    run(&mut rcon, &format!("chunky radius {}", radius * 16))?;
    std::thread::sleep(SETTLE);
    let cpu_before = target.cpu();
    let started = Instant::now();
    let reply = run(&mut rcon, "chunky start")?;
    ensure!(
        reply.contains("Task started"),
        "`chunky start` answered `{}`",
        reply.trim()
    );
    // `chunky progress` over RCON answered "No tasks running" while the task still ran
    // (Paper 26.3-259, Chunky 1.5.66), so the end is the log line Chunky writes when the task
    // completes.
    let skip = std::fs::read_to_string(log).map_or(0, |text| text.len());
    loop {
        std::thread::sleep(CHUNKY_POLL);
        let text =
            std::fs::read_to_string(log).with_context(|| format!("reading {}", log.display()))?;
        if text
            .get(skip..)
            .is_some_and(|new| new.contains(CHUNKY_FINISHED))
        {
            break;
        }
        ensure!(
            started.elapsed() < CHUNKY_LIMIT,
            "Chunky still running after {CHUNKY_LIMIT:?}"
        );
    }
    let seconds = started.elapsed().as_secs_f64();
    let cpu_after = target.cpu();
    let flush = Instant::now();
    rcon.command("save-all flush")?;
    let flush_seconds = flush.elapsed().as_secs_f64();
    let side = u64::from(2 * radius + 1);
    let chunks = side * side;
    println!(
        "[chunkgen] Chunky: {chunks} chunks in {seconds:.2} s, flush {flush_seconds:.2} s, centre {center:?}"
    );
    Ok(ChunkgenResult {
        kind: Kind::Chunky,
        server: labels.server.clone(),
        machine: labels.machine.clone(),
        workload: labels.workload.clone(),
        rep: labels.rep,
        radius,
        center: Some(center),
        seconds,
        first_seconds: None,
        half_seconds: None,
        chunks,
        chunks_per_second: chunks as f64 / seconds,
        flush_seconds: Some(flush_seconds),
        cpu_seconds: cpu_before.zip(cpu_after).map(|(a, b)| b - a),
        received: Vec::new(),
        disk: None,
        unix_time: unix_time(),
    })
}

/// `chunkgen rcon`: waits for RCON, then runs `commands` in order and prints each reply. A
/// `stop` that closes the connection before answering is not an error.
pub fn rcon(target: &Target, commands: &[&str]) -> Result<()> {
    let mut rcon = target.connect()?;
    for command in commands {
        match rcon.command(command) {
            Ok(reply) => println!("[chunkgen] `{command}`: {}", reply.trim()),
            Err(_) if *command == "stop" => println!("[chunkgen] `stop`: connection closed"),
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// `Center changed to 12.5, -40.` (Chunky) → `[12.5, -40.0]`.
pub fn parse_center(reply: &str) -> Option<[f64; 2]> {
    let rest = &reply[reply.find("Center changed to")? + "Center changed to".len()..];
    let mut numbers = rest.split(',').map(|part| {
        part.trim()
            .trim_end_matches('.')
            .split_whitespace()
            .next()
            .and_then(|n| n.trim_end_matches('.').parse::<f64>().ok())
    });
    Some([numbers.next()??, numbers.next()??])
}

/// `chunkgen plank-pregen`: the pregeneration time from a time-stamped Plank log (each line
/// `<unix seconds> <line>`): from the `Pregenerating N chunks` line to the next `Time elapsed`.
pub fn plank_pregen(log: &Path, labels: &Labels) -> Result<ChunkgenResult> {
    let text =
        std::fs::read_to_string(log).with_context(|| format!("reading {}", log.display()))?;
    let mut start: Option<(f64, u64, u32)> = None;
    let mut end = None;
    for line in text.lines() {
        let Some((stamp, rest)) = line.split_once(' ') else {
            continue;
        };
        let Ok(stamp) = stamp.parse::<f64>() else {
            continue;
        };
        if start.is_none()
            && let Some(at) = rest.find("Pregenerating ")
        {
            let tail = &rest[at + "Pregenerating ".len()..];
            let total = tail
                .split_whitespace()
                .next()
                .and_then(|n| n.parse().ok())
                .context("odd `Pregenerating` line")?;
            let radius = tail
                .split("(radius ")
                .nth(1)
                .and_then(|r| r.split(')').next())
                .and_then(|r| r.parse().ok())
                .unwrap_or(0);
            start = Some((stamp, total, radius));
        } else if start.is_some() && rest.contains("Time elapsed") {
            end = Some(stamp);
            break;
        }
    }
    let Some((begin, chunks, radius)) = start else {
        bail!("no `Pregenerating` line in {}", log.display());
    };
    let end = end.with_context(|| format!("no `Time elapsed` line in {}", log.display()))?;
    let seconds = end - begin;
    println!("[chunkgen] Plank pregeneration: {chunks} chunks in {seconds:.2} s");
    Ok(ChunkgenResult {
        kind: Kind::PlankPregen,
        server: labels.server.clone(),
        machine: labels.machine.clone(),
        workload: labels.workload.clone(),
        rep: labels.rep,
        radius,
        center: None,
        seconds,
        first_seconds: None,
        half_seconds: None,
        chunks,
        chunks_per_second: chunks as f64 / seconds,
        flush_seconds: None,
        cpu_seconds: None,
        received: Vec::new(),
        disk: None,
        unix_time: unix_time(),
    })
}

/// `chunkgen scan`: what the stopped server stored, added to `result`. The square checked is
/// `square_radius` around the result's centre (or the full chunks' bounding-box centre).
pub fn scan(world: &Path, result: &mut ChunkgenResult, square_radius: Option<u32>) -> Result<()> {
    let statuses = anvil::scan_statuses(&anvil::region_dir(world, OVERWORLD))?;
    let mut scan = DiskScan::default();
    let mut bounds: Option<[i32; 4]> = None;
    for (pos, status) in &statuses {
        *scan.statuses.entry(status.clone()).or_default() += 1;
        if status == "minecraft:full" {
            scan.full += 1;
            let b = bounds.get_or_insert([pos.x, pos.z, pos.x, pos.z]);
            *b = [
                b[0].min(pos.x),
                b[1].min(pos.z),
                b[2].max(pos.x),
                b[3].max(pos.z),
            ];
        }
    }
    scan.full_bounds = bounds;
    let is_full = |c: ChunkCoord| {
        statuses
            .get(&c)
            .is_some_and(|status| status == "minecraft:full")
    };
    if !result.received.is_empty() {
        scan.received_full = Some(
            result
                .received
                .iter()
                .filter(|[x, z]| is_full(ChunkCoord::new(*x, *z)))
                .count() as u64,
        );
    }
    if let Some(r) = square_radius {
        let center = result
            .center
            .or_else(|| bounds.map(|b| [i32::midpoint(b[0], b[2]), i32::midpoint(b[1], b[3])]));
        if let Some([cx, cz]) = center {
            let r = i32::try_from(r).unwrap_or(i32::MAX);
            let mut full = 0;
            let side = u64::try_from(2 * r + 1).unwrap_or(0);
            for x in cx - r..=cx + r {
                for z in cz - r..=cz + r {
                    if is_full(ChunkCoord::new(x, z)) {
                        full += 1;
                    }
                }
            }
            scan.square_full = Some(full);
            scan.square_missing = Some(side * side - full);
            scan.full_outside = Some(scan.full - full);
            scan.square_radius = Some(r.cast_unsigned());
            result.center.get_or_insert([cx, cz]);
        }
    }
    println!(
        "[chunkgen] disk: {} full of {} stored, received full {:?}, square full {:?} (missing {:?}), \
         full outside {:?}, bounds {:?}",
        scan.full,
        statuses.len(),
        scan.received_full,
        scan.square_full,
        scan.square_missing,
        scan.full_outside,
        scan.full_bounds
    );
    result.disk = Some(scan);
    Ok(())
}

/// Reads a result file.
pub fn load(path: &Path) -> Result<ChunkgenResult> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
}

/// Writes a result file.
pub fn save(path: &Path, result: &ChunkgenResult) -> Result<()> {
    std::fs::write(path, serde_json::to_string_pretty(result)?)
        .with_context(|| format!("writing {}", path.display()))
}

/// Every `*.json` result under `paths` (files or folders, recursively).
pub fn collect(paths: &[PathBuf]) -> Result<Vec<ChunkgenResult>> {
    let mut results = Vec::new();
    let mut stack: Vec<PathBuf> = paths.to_vec();
    while let Some(path) = stack.pop() {
        if path.is_dir() {
            for entry in std::fs::read_dir(&path)? {
                stack.push(entry?.path());
            }
        } else if path.extension().is_some_and(|e| e == "json")
            && let Ok(result) = load(&path)
        {
            results.push(result);
        }
    }
    results.sort_by(|a, b| {
        (&a.machine, &a.workload, &a.server, a.rep).cmp(&(
            &b.machine,
            &b.workload,
            &b.server,
            b.rep,
        ))
    });
    Ok(results)
}

/// Mean and sample standard deviation.
pub fn mean_sd(values: &[f64]) -> (f64, f64) {
    if values.is_empty() {
        return (f64::NAN, f64::NAN);
    }
    let n = values.len() as f64;
    let mean = values.iter().sum::<f64>() / n;
    if values.len() < 2 {
        return (mean, 0.0);
    }
    let var = values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / (n - 1.0);
    (mean, var.sqrt())
}

/// `chunkgen report`: a Markdown summary of results.
#[allow(clippy::too_many_lines, reason = "two tables built in one pass")]
pub fn report(results: &[ChunkgenResult]) -> String {
    let mut groups: BTreeMap<(String, String, String), Vec<&ChunkgenResult>> = BTreeMap::new();
    for r in results {
        groups
            .entry((r.machine.clone(), r.workload.clone(), r.server.clone()))
            .or_default()
            .push(r);
    }
    let mut text = String::from(
        "| machine | workload | server | n | seconds | chunks | chunks/s | CPU s | flush s | full on disk |\n\
         |---|---|---|---|---|---|---|---|---|---|\n",
    );
    let fmt = |(m, s): (f64, f64)| format!("{m:.2} ± {s:.2}");
    for ((machine, workload, server), runs) in &groups {
        let pick = |f: &dyn Fn(&ChunkgenResult) -> Option<f64>| -> Vec<f64> {
            runs.iter().filter_map(|r| f(r)).collect()
        };
        let seconds = pick(&|r| Some(r.seconds));
        let rate = pick(&|r| Some(r.chunks_per_second));
        let cpu = pick(&|r| r.cpu_seconds);
        let flush = pick(&|r| r.flush_seconds);
        let chunks: BTreeSet<u64> = runs.iter().map(|r| r.chunks).collect();
        let full: BTreeSet<String> = runs
            .iter()
            .filter_map(|r| r.disk.as_ref())
            .map(|d| match (d.received_full, d.square_full) {
                (Some(rf), _) => format!("{} ({rf} of received)", d.full),
                (None, Some(sf)) => format!("{} ({sf} in square)", d.full),
                _ => d.full.to_string(),
            })
            .collect();
        let _ = writeln!(
            text,
            "| {machine} | {workload} | {server} | {} | {} | {} | {} | {} | {} | {} |",
            runs.len(),
            fmt(mean_sd(&seconds)),
            chunks
                .iter()
                .map(u64::to_string)
                .collect::<Vec<_>>()
                .join("/"),
            fmt(mean_sd(&rate)),
            if cpu.is_empty() {
                "-".into()
            } else {
                fmt(mean_sd(&cpu))
            },
            if flush.is_empty() {
                "-".into()
            } else {
                fmt(mean_sd(&flush))
            },
            full.into_iter().collect::<Vec<_>>().join("; ")
        );
    }
    // Ratios and equivalence per machine and workload.
    let mut pairs: BTreeMap<(String, String), BTreeMap<String, Vec<&ChunkgenResult>>> =
        BTreeMap::new();
    for ((machine, workload, server), runs) in &groups {
        pairs
            .entry((machine.clone(), workload.clone()))
            .or_default()
            .insert(server.clone(), runs.clone());
    }
    text.push_str("\n| machine | workload | Paper s / Plank s | same chunks sent | centres |\n|---|---|---|---|---|\n");
    for ((machine, workload), servers) in &pairs {
        let (Some(paper), Some(plank)) = (servers.get("paper"), servers.get("plank")) else {
            continue;
        };
        let mean = |runs: &[&ChunkgenResult]| {
            mean_sd(&runs.iter().map(|r| r.seconds).collect::<Vec<_>>()).0
        };
        let sets: BTreeSet<&Vec<[i32; 2]>> = paper
            .iter()
            .chain(plank.iter())
            .map(|r| &r.received)
            .collect();
        let same = if paper
            .iter()
            .chain(plank.iter())
            .all(|r| r.received.is_empty())
        {
            "n/a".to_owned()
        } else if sets.len() == 1 {
            "yes".to_owned()
        } else {
            let a: BTreeSet<[i32; 2]> = paper[0].received.iter().copied().collect();
            let b: BTreeSet<[i32; 2]> = plank[0].received.iter().copied().collect();
            format!(
                "no: {} only Paper, {} only Plank ({} variants)",
                a.difference(&b).count(),
                b.difference(&a).count(),
                sets.len()
            )
        };
        let centres: BTreeSet<String> = paper
            .iter()
            .chain(plank.iter())
            .map(|r| format!("{}:{:?}", r.server, r.center))
            .collect();
        let _ = writeln!(
            text,
            "| {machine} | {workload} | {:.2} | {same} | {} |",
            mean(paper) / mean(plank),
            centres.into_iter().collect::<Vec<_>>().join(" ")
        );
    }
    text
}

fn unix_time() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// User plus system CPU seconds of a process (`/proc/<pid>/stat`, 100 ticks per second).
fn proc_cpu_seconds(pid: u32) -> Result<f64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
    let rest = stat.rsplit_once(')').context("odd /proc stat")?.1;
    let fields: Vec<&str> = rest.split_whitespace().collect();
    let num = |i: usize| -> Result<u64> {
        fields
            .get(i)
            .and_then(|f| f.parse().ok())
            .context("odd /proc stat field")
    };
    Ok((num(11)? + num(12)?) as f64 / 100.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunky_centre_is_parsed() {
        assert_eq!(
            parse_center("[Chunky] Center changed to 12.5, -40."),
            Some([12.5, -40.0])
        );
        assert_eq!(
            parse_center("[Chunky] Center changed to 0, 0."),
            Some([0.0, 0.0])
        );
        assert_eq!(parse_center("nothing"), None);
    }

    #[test]
    fn plank_pregen_time_comes_from_the_stamped_log() {
        let dir = std::env::temp_dir().join(format!("chunkgen-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("plank.log");
        std::fs::write(
            &log,
            "100.0 [12:00:00 INFO]: Selecting global world spawn...\n\
             100.5 [12:00:00 INFO]: Pregenerating 4225 chunks around the spawn (radius 32)...\n\
             101.0 [12:00:01 INFO]: Preparing spawn area: 40%\n\
             110.5 [12:00:10 INFO]: Time elapsed: 10500 ms\n",
        )
        .unwrap();
        let labels = Labels {
            server: "plank".into(),
            machine: "m".into(),
            workload: "w".into(),
            rep: 1,
        };
        let result = plank_pregen(&log, &labels).unwrap();
        assert_eq!(result.chunks, 4225);
        assert_eq!(result.radius, 32);
        assert!((result.seconds - 10.0).abs() < 1e-9);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn mean_and_sample_deviation() {
        let (m, s) = mean_sd(&[1.0, 2.0, 3.0]);
        assert!((m - 2.0).abs() < 1e-12);
        assert!((s - 1.0).abs() < 1e-12);
    }
}
