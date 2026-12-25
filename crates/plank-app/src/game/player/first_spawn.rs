//! The first position of a player without a stored one (`PrepareSpawnTask.start`, vanilla's
//! `PlayerSpawnFinder.findSpawn` with Paper's MC-302446 change).
//!
//! The search is captured when it starts: the world spawn block it starts from, what the
//! server's default game mode asks for, the radius (the `respawn_radius` rule cut to the
//! distance to the world border) and the walk's random start. A later change of any of them
//! does not reach this join. The columns are read only once their chunk is loaded; a missing
//! one gets a travel ticket (`chunks::tickets`) and the search goes on in a later tick. The
//! ticket runs out on its own, so a join that goes away leaves nothing behind.
//!
//! The walk and the height fix-up are the ones a world-spawn respawn runs
//! ([`plank_game::living::respawn::SpawnSearch`]).

use std::hash::{BuildHasher, RandomState};

use plank_game::living::respawn::{
    SpawnSearch, SpawnStep, fixup_spawn_height, spawn_radius_for_border,
};
use plank_game::loot::random::{LegacyRandom, RandomSource};
use plank_game::world::BlockWorld;
use plank_ports::LevelId;
use plank_types::{BlockPos, Vec3};

use super::super::ServerState;
use super::super::player_data::PlayerSpawn;
use super::respawn::SpawnWalk;

/// A first position still being searched.
#[derive(Debug, Clone, Copy)]
pub(in crate::game) enum FirstSpawn {
    /// The `respawn_radius` walk.
    Walk(SpawnSearch),
    /// The height fix-up at the spawn block (adventure default).
    Fixup(BlockPos),
}

impl ServerState {
    /// The search for the first position of `spawn`'s player, or `None` when nothing is
    /// searched: a stored position is never searched or moved, and a spectator default since
    /// 26.4 keeps the spawn block's bottom centre, which `spawn` holds already.
    pub(in crate::game) fn first_spawn(&mut self, spawn: &mut PlayerSpawn) -> Option<FirstSpawn> {
        if !spawn.search_spawn {
            return None;
        }
        let suggestion = self.world.level_state.spawn().pos;
        match self.spawn_walk() {
            SpawnWalk::Centre => None,
            SpawnWalk::Fixup => Some(FirstSpawn::Fixup(suggestion)),
            SpawnWalk::Walk => self.in_level(spawn.level, true, |state| {
                FirstSpawn::Walk(state.new_spawn_search(suggestion))
            }),
        }
    }

    /// The walk around `suggestion` for a player of the level worked on: `respawn_radius`
    /// cut to the distance to that level's world border, its ceiling, and a random start.
    pub(super) fn new_spawn_search(&mut self, suggestion: BlockPos) -> SpawnSearch {
        let rule = self
            .world
            .level_state
            .rules()
            .get_int("respawn_radius")
            .unwrap_or(10);
        let radius = spawn_radius_for_border(
            rule,
            self.world
                .border()
                .distance_to_border(f64::from(suggestion.x), f64::from(suggestion.z)),
        );
        SpawnSearch::new(suggestion, radius, self.world.spawn_ceiling(), |area| {
            fresh_random().next_int_bounded(area)
        })
    }

    /// Carries `search` on in `level` as far as the loaded chunks allow: the position, or
    /// `None` while a chunk it needs loads.
    pub(in crate::game) fn advance_first_spawn(
        &mut self,
        level: LevelId,
        search: &mut FirstSpawn,
    ) -> Option<Vec3> {
        self.in_level(level, true, |state| {
            let step = {
                let world = state.level_blocks();
                match search {
                    FirstSpawn::Walk(walk) => walk.advance(&world),
                    FirstSpawn::Fixup(pos) => {
                        if world.is_loaded(*pos) && !world.entities_pending(*pos) {
                            SpawnStep::Found(fixup_spawn_height(&world, *pos))
                        } else {
                            SpawnStep::NeedsChunk(pos.chunk())
                        }
                    }
                }
            };
            match step {
                SpawnStep::Found(pos) => Some(pos),
                SpawnStep::NeedsChunk(chunk) => {
                    state.world.chunks.add_travel_ticket(chunk);
                    let storage = std::sync::Arc::clone(&state.storage);
                    state.world.chunks.issue_loads_now(storage.as_ref());
                    None
                }
            }
        })
        .flatten()
    }
}

/// `RandomSource.createThreadLocalInstance`: a source of its own for one walk, seeded apart
/// from every other; no level random is drawn from.
fn fresh_random() -> LegacyRandom {
    let seed = RandomState::new().hash_one(0_u8);
    LegacyRandom::new(i64::from_ne_bytes(seed.to_ne_bytes()))
}
