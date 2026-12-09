//! The pillager patrol spawner (M11c1 IP): `PatrolSpawner` with Paper's chance, delay and
//! start day. The rules are `plank_game::entity::mob::kinds::pillager`'s
//! (`patrol_spawner_tick`); the constants are `plank_game::world::paper_defaults`'s. The delay
//! is the level's (Paper's `spawn-delay.per-player` is off) and lives in memory.

use plank_game::entity::mob::kinds::pillager::patrol_spawner_tick;
use plank_game::world::{BlockWorld, PlayerFacts};

/// `PatrolSpawner`'s state.
#[derive(Debug, Default)]
pub(crate) struct PatrolSpawner {
    /// `nextTick`: ticks to the next attempt.
    pub(crate) next_tick: i32,
}

impl PatrolSpawner {
    /// `tick(level, spawnEnemies)`: the mobs it spawned.
    pub(crate) fn tick(
        &mut self,
        world: &mut dyn BlockWorld,
        players: &[PlayerFacts],
        spawn_enemies: bool,
    ) -> i32 {
        patrol_spawner_tick(world, players, &mut self.next_tick, spawn_enemies)
    }
}
