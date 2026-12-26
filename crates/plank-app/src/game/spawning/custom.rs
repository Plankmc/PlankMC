//! The level's custom spawners (M11c1 design 3.7): `ServerLevel.tickCustomSpawners`, ticked once
//! per level tick after the chunk pass, in the overworld only, while `spawn_mobs` is on, with
//! the "spawn enemies" flag the level stored at its last refresh
//! ([`plank_game::world::WorldContext::spawning_monsters`]).
//!
//! Vanilla's order is kept ([`ORDER`]): the phantom, patrol, cat, village siege and wandering
//! trader spawners, the list `MinecraftServer.createLevels` builds for the overworld. The cat,
//! siege and wandering trader rules are M11e's (SP, WT); their slots are neutral until then.
//! Their state lives in memory, as vanilla's does, except the wandering trader's saved data.

use plank_game::world::{BlockWorld, PlayerFacts};

use super::patrol::PatrolSpawner;
use super::phantom::PhantomSpawner;
use crate::game::village::spawners::{CatSpawner, SiegeSpawner, WanderingTraderSpawner};

/// One custom spawner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CustomSpawner {
    /// `PhantomSpawner` (PH).
    Phantom,
    /// `PatrolSpawner` (IP).
    Patrol,
    /// `CatSpawner` (SP).
    Cat,
    /// `VillageSiege` (SP).
    Siege,
    /// `WanderingTraderSpawner` (WT).
    WanderingTrader,
}

/// The order the spawners tick in.
pub(crate) const ORDER: [CustomSpawner; 5] = [
    CustomSpawner::Phantom,
    CustomSpawner::Patrol,
    CustomSpawner::Cat,
    CustomSpawner::Siege,
    CustomSpawner::WanderingTrader,
];

/// The level's custom spawners.
#[derive(Debug, Default)]
pub(crate) struct CustomSpawners {
    /// The phantom spawner.
    pub(crate) phantom: PhantomSpawner,
    /// The patrol spawner.
    pub(crate) patrol: PatrolSpawner,
    /// The cat spawner.
    pub(crate) cat: CatSpawner,
    /// The village siege.
    pub(crate) siege: SiegeSpawner,
    /// The wandering trader spawner.
    pub(crate) wandering_trader: WanderingTraderSpawner,
}

impl CustomSpawners {
    /// `tickCustomSpawners(spawnEnemies)`: each spawner in [`ORDER`], with the mobs it spawned.
    pub(crate) fn tick(
        &mut self,
        world: &mut dyn BlockWorld,
        players: &[PlayerFacts],
        spawn_enemies: bool,
    ) -> [(CustomSpawner, i32); 5] {
        ORDER.map(|spawner| {
            let spawned = match spawner {
                CustomSpawner::Phantom => self.phantom.tick(world, players, spawn_enemies),
                CustomSpawner::Patrol => self.patrol.tick(world, players, spawn_enemies),
                CustomSpawner::Cat => self.cat.tick(world),
                CustomSpawner::Siege => self.siege.tick(world, spawn_enemies),
                CustomSpawner::WanderingTrader => self.wandering_trader.tick(world, players),
            };
            (spawner, spawned)
        })
    }
}

#[cfg(test)]
mod tests;
