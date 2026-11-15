//! The `plank` executable.

use std::io::BufRead;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;

use anyhow::Result;
use clap::Parser;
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
    /// Accepted for compatibility with Paper start scripts; Plank never opens a GUI.
    #[arg(long)]
    nogui: bool,
}

fn main() -> Result<()> {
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

    // The stop handlers are installed before the world is opened, so Ctrl-C or `stop` during
    // pregeneration cancels it (R83) instead of being lost. A stop request sent while
    // starting is still queued once the server runs, so it then stops right away.
    let cancel = Arc::new(AtomicBool::new(false));
    let (stop_tx, stop_rx) = std::sync::mpsc::channel::<&'static str>();
    console_handler(stop_tx.clone(), Arc::clone(&cancel))?;
    ctrlc_handler(stop_tx, Arc::clone(&cancel))?;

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

    let reason = stop_rx.recv().unwrap_or("console");
    info!("Stopping the server ({reason})");
    server.shutdown();
    info!("Goodbye");
    Ok(())
}

/// Reads console commands (only `stop` for now). `stop` sets the cancel flag, which ends a
/// running pregeneration, and sends the stop request.
fn console_handler(stop: Sender<&'static str>, cancel: Arc<AtomicBool>) -> Result<()> {
    std::thread::Builder::new()
        .name("Server console handler".into())
        .spawn(move || {
            for line in std::io::stdin().lock().lines() {
                let Ok(line) = line else { break };
                // Some shells (Windows PowerShell redirecting stdin) send a UTF-8 byte order
                // mark before the first line.
                match line.trim_start_matches('\u{feff}').trim() {
                    "stop" => {
                        cancel.store(true, Ordering::SeqCst);
                        let _ = stop.send("console");
                        break;
                    }
                    "" => {}
                    "help" => info!("Available commands: stop"),
                    other => info!("Unknown command \"{other}\". Type \"help\" for help."),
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
