//! The wandering trader's saved data (M11e SK-W): `WanderingTraderData` and its spawner's
//! neutral tick.
//!
//! The data is `minecraft:wandering_trader` (`WanderingTraderData.TYPE`), a document of two
//! optional int keys: `spawn_delay` (default 24000) and `spawn_chance` (default 25). It is the
//! overworld level's `data/minecraft/wandering_trader.dat` (Paper's layout; the root
//! `data/wandering_trader.dat` in vanilla's). The spawner's own random is not the level's
//! random; WT owns it and every draw.

use plank_nbt::Compound;

/// `WanderingTraderData.TYPE`: the saved data's id (also its file name).
pub const TYPE: &str = "minecraft:wandering_trader";
/// The default spawn delay.
pub const DEFAULT_SPAWN_DELAY: i32 = 24000;
/// The default spawn chance (percent).
pub const DEFAULT_SPAWN_CHANCE: i32 = 25;
/// The spawner's tick delay (`WanderingTraderSpawner.TICK_DELAY`).
pub const TICK_DELAY: i32 = 1200;
/// How far from the player a trader may spawn (`spawnRadius` of the position search).
pub const SPAWN_RADIUS: i32 = 48;
/// The lowest spawn chance the source clamps to.
pub const MIN_SPAWN_CHANCE: i32 = 25;
/// The highest spawn chance the source clamps to.
pub const MAX_SPAWN_CHANCE: i32 = 75;
/// The chance a trader despawns after this many ticks without a customer.
pub const DESPAWN_DELAY: i32 = 48000;

/// `WanderingTraderData`: the spawn timer and chance of one level, lossless.
#[derive(Debug, Clone, PartialEq)]
pub struct WanderingTraderData {
    /// `spawn_delay`: ticks to the next attempt.
    pub spawn_delay: i32,
    /// `spawn_chance`: percent chance of an attempt spawning a trader.
    pub spawn_chance: i32,
    /// The keys the record does not own, kept for a lossless save.
    extra: Compound,
}

impl WanderingTraderData {
    /// A fresh record: the source's defaults.
    pub fn new() -> Self {
        Self {
            spawn_delay: DEFAULT_SPAWN_DELAY,
            spawn_chance: DEFAULT_SPAWN_CHANCE,
            extra: Compound::new(),
        }
    }

    /// The record stored in `nbt`: missing or mistyped keys take their defaults, unknown keys
    /// are kept.
    pub fn from_nbt(nbt: &Compound) -> Self {
        let mut extra = nbt.clone();
        for key in KEYS {
            extra.remove(key);
        }
        Self {
            spawn_delay: nbt.int("spawn_delay").unwrap_or(DEFAULT_SPAWN_DELAY),
            spawn_chance: nbt.int("spawn_chance").unwrap_or(DEFAULT_SPAWN_CHANCE),
            extra,
        }
    }

    /// The stored compound (`WanderingTraderData.CODEC`) with unknown keys preserved.
    pub fn to_nbt(&self) -> Compound {
        let mut out = self.extra.clone();
        out.insert("spawn_delay", self.spawn_delay);
        out.insert("spawn_chance", self.spawn_chance);
        out
    }

    /// The stored keys the record does not own.
    pub fn extra(&self) -> &Compound {
        &self.extra
    }
}

impl WanderingTraderData {
    /// Reads the saved data in place (the codec shape the kind seam uses).
    pub fn load(&mut self, nbt: &Compound) {
        *self = Self::from_nbt(nbt);
    }

    /// Writes the saved data's keys into `out`.
    pub fn save(&self, out: &mut Compound) {
        for (key, tag) in self.to_nbt().iter() {
            out.insert(key.clone(), tag.clone());
        }
    }
}

impl Default for WanderingTraderData {
    fn default() -> Self {
        Self::new()
    }
}

/// The keys [`WanderingTraderData`] reads and writes.
const KEYS: [&str; 2] = ["spawn_delay", "spawn_chance"];

/// `WanderingTraderSpawner.tick`: the traders it spawned. Neutral: no draw, no spawn, no
/// change to `data` until WT fills it.
pub fn wandering_trader_tick(
    world: &mut dyn crate::world::BlockWorld,
    players: &[crate::world::PlayerFacts],
    data: &mut WanderingTraderData,
) -> i32 {
    let _ = (world, players, data);
    0
}
