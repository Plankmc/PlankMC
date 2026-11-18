//! # plank-game
//!
//! **Layer:** domain (pure: no I/O, no async, no wall clock, no `unsafe`; read-only lookup
//! tables built on first use are allowed).
//!
//! The game rules that sit on top of the world model and item stacks:
//!
//! * [`world`]: the block mutation seam (`BlockWorld`), update flags, the neighbour updater and
//!   the side-effect outbox the application drains each tick;
//! * [`blocks`]: block behaviour (shape updates, support, placement families, signs);
//! * [`interaction`]: digging and placement rules;
//! * [`loot`]: block loot tables;
//! * [`menu`], [`inventory`], [`container`]: menus, player inventories and container blocks;
//! * [`recipe`]: the recipe manager, matching and unlocks;
//! * [`entity`]: item entities.
//!
//! Design: `reference/m7-research/M7-M8-DESIGN.md`, decisions D4 and D6-D30.

#![forbid(unsafe_code)]

pub mod blocks;
pub mod container;
pub mod embedded;
pub mod entity;
pub mod interaction;
pub mod inventory;
pub mod loot;
pub mod menu;
pub mod recipe;
pub mod world;
