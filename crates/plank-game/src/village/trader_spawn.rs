//! Wandering trader spawner (M11e WT): its saved data and the spawn routine.
//!
//! `WanderingTraderData.TYPE` is `minecraft:wandering_trader`, saved as
//! `{spawn_delay: <int>, spawn_chance: <int>}` with defaults 24000 and 25. WT owns the
//! routine: a 1200-tick attempt delay, a chance that grows by 25 clamped 25 to 75 and is
//! tested with `nextInt(100) <= oldChance`, the player pick and the 10 x/z attempts.

use plank_nbt::Compound;

/// The saved-data identifier (`WanderingTraderData.TYPE`).
pub const SAVED_DATA_ID: &str = "minecraft:wandering_trader";
/// The spawn delay's default (`spawn_delay`, after a trader spawns).
pub const DEFAULT_SPAWN_DELAY: i32 = 24_000;
/// The spawn chance's default (`spawn_chance`).
pub const DEFAULT_SPAWN_CHANCE: i32 = 25;

/// `WanderingTraderData`: the spawner's saved counters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WanderingTraderData {
    /// `spawn_delay`: ticks until the next attempt.
    pub spawn_delay: i32,
    /// `spawn_chance`: the chance out of 100 an attempt rolls for.
    pub spawn_chance: i32,
}

impl Default for WanderingTraderData {
    /// `new WanderingTraderData()`: 24000 and 25.
    fn default() -> Self {
        Self {
            spawn_delay: DEFAULT_SPAWN_DELAY,
            spawn_chance: DEFAULT_SPAWN_CHANCE,
        }
    }
}

impl WanderingTraderData {
    /// The codec's read (missing fields keep the defaults).
    pub fn load(&mut self, nbt: &Compound) {
        self.spawn_delay = nbt.int("spawn_delay").unwrap_or(DEFAULT_SPAWN_DELAY);
        self.spawn_chance = nbt.int("spawn_chance").unwrap_or(DEFAULT_SPAWN_CHANCE);
    }

    /// The codec's write.
    pub fn save(&self, out: &mut Compound) {
        out.insert("spawn_delay", self.spawn_delay);
        out.insert("spawn_chance", self.spawn_chance);
    }
}
