//! Experience orbs (M10 design D15): the award ladder (Paper's), the spawn-time merge into an
//! orb with id ≡ r (mod 40), the tick (gravity 0.03, underwater motion, lava pop, the merge
//! every 20 ticks, following the nearest player within 8 blocks, despawn at 6000) and the
//! pickup the player living tick runs (one orb per tick).
//!
//! W0 stub: the record and the entry points exist; nothing spawns. XP (W3) fills them.

use plank_types::Vec3;

use crate::world::BlockWorld;

/// `ExperienceOrb.LIFETIME`.
pub const LIFETIME: i32 = 6000;
/// `ExperienceOrb.ORB_GROUPS_PER_AREA` (Paper's `xp-orb-groups-per-area` default).
pub const ORB_GROUPS_PER_AREA: i32 = 40;
/// `ExperienceOrb.DEFAULT_HEALTH`.
pub const DEFAULT_HEALTH: i16 = 5;
/// `getDefaultGravity`.
pub const GRAVITY: f64 = 0.03;

/// The fields of a `minecraft:experience_orb` (keys `Value` as an int, Paper; `Count`,
/// `Health`, `Age`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExperienceOrb {
    /// `value`.
    pub value: i32,
    /// `count`: orbs merged into this one.
    pub count: i32,
    /// `age`.
    pub age: i32,
    /// `health`.
    pub health: i16,
    /// The player followed (entity id), refreshed every 20 ticks.
    pub following: Option<i32>,
}

impl ExperienceOrb {
    /// A fresh orb worth `value`.
    pub const fn new(value: i32) -> Self {
        Self {
            value,
            count: 1,
            age: 0,
            health: DEFAULT_HEALTH,
            following: None,
        }
    }
}

/// `ExperienceOrb.award(level, pos, amount)`: splits `amount` by Paper's ladder and spawns
/// (or merges) the orbs at `pos`.
pub fn award(world: &mut dyn BlockWorld, pos: Vec3, amount: i32) {
    let _ = (world, pos, amount);
}

/// One `ExperienceOrb.tick` of the orb `id`.
pub fn tick(world: &mut dyn BlockWorld, id: i32) {
    let _ = (world, id);
}
