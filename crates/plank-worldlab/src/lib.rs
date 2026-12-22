//! # plank-worldlab
//!
//! **Layer:** tooling (may depend on anything).
//!
//! The world lab generates the same world with Plank and with Paper 26.3 and compares them
//! chunk by chunk, so "Plank generates what Paper generates" is checked on whole areas instead
//! of one chunk:
//!
//! * **Disk:** a throwaway Paper container pregenerates a square of chunks; its Anvil world is
//!   read by an *independent* region reader ([`anvil`], [`disk`]) and compared with Plank's
//!   output ([`plank_source`]).
//! * **Statistics:** noise worlds are not reproducible even by Paper itself, so for
//!   `level-type=normal` the disk comparison keeps chunk presence and biomes exact and compares
//!   block groups, block entities and heightmaps statistically ([`stats`]).
//! * **Network:** Plank (in-process) and Paper (container) run at the same time; the testkit
//!   client joins both and every `level_chunk_with_light` is compared ([`net`]).
//!
//! * **Light (M8):** [`relight`] relights Paper's world in-process with Plank's light engine
//!   and compares the interior's light with Paper's; [`edits`] sends the same block edits to
//!   both servers and compares light on disk, after a rejoin and through a border player's
//!   `light_update`s ([`net::fold_trace`]).
//! * **Ticks (M9):** [`ticks`] runs a scenario file (strict builds, one trigger, N frozen
//!   `tick step`s) on both servers and compares the saved worlds, the scheduled tick lists
//!   included.
//! * **Entities (M10):** [`entities`] runs an entity scenario (falling blocks, TNT craters, or
//!   players at real time) on both servers and compares the saved worlds with their entity
//!   chunks, crater statistics, or the players' health and food.
//! * **Mobs (M11a):** [`mobs`] runs a mob scenario (`pasture`, `siege`, `maze`, `herd`, and
//!   the M11d `farm`, `pets` and `rails`) ten times
//!   on both servers and compares displacement, time to target, survival, drops and heat maps
//!   as distributions.
//!
//! * **Bench (M11a):** [`mod@bench`] builds one world with many mobs in Paper and measures the tick
//!   time of each server on copies of it, with the same bots, settings and window.
//!
//! Everything is reduced to one comparison model, [`model::NormalizedChunk`], compared by
//! [`diff`] and written as Markdown, JSON and HTML by [`report`]. The `worldlab` binary
//! (`src/main.rs`) is the command-line front end; [`run`] chains every step.
//!
//! # Usage
//!
//! Prerequisite: Docker Desktop (the `itzg/minecraft-server:java25` image; each throwaway
//! container downloads Paper 26.3 and starts in about 40 s).
//!
//! ```text
//! # Everything: disk + network, one report under target/worldlab/YYYYMMDD-HHMMSS/
//! cargo run --release -p plank-worldlab -- run --type flat --seed 1234567890 --radius 8
//! cargo run --release -p plank-worldlab -- run --radius 8 --positions "200,-40"
//!
//! # The steps on their own
//! worldlab paper-gen --radius 32 --out target/paper-r32        # Paper's Anvil world
//! worldlab plank-gen --radius 32 --out target/plank-r32        # Plank's normalized dump
//! worldlab compare-disk --paper target/paper-r32/world --plank target/plank-r32
//! worldlab compare-net --positions "320,0;-200,96"             # both servers live
//! worldlab relight-disk --paper target/paper-r12/world           # M8 light oracle
//! worldlab edits --view-distance 6                             # M8 light edits script
//! worldlab ticks --scenario crates/plank-worldlab/scenarios/torch-tower.txt  # M9 ticks
//! worldlab entities --scenario crates/plank-worldlab/scenarios/entities/drop.txt  # M10
//! worldlab paper-cleanup                                       # leftover containers
//! ```
//!
//! Exit status: 0 when everything compared is equal or a known difference (the `## World lab`
//! table of `docs/known-differences.md`), 1 on an unknown difference, a comparison that
//! compared nothing or a failed stage, 2 when the command could not run, 130 when interrupted
//! ([`interrupt`] removes the containers first).
//!
//! As a library, the entry points are [`run::run`], [`paper::paper_gen`],
//! [`plank_source::plank_gen`], [`disk::compare_disk`] and [`net::compare_net`]; each
//! comparison returns a [`diff::DiffReport`] and [`report::write_report`] writes the files.
//!
//! The comparison is guarded against false negatives by unit tests that change a single block,
//! biome cell, heightmap column or light nibble on the disk path (chunk NBT), on the network
//! path (chunk packet bytes) and in the differ itself, and require exactly one reported
//! difference at the right position. Chunks that cannot be compared (`chunk.skipped`), chunks
//! a server did not send where it had to (`chunk.missing`) and comparisons that compared
//! nothing (`NOT_COMPARED`) fail a run instead of passing silently.
//!
//! See `crates/plank-worldlab/README.md` for every option and `docs/testing.md` ("World lab")
//! for how it fits the rest of the test suite.

#![forbid(unsafe_code)]
// A command-line tool: progress and summaries go to stdout/stderr.
#![allow(clippy::print_stdout, clippy::print_stderr)]

pub mod anvil;
pub mod bench;
pub mod chunkgen;
pub mod diff;
pub mod disk;
pub mod dump;
pub mod edits;
pub mod entities;
pub mod footprint;
pub mod interrupt;
pub mod known;
pub mod load;
pub mod lockstep;
pub mod mobs;
pub mod model;
pub mod net;
pub mod paper;
pub mod plank_source;
pub mod relight;
pub mod report;
pub mod run;
pub mod settings;
pub mod shard;
pub mod spawning;
pub mod spread;
pub mod stats;
pub mod ticks;
pub mod util;
