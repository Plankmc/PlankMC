//! The village system (M11e): points of interest, gossip, trades, raids, bells and the
//! spawners that gather around a village.
//!
//! The SK-K seam reserves this slice's module roots: [`gossip`] (GP), [`offers`] and
//! [`trade_tables`] (TR), and [`trader_spawn`] (WT). The POI, raid, omen and bell roots belong
//! to the other SK slices.

pub mod gossip;
pub mod offers;
pub mod trade_tables;
pub mod trader_spawn;
