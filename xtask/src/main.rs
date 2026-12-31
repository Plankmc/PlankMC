//! Developer automation for the Plank workspace.
//!
//! Run `cargo xtask --help` for the list of commands. External tools used: `docker` (anything
//! that needs Java 25), `git` and `curl` (downloads). Nothing here is needed to build Plank.
//! `cargo xtask fixtures verify` needs nothing but the repository.

// xtask is a CLI: printing progress to stdout/stderr is its job.
#![allow(clippy::print_stdout, clippy::print_stderr)]

mod affected;
mod arch;
mod codegen;
mod dist;
mod dist_check;
mod export;
mod extract;
mod extract_game;
mod fixtures;
mod lang;
mod packet_oracle;
mod pgo;
mod pgo_train;
mod probe;
mod reference;
mod templates;
mod util;

use clap::{Parser, Subcommand};

/// The Minecraft version Plank currently targets.
pub const TARGET_VERSION: &str = "26.4";

/// Every Minecraft version whose data Plank embeds (ADR 0030 amendment A1): the canonical
/// tables come from [`TARGET_VERSION`], the runtime game data of each version is kept so a
/// session can select it by `plank_data::GameVersion`.
pub const SUPPORTED_VERSIONS: &[&str] = &["26.3", "26.4"];

/// The synchronized registries' send order and the biome network fields live with the
/// runtime loader now (`plank_data::registry` and the jar registry loader in `plank-mojang`);
/// extraction no longer writes the synchronized entry data.

#[derive(Parser)]
#[command(name = "cargo xtask", about = "Plank developer automation")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Download the vanilla server, run its data generator and Plank's data probe in Docker and
    /// refresh `data/<version>/`.
    ExtractData {
        /// Minecraft version to extract.
        #[arg(long, default_value = TARGET_VERSION)]
        version: String,
        /// Re-run the data generator and the data probe even if cached output exists.
        #[arg(long)]
        force: bool,
        /// Only run the data probe (ADR 0013) against the cached server jar and refresh its
        /// files (`block_physics`, `block_shapes`, `sound_types`, `item_blocks`)
        /// and stage the climate cases; needs no network once a full
        /// extraction has filled the cache.
        #[arg(long)]
        probe_only: bool,
        /// Only run the Rust transform over the cached generator output (no Java, no Docker):
        /// refresh `data/<version>/` from the cached output tree produced by `cargo xtask
        /// datagen`.
        #[arg(long)]
        transform_only: bool,
    },
    /// Dump the structure templates into the ignored target cache for debugging (they are read
    /// from the official server jar at runtime, never committed).
    ExtractTemplates {
        /// Minecraft version to extract.
        #[arg(long, default_value = TARGET_VERSION)]
        version: String,
    },
    /// Compile and run one of Plank's worldgen probes against the official server jar in
    /// Docker (the bundler jar's own libraries) and print its output.
    WorldgenProbe {
        /// Minecraft version to probe.
        #[arg(long, default_value = TARGET_VERSION)]
        version: String,
        /// Probe source, relative to the workspace root.
        #[arg(long, default_value = "xtask/probe/BiomeCases.java")]
        source: String,
        /// A Java system property for the probe, `name=value` (repeatable).
        #[arg(long = "property")]
        properties: Vec<String>,
    },
    /// Run only the vanilla data generator (Java, in Docker where available) and cache its
    /// output tree for `extract-data`. On a machine without Docker the equivalent Java command
    /// is run elsewhere and its output copied into the cache directory.
    Datagen {
        /// Minecraft version to generate data for.
        #[arg(long, default_value = TARGET_VERSION)]
        version: String,
        /// Re-run the generator even if cached output exists.
        #[arg(long)]
        force: bool,
    },
    /// Dump the English translation subset into the ignored target cache for debugging (it is
    /// read from the official server jar at runtime, never committed).
    ExtractLang {
        /// The full `en_us.json` to read.
        #[arg(long)]
        from: Option<std::path::PathBuf>,
    },
    /// Run the vanilla packet codec oracle over frames recorded by the packet tap and print
    /// the per packet report and coverage. Downloads and verifies the server jar when needed;
    /// runs in a JDK container (Docker).
    PacketOracle {
        /// Directory with the tap's `.frames` files of `--version` (relative to the
        /// workspace root); without it, `target/packet-tap/<version family>`.
        #[arg(long)]
        frames: Option<std::path::PathBuf>,
        /// Report file (default `target/packet-oracle/report.jsonl`).
        #[arg(long)]
        out: Option<std::path::PathBuf>,
        /// Also re-encode every decoded packet and warn when the bytes differ.
        #[arg(long)]
        reencode: bool,
        /// Fail when any recorded packet does not decode.
        #[arg(long)]
        strict: bool,
        /// Write official encodings of every serverbound packet instead of reading frames.
        #[arg(long)]
        serverbound: bool,
        /// Minecraft version to run the oracle against.
        #[arg(long, default_value = TARGET_VERSION)]
        version: String,
    },
    /// Checks every packet of the corpus and of real sessions with the official codecs of 26.3
    /// and 26.4: fails on a decode error, left-over bytes, a wrong name, a re-encode difference
    /// or a packet the server dropped.
    PacketCheck {
        /// Only this Minecraft version.
        #[arg(long)]
        version: Option<String>,
        /// Directory for the recorded frames; each version's go to its `<version>` folder in it.
        #[arg(long, default_value = "target/packet-check")]
        frames: std::path::PathBuf,
    },
    /// Runs a cargo command with the clientbound packet tap on (frames in
    /// `--frames/<version family>`), keeping the frames even when the command fails.
    PacketAudit {
        /// Directory the tap writes to; each family's frames go to its folder in it.
        #[arg(long, default_value = "target/packet-tap")]
        frames: std::path::PathBuf,
        /// The cargo command and its arguments, after `--`.
        #[arg(last = true, required = true)]
        command: Vec<String>,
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
    /// Build `plank` for this system and pack it, with the licence texts, into a release
    /// archive with `SHA256SUMS.txt`.
    Dist {
        /// Where the archive goes (default `dist` in the target directory).
        #[arg(long)]
        out: Option<std::path::PathBuf>,
        /// Fail unless this release tag is `v` and the version in `Cargo.toml`.
        #[arg(long)]
        tag: Option<String>,
        /// Optimise with this training profile (`cargo xtask pgo-train` writes it). Without it
        /// the program is built as always.
        #[arg(long, value_name = "FILE")]
        pgo_profile: Option<std::path::PathBuf>,
    },
    /// Make a training profile for `dist --pgo-profile`: builds the program with counters,
    /// runs it through world generation, redstone, farms, mobs, players and restarts for 26.3
    /// and 26.4.1, and merges the counts. Linux only. It starts servers and so accepts the
    /// Minecraft EULA for the folders under `target/pgo`, and downloads Mojang's server jar.
    /// Needs the `llvm-tools` component of the toolchain.
    PgoTrain {
        /// The profile to write (default `pgo/plank.profdata` in the target directory).
        #[arg(long, value_name = "FILE")]
        out: Option<std::path::PathBuf>,
    },
    /// Unpack a release archive and start the program in it: once without the EULA, then
    /// twice with it, stopped from the console. Accepts the Minecraft EULA for that folder.
    DistCheck {
        /// The `.tar.gz` or `.zip` that `dist` wrote for this system.
        archive: std::path::PathBuf,
    },
    /// Enforce the hexagonal dependency rules between workspace crates.
    CheckArch,
    /// Print the working-tree diff (or the named files) gzip-compressed and base64-encoded
    /// between markers, with the SHA-256 of the plain bytes: the way a run in a sandbox whose
    /// only output is the log brings its results back.
    Export {
        /// Files to print (relative to the workspace root); with none, the working-tree diff.
        #[arg(value_name = "PATH")]
        paths: Vec<std::path::PathBuf>,
    },
    /// List what a diff can break (the crates it touches plus their reverse dependencies, the
    /// Docker suites and the policy gates) and print the clippy and nextest selections. Work
    /// packages run only that; the full suite runs once per batch.
    Affected {
        /// Commit or branch to compare with. The diff starts at `git merge-base BASE HEAD` and
        /// includes the working tree (staged, unstaged and untracked files).
        #[arg(default_value = affected::DEFAULT_BASE)]
        base: String,
        /// What to print.
        #[arg(long, value_enum, default_value_t = affected::Print::Summary)]
        print: affected::Print,
    },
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
        Command::ExtractData {
            version,
            force,
            probe_only,
            transform_only,
        } => {
            if transform_only {
                extract::transform(&version)?;
                return Ok(());
            }
            if !probe_only {
                extract::run(&version, force)?;
            }
            let dir = util::cache_dir(&format!("mojang-{}", util::release_of(&version)))?;
            anyhow::ensure!(
                dir.join("server.jar").exists(),
                "no cached server.jar in {}: run `cargo xtask extract-data` first",
                dir.display()
            );
            let out = util::workspace_root()
                .join("data")
                .join(util::family_of(&version));
            probe::run(&dir, &version, &out, force)
        }
        Command::WorldgenProbe {
            version,
            source,
            properties,
        } => {
            let path = probe::run_standalone(&version, &source, "probe.txt", &properties)?;
            print!("{}", std::fs::read_to_string(path)?);
            Ok(())
        }
        Command::Datagen { version, force } => {
            extract::run_datagen(&version, force)?;
            Ok(())
        }
        Command::ExtractTemplates { version } => templates::dump(&version),
        Command::ExtractLang { from } => lang::run(from),
        Command::PacketOracle {
            frames,
            out,
            reencode,
            strict,
            serverbound,
            version,
        } => packet_oracle::run(
            &version,
            frames.as_deref(),
            out.as_deref(),
            reencode,
            strict,
            if serverbound {
                packet_oracle::Mode::Serverbound
            } else {
                packet_oracle::Mode::Frames
            },
        ),
        Command::PacketCheck { version, frames } => {
            let versions = version.map_or_else(
                || vec!["26.3".to_owned(), "26.4".to_owned()],
                |version| vec![version],
            );
            let mut failed = Vec::new();
            for version in versions {
                if let Err(error) = packet_oracle::check(&frames, &version) {
                    failed.push(format!("{error:#}"));
                }
            }
            anyhow::ensure!(failed.is_empty(), "{}", failed.join("; "));
            Ok(())
        }
        Command::PacketAudit { frames, command } => packet_oracle::audit(&frames, &command),
        Command::Codegen { check } => codegen::run(check),
        Command::PaperRef { rev } => reference::paper(&rev),
        Command::Decompile { version } => reference::decompile(&version),
        Command::Dist {
            out,
            tag,
            pgo_profile,
        } => dist::run(out.as_deref(), tag.as_deref(), pgo_profile.as_deref()),
        Command::PgoTrain { out } => pgo_train::run(out.as_deref()),
        Command::DistCheck { archive } => dist_check::run(&archive),
        Command::CheckArch => arch::run(),
        Command::Export { paths } => export::run(&paths),
        Command::Affected { base, print } => affected::run(&base, print),
        Command::Fixtures { action, staging } => fixtures::run(action, staging),
    }
}
