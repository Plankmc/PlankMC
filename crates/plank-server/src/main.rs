//! The `plank` executable.

use std::io::BufRead;
use std::path::PathBuf;

use anyhow::Result;
use clap::Parser;
use plank_server::{LaunchConfig, launch, logging};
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

    let server = launch(config)?;

    // Console commands (only `stop` for now) and Ctrl-C both stop the server.
    let (stop_tx, stop_rx) = std::sync::mpsc::channel::<&'static str>();
    let console_tx = stop_tx.clone();
    std::thread::Builder::new()
        .name("Server console handler".into())
        .spawn(move || {
            for line in std::io::stdin().lock().lines() {
                let Ok(line) = line else { break };
                match line.trim() {
                    "stop" => {
                        let _ = console_tx.send("console");
                        break;
                    }
                    "" => {}
                    "help" => info!("Available commands: stop"),
                    other => info!("Unknown command \"{other}\". Type \"help\" for help."),
                }
            }
        })?;
    ctrlc_handler(stop_tx)?;

    let reason = stop_rx.recv().unwrap_or("console");
    info!("Stopping the server ({reason})");
    server.shutdown();
    info!("Goodbye");
    Ok(())
}

/// Sends a stop request when Ctrl-C is pressed, using a tiny dedicated runtime.
fn ctrlc_handler(stop: std::sync::mpsc::Sender<&'static str>) -> Result<()> {
    std::thread::Builder::new()
        .name("Signal handler".into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build();
            if let Ok(runtime) = runtime {
                runtime.block_on(async {
                    if tokio::signal::ctrl_c().await.is_ok() {
                        let _ = stop.send("interrupt");
                    }
                });
            }
        })?;
    Ok(())
}
