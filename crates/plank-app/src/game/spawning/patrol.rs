//! The pillager patrol spawner (M11c1 SK seam: neutral; IP implements it): `PatrolSpawner`
//! with Paper's chance, delay and start day. The constants are
//! `plank_game::world::paper_defaults`'s.

use plank_game::world::{BlockWorld, PlayerFacts};

/// `PatrolSpawner`'s state.
#[derive(Debug, Default)]
pub(crate) struct PatrolSpawner {
    /// `nextTick`: ticks to the next attempt.
    pub(crate) next_tick: i32,
}

impl PatrolSpawner {
    /// `tick(level, spawnEnemies)`: the mobs it spawned (none yet; no draws).
    pub(crate) fn tick(
        &mut self,
        world: &mut dyn BlockWorld,
        players: &[PlayerFacts],
        spawn_enemies: bool,
    ) -> i32 {
        let _ = (&mut self.next_tick, world, players, spawn_enemies);
        0
    }
}
