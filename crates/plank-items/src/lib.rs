//! # plank-items
//!
//! **Layer:** domain (pure: no I/O, no async, no wall clock, no `unsafe`; read-only lookup
//! tables built on first use are allowed).
//!
//! Item stacks and their data components, with one schema per component type driving every
//! codec Plank needs:
//!
//! * NBT (player data, container block entities, item entities on disk);
//! * JSON (the default components of every item, extracted from the vanilla generator);
//! * the network form, so stacks cross the protocol boundary pre-encoded (`EncodedStack`,
//!   `DelimitedStack`, `HashedStack` in `plank-protocol`);
//! * CRC32C hashes compared with the hashed stacks the client sends in `container_click`.
//!
//! Stacks that cannot be decoded are kept verbatim in locked slots and written back unchanged.
//! Design: `reference/m7-research/M7-M8-DESIGN.md`, decisions D4, D5 and D17-D20.

#![forbid(unsafe_code)]

pub mod components;
pub mod creative;
pub mod defaults;
pub mod embedded;
pub mod hash;
pub mod ops;
pub mod patch;
pub mod slot;
pub mod stack;
pub mod wire;
