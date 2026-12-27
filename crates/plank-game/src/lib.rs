//! # plank-game
//!
//! **Layer:** domain (pure: no I/O, no async, no wall clock, no `unsafe`; read-only lookup
//! tables built on first use are allowed).
//!
//! The game rules that sit on top of the world model and item stacks:
//!
//! * [`world`]: the block mutation seam (`BlockWorld`), update flags, the neighbour updater,
//!   the side-effect outbox the application drains each tick, scheduled ticks, block events,
//!   block-entity tickers, random ticks and the tick phase driver;
//! * [`blocks`]: block behaviour (the hooks, the M9 reaction table, shape updates, support,
//!   placement families, signs);
//! * [`block_entity`]: the live block-entity store;
//! * [`fluids`], [`redstone`], [`piston`]: fluids, redstone and pistons (M9);
//! * [`environment`], [`growth`], [`fire`], [`rail`]: the level's environment, growth and
//!   decay, fire, rails (M9b);
//! * [`interaction`]: digging and placement rules, buckets;
//! * [`loot`]: block loot tables;
//! * [`menu`], [`inventory`], [`container`]: menus, player inventories and container blocks;
//! * [`recipe`]: the recipe manager, matching and unlocks;
//! * [`providers`]: the context number providers of compost, furnace and brewing fuel (M9b);
//! * [`entity`]: the entity store, entity physics and the simulated kinds (M7 items; M10);
//! * [`living`], [`attribute`], [`enchant`], [`combat`], [`award`]: living entities, the
//!   damage pipeline, effects, food and experience; attributes; the enchantment-effect
//!   evaluator; melee; the statistics and advancements implementation (M10);
//! * [`hooks`]: the plugin hooks and post-events (ADR 0022);
//! * [`util`]: Java hash iteration order and `java.util.Random`.
//!
//! Design: `reference/m7-research/M7-M8-DESIGN.md`, decisions D4 and D6-D30;
//! `reference/m9-research/M9-DESIGN.md` for M9, `reference/m9-research/M9B-DESIGN.md` for M9b,
//! `reference/m10-research/M10-DESIGN.md` for M10.

#![forbid(unsafe_code)]

pub mod advancement;
pub mod attribute;
pub mod award;
pub mod block_entity;
pub mod blocks;
pub mod combat;
pub mod container;
pub mod enchant;
pub mod entity;
pub mod environment;
pub mod exploration;
pub mod fire;
pub mod fluids;
pub mod growth;
pub mod hooks;
pub mod interaction;
pub mod inventory;
pub mod living;
pub mod lockstep;
pub mod loot;
pub mod map;
pub mod menu;
pub mod piston;
pub mod providers;
pub mod rail;
pub mod recipe;
pub mod redstone;
pub mod scoreboard;
pub mod stat;
pub mod util;
pub mod village;
pub mod world;

#[cfg(test)]
mod stored_ids_tests;
