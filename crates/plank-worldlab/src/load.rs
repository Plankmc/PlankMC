//! `worldlab load`: tick-time under a scaled redstone/entity contraption.
//!
//! The server under test is started by the caller (a shell script, pinned to its CPUs) and
//! this command drives it over RCON: it applies the scenario's rules and settings frozen,
//! force-loads the scenario's area, places its builds with `setblock … strict` / `fill …
//! strict`, fires its trigger, then runs the scenario in windows of `window` game ticks and
//! reads `/tick query` after each one. It writes one JSON result per run, with the MSPT
//! mean/p50/p95/p99 over the windows, TPS, CPU milliseconds per tick and the resident set.
//!
//! The scenario file is the `ticks` format of `scenarios/` (see the README): the scaled
//! copies of `hopper-chain`, `observer-clock`, `piston-door`, `crop-farm` and a TNT field are
//! in `scenarios/bench/load/`. Nothing is compared here: the same scenario runs on Plank,
//! Paper and vanilla, and the ratios are taken between their results.
//!
//! Linux only (`/proc` gives CPU time and RSS), like the rest of the benchmarks.

#![allow(
    clippy::cast_precision_loss,
    reason = "durations and counts of a benchmark, far inside every range"
)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, ensure};
use plank_testkit::rcon::{Rcon, RconTarget};
use serde::{Deserialize, Serialize};

use crate::bench::{CLOCK_TICKS, parse_tick_query, proc_cpu, proc_rss};
use crate::ticks::{RULES, Scenario, parse_game_time};

/// How long the server may take to accept RCON.
const RCON_READY: Duration = Duration::from_secs(600);
/// The longest RCON command (a big `fill`, or a `tick step` of a heavy window).
const RCON_TIMEOUT: Duration = Duration::from_secs(600);
/// Frozen time after the chunks are force-loaded, for lighting and ticking areas to settle.
const SETTLE: Duration = Duration::from_secs(3);

/// Options of `worldlab load`.
#[derive(Debug, Clone)]
pub struct LoadOptions {
    /// The scenario.
    pub scenario: Scenario,
    /// RCON address of the running server.
    pub rcon: SocketAddr,
    /// RCON password.
    pub password: String,
    /// Server process id, for its CPU time and resident set.
    pub pid: Option<u32>,
    /// `plank`, `paper` or `vanilla`.
    pub server: String,
    /// Machine label.
    pub machine: String,
    /// Repetition within a block.
    pub rep: u32,
    /// Game ticks per `/tick query` sample.
    pub window: u32,
    /// Seconds of frozen settling after the builds, before the window.
    pub warmup: u32,
    /// Result file to write.
    pub out: PathBuf,
}

/// One `/tick query` sample.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    /// Game time when it was taken.
    pub game_time: i64,
    /// Seconds since the window started.
    pub wall: f64,
    /// Mean of the last 100 ticks, ms.
    pub mean: f64,
    /// P50, ms.
    pub p50: f64,
    /// P95, ms.
    pub p95: f64,
    /// P99, ms.
    pub p99: f64,
}

/// One load run's results.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoadResult {
    /// Scenario name.
    pub scenario: String,
    /// `plank`, `paper` or `vanilla`.
    pub server: String,
    /// Machine label.
    pub machine: String,
    /// Repetition within a block.
    pub rep: u32,
    /// Unix seconds at the start of the window.
    pub started: u64,
    /// Game ticks per sample.
    pub window: u32,
    /// The samples.
    pub samples: Vec<Sample>,
    /// Mean of the sample means, ms.
    pub mspt_mean: f64,
    /// Mean of the sample P50s, ms.
    pub mspt_p50: f64,
    /// Mean of the sample P95s, ms.
    pub mspt_p95: f64,
    /// Mean of the sample P99s, ms.
    pub mspt_p99: f64,
    /// Highest sample P99, ms.
    pub mspt_p99_max: f64,
    /// Game ticks per wall second over the window.
    pub tps: f64,
    /// Process CPU over the window, milliseconds per game tick.
    pub cpu_ms_per_tick: f64,
    /// Process CPU over the window, percent of one core.
    pub cpu_percent: f64,
    /// Mean resident set over the window, MiB.
    pub rss_mib: f64,
    /// Highest resident set over the window, MiB.
    pub rss_mib_max: f64,
    /// Wall seconds of the window.
    pub wall_seconds: f64,
    /// Game ticks executed in the window.
    pub game_ticks: i64,
    /// Builds sent, and their failures.
    pub builds: usize,
}

/// Splits `steps` into windows of `window` ticks (the last may be shorter).
pub fn windows_of(steps: u32, window: u32) -> Vec<u32> {
    let mut left = steps;
    let mut out = Vec::new();
    while left > 0 {
        let take = left.min(window.max(1));
        out.push(take);
        left -= take;
    }
    out
}

fn mean(values: impl IntoIterator<Item = f64>) -> f64 {
    let (sum, n) = values
        .into_iter()
        .fold((0.0, 0usize), |(s, n), v| (s + v, n + 1));
    if n == 0 { 0.0 } else { sum / n as f64 }
}

/// `worldlab load`: runs the scenario on the server and measures it (see the module docs).
#[allow(clippy::too_many_lines, reason = "the steps of one measured run")]
pub fn run(options: &LoadOptions) -> Result<LoadResult> {
    let scenario = &options.scenario;
    ensure!(options.window > 0, "`window` must be at least 1");
    let mut rcon =
        RconTarget::new(options.rcon, options.password.clone()).wait_ready(RCON_READY)?;
    rcon.set_timeout(RCON_TIMEOUT)?;
    let command = |rcon: &mut Rcon, command: &str| -> Result<String> {
        let reply = rcon
            .command(command)
            .with_context(|| format!("RCON `{command}`"))?;
        ensure!(
            !crate::entities::refused(&reply),
            "`{command}` answered `{}`",
            reply.trim()
        );
        Ok(reply)
    };

    for command_text in RULES
        .into_iter()
        .chain(["tick freeze"])
        .map(str::to_owned)
        .chain(scenario.settings_commands())
    {
        command(&mut rcon, &command_text)?;
    }

    // Force-load the compared square so the contraption ticks without a client.
    let area = scenario.area;
    let center = area.center();
    let radius = i32::try_from(area.radius).unwrap_or(i32::MAX);
    let chunks: Vec<crate::model::ChunkCoord> = (center.x - radius..=center.x + radius)
        .flat_map(|x| {
            (center.z - radius..=center.z + radius)
                .map(move |z| crate::model::ChunkCoord::new(x, z))
        })
        .collect();
    for rect in crate::bench::forceload_rects(&chunks) {
        command(
            &mut rcon,
            &format!(
                "forceload add {} {} {} {}",
                rect[0] * 16,
                rect[1] * 16,
                rect[2] * 16 + 15,
                rect[3] * 16 + 15
            ),
        )?;
    }
    std::thread::sleep(SETTLE);

    let mut builds = 0usize;
    for build in &scenario.builds {
        command(&mut rcon, &build.command())?;
        builds += 1;
    }
    command(&mut rcon, &scenario.trigger)?;
    if options.warmup > 0 {
        std::thread::sleep(Duration::from_secs(u64::from(options.warmup)));
    }

    let pid = options.pid;
    let cpu0 = pid.map(proc_cpu).transpose()?.map(|(cpu, _)| cpu);
    let started = Instant::now();
    let started_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let g0 = game_time(&mut rcon)?;
    let mut g = g0;
    let mut samples = Vec::new();
    let mut rss = Vec::new();
    for take in windows_of(scenario.steps, options.window) {
        command(&mut rcon, &format!("tick step {take}"))?;
        let target = g + i64::from(take);
        loop {
            g = game_time(&mut rcon)?;
            if g >= target {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        if let Some(pid) = pid {
            rss.push(proc_rss(pid)? as f64 / 1024.0);
        }
        let reply = command(&mut rcon, "tick query")?;
        let [mean_ms, p50, p95, p99] = parse_tick_query(&reply)
            .with_context(|| format!("`tick query` answered `{}`", reply.trim()))?;
        samples.push(Sample {
            game_time: g,
            wall: started.elapsed().as_secs_f64(),
            mean: mean_ms,
            p50,
            p95,
            p99,
        });
    }
    let wall = started.elapsed().as_secs_f64();
    let cpu1 = pid.map(proc_cpu).transpose()?.map(|(cpu, _)| cpu);
    let game_ticks = g - g0;
    let cpu_seconds = cpu0
        .zip(cpu1)
        .map_or(0.0, |(a, b)| (b - a) as f64 / CLOCK_TICKS);
    let result = LoadResult {
        scenario: scenario.name.clone(),
        server: options.server.clone(),
        machine: options.machine.clone(),
        rep: options.rep,
        started: started_unix,
        window: options.window,
        mspt_mean: mean(samples.iter().map(|s| s.mean)),
        mspt_p50: mean(samples.iter().map(|s| s.p50)),
        mspt_p95: mean(samples.iter().map(|s| s.p95)),
        mspt_p99: mean(samples.iter().map(|s| s.p99)),
        mspt_p99_max: samples.iter().map(|s| s.p99).fold(0.0, f64::max),
        tps: game_ticks as f64 / wall.max(f64::EPSILON),
        cpu_ms_per_tick: if game_ticks > 0 {
            cpu_seconds * 1000.0 / game_ticks as f64
        } else {
            0.0
        },
        cpu_percent: cpu_seconds / wall.max(f64::EPSILON) * 100.0,
        rss_mib: mean(rss.iter().copied()),
        rss_mib_max: rss.iter().copied().fold(0.0, f64::max),
        wall_seconds: wall,
        game_ticks,
        builds,
        samples,
    };
    if let Some(parent) = options.out.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&options.out, serde_json::to_string_pretty(&result)?)
        .with_context(|| format!("writing {}", options.out.display()))?;
    println!(
        "[load] {} on {}: MSPT mean {:.2} p95 {:.2} p99 {:.2}, TPS {:.2}, CPU {:.2} ms/tick, RSS {:.0} MiB",
        result.scenario,
        result.server,
        result.mspt_mean,
        result.mspt_p95,
        result.mspt_p99,
        result.tps,
        result.cpu_ms_per_tick,
        result.rss_mib
    );
    Ok(result)
}

fn game_time(rcon: &mut Rcon) -> Result<i64> {
    let reply = rcon.command("time query gametime")?;
    parse_game_time(&reply)
        .with_context(|| format!("`time query gametime` answered `{}`", reply.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_split_into_windows() {
        assert_eq!(windows_of(300, 100), vec![100, 100, 100]);
        assert_eq!(windows_of(250, 100), vec![100, 100, 50]);
        assert_eq!(windows_of(1, 100), vec![1]);
        assert_eq!(windows_of(0, 100), Vec::<u32>::new());
        assert_eq!(windows_of(5, 0), vec![1, 1, 1, 1, 1]);
    }

    #[test]
    fn the_shipped_load_scenarios_parse() {
        let dir = crate::ticks::scenarios_dir().join("bench").join("load");
        for name in [
            "load-hopper-chain.txt",
            "load-observer-clocks.txt",
            "load-piston-doors.txt",
            "load-crop-farm.txt",
            "load-tnt-field.txt",
        ] {
            let scenario =
                Scenario::load(&dir.join(name)).unwrap_or_else(|e| panic!("{name}: {e:#}"));
            assert!(!scenario.builds.is_empty(), "{name}");
            assert!(scenario.steps > 0, "{name}");
        }
    }

    #[test]
    fn a_load_result_round_trips() {
        let result = LoadResult {
            scenario: "s".into(),
            server: "plank".into(),
            machine: "m".into(),
            rep: 1,
            started: 0,
            window: 100,
            samples: vec![Sample {
                game_time: 100,
                wall: 5.0,
                mean: 10.0,
                p50: 9.0,
                p95: 14.0,
                p99: 18.0,
            }],
            mspt_mean: 10.0,
            mspt_p50: 9.0,
            mspt_p95: 14.0,
            mspt_p99: 18.0,
            mspt_p99_max: 18.0,
            tps: 20.0,
            cpu_ms_per_tick: 12.0,
            cpu_percent: 240.0,
            rss_mib: 100.0,
            rss_mib_max: 110.0,
            wall_seconds: 5.0,
            game_ticks: 100,
            builds: 3,
        };
        let text = serde_json::to_string(&result).unwrap();
        assert_eq!(serde_json::from_str::<LoadResult>(&text).unwrap(), result);
    }
}
