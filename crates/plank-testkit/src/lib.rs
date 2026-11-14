//! # plank-testkit
//!
//! **Layer:** tooling (may depend on anything).
//!
//! * [`client`]: a scripted headless Minecraft client that records every packet it receives.
//!   It decodes only what it must answer (keep-alives, teleports, chunk batches), so traces
//!   captured from Paper are independent of Plank's clientbound codecs.
//! * [`harness`]: starts Plank in-process and the Paper reference server in Docker.
//! * [`trace`]: helpers to normalise and compare traces.

#![forbid(unsafe_code)]
// Test tooling reports progress and diffs on stdout.
#![allow(clippy::print_stdout, clippy::print_stderr)]

pub mod client;
pub mod harness;
pub mod trace;
