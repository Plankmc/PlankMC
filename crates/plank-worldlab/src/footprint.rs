//! `worldlab bench footprint`: start-up time, idle memory and CPU, and the cost of idle
//! players, of one server (Plank, Paper or vanilla) with the same settings.
//!
//! One run does, on an empty folder:
//!
//! 1. a fresh start (a new normal world): wall time from the start of the process (a container:
//!    `docker start`) to the `Done` line, the time the server itself reports, then an idle
//!    window;
//! 2. a clean stop and a second start on the same folder (an existing world): the same
//!    numbers;
//! 3. `bots` bots join and stand still (they answer keep-alives and send client ticks);
//!    after a settling pause the same window is measured again, with `/tick query` samples.
//!
//! Idle windows read the resident set every second and the process CPU time at both ends of
//! the second half (the first half still holds start-up work such as spawn-area chunks, which
//! the run also reports as the CPU used since the process began). The servers run with
//! `pause-when-empty-seconds=-1`, so an empty server keeps ticking.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "durations and counters of a benchmark, far inside every range"
)]

use std::fmt::Write as _;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail, ensure};
use plank_testkit::bench_bot::{BenchBot, BotControl, Walk};
use plank_testkit::paper::{PaperProps, THROWAWAY_RCON_PASSWORD, ThrowawayExtras, ThrowawayPaper};
use plank_testkit::rcon::{Rcon, RconTarget};
use serde::{Deserialize, Serialize};

use crate::bench::{
    CLOCK_TICKS, START_TIMEOUT, Server, docker, free_port, game_time, parse_tick_query, proc_cpu,
    proc_rss, vanilla_runtime,
};

/// The seed of the world (the same as the benchmark scenarios').
const SEED: i64 = 1_234_567_890;

/// Options of `bench footprint`.
#[derive(Debug, Clone)]
pub struct FootprintOptions {
    /// The server.
    pub server: Server,
    /// A label for the machine (goes into the results).
    pub machine: String,
    /// Where the result file and the work folder go.
    pub out: PathBuf,
    /// The `plank` binary (a wrapper that pins it is fine).
    pub plank_bin: Option<PathBuf>,
    /// Seconds of an idle window.
    pub idle_secs: u64,
    /// Idle bots to join after the two starts (0: none).
    pub bots: u32,
    /// `view-distance` and `simulation-distance`.
    pub view_distance: u8,
    /// The JVM heap of the containers (`MEMORY`).
    pub memory: String,
}

/// One start and the idle window after it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Boot {
    /// Seconds from the start of the process (a container: `docker start`) to the `Done` line.
    pub wall_seconds: f64,
    /// The seconds the server's own `Done (...)` line reports.
    pub done_seconds: Option<f64>,
    /// Resident set at the end of the idle window, MiB.
    pub rss_mib: f64,
    /// Mean resident set over the window, MiB.
    pub rss_mean_mib: f64,
    /// Process CPU seconds from the start of the process to the end of the window.
    pub cpu_total_seconds: f64,
    /// Process CPU over the second half of the window, percent of one core.
    pub idle_cpu_percent: f64,
    /// Process threads at the end of the window.
    pub threads: u64,
    /// Game ticks per wall second over the second half of the window.
    pub tps: f64,
}

/// The window with idle bots joined.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BotsPhase {
    /// Bots that joined.
    pub bots: u32,
    /// Seconds the joins took.
    pub join_seconds: f64,
    /// Bots still connected at the end of the window.
    pub bots_alive: u32,
    /// Resident set at the end of the window, MiB.
    pub rss_mib: f64,
    /// Mean resident set over the window, MiB.
    pub rss_mean_mib: f64,
    /// Process CPU over the window, percent of one core.
    pub cpu_percent: f64,
    /// Game ticks per wall second over the window.
    pub tps: f64,
    /// Mean of the `/tick query` means, ms.
    pub mspt_mean: f64,
    /// Mean of the `/tick query` P95s, ms.
    pub mspt_p95: f64,
    /// Mean of the `/tick query` P99s, ms.
    pub mspt_p99: f64,
    /// `/tick query` samples taken.
    pub samples: usize,
}

/// One run's results.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FootprintResult {
    /// `paper`, `plank` or `vanilla`.
    pub server: Server,
    /// The machine label.
    pub machine: String,
    /// Paper's build, vanilla's jar or Plank's binary.
    pub version: String,
    /// Unix seconds at the start of the run.
    pub started: u64,
    /// Seconds of an idle window.
    pub idle_secs: u64,
    /// The fresh start (a new world).
    pub fresh: Boot,
    /// The second start (the world the first one saved).
    pub existing: Boot,
    /// The window with idle bots, if asked for.
    pub with_bots: Option<BotsPhase>,
}

/// The `server.properties` entries of the run, besides the ports and RCON.
fn properties(options: &FootprintOptions) -> Vec<(&'static str, String)> {
    vec![
        ("online-mode", "false".to_owned()),
        ("enforce-secure-profile", "false".to_owned()),
        ("level-name", "world".to_owned()),
        ("level-type", "minecraft:normal".to_owned()),
        ("level-seed", SEED.to_string()),
        ("view-distance", options.view_distance.to_string()),
        ("simulation-distance", options.view_distance.to_string()),
        ("allow-nether", "false".to_owned()),
        ("generate-structures", "true".to_owned()),
        ("max-players", (options.bots + 5).to_string()),
        ("spawn-protection", "0".to_owned()),
        ("allow-flight", "true".to_owned()),
        ("pause-when-empty-seconds", "-1".to_owned()),
        ("network-compression-threshold", "256".to_owned()),
        ("sync-chunk-writes", "true".to_owned()),
    ]
}

/// The seconds in the last `Done (12.345s)!` line of a server log.
pub fn parse_done_seconds(log: &str) -> Option<f64> {
    let line = log.lines().rev().find(|l| l.contains("Done ("))?;
    let rest = &line[line.find("Done (")? + "Done (".len()..];
    let digits: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    digits.parse().ok()
}

/// A started server.
enum Started {
    Container(ThrowawayPaper),
    Plank {
        child: Child,
        dir: PathBuf,
        bin: PathBuf,
        game_port: u16,
        rcon_port: u16,
        boots: u32,
    },
}

impl Started {
    fn pid(&self) -> Result<u32> {
        match self {
            Self::Plank { child, .. } => Ok(child.id()),
            Self::Container(paper) => {
                let out = docker(&["top", paper.id(), "-eo", "pid,comm"])?;
                out.lines()
                    .find_map(|l| {
                        let mut words = l.split_whitespace();
                        let pid = words.next()?.parse::<u32>().ok()?;
                        (words.next()? == "java").then_some(pid)
                    })
                    .context("no java process in the container")
            }
        }
    }

    fn addresses(&self) -> Result<(SocketAddr, RconTarget)> {
        match self {
            Self::Plank {
                game_port,
                rcon_port,
                ..
            } => Ok((
                SocketAddr::from(([127, 0, 0, 1], *game_port)),
                RconTarget::new(
                    SocketAddr::from(([127, 0, 0, 1], *rcon_port)),
                    THROWAWAY_RCON_PASSWORD,
                ),
            )),
            Self::Container(paper) => {
                let ip = docker(&[
                    "inspect",
                    "-f",
                    "{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}",
                    paper.id(),
                ])?;
                let ip: std::net::IpAddr = ip
                    .trim()
                    .parse()
                    .with_context(|| format!("container address {ip:?}"))?;
                Ok((
                    SocketAddr::new(ip, 25565),
                    RconTarget::new(SocketAddr::new(ip, 25575), THROWAWAY_RCON_PASSWORD),
                ))
            }
        }
    }

    /// The current run's log.
    fn log(&self) -> String {
        match self {
            Self::Plank { dir, boots, .. } => {
                std::fs::read_to_string(dir.join(format!("stdout-{boots}.log"))).unwrap_or_default()
            }
            Self::Container(paper) => paper.log().unwrap_or_default(),
        }
    }

    /// Stops the server cleanly and starts it again on the same folder; returns the wall time
    /// of the start.
    fn restart(&mut self, rcon: &mut Rcon) -> Result<Duration> {
        match self {
            Self::Container(paper) => paper.stop_and_boot(),
            Self::Plank {
                child,
                dir,
                bin,
                boots,
                ..
            } => {
                let _ = rcon.command("stop");
                let deadline = Instant::now() + Duration::from_secs(180);
                while Instant::now() < deadline {
                    if child.try_wait()?.is_some() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(250));
                }
                if child.try_wait()?.is_none() {
                    let _ = child.kill();
                    let _ = child.wait();
                    bail!("plank did not stop within 180 s");
                }
                *boots += 1;
                let started = Instant::now();
                *child = spawn_plank(dir, bin, *boots)?;
                wait_done_in_log(child, &dir.join(format!("stdout-{boots}.log")))?;
                Ok(started.elapsed())
            }
        }
    }

    fn stop(self, rcon: Option<&mut Rcon>) {
        match self {
            Self::Container(paper) => drop(paper),
            Self::Plank { mut child, .. } => {
                if let Some(rcon) = rcon {
                    let _ = rcon.command("stop");
                }
                let deadline = Instant::now() + Duration::from_secs(120);
                while Instant::now() < deadline {
                    if let Ok(Some(_)) = child.try_wait() {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(250));
                }
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

/// Starts Plank on `dir` (its log goes to `stdout-<boots>.log`).
fn spawn_plank(dir: &Path, bin: &Path, boots: u32) -> Result<Child> {
    // Every (re)start accepts the EULA, as a real server folder must.
    std::fs::write(dir.join("eula.txt"), "eula=true\n")?;
    let log = std::fs::File::create(dir.join(format!("stdout-{boots}.log")))?;
    Command::new(bin)
        .arg("--dir")
        .arg(dir)
        .arg("--nogui")
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .spawn()
        .with_context(|| format!("starting {}", bin.display()))
}

/// Waits until `log` holds a `Done (` line, failing when the process exits first.
fn wait_done_in_log(child: &mut Child, log: &Path) -> Result<()> {
    let deadline = Instant::now() + START_TIMEOUT;
    loop {
        if std::fs::read_to_string(log).is_ok_and(|text| text.contains("Done (")) {
            return Ok(());
        }
        if let Some(status) = child.try_wait()? {
            bail!("the server exited before it was ready ({status})");
        }
        ensure!(Instant::now() < deadline, "no `Done` line within 300 s");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Starts the server on an empty folder; returns it with the wall time of the start.
fn start_fresh(options: &FootprintOptions, work: &Path) -> Result<(Started, Duration, String)> {
    let empty = work.join("empty");
    std::fs::create_dir_all(&empty)?;
    match options.server {
        Server::Paper | Server::Vanilla => {
            let mut props =
                PaperProps::normal(options.view_distance).with_env("MEMORY", &options.memory);
            props.seed = SEED;
            props.simulation_distance = options.view_distance;
            for (key, value) in properties(options) {
                props = props.with(key, &value);
            }
            if options.server == Server::Vanilla {
                let (dir, jar) = vanilla_runtime()?;
                props = props.with_vanilla(&dir, &jar);
            }
            let paper = ThrowawayPaper::start_with(&empty, &props, &ThrowawayExtras::default())?;
            let wall = paper.last_boot();
            let version = paper.build().to_owned();
            Ok((Started::Container(paper), wall, version))
        }
        Server::Plank => {
            let bin = options
                .plank_bin
                .clone()
                .context("--plank-bin is required for the plank server")?;
            ensure!(bin.is_file(), "no plank binary at {}", bin.display());
            let dir = work.join("plank");
            if dir.exists() {
                std::fs::remove_dir_all(&dir)?;
            }
            std::fs::create_dir_all(&dir)?;
            let game_port = free_port()?;
            let rcon_port = free_port()?;
            let mut text = format!(
                "server-ip=127.0.0.1\nserver-port={game_port}\nenable-rcon=true\n\
                 rcon.port={rcon_port}\nrcon.password={THROWAWAY_RCON_PASSWORD}\ngamemode=survival\n"
            );
            for (key, value) in properties(options) {
                let _ = writeln!(text, "{key}={value}");
            }
            std::fs::write(dir.join("server.properties"), text)?;
            std::fs::write(dir.join("plank.toml"), "[levels]\nallow-end = false\n")?;
            let started = Instant::now();
            let mut child = spawn_plank(&dir, &bin, 1)?;
            wait_done_in_log(&mut child, &dir.join("stdout-1.log"))?;
            let wall = started.elapsed();
            let version = bin.display().to_string();
            Ok((
                Started::Plank {
                    child,
                    dir,
                    bin,
                    game_port,
                    rcon_port,
                    boots: 1,
                },
                wall,
                version,
            ))
        }
    }
}

/// CPU seconds and threads of a process.
fn cpu_seconds(pid: u32) -> Result<(f64, u64)> {
    let (ticks, threads) = proc_cpu(pid)?;
    Ok((ticks as f64 / CLOCK_TICKS, threads))
}

/// The idle window after a start.
fn idle_window(
    pid: u32,
    rcon: &mut Rcon,
    secs: u64,
    wall: Duration,
    done_seconds: Option<f64>,
) -> Result<Boot> {
    let half = Duration::from_secs((secs / 2).max(1));
    let end = Duration::from_secs(secs.max(2));
    let begun = Instant::now();
    let mut rss = Vec::new();
    let mut mid: Option<(f64, i64, Instant)> = None;
    loop {
        let elapsed = begun.elapsed();
        rss.push(proc_rss(pid)? as f64 / 1024.0);
        if mid.is_none() && elapsed >= half {
            mid = Some((cpu_seconds(pid)?.0, game_time(rcon)?, Instant::now()));
        }
        if elapsed >= end {
            break;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    let (cpu_end, threads) = cpu_seconds(pid)?;
    let g_end = game_time(rcon)?;
    let (cpu_mid, g_mid, t_mid) = mid.context("the idle window had no midpoint")?;
    let seconds = t_mid.elapsed().as_secs_f64().max(1e-9);
    Ok(Boot {
        wall_seconds: wall.as_secs_f64(),
        done_seconds,
        rss_mib: rss.last().copied().unwrap_or_default(),
        rss_mean_mib: rss.iter().sum::<f64>() / rss.len() as f64,
        cpu_total_seconds: cpu_end,
        idle_cpu_percent: (cpu_end - cpu_mid) / seconds * 100.0,
        threads,
        tps: (g_end - g_mid) as f64 / seconds,
    })
}

/// Joins `options.bots` bots, lets the server settle (60 s, while the join chunks are generated) and measures one window.
fn bots_phase(
    options: &FootprintOptions,
    pid: u32,
    addr: SocketAddr,
    rcon: &mut Rcon,
) -> Result<BotsPhase> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let joined = Instant::now();
    let mut controls = Vec::new();
    let mut handles = Vec::new();
    for index in 0..options.bots {
        let name = format!("Idle{index:02}");
        let bot = runtime
            .block_on(BenchBot::join(addr, &name))
            .with_context(|| format!("bot {name} joining"))?;
        let control = Arc::new(BotControl::default());
        let walk = Walk::along_x([0.0, 64.0, 0.0], 0.0, 0.0);
        handles.push(runtime.spawn(bot.run(walk, Arc::clone(&control))));
        controls.push(control);
    }
    let join_seconds = joined.elapsed().as_secs_f64();
    println!(
        "[footprint] {} bots joined in {join_seconds:.1} s",
        options.bots
    );
    std::thread::sleep(Duration::from_secs(60));
    let window = options.idle_secs.max(10);
    let begun = Instant::now();
    let (cpu0, _) = cpu_seconds(pid)?;
    let g0 = game_time(rcon)?;
    let mut rss = Vec::new();
    let mut tick_samples: Vec<[f64; 4]> = Vec::new();
    let mut next_query = Duration::from_secs(5);
    while begun.elapsed() < Duration::from_secs(window) {
        rss.push(proc_rss(pid)? as f64 / 1024.0);
        if begun.elapsed() >= next_query {
            let reply = rcon.command("tick query")?;
            if let Some(sample) = parse_tick_query(&reply) {
                tick_samples.push(sample);
            }
            next_query += Duration::from_secs(10);
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    let seconds = begun.elapsed().as_secs_f64();
    let (cpu1, _) = cpu_seconds(pid)?;
    let g1 = game_time(rcon)?;
    let alive = handles.iter().filter(|h| !h.is_finished()).count() as u32;
    for control in &controls {
        control.stop.store(true, Ordering::Relaxed);
    }
    drop(runtime);
    let mean = |i: usize| -> f64 {
        if tick_samples.is_empty() {
            0.0
        } else {
            tick_samples.iter().map(|s| s[i]).sum::<f64>() / tick_samples.len() as f64
        }
    };
    Ok(BotsPhase {
        bots: options.bots,
        join_seconds,
        bots_alive: alive,
        rss_mib: rss.last().copied().unwrap_or_default(),
        rss_mean_mib: rss.iter().sum::<f64>() / rss.len().max(1) as f64,
        cpu_percent: (cpu1 - cpu0) / seconds * 100.0,
        tps: (g1 - g0) as f64 / seconds,
        mspt_mean: mean(0),
        mspt_p95: mean(2),
        mspt_p99: mean(3),
        samples: tick_samples.len(),
    })
}

/// `bench footprint`: see the module documentation; also writes
/// `<out>/footprint-<server>-<machine>-<unix time>.json`.
pub fn run(options: &FootprintOptions) -> Result<FootprintResult> {
    let out = std::path::absolute(&options.out)?;
    let work = out.join(format!("work-footprint-{}", options.server.label()));
    if work.exists() {
        std::fs::remove_dir_all(&work)?;
    }
    std::fs::create_dir_all(&work)?;
    let started = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    println!(
        "[footprint] {} on {}: fresh start",
        options.server.label(),
        options.machine
    );
    let (mut server, wall, version) = start_fresh(options, &work)?;
    let (_, target) = server.addresses()?;
    let mut rcon = target.wait_ready(START_TIMEOUT)?;
    let done = parse_done_seconds(&server.log());
    let fresh = idle_window(server.pid()?, &mut rcon, options.idle_secs, wall, done)?;
    println!("[footprint] fresh: {fresh:?}");

    println!("[footprint] restart on the saved world");
    let wall = server.restart(&mut rcon)?;
    let (_, target) = server.addresses()?;
    let mut rcon = target.wait_ready(START_TIMEOUT)?;
    let done = parse_done_seconds(&server.log());
    let existing = idle_window(server.pid()?, &mut rcon, options.idle_secs, wall, done)?;
    println!("[footprint] existing: {existing:?}");

    let with_bots = if options.bots > 0 {
        let (addr, _) = server.addresses()?;
        let phase = bots_phase(options, server.pid()?, addr, &mut rcon);
        match phase {
            Ok(phase) => {
                println!("[footprint] bots: {phase:?}");
                Some(phase)
            }
            Err(e) => {
                server.stop(Some(&mut rcon));
                return Err(e);
            }
        }
    } else {
        None
    };
    server.stop(Some(&mut rcon));
    let result = FootprintResult {
        server: options.server,
        machine: options.machine.clone(),
        version,
        started,
        idle_secs: options.idle_secs,
        fresh,
        existing,
        with_bots,
    };
    let file = out.join(format!(
        "footprint-{}-{}-{started}.json",
        options.server.label(),
        options.machine
    ));
    std::fs::write(&file, serde_json::to_string_pretty(&result)?)?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn done_seconds_come_from_the_last_done_line() {
        let log = "[10:00:00] Done preparing level \"world\" (1.685s)\n\
                   [10:00:01] Done (9.938s)! For help, type \"help\"\n\
                   [10:05:00] Done (7.512s)! For help, type \"help\"\n";
        assert_eq!(parse_done_seconds(log), Some(7.512));
        assert_eq!(parse_done_seconds("nothing"), None);
        assert_eq!(parse_done_seconds("Done (x)!"), None);
    }

    #[test]
    fn properties_follow_the_options() {
        let options = FootprintOptions {
            server: Server::Vanilla,
            machine: "m".to_owned(),
            out: PathBuf::from("."),
            plank_bin: None,
            idle_secs: 60,
            bots: 50,
            view_distance: 10,
            memory: "2G".to_owned(),
        };
        let props = properties(&options);
        let get = |k: &str| {
            props
                .iter()
                .find(|(key, _)| *key == k)
                .map(|(_, v)| v.clone())
        };
        assert_eq!(get("max-players").as_deref(), Some("55"));
        assert_eq!(get("view-distance").as_deref(), Some("10"));
        assert_eq!(get("simulation-distance").as_deref(), Some("10"));
        assert_eq!(get("pause-when-empty-seconds").as_deref(), Some("-1"));
    }
}
