//! Primed TNT (M10 design D18): priming from every source, the tick (Spigot's cap, gravity,
//! `move`, block effects, drag, ground damping, the fuse, the explosion **then** the discard,
//! Paper's order; the fluid update otherwise) and the keys `fuse`, `block_state`,
//! `explosion_power` (only when it is not 4) and `owner`. The block side is
//! [`crate::blocks::tnt`]; explosions are [`crate::world::explosion`].
//!
//! W0 stub: the record and the entry points exist; nothing primes. TN (W3) fills them.

use plank_types::BlockPos;

use super::EntityRef;
use crate::world::BlockWorld;

/// `PrimedTnt.DEFAULT_FUSE_TIME`.
pub const DEFAULT_FUSE: i32 = 80;
/// `PrimedTnt.DEFAULT_EXPLOSION_POWER`.
pub const DEFAULT_EXPLOSION_POWER: f32 = 4.0;
/// Spigot's `max-tnt-per-tick` default (D2): the 101st TNT of a tick and later skip their
/// tick.
pub const MAX_TNT_PER_TICK: u32 = 100;

/// The fields of a `minecraft:tnt`.
#[derive(Debug, Clone, PartialEq)]
pub struct PrimedTnt {
    /// `fuse` (synched index 8).
    pub fuse: i32,
    /// `block_state` (synched index 9).
    pub block_state: u16,
    /// `explosion_power`.
    pub explosion_power: f32,
    /// `owner` (the UUID of the entity that primed it).
    pub owner: Option<u128>,
}

impl PrimedTnt {
    /// A fresh primed TNT of `block_state` with the default fuse and power.
    pub const fn new(block_state: u16, owner: Option<u128>) -> Self {
        Self {
            fuse: DEFAULT_FUSE,
            block_state,
            explosion_power: DEFAULT_EXPLOSION_POWER,
            owner,
        }
    }
}

/// `TntBlock.prime`: a primed TNT at the bottom centre of `pos` with its random launch angle
/// and `entity.tnt.primed`, unless `tnt_explodes` is false. Returns its id.
pub fn prime(world: &mut dyn BlockWorld, pos: BlockPos, source: Option<EntityRef>) -> Option<i32> {
    let _ = (world, pos, source);
    None
}

/// One `PrimedTnt.tick` of the entity `id`.
pub fn tick(world: &mut dyn BlockWorld, id: i32) {
    let _ = (world, id);
}
