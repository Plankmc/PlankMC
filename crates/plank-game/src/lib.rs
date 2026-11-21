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
//! * [`entity`]: item entities;
//! * [`util`]: Java hash iteration order.
//!
//! Design: `reference/m7-research/M7-M8-DESIGN.md`, decisions D4 and D6-D30;
//! `reference/m9-research/M9-DESIGN.md` for M9, `reference/m9-research/M9B-DESIGN.md` for M9b.

#![forbid(unsafe_code)]

pub mod block_entity;
pub mod blocks;
pub mod container;
pub mod embedded;
pub mod entity;
pub mod environment;
pub mod fire;
pub mod fluids;
pub mod growth;
pub mod interaction;
pub mod inventory;
pub mod loot;
pub mod menu;
pub mod piston;
pub mod providers;
pub mod rail;
pub mod recipe;
pub mod redstone;
pub mod util;
pub mod world;
