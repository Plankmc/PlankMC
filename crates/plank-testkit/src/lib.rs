//! # plank-testkit
//!
//! **Layer:** tooling (may depend on anything).
//!
//! * [`client`]: a scripted headless Minecraft client that records every packet it receives.
//!   It decodes only what it must answer (keep-alives, teleports, chunk batches), so traces
//!   captured from Paper are independent of Plank's clientbound codecs. Online logins expose the
//!   signed server hash before `key`, and a fixture-backed [`client::ChatSigner`] builds signed
//!   chat packets for the e2e tests.
//! * [`harness`]: starts Plank in-process and the Paper reference server in Docker.
//! * [`trace`]: helpers to normalise and compare traces.
//! * [`session`]: a client that stays online and can be moved, for multi-position captures.
//! * [`paper`]: throwaway Paper containers (start, RCON, `tick freeze`, restart, clean stop and
//!   world copy) for the M3 differential tests; the long-lived references are only read.
//! * [`world_scan`]: an independent Anvil reader (the oracle of world tests), directory
//!   snapshots and the settle procedure for Paper worlds.
//! * [`fixtures`]: paths of the golden fixtures in `tests/fixtures/26.3/` and copy-to-tempdir
//!   helpers (tests never open fixtures in place).
//! * [`compare`]: chunk, login and position comparison of captures.
//! * [`movement_cases`]: movement validation cases run against Plank and Paper alike.
//! * [`rcon`]: a synchronous Source RCON client and [`rcon::RconTarget`] (address and password)
//!   for running commands on Paper throwaways and on Plank (M6).
//! * [`interaction`]: the M7 client actions of a [`client::Session`] (digging, using items,
//!   signs, the held slot, creative slots, container clicks with `plank-items` hashes, closing,
//!   pick block, drops, the hand swap and recipe placement).
//! * [`stacks`]: decoding the stacks of captured packets with `plank-items` (an explicit
//!   component length measure), hashed and delimited stacks for serverbound packets, and a
//!   client-side view of menus.
//! * [`blocks_cases`]: block interaction packets normalised for the M7/M8 block suites
//!   (entity ids as names, sets for hash orders, light kept apart) and chunk helpers (the
//!   loaded and border chunks of a trace, single blocks and light values of a chunk packet).
//! * [`inventory_cases`]: the servers, scripted players, normalised packet rendering and
//!   known-difference comparison of the M7 item, container and recipe suites.
//! * [`tick_cases`]: the M9 tick harness: a frozen join as operator, `tick step 1` steps
//!   delimited by `ticking_step` with filtered settles, and per-step rendering of block
//!   changes, level events, sounds, block events and `neighbor_updates` debug events.
//! * [`combat_cases`]: the M10 real-time melee harness: two to five operator clients placed at
//!   exact positions and rotations, attack, punch, interact, hotbar, sprint, drop and move
//!   senders, and per-client packet logs of combat packets (damage, health, motion, sounds,
//!   attributes, entity data, equipment, kicks).
//! * [`living_cases`]: the M10 living harness: a real-time survival scripted player (health,
//!   food and effect timelines, scripted falls with ground flags, the death screen and the
//!   `client_command` respawn, eating with `use_item` and its release) and timelines of the
//!   living packets per player.
//! * [`bench_bot`]: a lean scripted client for server benchmarks that records nothing.
//! * [`auth_server`]: a fake Minecraft services server (discovery, `join`, `hasJoined`,
//!   `/publickeys`) with fault modes and a fixed test services key, for online-mode tests.

#![forbid(unsafe_code)]
// Test tooling reports progress and diffs on stdout.
#![allow(clippy::print_stdout, clippy::print_stderr)]

pub mod auth_server;
pub mod bench_bot;
pub mod blocks_cases;
pub mod client;
pub mod combat_cases;
pub mod compare;
pub mod comparison_rules;
pub mod debug_trace;
pub mod fixtures;
pub mod harness;
pub mod interaction;
pub mod inventory_cases;
pub mod living_cases;
pub mod movement_cases;
pub mod paper;
pub mod rcon;
pub mod session;
pub mod stacks;
pub mod tick_cases;
pub mod trace;
pub mod vanilla;
#[cfg(feature = "docker")]
pub mod vanilla_probe;
pub mod world_scan;
