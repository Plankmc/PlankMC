//! Connects N headless bots to a server and keeps them online, for load and memory checks.
//!
//! `cargo run --release -p plank-testkit --example bots -- 127.0.0.1:25565 5 60 Bot`
//! (address, bot count, seconds to stay online, optional name prefix). Use a fresh prefix to
//! measure first joins: a server that already stored `Bot00` places it where it quit.

#![allow(clippy::print_stdout)]

use std::net::SocketAddr;
use std::time::Duration;

use anyhow::{Context, Result};
use plank_testkit::client::TestClient;

#[tokio::main]
async fn main() -> Result<()> {
    // Decoding the joined sessions' packets translates item stacks through the
    // registries read from the official server jars.
    plank_mojang::testing::install_registries()?;
    let mut args = std::env::args().skip(1);
    let addr: SocketAddr = args.next().context("address")?.parse()?;
    let bots: usize = args.next().map_or(Ok(5), |s| s.parse())?;
    let seconds: u64 = args.next().map_or(Ok(60), |s| s.parse())?;
    let prefix = args.next().unwrap_or_else(|| "Bot".to_owned());

    let mut handles = Vec::new();
    for i in 0..bots {
        let name = format!("{prefix}{i:02}");
        handles.push(tokio::spawn(async move {
            // Joins, waits for 300 chunks (Plank, vanilla and Paper all send 473 at view
            // distance 10 and 329 at 8), then idles answering keep-alives.
            match TestClient::join_and_idle(addr, &name, 300, Duration::from_secs(seconds)).await {
                Ok(chunks) => println!("{name}: received {chunks} chunks, stayed {seconds}s"),
                Err(e) => println!("{name}: {e:#}"),
            }
        }));
        // Stay under Paper's connection throttle (4 s per IP by default).
        tokio::time::sleep(Duration::from_millis(4200)).await;
    }
    for handle in handles {
        let _ = handle.await;
    }
    Ok(())
}
