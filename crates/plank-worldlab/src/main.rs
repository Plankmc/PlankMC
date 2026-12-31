//! `worldlab`: generate worlds with Plank and Paper and compare them chunk by chunk.
//!
//! ```text
//! worldlab run --type flat --seed 1234567890 --radius 8
//! worldlab paper-gen --type flat --radius 8 --out DIR
//! worldlab plank-gen --type flat --radius 8 --out DIR
//! worldlab compare-disk --paper DIR/world (--plank DIR | --plank-inprocess) [--report DIR]
//! worldlab compare-net [--positions "x,z;x,z"] [--report DIR]
//! worldlab relight-disk --paper DIR/world [--radius R] [--interior N] [--order load|fixlight]
//! worldlab edits [--view-distance V] [--no-write-trusted] [--compare-radius N] [--out DIR]
//! worldlab ticks --scenario FILE [--view-distance V] [--steps N] [--out DIR]
//! worldlab entities --scenario FILE [--view-distance V] [--steps N] [--seconds S] [--out DIR]
//! worldlab mobs --scenario FILE [--view-distance V] [--runs N] [--seconds S] [--out DIR]
//! worldlab spawning --scenario FILE [--runs N] [--seconds S] [--out DIR] [--plank-bin FILE]
//! worldlab mobs|spawning ... [--server paper|plank|both] [--run-range A..B] [--emit-shards] [--pace sprint]
//! worldlab mobs|spawning merge --scenario FILE [--out DIR] DIR...
//! worldlab bench world --scenario FILE --out DIR
//! worldlab bench run --bench DIR --server paper|plank|vanilla --machine LABEL --out DIR [--runs N]
//! worldlab bench footprint --server paper|plank|vanilla --machine LABEL --out DIR [--bots N] [--idle-secs S]
//! worldlab bench report PATH...
//! worldlab chunkgen view --rcon ADDR --game ADDR --view-distance R [--spawn x,z] --out FILE ...
//! worldlab chunkgen chunky --rcon ADDR --radius R --out FILE ...
//! worldlab chunkgen plank-pregen --log FILE --out FILE ...
//! worldlab chunkgen scan --world DIR --result FILE [--square-radius R]
//! worldlab chunkgen report PATH...
//! worldlab chunkgen rcon --rcon-password P COMMAND...
//! worldlab paper-cleanup [--force]
//! ```
//!
//! Exit status: 0 when everything compared is equal or a known difference, 1 when an unknown
//! difference was found or a comparison compared nothing, 2 on errors, 130 when interrupted
//! (after removing its containers). See `docs/testing.md` ("World lab").

#![forbid(unsafe_code)]
// A command-line tool: progress and summaries go to stdout/stderr.
#![allow(clippy::print_stdout, clippy::print_stderr)]

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};
use plank_worldlab::edits::{self, EditsOptions};
use plank_worldlab::entities::{self, EntitiesOptions, EntityScenario};
use plank_worldlab::known::KnownDifferences;
use plank_worldlab::lockstep;
use plank_worldlab::mobs::{self, MobScenario, MobsOptions};
use plank_worldlab::model::ChunkCoord;
use plank_worldlab::relight::{self, RelightOptions, RelightOrder};
use plank_worldlab::report::{self, RunReport};
use plank_worldlab::settings::{
    ColumnPos, CompareDiskOptions, CompareNetOptions, DEFAULT_IMAGE, DEFAULT_SEED, DiffOptions,
    LevelType, MINECRAFT_VERSION, OVERWORLD, PaperGenOptions, PaperOptions, PlankSource,
    PregenStrategy, RunOptions, WorldSpec,
};
use plank_worldlab::shard::{self, Pace, Selection, ServerSel};
use plank_worldlab::spawning::{self, SpawnScenario, SpawningOptions};
use plank_worldlab::ticks::{self, Scenario, TicksOptions};
use plank_worldlab::util::{self, parse_chunk_coord, parse_column, parse_dimension_arg};
use plank_worldlab::{
    bench, chunkgen, disk, dump, footprint, interrupt, load, net, paper, plank_source, run, stats,
};

/// Generate worlds with Plank and Paper 26.3 and compare them chunk by chunk.
#[derive(Debug, Parser)]
#[command(name = "worldlab", version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Pregenerate a square of chunks in a throwaway Paper container and copy its world.
    PaperGen(PaperGenArgs),
    /// Generate the same square with Plank's generator in-process and write a normalized dump.
    PlankGen(PlankGenArgs),
    /// Compare Paper's Anvil world with Plank's chunks.
    CompareDisk(CompareDiskArgs),
    /// Compare two Paper worlds of the same seed statistically: the calibration of the
    /// statistical comparison of noise worlds.
    CompareStats(CompareStatsArgs),
    /// Run Plank and Paper side by side and compare the chunk packets each sends.
    CompareNet(CompareNetArgs),
    /// paper-gen + plank-gen + compare-disk + compare-net into one report.
    Run(RunArgs),
    /// Strip the light of Paper's world, relight it in-process with Plank's engine and
    /// compare the interior's light with what Paper saved (M8).
    RelightDisk(RelightDiskArgs),
    /// Send the same block edits to Paper and Plank and compare their light on disk, in the
    /// chunk packets of a rejoin and through a border player's light updates (M8).
    Edits(EditsArgs),
    /// Run a tick scenario (strict builds, one trigger, N frozen tick steps) on Paper and
    /// Plank and compare the saved worlds, scheduled tick lists included (M9).
    Ticks(TicksArgs),
    /// Measure tick time under a scaled redstone/entity contraption on a running server (RCON).
    Load(LoadArgs),
    /// Run an entity scenario (falling blocks, TNT craters, or players at real time) on Paper
    /// and Plank and compare the saved worlds, entity chunks included (M10).
    Entities(EntitiesArgs),
    /// Run a mob scenario on both servers and compare it statistically (M11a).
    #[command(args_conflicts_with_subcommands = true, subcommand_negates_reqs = true)]
    Mobs(MobsArgs),
    /// Run a natural-spawn scenario (spawning, despawn, slime chunks, spawners) on both servers
    /// on one Paper-generated world and compare it statistically (M11b).
    #[command(args_conflicts_with_subcommands = true, subcommand_negates_reqs = true)]
    Spawning(SpawningArgs),
    /// Tick-time benchmark of Plank and Paper with many mobs on the same world.
    #[command(subcommand)]
    Bench(BenchCommand),
    /// Chunk generation timing of a running server (Plank or Paper) on this machine.
    #[command(subcommand)]
    Chunkgen(ChunkgenCommand),
    /// Remove leftover world lab containers (never the long-lived reference containers).
    PaperCleanup(CleanupArgs),
}

#[derive(Debug, Subcommand)]
enum BenchCommand {
    /// Build the bench world once with Paper: pregenerate, plan, summon, save.
    World(BenchWorldArgs),
    /// Measure one server on a copy of the bench world.
    Run(BenchRunArgs),
    /// Aggregate result files per machine and server.
    Report(BenchReportArgs),
    /// Start-up time, idle memory and CPU, and idle bots of one server (a fresh world, then an
    /// existing one).
    Footprint(BenchFootprintArgs),
}

#[derive(Debug, Args)]
struct BenchFootprintArgs {
    /// The server to measure.
    #[arg(long, value_enum)]
    server: bench::Server,
    /// A label for the machine, kept in the results.
    #[arg(long)]
    machine: String,
    /// Where the result file and the work folder go.
    #[arg(long)]
    out: PathBuf,
    /// The `plank` binary (a wrapper that pins it is fine).
    #[arg(long)]
    plank_bin: Option<PathBuf>,
    /// Seconds of an idle window.
    #[arg(long, default_value_t = 60)]
    idle_secs: u64,
    /// Idle bots to join after the two starts.
    #[arg(long, default_value_t = 0)]
    bots: u32,
    /// `view-distance` and `simulation-distance`.
    #[arg(long, default_value_t = 10)]
    view_distance: u8,
    /// The JVM heap of the containers (`MEMORY`).
    #[arg(long, default_value = "2G")]
    memory: String,
}

#[derive(Debug, Subcommand)]
enum ChunkgenCommand {
    /// Join with a test client at view distance R and time the chunks generated for it.
    View(ChunkgenViewArgs),
    /// Time Paper's Chunky over the square of radius R around the spawn chunk.
    Chunky(ChunkgenChunkyArgs),
    /// Read Plank's start-up pregeneration time from a time-stamped log.
    PlankPregen(ChunkgenPregenArgs),
    /// Add what the stopped server stored to a result file.
    Scan(ChunkgenScanArgs),
    /// Aggregate result files (mean and standard deviation, ratios, equivalence).
    Report(BenchReportArgs),
    /// Wait for RCON and run commands, printing the replies (`stop` may get none).
    Rcon(ChunkgenRconArgs),
}

#[derive(Debug, Args)]
struct ChunkgenRconArgs {
    #[command(flatten)]
    target: ChunkgenTargetArgs,
    /// Commands, run in order.
    #[arg(required = true)]
    commands: Vec<String>,
}

#[derive(Debug, Args)]
struct ChunkgenLabels {
    /// `plank` or `paper`.
    #[arg(long)]
    server: String,
    /// Machine label.
    #[arg(long)]
    machine: String,
    /// Workload label.
    #[arg(long)]
    workload: String,
    /// Repetition number.
    #[arg(long, default_value_t = 1)]
    rep: u32,
    /// Result file to write.
    #[arg(long)]
    out: PathBuf,
}

impl ChunkgenLabels {
    fn labels(&self) -> chunkgen::Labels {
        chunkgen::Labels {
            server: self.server.clone(),
            machine: self.machine.clone(),
            workload: self.workload.clone(),
            rep: self.rep,
        }
    }
}

#[derive(Debug, Args)]
struct ChunkgenTargetArgs {
    /// RCON address.
    #[arg(long, default_value = "127.0.0.1:25575")]
    rcon: std::net::SocketAddr,
    /// RCON password.
    #[arg(long)]
    rcon_password: String,
    /// Server process id (for its CPU time).
    #[arg(long)]
    pid: Option<u32>,
}

impl ChunkgenTargetArgs {
    fn target(&self) -> chunkgen::Target {
        chunkgen::Target {
            rcon: self.rcon,
            password: self.rcon_password.clone(),
            pid: self.pid,
        }
    }
}

#[derive(Debug, Args)]
struct ChunkgenViewArgs {
    #[command(flatten)]
    target: ChunkgenTargetArgs,
    #[command(flatten)]
    labels: ChunkgenLabels,
    /// Game address.
    #[arg(long, default_value = "127.0.0.1:25565")]
    game: std::net::SocketAddr,
    /// Move the world spawn to this block column `x,z` first.
    #[arg(long, value_parser = parse_column, allow_hyphen_values = true)]
    spawn: Option<ColumnPos>,
    /// View distance the client asks for.
    #[arg(long)]
    view_distance: u8,
    /// Seconds without a new chunk that end the stream.
    #[arg(long, default_value_t = 5)]
    quiet: u64,
    /// Seconds after which the stream is cut.
    #[arg(long, default_value_t = 900)]
    limit: u64,
    /// The release the client speaks (26.3, 26.4 or 26.4.1); the server must run it.
    #[arg(long, default_value = "26.3")]
    client_version: plank_data::GameVersion,
}

#[derive(Debug, Args)]
struct ChunkgenChunkyArgs {
    #[command(flatten)]
    target: ChunkgenTargetArgs,
    #[command(flatten)]
    labels: ChunkgenLabels,
    /// Square radius in chunks.
    #[arg(long)]
    radius: u32,
    /// The server's console log (Chunky writes the end of its task there).
    #[arg(long)]
    log: PathBuf,
}

#[derive(Debug, Args)]
struct ChunkgenPregenArgs {
    #[command(flatten)]
    labels: ChunkgenLabels,
    /// Plank's log, each line prefixed with its Unix time in seconds.
    #[arg(long)]
    log: PathBuf,
}

#[derive(Debug, Args)]
struct ChunkgenScanArgs {
    /// The stopped server's world folder.
    #[arg(long)]
    world: PathBuf,
    /// The result file to complete (rewritten in place).
    #[arg(long)]
    result: PathBuf,
    /// Also count the full chunks of the square of this radius around the result's centre.
    #[arg(long)]
    square_radius: Option<u32>,
}

#[derive(Debug, Args)]
struct BenchWorldArgs {
    /// Scenario file (`crates/plank-worldlab/scenarios/bench/`).
    #[arg(long)]
    scenario: PathBuf,
    /// Output folder (receives `world/`, `bench-plan.json` and `gen/`).
    #[arg(long)]
    out: PathBuf,
    /// Only plan on an existing `<out>/gen/world` (check the terrain), summon nothing.
    #[arg(long)]
    plan_only: bool,
}

#[derive(Debug, Args)]
struct BenchRunArgs {
    /// The bench folder written by `bench world`.
    #[arg(long)]
    bench: PathBuf,
    /// The server to measure.
    #[arg(long, value_enum)]
    server: bench::Server,
    /// A label for the machine, kept in the results.
    #[arg(long)]
    machine: String,
    /// Where the result files go.
    #[arg(long)]
    out: PathBuf,
    /// Runs in a row.
    #[arg(long, default_value_t = 1)]
    runs: u32,
    /// The `plank` binary (default: next to this executable).
    #[arg(long)]
    plank_bin: Option<PathBuf>,
    /// Warm-up seconds instead of the scenario's.
    #[arg(long)]
    warmup: Option<u32>,
    /// 100-tick samples instead of the scenario's.
    #[arg(long)]
    windows: Option<u32>,
    /// The release the bots' client speaks (26.3, 26.4 or 26.4.1); the server must run it.
    #[arg(long, default_value = "26.3")]
    client_version: plank_data::GameVersion,
}

#[derive(Debug, Args)]
struct BenchReportArgs {
    /// Result files or folders.
    #[arg(required = true)]
    paths: Vec<PathBuf>,
}

#[derive(Debug, Args)]
struct CleanupArgs {
    /// Also remove containers whose owner process is still running.
    #[arg(long)]
    force: bool,
}

#[derive(Debug, Args)]
struct WorldArgs {
    /// Level type.
    #[arg(long = "type", value_enum, default_value_t = LevelType::Flat)]
    level_type: LevelType,
    /// World seed.
    #[arg(long, default_value_t = DEFAULT_SEED, allow_negative_numbers = true)]
    seed: i64,
    /// Radius of the square of chunks, in chunks.
    #[arg(long, default_value_t = 8)]
    radius: u32,
    /// Center chunk `x,z` of the square.
    #[arg(long, value_parser = parse_chunk_coord, default_value = "0,0", allow_hyphen_values = true)]
    center: ChunkCoord,
    /// `generator-settings` JSON (flat layers), as in `server.properties`.
    #[arg(long)]
    generator_settings: Option<String>,
    /// Generate structures (both servers).
    #[arg(long)]
    structures: bool,
}

impl WorldArgs {
    fn spec(&self) -> WorldSpec {
        WorldSpec {
            version: "26.3".to_owned(),
            level_type: self.level_type,
            seed: self.seed,
            generator_settings: self.generator_settings.clone(),
            structures: self.structures,
            center: self.center,
            radius: self.radius,
        }
    }
}

#[derive(Debug, Args)]
struct PaperArgs {
    /// Docker image of the Paper container.
    #[arg(long, default_value = DEFAULT_IMAGE)]
    image: String,
    /// Minecraft version of the Paper container (`VERSION`), e.g. `26.4`.
    #[arg(long, default_value = MINECRAFT_VERSION)]
    version: String,
    /// Paper build (`PAPER_BUILD`); latest when omitted.
    #[arg(long)]
    paper_build: Option<String>,
    /// JVM heap of the container.
    #[arg(long, default_value = "2G")]
    memory: String,
    /// View and simulation distance of both servers.
    #[arg(long, default_value_t = 6)]
    view_distance: u8,
    /// Keep the container and its volume for debugging.
    #[arg(long)]
    keep_container: bool,
    /// Seconds to wait for the container to become healthy.
    #[arg(long, default_value_t = 600)]
    startup_timeout: u64,
}

impl PaperArgs {
    fn options(&self) -> PaperOptions {
        PaperOptions {
            image: self.image.clone(),
            paper_build: self
                .paper_build
                .clone()
                .or_else(|| PaperOptions::for_version(&self.version).paper_build),
            version: self.version.clone(),
            memory: self.memory.clone(),
            view_distance: self.view_distance,
            keep_container: self.keep_container,
            startup_timeout: Duration::from_secs(self.startup_timeout),
        }
    }
}

#[derive(Debug, Args)]
struct DiffArgs {
    /// Require this block (canonical id) on both sides of a disk comparison (repeatable).
    #[arg(long = "expect-block")]
    expect_blocks: Vec<String>,
    /// Require this biome on both sides of a disk comparison (repeatable).
    #[arg(long = "expect-biome")]
    expect_biomes: Vec<String>,
    /// Examples kept per difference category.
    #[arg(long, default_value_t = 20)]
    max_examples: usize,
    /// Known differences document (default: docs/known-differences.md).
    #[arg(long)]
    known_differences: Option<PathBuf>,
    /// Do not compare light.
    #[arg(long)]
    no_light: bool,
    /// Do not compare block entities.
    #[arg(long)]
    no_block_entities: bool,
}

impl DiffArgs {
    fn options(&self) -> DiffOptions {
        DiffOptions {
            max_examples: self.max_examples,
            compare_light: !self.no_light,
            compare_block_entities: !self.no_block_entities,
            expected_blocks: self.expect_blocks.clone(),
            expected_biomes: self.expect_biomes.clone(),
        }
    }

    /// Loads the known differences; a missing or unreadable file only warns.
    fn known(&self) -> KnownDifferences {
        let path = self
            .known_differences
            .clone()
            .unwrap_or_else(util::default_known_differences);
        KnownDifferences::load(&path).unwrap_or_else(|e| {
            eprintln!("warning: no known differences ({}): {e:#}", path.display());
            KnownDifferences::default()
        })
    }
}

#[derive(Debug, Args)]
struct PaperGenArgs {
    #[command(flatten)]
    world: WorldArgs,
    #[command(flatten)]
    paper: PaperArgs,
    /// Pregeneration strategy.
    #[arg(long, value_enum, default_value_t = PregenStrategy::Auto)]
    pregen: PregenStrategy,
    /// Dimension to pregenerate: `overworld`, `the_nether` or `the_end` (the others go through
    /// `execute in <dimension> run forceload`).
    #[arg(long, default_value = OVERWORLD, value_parser = parse_dimension_arg)]
    dimension: String,
    /// Output directory (receives `world/` and `worldlab-paper.json`).
    #[arg(long)]
    out: PathBuf,
}

#[derive(Debug, Args)]
struct PlankGenArgs {
    #[command(flatten)]
    world: WorldArgs,
    /// Dimension to generate: `overworld`, `the_nether` or `the_end`.
    #[arg(long, default_value = OVERWORLD, value_parser = parse_dimension_arg)]
    dimension: String,
    /// Output directory of the normalized dump (with `--anvil`: holds the world folder).
    #[arg(long)]
    out: PathBuf,
    /// Start the real Plank server, let it pregenerate the square and keep its Anvil world in
    /// `<out>/world` instead of writing a dump of the in-process generator.
    #[arg(long)]
    anvil: bool,
    /// With `--anvil`: run the server with `[light] write-trusted` off (the default is on,
    /// D36), so its light is saved untrusted.
    #[arg(long, requires = "anvil")]
    no_write_trusted: bool,
}

#[derive(Debug, Args)]
struct CompareDiskArgs {
    /// Paper's world directory (holds `level.dat` and `dimensions/`).
    #[arg(long)]
    paper: PathBuf,
    /// Plank's side: a `plank-gen` dump or an Anvil world written by Plank.
    #[arg(
        long,
        required_unless_present = "plank_inprocess",
        conflicts_with = "plank_inprocess"
    )]
    plank: Option<PathBuf>,
    /// Generate Plank's side in-process with the world arguments.
    #[arg(long)]
    plank_inprocess: bool,
    #[command(flatten)]
    world: WorldArgs,
    /// Dimension to compare.
    #[arg(long, default_value = OVERWORLD, value_parser = parse_dimension_arg)]
    dimension: String,
    #[command(flatten)]
    diff: DiffArgs,
    /// Compare the world statistically (as noise worlds always are) even when its type is
    /// not known, e.g. a Plank Anvil world without a dump manifest.
    #[arg(long)]
    statistical: bool,
    /// Report directory (default: target/worldlab/YYYYMMDD-HHMMSS).
    #[arg(long)]
    report: Option<PathBuf>,
}

#[derive(Debug, Args)]
struct CompareStatsArgs {
    /// First Paper world directory (the reference side).
    #[arg(long)]
    a: PathBuf,
    /// Second Paper world directory of the same seed: the calibration of what Paper's own
    /// scheduling noise looks like.
    #[arg(long)]
    b: PathBuf,
    /// Square of chunks to compare (`--radius`, `--center`; the other arguments are ignored).
    #[command(flatten)]
    world: WorldArgs,
    /// Dimension to compare.
    #[arg(long, default_value = OVERWORLD, value_parser = parse_dimension_arg)]
    dimension: String,
    /// Report directory (default: target/worldlab/YYYYMMDD-HHMMSS).
    #[arg(long)]
    report: Option<PathBuf>,
}

#[derive(Debug, Args)]
struct CompareNetArgs {
    #[command(flatten)]
    world: WorldArgs,
    #[command(flatten)]
    paper: PaperArgs,
    #[command(flatten)]
    diff: DiffArgs,
    /// Extra block columns to visit, `x,z;x,z` (repeatable).
    #[arg(long, value_parser = parse_column, value_delimiter = ';', allow_hyphen_values = true)]
    positions: Vec<ColumnPos>,
    /// Report directory (default: target/worldlab/YYYYMMDD-HHMMSS).
    #[arg(long)]
    report: Option<PathBuf>,
}

#[derive(Debug, Args)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent command-line switches"
)]
struct RunArgs {
    #[command(flatten)]
    world: WorldArgs,
    #[command(flatten)]
    paper: PaperArgs,
    #[command(flatten)]
    diff: DiffArgs,
    /// Pregeneration strategy.
    #[arg(long, value_enum, default_value_t = PregenStrategy::Auto)]
    pregen: PregenStrategy,
    /// Skip paper-gen, plank-gen and compare-disk.
    #[arg(long)]
    skip_disk: bool,
    /// Pregenerate Paper a second time and print every judged group against the spread of the
    /// two Paper worlds.
    #[arg(long, conflicts_with = "skip_disk")]
    paper_twice: bool,
    /// Compare Paper's world with the Anvil world the real Plank server writes instead of
    /// Plank's in-process generator.
    #[arg(long)]
    plank_anvil: bool,
    /// Dimension to generate and compare: `overworld`, `the_nether` or `the_end`. Outside the
    /// overworld compare-net is skipped.
    #[arg(long, default_value = OVERWORLD, value_parser = parse_dimension_arg)]
    dimension: String,
    /// With `--plank-anvil`: run the server with `[light] write-trusted` off (the default is
    /// on, D36), so its light is saved untrusted and reads as unknown; with the default it is
    /// saved in Starlight form and compared.
    #[arg(long, requires = "plank_anvil")]
    no_write_trusted: bool,
    /// Skip compare-net.
    #[arg(long)]
    skip_net: bool,
    /// Extra block columns for compare-net, `x,z;x,z` (repeatable).
    #[arg(long, value_parser = parse_column, value_delimiter = ';', allow_hyphen_values = true)]
    positions: Vec<ColumnPos>,
    /// Output directory (default: target/worldlab/YYYYMMDD-HHMMSS).
    #[arg(long)]
    out: Option<PathBuf>,
}

#[derive(Debug, Args)]
struct RelightDiskArgs {
    /// Paper's world directory (from `paper-gen`; holds `level.dat` and `dimensions/`).
    #[arg(long)]
    paper: PathBuf,
    /// Radius R of the square Paper pregenerated (default: `worldlab-paper.json` next to the
    /// world).
    #[arg(long)]
    radius: Option<u32>,
    /// Centre chunk `x,z` of the square (default: `worldlab-paper.json`, else 0,0).
    #[arg(long, value_parser = parse_chunk_coord, allow_hyphen_values = true)]
    center: Option<ChunkCoord>,
    /// Radius of the compared interior (default R - 2).
    #[arg(long)]
    interior: Option<u32>,
    /// Lighting order.
    #[arg(long, value_enum, default_value_t = RelightOrder::Load)]
    order: RelightOrder,
    /// Dimension to relight.
    #[arg(long, default_value = OVERWORLD, value_parser = parse_dimension_arg)]
    dimension: String,
    #[command(flatten)]
    diff: DiffArgs,
    /// Report directory (default: target/worldlab/YYYYMMDD-HHMMSS).
    #[arg(long)]
    report: Option<PathBuf>,
}

#[derive(Debug, Args)]
struct EditsArgs {
    #[command(flatten)]
    paper: PaperArgs,
    #[command(flatten)]
    diff: DiffArgs,
    /// Run Plank with `[light] write-trusted` off (the default of `plank.toml` is on, D36):
    /// its light on disk then reads as unknown.
    #[arg(long)]
    no_write_trusted: bool,
    /// Radius of the square around the edited chunk compared on disk and after the rejoin.
    #[arg(long, default_value_t = 2)]
    compare_radius: u32,
    /// Output directory: the report and both worlds' region files (default:
    /// target/worldlab/YYYYMMDD-HHMMSS).
    #[arg(long)]
    out: Option<PathBuf>,
}

#[derive(Debug, Args)]
struct TicksArgs {
    /// The scenario file (format: `crates/plank-worldlab/README.md`, "ticks").
    #[arg(long)]
    scenario: PathBuf,
    #[command(flatten)]
    paper: PaperArgs,
    #[command(flatten)]
    diff: DiffArgs,
    /// Run this many tick steps after the trigger instead of the scenario's `steps`.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=i64::from(ticks::MAX_STEPS)))]
    steps: Option<u32>,
    /// Output directory: the report and both worlds' region files (default:
    /// target/worldlab/YYYYMMDD-HHMMSS).
    #[arg(long)]
    out: Option<PathBuf>,
}

#[derive(Debug, Args)]
struct LoadArgs {
    /// The scenario file (format: `crates/plank-worldlab/README.md`, "ticks").
    #[arg(long)]
    scenario: PathBuf,
    /// RCON address of the running server.
    #[arg(long, default_value = "127.0.0.1:25575")]
    rcon: std::net::SocketAddr,
    /// RCON password.
    #[arg(long)]
    rcon_password: String,
    /// The server's process id (its CPU time and resident set are read from /proc).
    #[arg(long)]
    pid: Option<u32>,
    /// Server label kept in the result: plank, paper or vanilla.
    #[arg(long)]
    server: String,
    /// Machine label.
    #[arg(long)]
    machine: String,
    /// Repetition within a block.
    #[arg(long, default_value_t = 1)]
    rep: u32,
    /// Game ticks per `/tick query` sample.
    #[arg(long, default_value_t = 100)]
    window: u32,
    /// Seconds of frozen settling after the builds, before the window.
    #[arg(long, default_value_t = 5)]
    warmup: u32,
    /// Result file.
    #[arg(long)]
    out: PathBuf,
}

#[derive(Debug, Args)]
struct MobsArgs {
    /// The scenario file (format: the module documentation of `mobs.rs`); required unless merging.
    #[arg(long)]
    scenario: Option<PathBuf>,
    /// View and simulation distance of both servers.
    #[arg(long, default_value_t = 6)]
    view_distance: u8,
    #[command(flatten)]
    diff: DiffArgs,
    /// Runs per server instead of the scenario's `runs`.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=i64::from(mobs::MAX_RUNS)))]
    runs: Option<u32>,
    /// Game seconds per run instead of the scenario's `seconds`.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=i64::from(mobs::MAX_SECONDS)))]
    seconds: Option<u32>,
    /// Output directory: the report and `metrics.txt` (default: target/worldlab/YYYYMMDD-HHMMSS).
    #[arg(long)]
    out: Option<PathBuf>,
    #[command(flatten)]
    select: SelectArgs,
    /// The deterministic per-tick differential (ADR 0029, `lockstep.rs`) instead of the
    /// statistical run: the scenario's setup, no clients, `--ticks` stepped ticks, the dumps
    /// diffed record by record. `--server` runs one side only.
    #[arg(long)]
    lockstep: bool,
    /// Lockstep: the seed of the randoms.
    #[arg(long, default_value_t = lockstep::DEFAULT_SEED, requires = "lockstep")]
    seed: i64,
    /// Lockstep: ticks recorded after the setup.
    #[arg(long, default_value_t = lockstep::DEFAULT_TICKS, requires = "lockstep",
        value_parser = clap::value_parser!(u32).range(1..=1_000_000))]
    ticks: u32,
    /// Lockstep: only compare `lockstep/paper.txt` and `lockstep/plank.txt` already in `--out`.
    #[arg(long, requires = "lockstep")]
    compare_only: bool,
    /// Lockstep: compare Plank's dump with this Plank dump (another build's) instead of Paper's.
    #[arg(long, requires = "lockstep", value_name = "DUMP")]
    against: Option<PathBuf>,
    /// Lockstep, debugging: print the reference's draws of the level and entity randoms by caller.
    #[arg(long, requires = "lockstep")]
    count_draws: bool,
    #[command(subcommand)]
    sub: Option<MergeCommand>,
}

/// Which servers and runs one process executes (sharding; see `shard.rs`).
#[derive(Debug, Args)]
struct SelectArgs {
    /// Run only this server (default: both).
    #[arg(long, value_enum, default_value_t = ServerSel::Both)]
    server: ServerSel,
    /// Run only these runs, 1-based and inclusive (`START..END` or `N`); every run keeps the
    /// number it has in the full sequence.
    #[arg(long, value_parser = shard::parse_range)]
    run_range: Option<std::ops::RangeInclusive<u32>>,
    /// Also print every run's raw metrics as a `WLSHARD-BEGIN`/`WLSHARD-END` log block.
    #[arg(long)]
    emit_shards: bool,
    /// How game time advances: `realtime` (default) or `sprint` (`/tick sprint` between the
    /// snapshots, the game frozen while one is taken; every measurement is on game ticks and
    /// `perf.tps` is not measured). A scenario that cannot sprint runs in real time.
    #[arg(long, value_enum, default_value_t = Pace::Realtime)]
    pace: Pace,
}

impl SelectArgs {
    fn selection(&self) -> Selection {
        Selection {
            server: self.server,
            range: self.run_range.clone(),
            emit: self.emit_shards,
        }
    }

    fn pace(&self) -> Pace {
        self.pace
    }
}

#[derive(Debug, Subcommand)]
enum MergeCommand {
    /// Compare the shard files of sharded runs (the directories they were written to).
    Merge(MergeArgs),
}

#[derive(Debug, Args)]
struct MergeArgs {
    /// The same scenario file the shards ran.
    #[arg(long)]
    scenario: PathBuf,
    #[command(flatten)]
    diff: DiffArgs,
    /// Output directory: the report and `metrics.txt` (default: target/worldlab/YYYYMMDD-HHMMSS).
    #[arg(long)]
    out: Option<PathBuf>,
    /// Paper's shards may come from another build of Plank than Plank's own (a result cache of
    /// Paper's runs); every other field must still agree.
    #[arg(long)]
    paper_cached: bool,
    /// Directories holding `shard-*.txt` files.
    #[arg(required = true)]
    dirs: Vec<PathBuf>,
}

#[derive(Debug, Args)]
struct SpawningArgs {
    /// The scenario file (format: the module documentation of `spawning.rs`); required unless merging.
    #[arg(long)]
    scenario: Option<PathBuf>,
    #[command(flatten)]
    diff: DiffArgs,
    /// Runs per server instead of the scenario's `runs`.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=i64::from(spawning::MAX_RUNS)))]
    runs: Option<u32>,
    /// Game seconds per run instead of the scenario's `seconds`.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=i64::from(spawning::MAX_SECONDS)))]
    seconds: Option<u32>,
    /// The `plank` binary (default: next to `worldlab`, built with cargo when missing).
    #[arg(long)]
    plank_bin: Option<PathBuf>,
    /// Output directory: the world (reused when it already holds one), the report and
    /// `metrics.txt` (default: target/worldlab/YYYYMMDD-HHMMSS).
    #[arg(long)]
    out: Option<PathBuf>,
    #[command(flatten)]
    select: SelectArgs,
    #[command(subcommand)]
    sub: Option<MergeCommand>,
}

#[derive(Debug, Args)]
struct EntitiesArgs {
    /// The scenario file (format: `crates/plank-worldlab/README.md`, "entities").
    #[arg(long)]
    scenario: PathBuf,
    /// View and simulation distance of both servers.
    #[arg(long, default_value_t = 6)]
    view_distance: u8,
    #[command(flatten)]
    diff: DiffArgs,
    /// Run this many tick steps instead of the scenario's `steps` (frozen scenarios).
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=i64::from(ticks::MAX_STEPS)))]
    steps: Option<u32>,
    /// Run this many seconds instead of the scenario's `seconds` (living scenarios).
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=i64::from(entities::MAX_SECONDS)))]
    seconds: Option<u32>,
    /// Output directory: the report and both worlds' region and entity files (default:
    /// target/worldlab/YYYYMMDD-HHMMSS).
    #[arg(long)]
    out: Option<PathBuf>,
}

/// Writes the report, prints the summary and maps the outcome to an exit status.
fn finish(report: &RunReport, dir: &Path) -> Result<ExitCode> {
    let paths = report::write_report(report, dir)
        .with_context(|| format!("writing the report to {}", dir.display()))?;
    println!("{}", report::render_summary(report));
    println!("Report: {}", paths.html.display());
    Ok(if report.has_failures() {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    })
}

fn paper_gen(args: PaperGenArgs) -> Result<ExitCode> {
    let outcome = paper::paper_gen(&PaperGenOptions {
        world: args.world.spec(),
        dimension: args.dimension,
        paper: args.paper.options(),
        pregen: args.pregen,
        out: args.out,
    })?;
    println!(
        "Paper world: {} ({} of {} chunks full)",
        outcome.world_dir.display(),
        outcome.info.chunks_full,
        outcome.info.chunks_requested
    );
    Ok(ExitCode::SUCCESS)
}

fn plank_gen(args: &PlankGenArgs) -> Result<ExitCode> {
    if args.anvil {
        let world = plank_source::plank_server_gen(
            &args.world.spec(),
            &args.dimension,
            &args.out,
            !args.no_write_trusted,
        )?;
        println!("Plank Anvil world: {}", world.display());
        return Ok(ExitCode::SUCCESS);
    }
    let world = plank_source::plank_gen(&args.world.spec(), &args.dimension, &args.out)?;
    println!(
        "Plank dump: {} ({} chunks)",
        args.out.display(),
        world.chunks.len()
    );
    Ok(ExitCode::SUCCESS)
}

fn compare_disk(args: CompareDiskArgs) -> Result<ExitCode> {
    let spec = args.world.spec();
    // With a directory, the square comes from Plank's source (dump manifest) when known, and so
    // does the report's world line; the world arguments only apply to `--plank-inprocess`.
    let (plank, filter, shown) = match &args.plank {
        Some(dir) => {
            let source = plank_source::detect(dir)?;
            let shown = match &source {
                PlankSource::Dump(dump_dir) => dump::read_manifest(dump_dir)?.spec,
                PlankSource::InProcess(_) | PlankSource::AnvilWorld(_) => None,
            };
            (source, None, shown)
        }
        None => (
            PlankSource::InProcess(spec.clone()),
            Some(spec.clone()),
            Some(spec),
        ),
    };
    let known = args.diff.known();
    let comparison = disk::compare_disk_with_stats(
        &CompareDiskOptions {
            paper_world: args.paper,
            plank,
            dimension: args.dimension,
            filter,
            diff: args.diff.options(),
        },
        &known,
        args.statistical,
    )?;
    let mut report = RunReport::new("World lab: compare-disk");
    report.spec = shown;
    report.disk = Some(comparison.diff);
    report.stats = comparison.stats;
    finish(&report, &args.report.unwrap_or_else(util::default_run_dir))
}

fn compare_stats(args: &CompareStatsArgs) -> Result<ExitCode> {
    let mut spec = args.world.spec();
    spec.level_type = LevelType::Normal;
    let read = |dir: &Path, label: &str| -> Result<_> {
        let mut world = disk::read_world(dir, &args.dimension, None, label)
            .with_context(|| format!("reading {}", dir.display()))?;
        world.retain_square(&spec);
        Ok(world)
    };
    let a = read(&args.a, "paper-a")?;
    let b = read(&args.b, "paper-b")?;
    let stats = stats::compare_stats(
        &a,
        &b,
        stats::Tolerance::default(),
        "Statistics: Paper vs Paper (calibration)",
    );
    let mut report = RunReport::new("World lab: compare-stats");
    report.spec = Some(spec);
    report.stats = Some(stats);
    finish(
        &report,
        &args.report.clone().unwrap_or_else(util::default_run_dir),
    )
}

fn compare_net(args: CompareNetArgs) -> Result<ExitCode> {
    let known = args.diff.known();
    let mut world = args.world.spec();
    world.version.clone_from(&args.paper.version);
    let options = CompareNetOptions {
        world,
        positions: args.positions,
        paper: args.paper.options(),
        diff: args.diff.options(),
    };
    let diff = net::compare_net(&options, &known)?;
    let mut report = RunReport::new("World lab: compare-net");
    report.spec = Some(options.world);
    report.net = Some(diff);
    finish(&report, &args.report.unwrap_or_else(util::default_run_dir))
}

fn run_all(args: RunArgs) -> Result<ExitCode> {
    let known = args.diff.known();
    let mut world = args.world.spec();
    // One release drives both sides: `--version` is Paper's release, and Plank generates
    // the same one with its own data.
    world.version.clone_from(&args.paper.version);
    let out = args.out.unwrap_or_else(util::default_run_dir);
    let options = RunOptions {
        world,
        dimension: args.dimension,
        paper: args.paper.options(),
        pregen: args.pregen,
        diff: args.diff.options(),
        skip_disk: args.skip_disk,
        paper_twice: args.paper_twice,
        plank_anvil: args.plank_anvil,
        write_trusted: !args.no_write_trusted,
        skip_net: args.skip_net,
        positions: args.positions,
        out_dir: out.clone(),
    };
    let report = run::run(&options, &known)?;
    finish(&report, &out)
}

fn relight_disk(args: RelightDiskArgs) -> Result<ExitCode> {
    let recorded = relight::paper_square(&args.paper);
    let radius = args
        .radius
        .or_else(|| recorded.as_ref().map(|s| s.radius))
        .context("no worldlab-paper.json next to the world: give --radius")?;
    let center = args
        .center
        .or_else(|| recorded.as_ref().map(|s| s.center))
        .unwrap_or_default();
    let square = WorldSpec {
        radius,
        center,
        ..recorded.unwrap_or(WorldSpec {
            version: "26.3".to_owned(),
            level_type: LevelType::Normal,
            seed: DEFAULT_SEED,
            generator_settings: None,
            structures: false,
            center,
            radius,
        })
    };
    let options = RelightOptions {
        paper_world: args.paper,
        dimension: args.dimension,
        square: square.clone(),
        interior: args
            .interior
            .unwrap_or_else(|| relight::default_interior(radius)),
        order: args.order,
        diff: args.diff.options(),
    };
    let diff = relight::relight_disk(&options, &args.diff.known())?;
    let mut report = RunReport::new("World lab: relight-disk");
    report.spec = Some(square);
    report.disk = Some(diff);
    finish(&report, &args.report.unwrap_or_else(util::default_run_dir))
}

fn run_edits(args: EditsArgs) -> Result<ExitCode> {
    let out = args.out.unwrap_or_else(util::default_run_dir);
    let options = EditsOptions {
        paper: args.paper.options(),
        diff: args.diff.options(),
        write_trusted: !args.no_write_trusted,
        compare_radius: args.compare_radius,
        out_dir: out.clone(),
    };
    let report = edits::run_edits(&options, &args.diff.known())?;
    finish(&report, &out)
}

fn run_ticks(args: TicksArgs) -> Result<ExitCode> {
    let scenario = Scenario::load(&args.scenario)?;
    let out = args.out.unwrap_or_else(util::default_run_dir);
    let options = TicksOptions {
        scenario,
        paper: args.paper.options(),
        diff: args.diff.options(),
        steps: args.steps,
        out_dir: out.clone(),
    };
    let report = ticks::run_ticks(&options, &args.diff.known())?;
    finish(&report, &out)
}

fn run_load(args: LoadArgs) -> Result<ExitCode> {
    let scenario = Scenario::load(&args.scenario)?;
    let options = load::LoadOptions {
        scenario,
        rcon: args.rcon,
        password: args.rcon_password,
        pid: args.pid,
        server: args.server,
        machine: args.machine,
        rep: args.rep,
        window: args.window,
        warmup: args.warmup,
        out: args.out,
    };
    load::run(&options)?;
    Ok(ExitCode::SUCCESS)
}

fn run_entities(args: EntitiesArgs) -> Result<ExitCode> {
    let scenario = EntityScenario::load(&args.scenario)?;
    let out = args.out.unwrap_or_else(util::default_run_dir);
    let options = EntitiesOptions {
        scenario,
        view_distance: args.view_distance,
        diff: args.diff.options(),
        steps: args.steps,
        seconds: args.seconds,
        out_dir: out.clone(),
    };
    let report = entities::run_entities(&options, &args.diff.known())?;
    finish(&report, &out)
}

/// Prints the merged raw metrics as a block (a driver saves it as `metrics.txt`) and finishes.
fn finish_merge(report: &RunReport, raw: &str, out: &Path) -> Result<ExitCode> {
    println!(
        "WLMETRICS-BEGIN
{raw}WLMETRICS-END"
    );
    finish(report, out)
}

fn run_mobs(args: MobsArgs) -> Result<ExitCode> {
    if let Some(MergeCommand::Merge(merge)) = args.sub {
        let scenario = MobScenario::load(&merge.scenario)?;
        let out = merge.out.unwrap_or_else(util::default_run_dir);
        let (report, raw) = mobs::merge_mobs(
            &scenario,
            &merge.dirs,
            &out,
            &merge.diff.options(),
            &merge.diff.known(),
            merge.paper_cached,
        )?;
        return finish_merge(&report, &raw, &out);
    }
    let scenario = MobScenario::load(args.scenario.as_deref().context("--scenario is required")?)?;
    let out = args.out.unwrap_or_else(util::default_run_dir);
    if args.lockstep {
        let identical = lockstep::run(&lockstep::LockstepOptions {
            scenario,
            seed: args.seed,
            ticks: args.ticks,
            out,
            servers: args.select.server,
            compare_only: args.compare_only,
            against: args.against,
            count_draws: args.count_draws,
        })?;
        return Ok(if identical {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(1)
        });
    }
    let options = MobsOptions {
        scenario,
        view_distance: args.view_distance,
        diff: args.diff.options(),
        runs: args.runs,
        seconds: args.seconds,
        out_dir: out.clone(),
        selection: args.select.selection(),
        pace: args.select.pace(),
    };
    let report = mobs::run_mobs(&options, &args.diff.known())?;
    finish(&report, &out)
}

fn run_spawning(args: SpawningArgs) -> Result<ExitCode> {
    if let Some(MergeCommand::Merge(merge)) = args.sub {
        let scenario = SpawnScenario::load(&merge.scenario)?;
        let out = merge.out.unwrap_or_else(util::default_run_dir);
        let (report, raw) = spawning::merge_spawning(
            &scenario,
            &merge.dirs,
            &out,
            &merge.diff.options(),
            &merge.diff.known(),
            merge.paper_cached,
        )?;
        return finish_merge(&report, &raw, &out);
    }
    let scenario =
        SpawnScenario::load(args.scenario.as_deref().context("--scenario is required")?)?;
    let out = args.out.unwrap_or_else(util::default_run_dir);
    let options = SpawningOptions {
        scenario,
        diff: args.diff.options(),
        runs: args.runs,
        seconds: args.seconds,
        out_dir: out.clone(),
        plank_bin: args.plank_bin,
        selection: args.select.selection(),
        pace: args.select.pace(),
    };
    let report = spawning::run_spawning(&options, &args.diff.known())?;
    finish(&report, &out)
}

fn paper_cleanup(args: &CleanupArgs) -> Result<ExitCode> {
    let removed = paper::cleanup(args.force)?;
    if removed.is_empty() {
        println!("No world lab containers removed.");
    }
    Ok(ExitCode::SUCCESS)
}

fn execute(command: Command) -> Result<ExitCode> {
    match command {
        Command::PaperGen(args) => paper_gen(args),
        Command::PlankGen(args) => plank_gen(&args),
        Command::CompareDisk(args) => compare_disk(args),
        Command::CompareStats(args) => compare_stats(&args),
        Command::CompareNet(args) => compare_net(args),
        Command::Run(args) => run_all(args),
        Command::RelightDisk(args) => relight_disk(args),
        Command::Edits(args) => run_edits(args),
        Command::Ticks(args) => run_ticks(args),
        Command::Load(args) => run_load(args),
        Command::Entities(args) => run_entities(args),
        Command::Mobs(args) => run_mobs(args),
        Command::Spawning(args) => run_spawning(args),
        Command::Bench(command) => run_bench(command),
        Command::Chunkgen(command) => run_chunkgen(command),
        Command::PaperCleanup(args) => paper_cleanup(&args),
    }
}

fn run_bench(command: BenchCommand) -> Result<ExitCode> {
    match command {
        BenchCommand::World(args) => {
            let scenario = bench::BenchScenario::load(&args.scenario)?;
            bench::build_world(&bench::WorldOptions {
                scenario,
                out: args.out,
                plan_only: args.plan_only,
            })?;
        }
        BenchCommand::Run(args) => {
            bench::run(&bench::RunOptions {
                bench: args.bench,
                server: args.server,
                runs: args.runs,
                machine: args.machine,
                out: args.out,
                plank_bin: args.plank_bin,
                warmup: args.warmup,
                windows: args.windows,
                client_version: args.client_version,
            })?;
        }
        BenchCommand::Report(args) => println!("{}", bench::report(&args.paths)?),
        BenchCommand::Footprint(args) => {
            footprint::run(&footprint::FootprintOptions {
                server: args.server,
                machine: args.machine,
                out: args.out,
                plank_bin: args.plank_bin,
                idle_secs: args.idle_secs,
                bots: args.bots,
                view_distance: args.view_distance,
                memory: args.memory,
            })?;
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn run_chunkgen(command: ChunkgenCommand) -> Result<ExitCode> {
    match command {
        ChunkgenCommand::View(args) => {
            let result = chunkgen::view(
                &chunkgen::ViewOptions {
                    target: args.target.target(),
                    game: args.game,
                    spawn: args.spawn.map(|c| [c.x, c.z]),
                    view_distance: args.view_distance,
                    quiet: Duration::from_secs(args.quiet),
                    limit: Duration::from_secs(args.limit),
                    client_version: args.client_version,
                },
                &args.labels.labels(),
            )?;
            chunkgen::save(&args.labels.out, &result)?;
        }
        ChunkgenCommand::Chunky(args) => {
            let result = chunkgen::chunky(
                &args.target.target(),
                args.radius,
                &args.log,
                &args.labels.labels(),
            )?;
            chunkgen::save(&args.labels.out, &result)?;
        }
        ChunkgenCommand::PlankPregen(args) => {
            let result = chunkgen::plank_pregen(&args.log, &args.labels.labels())?;
            chunkgen::save(&args.labels.out, &result)?;
        }
        ChunkgenCommand::Scan(args) => {
            let mut result = chunkgen::load(&args.result)?;
            chunkgen::scan(&args.world, &mut result, args.square_radius)?;
            chunkgen::save(&args.result, &result)?;
        }
        ChunkgenCommand::Rcon(args) => {
            let commands: Vec<&str> = args.commands.iter().map(String::as_str).collect();
            chunkgen::rcon(&args.target.target(), &commands)?;
        }
        ChunkgenCommand::Report(args) => {
            println!("{}", chunkgen::report(&chunkgen::collect(&args.paths)?));
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    // The in-process paths below read the registry data and dimension types that are not
    // in the repository: load them from the official server jars first, like the
    // server does at start-up. Idempotent, so the library paths install again cheaply.
    if let Err(e) = plank_mojang::testing::install_registries() {
        eprintln!("error: {e:#}");
        return ExitCode::from(2);
    }
    // Ctrl+C and closing the console skip `Drop`: remove the containers first.
    if let Err(e) = interrupt::install() {
        eprintln!("warning: no cleanup on Ctrl+C: {e:#}");
    }
    match execute(cli.command) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    fn parse(args: &[&str]) -> Command {
        Cli::try_parse_from(std::iter::once("worldlab").chain(args.iter().copied()))
            .unwrap_or_else(|e| panic!("{args:?}: {e}"))
            .command
    }

    #[test]
    fn every_command_parses() {
        let Command::Run(run) = parse(&[
            "run",
            "--type",
            "flat",
            "--seed",
            "-5",
            "--radius",
            "3",
            "--center",
            "-2,7",
            "--positions",
            "-100,20;0,0",
            "--positions",
            "5,5",
        ]) else {
            panic!("not run");
        };
        assert_eq!(run.world.spec().seed, -5);
        assert_eq!(run.world.spec().center, ChunkCoord::new(-2, 7));
        assert_eq!(run.positions.len(), 3);
        assert_eq!(run.positions[0], ColumnPos { x: -100, z: 20 });

        assert!(matches!(
            parse(&[
                "compare-disk",
                "--paper",
                "p",
                "--plank-inprocess",
                "--radius",
                "2"
            ]),
            Command::CompareDisk(_)
        ));
        assert!(matches!(
            parse(&["compare-disk", "--paper", "p", "--plank", "d"]),
            Command::CompareDisk(_)
        ));
        assert!(matches!(
            parse(&["compare-net", "--positions", "1,2"]),
            Command::CompareNet(_)
        ));
        assert!(matches!(
            parse(&["paper-gen", "--pregen", "forceload", "--out", "o"]),
            Command::PaperGen(_)
        ));
        assert!(matches!(
            parse(&["plank-gen", "--out", "o"]),
            Command::PlankGen(_)
        ));
        assert!(matches!(
            parse(&["paper-cleanup"]),
            Command::PaperCleanup(CleanupArgs { force: false })
        ));
    }

    #[test]
    fn light_commands_parse() {
        assert!(matches!(
            parse(&["plank-gen", "--out", "o", "--anvil", "--no-write-trusted"]),
            Command::PlankGen(PlankGenArgs {
                anvil: true,
                no_write_trusted: true,
                ..
            })
        ));
        assert!(
            Cli::try_parse_from(["worldlab", "plank-gen", "--out", "o", "--no-write-trusted"])
                .is_err()
        );
        let Command::Run(anvil) = parse(&["run", "--plank-anvil", "--no-write-trusted"]) else {
            panic!("not run");
        };
        assert!(anvil.plank_anvil && anvil.no_write_trusted);
        let Command::Run(default) = parse(&["run", "--plank-anvil"]) else {
            panic!("not run");
        };
        assert!(!default.no_write_trusted && !default.paper_twice);
        let Command::Run(twice) = parse(&["run", "--paper-twice"]) else {
            panic!("not run");
        };
        assert!(twice.paper_twice);
        let Command::RelightDisk(relight) = parse(&[
            "relight-disk",
            "--paper",
            "w",
            "--radius",
            "12",
            "--center",
            "-1,2",
            "--order",
            "fixlight",
        ]) else {
            panic!("not relight-disk");
        };
        assert_eq!(
            (relight.radius, relight.center, relight.interior),
            (Some(12), Some(ChunkCoord::new(-1, 2)), None)
        );
        assert_eq!(relight.order, RelightOrder::Fixlight);
        let Command::Edits(edits) = parse(&[
            "edits",
            "--view-distance",
            "4",
            "--no-write-trusted",
            "--compare-radius",
            "1",
        ]) else {
            panic!("not edits");
        };
        assert_eq!(edits.paper.options().view_distance, 4);
        assert!(edits.no_write_trusted);
        assert_eq!(edits.compare_radius, 1);
        assert!(matches!(
            parse(&["paper-cleanup", "--force"]),
            Command::PaperCleanup(CleanupArgs { force: true })
        ));
    }

    #[test]
    fn ticks_command_parses() {
        let Command::Ticks(ticks) = parse(&[
            "ticks",
            "--scenario",
            "scenarios/torch-tower.txt",
            "--view-distance",
            "4",
            "--steps",
            "12",
            "--no-light",
        ]) else {
            panic!("not ticks");
        };
        assert_eq!(ticks.scenario, PathBuf::from("scenarios/torch-tower.txt"));
        assert_eq!(ticks.paper.options().view_distance, 4);
        assert_eq!(ticks.steps, Some(12));
        assert!(!ticks.diff.options().compare_light);
        let Command::Ticks(defaults) = parse(&["ticks", "--scenario", "s.txt"]) else {
            panic!("not ticks");
        };
        assert_eq!((defaults.steps, defaults.out), (None, None));
        assert!(Cli::try_parse_from(["worldlab", "ticks"]).is_err());
        assert!(
            Cli::try_parse_from(["worldlab", "ticks", "--scenario", "s", "--steps", "0"]).is_err()
        );
    }
}
