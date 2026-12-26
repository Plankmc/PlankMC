//! The cat, siege and wandering trader spawners' state (M11e SK-W; SP and WT filled the cat,
//! siege and trader rules): their slots in the custom spawner list.

use plank_nbt::Compound;

use plank_game::village::cat_spawn::cat_spawner_tick;
use plank_game::village::siege::{Siege, siege_tick};
use plank_game::village::trader_spawn::{
    DEFAULT_SPAWN_CHANCE, DEFAULT_SPAWN_DELAY, WanderingTraderData, wandering_trader_tick,
};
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
    /// Whether the first tick of this session has run.
    pub(crate) started: bool,
    /// Whether the world holds a `wandering_trader` document.
    stored: bool,
    /// Whether the document has to be written.
    dirty: bool,
}

impl WanderingTraderSpawner {
    /// The spawner of a world whose `wandering_trader` `data` is `saved`.
    pub(crate) fn from_saved(saved: Option<&Compound>) -> Self {
        Self {
            data: saved.map_or_else(WanderingTraderData::new, WanderingTraderData::from_nbt),
            stored: saved.is_some(),
            ..Self::default()
        }
    }

    /// `tick(level, spawnEnemies)`: the traders spawned.
    ///
    /// As Paper, the first tick of a session puts the stored delay and chance back to their
    /// configured values (the defaults), with the game rule off too, and a world without a
    /// document gets one.
    pub(crate) fn tick(&mut self, world: &mut dyn BlockWorld, players: &[PlayerFacts]) -> i32 {
        if !self.started {
            self.started = true;
            self.dirty |= !self.stored;
            self.set_values(DEFAULT_SPAWN_DELAY, DEFAULT_SPAWN_CHANCE);
        }
        let before = (self.data.spawn_delay, self.data.spawn_chance);
        let spawned = wandering_trader_tick(world, players, &mut self.data);
        self.dirty |= before != (self.data.spawn_delay, self.data.spawn_chance);
        spawned
    }

    /// Stores a delay and a chance, to be written if they differ.
    fn set_values(&mut self, delay: i32, chance: i32) {
        self.dirty |= (delay, chance) != (self.data.spawn_delay, self.data.spawn_chance);
        self.data.spawn_delay = delay;
        self.data.spawn_chance = chance;
    }

    /// The document's `data` when it changed since the last call (`SavedData.isDirty`).
    pub(crate) fn take_changes(&mut self) -> Option<Compound> {
        std::mem::take(&mut self.dirty).then(|| self.data.to_nbt())
    }
}

#[cfg(test)]
mod tests {
    use plank_game::world::memory::MemoryWorld;

    use super::*;

    fn world() -> MemoryWorld {
        plank_mojang::testing::install_registries().expect("official server jar");
        MemoryWorld::new()
    }

    fn changes_after_a_tick(spawner: &mut WanderingTraderSpawner) -> Option<Compound> {
        let _ = spawner.tick(&mut world(), &[]);
        spawner.take_changes()
    }

    #[test]
    fn a_world_without_a_document_gets_an_empty_one_at_the_first_tick() {
        let mut spawner = WanderingTraderSpawner::from_saved(None);
        assert_eq!(spawner.take_changes(), None, "not before a tick");
        assert_eq!(changes_after_a_tick(&mut spawner), Some(Compound::new()));
        assert_eq!(changes_after_a_tick(&mut spawner), None);
    }

    #[test]
    fn the_first_tick_replaces_the_stored_values_and_keeps_unknown_keys() {
        let stored = Compound::new()
            .with("spawn_delay", 12000i32)
            .with("spawn_chance", 50i32)
            .with("PaperFuture", "kept");
        let mut spawner = WanderingTraderSpawner::from_saved(Some(&stored));
        assert_eq!(
            changes_after_a_tick(&mut spawner),
            Some(Compound::new().with("PaperFuture", "kept"))
        );
    }

    #[test]
    fn a_document_at_the_defaults_is_not_written_again() {
        let mut spawner = WanderingTraderSpawner::from_saved(Some(&Compound::new()));
        assert_eq!(changes_after_a_tick(&mut spawner), None);
    }

    #[test]
    fn a_step_of_the_timer_is_written() {
        let mut spawner = WanderingTraderSpawner::from_saved(Some(&Compound::new()));
        let mut world = world();
        for _ in 0..1200 {
            let _ = spawner.tick(&mut world, &[]);
        }
        assert_eq!(
            spawner.take_changes(),
            Some(Compound::new().with("spawn_delay", 22800i32))
        );
    }
}
