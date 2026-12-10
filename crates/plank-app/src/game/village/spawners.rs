//! The cat, siege and wandering trader spawners' state (M11e SK-W): their slots in the custom
//! spawner list. SP and WT fill the rules; the neutral ticks draw nothing and spawn nothing.

use plank_game::village::cat_spawn::cat_spawner_tick;
use plank_game::village::siege::{Siege, siege_tick};
use plank_game::village::trader_spawn::{WanderingTraderData, wandering_trader_tick};
use plank_game::world::{BlockWorld, PlayerFacts};

/// `CatSpawner`: the timer between two attempts.
#[derive(Debug, Default)]
pub(crate) struct CatSpawner {
    /// `nextTick`.
    pub(crate) next_tick: i32,
}

impl CatSpawner {
    /// `tick(level, spawnEnemies)`: the cats spawned.
    pub(crate) fn tick(&mut self, world: &mut dyn BlockWorld) -> i32 {
        cat_spawner_tick(world, &mut self.next_tick)
    }
}

/// `VillageSiege`.
#[derive(Debug, Default)]
pub(crate) struct SiegeSpawner {
    /// The siege state.
    pub(crate) siege: Siege,
}

impl SiegeSpawner {
    /// `tick(level, spawnEnemies)`: the zombies spawned.
    pub(crate) fn tick(&mut self, world: &mut dyn BlockWorld, spawn_enemies: bool) -> i32 {
        siege_tick(world, spawn_enemies, &mut self.siege)
    }
}

/// `WanderingTraderSpawner`.
#[derive(Debug, Default)]
pub(crate) struct WanderingTraderSpawner {
    /// The saved spawn timer and chance.
    pub(crate) data: WanderingTraderData,
}

impl WanderingTraderSpawner {
    /// `tick(level, spawnEnemies)`: the traders spawned.
    pub(crate) fn tick(&mut self, world: &mut dyn BlockWorld, players: &[PlayerFacts]) -> i32 {
        wandering_trader_tick(world, players, &mut self.data)
    }
}
