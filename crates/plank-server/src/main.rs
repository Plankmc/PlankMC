//! The `plank` executable.

use std::io::BufRead;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

use anyhow::Result;
use clap::Parser;
use plank_app::ConsoleInput;
use plank_server::world_copy::{self, StdinPrompt, WorldCopyFlag};
use plank_server::{LaunchConfig, launch_cancellable, logging};
use tracing::{error, info};

/// Plank: a Minecraft: Java Edition server written in Rust.
#[derive(Parser)]
#[command(version, about)]
struct Args {
    /// Server directory (holds server.properties, logs/ and worlds).
    #[arg(long, default_value = ".")]
    dir: PathBuf,
    /// Override `server-port`.
    #[arg(long)]
    port: Option<u16>,
    /// Override `[world] game-version` from `plank.toml` (26.3 or 26.4).
    #[arg(long, value_name = "26.3|26.4")]
    game_version: Option<plank_data::GameVersion>,
    /// What to do when the world needs a copy before it can run (v1.0: it uses data packs):
    /// `yes` copies it and starts on the copy, `no` stops. Overrides `plank.toml`; without it
    /// the console asks, and a non-interactive start acts as `no`.
    #[arg(long, value_name = "yes|no")]
    world_copy: Option<WorldCopyFlag>,
    /// Accepted for compatibility with Paper start scripts; Plank never opens a GUI.
    #[arg(long)]
    nogui: bool,
}

/// Pins the glibc malloc arena count and trim threshold before any other thread starts.
///
/// glibc lets each thread claim its own arena (up to 8 per online CPU by default) and keeps
/// freed pages at each heap top until the trim threshold (128 KiB by default), so the pages
/// a join or generation burst touched stay resident in every arena long after the burst.
/// Capping the arenas at two measured about 26-36 MiB less resident memory at 50 idle
/// players (see `docs/benchmarks.md`). An operator's `MALLOC_ARENA_MAX` or
/// `MALLOC_TRIM_THRESHOLD_` environment value always wins: those are glibc's own knobs and
/// are left untouched when set. Elsewhere (non-Linux, non-glibc) this does nothing.
#[allow(
    unsafe_code,
    reason = "mallopt is the only way to set glibc arena limits"
)]
fn tune_allocator() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        // SAFETY: mallopt with these parameters only records integers glibc reads when it
        // creates arenas and trims heaps; it takes no pointers and cannot fail unsafely.
        unsafe {
            if std::env::var_os("MALLOC_ARENA_MAX").is_none() {
                libc::mallopt(libc::M_ARENA_MAX, 2);
            }
            if std::env::var_os("MALLOC_TRIM_THRESHOLD_").is_none() {
                libc::mallopt(libc::M_TRIM_THRESHOLD, 128 * 1024);
            }
        }
    }
}

fn main() -> Result<()> {
    tune_allocator();
    let args = Args::parse();
    std::fs::create_dir_all(&args.dir)?;
    let _log_guard = logging::init(&args.dir)?;

    let mut config = match LaunchConfig::load(&args.dir) {
        Ok(config) => config,
        Err(e) => {
            error!("Failed to load server.properties: {e:#}");
            return Err(e);
        }
    };
    if let Some(port) = args.port {
        config.net.bind.set_port(port);
    }
    if let Some(version) = args.game_version {
        config.plank.world.game_version = version;
    }

    // Before the console reader starts (it would compete for stdin): refuse a world
    // Plank cannot run, and offer to work on a numbered copy instead.
    if let Err(e) = world_copy::guard_before_start(&mut config, args.world_copy, &mut StdinPrompt) {
        error!("{e:#}");
        return Err(e);
    }

    // The stop handlers are installed before the world is opened, so Ctrl-C or `stop` during
    // pregeneration cancels it (R83) instead of being lost. A stop request sent while
    // starting is still queued once the server runs, so it then stops right away.
    let cancel = Arc::new(AtomicBool::new(false));
    let (stop_tx, stop_rx) = std::sync::mpsc::channel::<&'static str>();
    let console = Arc::new(Mutex::new(ConsoleRelay::default()));
    console_handler(stop_tx.clone(), Arc::clone(&cancel), Arc::clone(&console))?;
    ctrlc_handler(stop_tx.clone(), Arc::clone(&cancel))?;

    let server = match launch_cancellable(config, cancel) {
        Ok(Some(server)) => server,
        Ok(None) => {
            info!("Stopped during pregeneration");
            return Ok(());
        }
        Err(e) => {
            error!("Failed to start the server: {e:#}");
            return Err(e);
        }
    };

    // Console lines now reach the game loop (lines typed while starting run first), and a
    // `/stop` from a player or RCON stops the server like a console `stop` (M6 D10).
    if let Ok(mut relay) = console.lock() {
        relay.connect(server.server().console_input());
    }
    server.server().on_stop_request(move || {
        let _ = stop_tx.send("stop command");
    });

    let reason = stop_rx.recv().unwrap_or("console");
    info!("Stopping the server ({reason})");
    server.shutdown();
    info!("Goodbye");
    Ok(())
}

/// Where console lines go: queued until the game loop runs, then straight into it.
#[derive(Default)]
struct ConsoleRelay {
    input: Option<ConsoleInput>,
    queued: Vec<String>,
}

impl ConsoleRelay {
    /// Hands a line to the game loop, or queues it while the server is starting.
    fn submit(&mut self, line: String) {
        match &self.input {
            Some(input) => {
                let _ = input.submit(line);
            }
            None => self.queued.push(line),
        }
    }

    /// Connects the game loop and runs the lines typed while starting.
    fn connect(&mut self, input: ConsoleInput) {
        for line in self.queued.drain(..) {
            let _ = input.submit(line);
        }
        self.input = Some(input);
    }
}

/// Reads console lines and runs them as console commands in the game loop (M6 D10). `stop`
/// keeps its fast path: it sets the cancel flag, which ends a running pregeneration, and sends
/// the stop request at once; once the server runs it also goes to the game loop first, so its
/// feedback is logged and broadcast to ops before the shutdown sequence.
fn console_handler(
    stop: Sender<&'static str>,
    cancel: Arc<AtomicBool>,
    console: Arc<Mutex<ConsoleRelay>>,
) -> Result<()> {
    std::thread::Builder::new()
        .name("Server console handler".into())
        .spawn(move || {
            for line in std::io::stdin().lock().lines() {
                let Ok(line) = line else { break };
                // Some shells (Windows PowerShell redirecting stdin) send a UTF-8 byte order
                // mark before the first line.
                let line = line.trim_start_matches('\u{feff}');
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if trimmed.strip_prefix('/').unwrap_or(trimmed) == "stop" {
                    if let Ok(relay) = console.lock()
                        && let Some(input) = &relay.input
                    {
                        let _ = input.submit(line);
                    }
                    cancel.store(true, Ordering::SeqCst);
                    let _ = stop.send("console");
                    break;
                }
                if let Ok(mut relay) = console.lock() {
                    relay.submit(line.to_owned());
                }
            }
        })?;
    Ok(())
}

/// Sets the cancel flag and sends a stop request when the process is asked to stop, using a
/// tiny dedicated runtime. Besides Ctrl-C this covers SIGTERM and SIGHUP on Unix (`docker
/// stop`, `systemctl stop`, a closed SSH session) and console close, Ctrl-Break and system
/// shutdown on Windows, like the shutdown hook vanilla registers, so the world is saved
/// instead of the process ending at once.
fn ctrlc_handler(stop: Sender<&'static str>, cancel: Arc<AtomicBool>) -> Result<()> {
    std::thread::Builder::new()
        .name("Signal handler".into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build();
            if let Ok(runtime) = runtime {
                runtime.block_on(async {
                    if let Some(reason) = stop_signal().await {
                        cancel.store(true, Ordering::SeqCst);
                        let _ = stop.send(reason);
                    }
                });
            }
        })?;
    Ok(())
}

/// Waits for the first stop signal and names it, or returns `None` when no listener could
/// be installed.
#[cfg(unix)]
async fn stop_signal() -> Option<&'static str> {
    use tokio::signal::unix::{SignalKind, signal};

    let mut terminate = signal(SignalKind::terminate()).ok();
    let mut hangup = signal(SignalKind::hangup()).ok();
    tokio::select! {
        result = tokio::signal::ctrl_c() => result.ok().map(|()| "interrupt"),
        Some(()) = recv_unix(terminate.as_mut()) => Some("terminate"),
        Some(()) = recv_unix(hangup.as_mut()) => Some("hangup"),
    }
}

#[cfg(unix)]
async fn recv_unix(signal: Option<&mut tokio::signal::unix::Signal>) -> Option<()> {
    match signal {
        Some(signal) => signal.recv().await,
        None => std::future::pending().await,
    }
}

/// Waits for the first stop signal and names it, or returns `None` when no listener could
/// be installed.
///
/// While a listener exists, tokio's console handler blocks a close or shutdown event instead
/// of letting Windows end the process, so the save runs; Windows still kills the process once
/// its own timeout (about 5 s for a closed console window) runs out.
#[cfg(windows)]
async fn stop_signal() -> Option<&'static str> {
    use tokio::signal::windows::{ctrl_break, ctrl_close, ctrl_shutdown};

    let mut close = ctrl_close().ok();
    let mut brk = ctrl_break().ok();
    let mut shutdown = ctrl_shutdown().ok();
    tokio::select! {
        result = tokio::signal::ctrl_c() => result.ok().map(|()| "interrupt"),
        Some(()) = async {
            match close.as_mut() {
                Some(signal) => signal.recv().await,
                None => std::future::pending().await,
            }
        } => Some("console closed"),
        Some(()) = async {
            match brk.as_mut() {
                Some(signal) => signal.recv().await,
                None => std::future::pending().await,
            }
        } => Some("break"),
        Some(()) = async {
            match shutdown.as_mut() {
                Some(signal) => signal.recv().await,
                None => std::future::pending().await,
            }
        } => Some("system shutdown"),
    }
}

#[cfg(not(any(unix, windows)))]
async fn stop_signal() -> Option<&'static str> {
    tokio::signal::ctrl_c().await.ok().map(|()| "interrupt")
}
