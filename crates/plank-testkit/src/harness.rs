//! Starting the servers under test.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use plank_app::ServerSettings;
use plank_net::NetSettings;
use plank_server::{LaunchConfig, RunningServer, launch};
use plank_types::GameMode;

/// Address of the Paper reference server started by `docker/paper/compose.yml`.
pub const PAPER_ADDR: &str = "127.0.0.1:25566";

/// The settings the Paper reference container uses, applied to Plank.
pub fn reference_settings() -> ServerSettings {
    ServerSettings {
        online_mode: false,
        enforce_secure_profile: false,
        game_mode: GameMode::Survival,
        seed: 1_234_567_890,
        ..ServerSettings::default()
    }
}

/// Starts Plank in-process on an ephemeral port with the reference settings.
pub fn start_plank(compression_threshold: Option<usize>) -> Result<RunningServer> {
    launch(LaunchConfig {
        settings: reference_settings(),
        net: NetSettings {
            bind: "127.0.0.1:0".parse()?,
            compression_threshold,
        },
    })
}

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .map_or_default(PathBuf::from)
}

/// Starts (or reuses) the Paper reference container and waits until it is healthy.
pub fn ensure_paper() -> Result<SocketAddr> {
    let compose = workspace_root()
        .join("docker")
        .join("paper")
        .join("compose.yml");
    let status = Command::new("docker")
        .args(["compose", "-f"])
        .arg(&compose)
        .args(["up", "-d", "--wait", "--wait-timeout", "600"])
        .status()
        .context("running docker compose (is Docker running?)")?;
    if !status.success() {
        bail!("docker compose up failed with {status}");
    }
    let addr: SocketAddr = PAPER_ADDR.parse()?;
    let deadline = Instant::now() + Duration::from_secs(120);
    while std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(2)).is_err() {
        if Instant::now() > deadline {
            bail!("Paper did not open {addr}");
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    Ok(addr)
}
