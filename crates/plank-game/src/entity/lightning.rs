//! `minecraft:lightning_bolt` (M11c1 SK seam: the record; LT implements the tick, the strike,
//! the fire, the rods, the copper cleaning and the thunder hits).
//!
//! A bolt is never saved (its type is not serialisable) and is tracked like any other non-mob
//! entity (the add-entity packet). Its constructor draws the seed (`nextLong`) and the flashes
//! (`nextInt(3) + 1`) from the entity random, in that order ([`LightningBolt::new`]).

use crate::util::java_random::JavaRandom;

/// `LightningBolt.START_LIFE`.
pub const START_LIFE: i32 = 2;
/// `DAMAGE_RADIUS`: the entities within this distance of the strike are hit.
pub const DAMAGE_RADIUS: f64 = 3.0;
/// `DETECTION_RADIUS`.
pub const DETECTION_RADIUS: f64 = 15.0;

/// What a struck entity's `thunderHit` did (the species dispatch,
/// [`crate::entity::mob::kinds::thunder_hit`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThunderOutcome {
    /// The species has no `thunderHit` of its own: the base `Entity.thunderHit` runs (the
    /// fire and the 5 lightning damage; LT).
    Base,
    /// The species handled the strike itself (a charged creeper, a converted pig).
    Handled,
}

/// The bolt's record (`LightningBolt`'s fields).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LightningBolt {
    /// `life`: ticks of the current flash (starts at [`START_LIFE`]).
    pub life: i32,
    /// `seed`: the client's shape seed.
    pub seed: i64,
    /// `flashes`: the flashes still to come.
    pub flashes: i32,
    /// `visualOnly`: no fire, no damage.
    pub visual_only: bool,
    /// `cause`: the player whose Channeling trident called it, if any.
    pub cause: Option<i32>,
    /// `hitEntities`: the entities already struck.
    pub hit: Vec<i32>,
    /// `blocksSetOnFire`.
    pub blocks_set_on_fire: i32,
}

impl LightningBolt {
    /// The constructor: life 2, then the seed and the flashes from the entity random `e`.
    pub fn new(e: &mut JavaRandom) -> Self {
        let seed = e.next_long();
        let flashes = e.next_int(3) + 1;
        Self {
            life: START_LIFE,
            seed,
            flashes,
            ..Self::default()
        }
    }
}

/// Whether bolts are simulated (LT turns it on): until then a summoned bolt is not created.
pub const SIMULATED: bool = false;

/// The bolt's tick (LT): nothing yet.
pub fn tick(world: &mut dyn crate::world::BlockWorld, id: i32) {
    let _ = (world, id);
}
