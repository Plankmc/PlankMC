//! The level's custom spawners (M11c1 design 3.7): `ServerLevel.tickCustomSpawners`, ticked once
//! per level tick after the chunk pass, in the overworld only, while `spawn_mobs` is on, with
//! the "spawn enemies" flag (the difficulty is not peaceful and `spawn_monsters` is on).
//!
//! Vanilla's order is kept: the phantom spawner, then the patrol spawner ([`ORDER`]). The cat,
//! village siege and wandering trader spawners come in M11d and M11e, in their own slots.
//! Their state lives in memory, as vanilla's does (it is not saved).

use plank_game::world::{BlockWorld, PlayerFacts};

use super::patrol::PatrolSpawner;
use super::phantom::PhantomSpawner;

/// One custom spawner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CustomSpawner {
    /// `PhantomSpawner` (PH).
    Phantom,
    /// `PatrolSpawner` (IP).
    Patrol,
}

/// The order the spawners tick in.
pub(crate) const ORDER: [CustomSpawner; 2] = [CustomSpawner::Phantom, CustomSpawner::Patrol];

/// The level's custom spawners.
#[derive(Debug, Default)]
pub(crate) struct CustomSpawners {
    /// The phantom spawner.
    pub(crate) phantom: PhantomSpawner,
    /// The patrol spawner.
    pub(crate) patrol: PatrolSpawner,
}

impl CustomSpawners {
    /// `tickCustomSpawners(spawnEnemies)`: each spawner in [`ORDER`], with the mobs it spawned.
    pub(crate) fn tick(
        &mut self,
        world: &mut dyn BlockWorld,
        players: &[PlayerFacts],
        spawn_enemies: bool,
    ) -> [(CustomSpawner, i32); 2] {
        ORDER.map(|spawner| {
            let spawned = match spawner {
                CustomSpawner::Phantom => self.phantom.tick(world, players, spawn_enemies),
                CustomSpawner::Patrol => self.patrol.tick(world, players, spawn_enemies),
            };
            (spawner, spawned)
        })
    }
}

#[cfg(test)]
mod tests;
