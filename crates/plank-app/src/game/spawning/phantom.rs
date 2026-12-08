//! The phantom spawner (M11c1 SK seam: neutral; PH implements it): `PhantomSpawner` with
//! Paper's attempt delay, insomnia start and creative rule, and `entity.phantom_pre_spawn`.
//! The constants are `plank_game::world::paper_defaults`'s.

use plank_game::world::{BlockWorld, PlayerFacts};

/// `PhantomSpawner`'s state.
#[derive(Debug, Default)]
pub(crate) struct PhantomSpawner {
    /// `nextTick`: ticks to the next attempt.
    pub(crate) next_tick: i32,
}

impl PhantomSpawner {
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
