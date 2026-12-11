//! Villages, points of interest, raids, bells and their spawners (M11e, package SK-W).
//!
//! This is the module root of the M11e village work. Every submodule is a path the plan
//! reserves for one package, and starts as a neutral seam: no random draw, no world change,
//! no behaviour of its own. The owning package fills its bodies at its wave, and the lead
//! integrates the result at the gate.
//!
//! SK-W reserves the world-side union:
//!
//! * [`poi`]: the `minecraft:point_of_interest_type` metadata (ticket capacity, search range,
//!   village membership) and the occupancy hooks PO's manager calls (PO);
//! * [`raid`], [`raid_store`]: one raid's stored record and the `minecraft:raids` saved data,
//!   lossless, with the level hook that owns it (RS);
//! * [`omen`], [`raid_waves`]: the omen hooks and the wave table (RA);
//! * [`raid_raider`], [`raid_rewards`]: raider membership and the hero rewards hooks (RV);
//! * [`cat_spawn`], [`siege`]: the cat and siege spawner rules (SP);
//! * [`bell`]: the bell's resonance seam (BL);
//! * [`trader_spawn`]: the wandering trader's saved data (WT);
//! * [`offers`], [`trade_tables`] (TR), [`gossip`] (GP) and [`golem`] (BR) are rooted here
//!   for their packages.
//!
//! The merchant menu lives in [`crate::menu::merchant`].

pub mod bell;
pub mod cat_spawn;
pub mod golem;
pub mod gossip;
pub mod offers;
pub mod omen;
pub mod omen_live;
pub mod poi;
pub mod raid;
pub mod raid_live;
pub mod raid_raider;
pub mod raid_rewards;
pub mod raid_store;
pub mod raid_waves;
pub mod siege;
pub mod trade_tables;
pub mod trader_spawn;

pub use omen::OmenHooks;
pub use poi::{PoiKind, PoiOccupancyHooks};
pub use raid::{RaidData, RaidStatus};
pub use raid_store::{RaidLevel, RaidsStore};

#[cfg(test)]
mod m11e_seam_tests;
