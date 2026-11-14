//! Developer automation for the Plank workspace.
//!
//! Run `cargo xtask --help` for the list of commands. External tools used: `docker` (anything
//! that needs Java 25), `git` and `curl` (downloads). Nothing here is needed to build Plank.

// xtask is a CLI: printing progress to stdout/stderr is its job.
#![allow(clippy::print_stdout, clippy::print_stderr)]

mod arch;
mod codegen;
mod extract;
mod reference;
mod util;

use clap::{Parser, Subcommand};

/// The Minecraft version Plank currently targets.
pub const TARGET_VERSION: &str = "26.3";

#[derive(Parser)]
#[command(name = "cargo xtask", about = "Plank developer automation")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Download the vanilla server, run its data generator in Docker and refresh `data/<version>/`.
    ExtractData {
        /// Minecraft version to extract.
        #[arg(long, default_value = TARGET_VERSION)]
        version: String,
        /// Re-run the data generator even if cached output exists.
        #[arg(long)]
        force: bool,
    },
    /// Generate Rust tables from `data/<version>/` into the crates' `src/generated/` folders.
    Codegen {
        /// Fail if the generated files differ from what is committed instead of writing them.
        #[arg(long)]
        check: bool,
    },
    /// Shallow-clone the Paper repository into `reference/paper` (read-only reference).
    PaperRef {
        /// Git ref (branch, tag or commit) to check out.
        #[arg(long, default_value = "main")]
        rev: String,
    },
    /// Decompile the vanilla server into `reference/vanilla-src` with Vineflower (in Docker).
    Decompile {
        /// Minecraft version to decompile.
        #[arg(long, default_value = TARGET_VERSION)]
        version: String,
    },
    /// Enforce the hexagonal dependency rules between workspace crates.
    CheckArch,
}

fn main() -> anyhow::Result<()> {
    match Cli::parse().command {
        Command::ExtractData { version, force } => extract::run(&version, force),
        Command::Codegen { check } => codegen::run(check),
        Command::PaperRef { rev } => reference::paper(&rev),
        Command::Decompile { version } => reference::decompile(&version),
        Command::CheckArch => arch::run(),
    }
}
