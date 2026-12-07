//! Small shared helpers: paths, timestamps, argument parsers and the async runtime.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};

use crate::model::ChunkCoord;
use crate::settings::ColumnPos;

/// The workspace root (two levels above this crate's manifest).
pub fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .map_or_default(PathBuf::from)
}

/// `docs/known-differences.md` of the workspace.
pub fn default_known_differences() -> PathBuf {
    workspace_root().join("docs").join("known-differences.md")
}

/// `target/worldlab/<timestamp>/` of the workspace (not created).
pub fn default_run_dir() -> PathBuf {
    workspace_root()
        .join("target")
        .join("worldlab")
        .join(timestamp())
}

/// Seconds since the Unix epoch.
fn unix_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// Civil UTC date and time `(year, month, day, hour, minute, second)` of a Unix time
/// (Howard Hinnant's `civil_from_days`).
fn civil(seconds: i64) -> (i64, i64, i64, i64, i64, i64) {
    let days = seconds.div_euclid(86_400);
    let rest = seconds.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day, rest / 3600, rest % 3600 / 60, rest % 60)
}

/// The current UTC time as `YYYYMMDD-HHMMSS` (directory names).
pub fn timestamp() -> String {
    let (y, mo, d, h, mi, s) = civil(unix_seconds());
    format!("{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}")
}

/// The current UTC time as RFC 3339 (`2026-11-14T21:13:33Z`), for reports.
pub fn now_rfc3339() -> String {
    let (y, mo, d, h, mi, s) = civil(unix_seconds());
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}Z")
}

/// Whether a process with this id is running: `Some(false)` only when the system says there
/// is none, `None` when it could not be checked (callers treat that as alive). Uses `tasklist`
/// on Windows and `kill -0` elsewhere (no unsafe code).
pub fn process_alive(pid: u32) -> Option<bool> {
    if pid == std::process::id() {
        return Some(true);
    }
    #[cfg(windows)]
    {
        let output = std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        // `"image.exe","1234","Console","1","10.000 K"` per process; otherwise an
        // informational (localized) line without quotes.
        let wanted = pid.to_string();
        let text = String::from_utf8_lossy(&output.stdout);
        Some(text.lines().any(|line| {
            line.split(',').nth(1).map(|f| f.trim().trim_matches('"')) == Some(&wanted)
        }))
    }
    #[cfg(not(windows))]
    {
        let output = std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .output()
            .ok()?;
        if output.status.success() {
            return Some(true);
        }
        let stderr = String::from_utf8_lossy(&output.stderr).to_ascii_lowercase();
        // EPERM: it exists but belongs to someone else.
        Some(!stderr.contains("no such process"))
    }
}

/// A current-thread Tokio runtime with I/O and timers (drives the testkit client).
pub fn runtime() -> Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("creating the Tokio runtime")
}

/// A Tokio runtime with its own worker threads, for clients spawned as background tasks
/// ([`plank_testkit::bench_bot::BenchBot::run`]) while the calling thread sleeps or blocks on
/// RCON. A current-thread runtime only polls its tasks inside `block_on`, so a spawned client
/// would answer no keep-alive and the server would drop its player after about 30 seconds.
pub fn background_runtime() -> Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .context("creating the Tokio runtime")
}

fn numbers<T: std::str::FromStr>(text: &str, what: &str) -> Result<Vec<T>, String> {
    text.split(',')
        .map(|part| {
            part.trim()
                .parse::<T>()
                .map_err(|_| format!("invalid {what} `{text}`"))
        })
        .collect()
}

/// Parses a `--dimension` value into a vanilla dimension id (CLI value parser).
pub fn parse_dimension_arg(text: &str) -> Result<String, String> {
    crate::settings::parse_dimension(text)
        .map(str::to_owned)
        .ok_or_else(|| format!("`{text}` is not a dimension: use overworld, the_nether or the_end"))
}

/// Parses a chunk coordinate `x,z` (CLI value parser).
pub fn parse_chunk_coord(text: &str) -> Result<ChunkCoord, String> {
    match numbers::<i32>(text, "chunk coordinate")?.as_slice() {
        [x, z] => Ok(ChunkCoord::new(*x, *z)),
        _ => Err(format!("expected `x,z`, got `{text}`")),
    }
}

/// Parses block columns `x,z;x,z;...` (CLI value parser). An empty string is no column.
pub fn parse_columns(text: &str) -> Result<Vec<ColumnPos>, String> {
    text.split(';')
        .filter(|part| !part.trim().is_empty())
        .map(parse_column)
        .collect()
}

/// Parses one block column `x,z` (CLI value parser; `--positions` splits on `;` first).
pub fn parse_column(text: &str) -> Result<ColumnPos, String> {
    match numbers::<i32>(text, "block column")?.as_slice() {
        [x, z] => Ok(ColumnPos { x: *x, z: *z }),
        _ => Err(format!("expected `x,z`, got `{text}`")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_tasks_run_while_the_caller_sleeps() {
        // The spawning runs spawn their clients and then wait with `std::thread::sleep`: the
        // clients must keep answering the server meanwhile.
        let ticks = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let background = background_runtime().unwrap();
        let counter = std::sync::Arc::clone(&ticks);
        let task = background.spawn(async move {
            loop {
                counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        });
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(ticks.load(std::sync::atomic::Ordering::Relaxed) >= 5);
        task.abort();
        // The current-thread runtime, used before, leaves a spawned task idle.
        let idle = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let current = runtime().unwrap();
        let counter = std::sync::Arc::clone(&idle);
        let _task = current.spawn(async move {
            counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        });
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert_eq!(idle.load(std::sync::atomic::Ordering::Relaxed), 0);
    }

    #[test]
    fn civil_dates() {
        assert_eq!(civil(0), (1970, 1, 1, 0, 0, 0));
        // 2026-11-14 21:13:33 UTC (a region file timestamp from the M3 research).
        assert_eq!(civil(1_794_690_813), (2026, 11, 14, 21, 13, 33));
        assert_eq!(civil(-1), (1969, 12, 31, 23, 59, 59));
    }

    #[test]
    fn processes_are_found() {
        assert_eq!(process_alive(std::process::id()), Some(true));
        // A child that has exited (and whose handle is closed) is gone.
        let pid = {
            let mut child = if cfg!(windows) {
                std::process::Command::new("cmd")
                    .args(["/C", "exit 0"])
                    .spawn()
                    .unwrap()
            } else {
                std::process::Command::new("true").spawn().unwrap()
            };
            child.wait().unwrap();
            child.id()
        };
        assert_eq!(process_alive(pid), Some(false));
        // A running child is found.
        let mut sleeper = if cfg!(windows) {
            std::process::Command::new("ping")
                .args(["-n", "30", "127.0.0.1"])
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap()
        } else {
            std::process::Command::new("sleep")
                .arg("30")
                .spawn()
                .unwrap()
        };
        assert_eq!(process_alive(sleeper.id()), Some(true));
        sleeper.kill().unwrap();
        sleeper.wait().unwrap();
    }

    #[test]
    fn parsers() {
        assert_eq!(parse_chunk_coord("-3, 4"), Ok(ChunkCoord::new(-3, 4)));
        assert!(parse_chunk_coord("1").is_err());
        assert_eq!(
            parse_columns("100,-20;0,0").unwrap(),
            vec![ColumnPos { x: 100, z: -20 }, ColumnPos { x: 0, z: 0 }]
        );
        assert!(parse_columns("").unwrap().is_empty());
        assert_eq!(parse_column("-7,3"), Ok(ColumnPos { x: -7, z: 3 }));
        assert!(parse_column("1,2,3").is_err());
    }
}
