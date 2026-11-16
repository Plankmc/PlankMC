//! # plank-data
//!
//! **Layer:** foundation (pure, no I/O, no internal dependencies).
//!
//! Read-only tables describing the targeted vanilla version: protocol and data versions, block
//! states, built-in registries, synchronized data-driven registries, network tags, dimension
//! types, game rules ([`game_rules`]) and the English translations the server renders itself
//! ([`lang`]).
//!
//! The tables under `src/generated/` are produced by `cargo xtask codegen` from the JSON in
//! `data/<version>/`, which `cargo xtask extract-data` obtains by running the vanilla server's
//! built-in data generator. Do not edit generated files by hand; regenerate them.

#![forbid(unsafe_code)]

pub mod blocks;
pub mod dimension;
pub mod game_rules;
pub mod lang;
pub mod registry;
pub mod tags;

/// Version constants of the targeted Minecraft release.
#[rustfmt::skip]
#[path = "generated/version.rs"]
pub mod version;

pub use registry::Registry;
