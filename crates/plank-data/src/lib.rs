//! # plank-data
//!
//! **Layer:** foundation (pure, no I/O, no internal dependencies).
//!
//! Read-only tables describing the targeted vanilla version: protocol and data versions, block
//! states, built-in registries, synchronized data-driven registries, network tags, dimension
//! types, game rules ([`game_rules`]) and the English translations the server renders itself
//! ([`lang`], installed at startup from the official server jar because they are Mojang's
//! content). From Plank's data probe (ADR 0013): block physics ([`physics`]), shapes
//! ([`shapes`]), light properties ([`light`]), per-item facts ([`items`]), block sound types
//! ([`sound`]), attributes ([`attributes`]), entity types and synched data layouts
//! ([`entities`]), mob effects and potions ([`effects`]), mob categories, spawn placements and
//! mob sounds ([`mob_data`]). The context number providers item
//! components name ([`providers`]), the villager trades and trade sets ([`trades`]), and the
//! data-driven worldgen registries for vanilla-seed noise generation ([`worldgen`]),
//! the recipes ([`recipes`]), the advancements ([`advancements`]) and the loot tables and
//! trial spawner configs ([`loot`]).
//!
//! The tables under `src/generated/` are produced by `cargo xtask codegen` from the JSON in
//! `data/<version>/`, which `cargo xtask extract-data` obtains by running the vanilla server's
//! built-in data generator and Plank's own data probe. Do not edit generated files by hand;
//! regenerate them.

#![forbid(unsafe_code)]

pub mod advancements;
pub mod attributes;
pub mod blocks;
pub mod dimension;
pub mod effects;
pub mod enchantment_providers;
pub mod entities;
pub mod game_data;
pub mod game_rules;
pub mod game_version;
pub mod items;
pub mod lang;
pub mod light;
pub mod loot;
pub mod map_color;
pub mod mob_data;
pub mod packed;
pub mod physics;
pub mod providers;
pub mod recipes;
pub mod registry;
pub mod shapes;
pub mod sound;
pub mod tags;
pub mod trades;
pub mod translation;
pub mod worldgen;

/// Version constants of the targeted Minecraft release.
#[rustfmt::skip]
#[path = "generated/version.rs"]
pub mod version;

pub use game_version::GameVersion;
pub use registry::Registry;
