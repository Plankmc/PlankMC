//! Developer automation for the Plank workspace.
//!
//! Run `cargo xtask --help` for the list of commands. External tools used: `docker` (anything
//! that needs Java 25), `git` and `curl` (downloads). Nothing here is needed to build Plank.
//! `cargo xtask fixtures verify` needs nothing but the repository.

// xtask is a CLI: printing progress to stdout/stderr is its job.
#![allow(clippy::print_stdout, clippy::print_stderr)]

mod arch;
mod codegen;
mod extract;
mod fixtures;
mod reference;
mod util;

use clap::{Parser, Subcommand};

/// The Minecraft version Plank currently targets.
pub const TARGET_VERSION: &str = "26.3";

/// Data-driven registries sent to the client during configuration, in vanilla's send order
/// (`RegistryDataLoader.SYNCHRONIZED_REGISTRIES`).
pub const SYNCED_REGISTRIES: &[&str] = &[
    "minecraft:worldgen/biome",
    "minecraft:chat_type",
    "minecraft:trim_pattern",
    "minecraft:trim_material",
    "minecraft:wolf_variant",
    "minecraft:wolf_sound_variant",
    "minecraft:pig_variant",
    "minecraft:pig_sound_variant",
    "minecraft:frog_variant",
    "minecraft:cat_variant",
    "minecraft:cat_sound_variant",
    "minecraft:cow_sound_variant",
    "minecraft:cow_variant",
    "minecraft:chicken_sound_variant",
    "minecraft:chicken_variant",
    "minecraft:zombie_nautilus_variant",
    "minecraft:painting_variant",
    "minecraft:sulfur_cube_archetype",
    "minecraft:dimension_type",
    "minecraft:damage_type",
    "minecraft:banner_pattern",
    "minecraft:enchantment",
    "minecraft:jukebox_song",
    "minecraft:instrument",
    "minecraft:test_environment",
    "minecraft:test_instance",
    "minecraft:dialog",
    "minecraft:world_clock",
    "minecraft:timeline",
    "minecraft:decorated_pot_pattern",
    "minecraft:block_transformer",
    "minecraft:worldgen/block_state_provider",
];

/// Fields of a biome that vanilla's `Biome.NETWORK_CODEC` sends (generation settings such as
/// features and spawners stay on the server).
pub const BIOME_NETWORK_FIELDS: &[&str] = &[
    "has_precipitation",
    "temperature",
    "temperature_modifier",
    "downfall",
    "attributes",
    "effects",
];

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
    /// Golden fixtures in `tests/fixtures/26.3/`: cut them from staged inputs (`extract`,
    /// `repack`) or check them against `MANIFEST.json` (`verify`).
    Fixtures {
        /// What to do.
        #[arg(value_enum)]
        action: fixtures::Action,
        /// The staging folder `fixture_pull` filled (default `target/fixture-staging`).
        #[arg(long)]
        staging: Option<std::path::PathBuf>,
    },
}

fn main() -> anyhow::Result<()> {
    match Cli::parse().command {
        Command::ExtractData { version, force } => extract::run(&version, force),
        Command::Codegen { check } => codegen::run(check),
        Command::PaperRef { rev } => reference::paper(&rev),
        Command::Decompile { version } => reference::decompile(&version),
        Command::CheckArch => arch::run(),
        Command::Fixtures { action, staging } => fixtures::run(action, staging),
    }
}
