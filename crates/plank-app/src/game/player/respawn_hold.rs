//! Respawns and end exits that wait for their chunks (M12 SP).
//!
//! Vanilla answers `PERFORM_RESPAWN` only once it knows the position, and finding it loads
//! (or generates) every chunk it reads on the spot: the configured block's chunk
//! (`findRespawnAndUseSpawnBlock` reads the bed or anchor), and for the world spawn each
//! candidate column of the `respawn_radius` walk (`PlayerSpawnFinder`, with the server
//! thread in `managedBlock` until the walk ends). Since vanilla 26.3 keeps no spawn chunks,
//! the world spawn is often unloaded when a far-away player dies.
//!
//! Plank never blocks the tick: a respawn whose chunks are not loaded is held. The player stays
//! dead on the death screen (no movement is checked while dead), each needed chunk gets a
//! travel ticket (`chunks::tickets`) and loads or generates through the level's chunk work,
//! and every tick retries the respawn ([`ServerState::tick_held_respawns`]) until the walk's
//! chunks are loaded; the respawn then runs unchanged, with the walk's random start drawn when
//! the hold began. A player who leaves, or stops waiting (the respawn ran another way), is
//! dropped from the hold.
//!
//! Leaving the end through its portal reads the same chunks (`EndPortalBlock` asks for the
//! player's respawn position). Its portal journey (`game::portal`) waits the same way and keeps
//! the walk's start itself. The official server has moved the player in one step, so meanwhile
//! it counts as alive and already gone from the end: what it owns goes on as for a player in
//! another level (its pearls wait), and nothing in the end sees, targets, pushes or hurts it.
//! It is not ticked or moved, and of its packets only the connection's, chat and commands are
//! handled. A teleport replaces the arrival. Nothing of the wait is saved: a player who quits,
//! or a server that stops, keeps the player in the end's portal and the exit starts again.

use plank_game::living::respawn::{
    RespawnTarget, find_respawn_with, spawn_radius_for_border, world_spawn_unloaded_chunk,
};
use plank_game::loot::random::RandomSource;
use plank_ports::{ConnectionId, LevelId};
use plank_types::{BlockPos, ChunkPos};

use super::super::ServerState;
use super::respawn::SpawnWalk;

/// How far around a configured respawn block the respawn reads (a bed's or an anchor's
/// stand-up spots), in blocks.
const BLOCK_REACH: i32 = 2;

/// Whether a respawn may run now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::game) enum RespawnReadiness {
    /// The chunks it reads are loaded; the world spawn walk's start, when the respawn waited
    /// for the walk.
    Go(Option<i32>),
    /// It waits for its chunks; the world spawn walk's start, when already drawn.
    Hold(Option<i32>),
}

impl ServerState {
    /// [`ServerState::respawn_reads_ready`] for the death or credits respawn of `connection`,
    /// keeping the walk's start in the hold.
    pub(in crate::game) fn respawn_chunks_ready(
        &mut self,
        connection: ConnectionId,
    ) -> RespawnReadiness {
        let held = self.held_respawns.get(&connection).copied().flatten();
        let readiness = self.respawn_reads_ready(connection, held);
        match readiness {
            RespawnReadiness::Go(_) => {
                self.held_respawns.remove(&connection);
            }
            RespawnReadiness::Hold(first) => {
                self.held_respawns.insert(connection, first);
            }
        }
        readiness
    }

    /// Whether the chunks the respawn position of `connection` is read from are loaded; the
    /// missing ones get travel tickets. `held` is the world spawn walk's start of an earlier
    /// try. Runs while no player is parked.
    pub(in crate::game) fn respawn_reads_ready(
        &mut self,
        connection: ConnectionId,
        held: Option<i32>,
    ) -> RespawnReadiness {
        let Some(data) = self
            .players
            .get(&connection)
            .map(|player| player.living.respawn.clone())
        else {
            return RespawnReadiness::Go(None);
        };
        let config_level = data
            .config
            .and_then(|_| LevelId::from_name(data.config_dimension()))
            .filter(|level| self.has_level(*level));
        if let (Some(level), Some(config)) = (config_level, data.config) {
            let chunks = chunks_around(config.pos, BLOCK_REACH);
            let ready = self
                .in_level(level, true, |state| state.chunks_loaded_or_wait(&chunks))
                .unwrap_or(true);
            if !ready {
                return RespawnReadiness::Hold(held);
            }
            // A dry run (no anchor charge used): a usable block needs nothing more.
            let usable = self
                .in_level(level, true, |state| {
                    let dimension = state.world.name();
                    let mut world = state.level_blocks();
                    matches!(
                        find_respawn_with(&mut world, &data, dimension, false),
                        RespawnTarget::Block { .. }
                    )
                })
                .unwrap_or(false);
            if usable {
                return RespawnReadiness::Go(held);
            }
        }
        // The world spawn. A default game mode that skips the walk reads at most the
        // spawn column (adventure's fix-up) or nothing at all (spectator since 26.4).
        let level = self.spawn_level();
        let spawn = self.world.level_state.spawn().pos;
        match self.spawn_walk() {
            SpawnWalk::Centre => return RespawnReadiness::Go(None),
            SpawnWalk::Fixup => {
                let chunk = BlockPos::new(spawn.x, 0, spawn.z).chunk();
                let ready = self
                    .in_level(level, true, |state| state.chunks_loaded_or_wait(&[chunk]))
                    .unwrap_or(true);
                return if ready {
                    RespawnReadiness::Go(None)
                } else {
                    RespawnReadiness::Hold(held)
                };
            }
            SpawnWalk::Walk => {}
        }
        let radius = self
            .world
            .level_state
            .rules()
            .get_int("respawn_radius")
            .unwrap_or(10);
        let waiting = self.in_level(level, true, |state| {
            // The radius cut to the floored distance to the world border, as the walk runs.
            let radius = spawn_radius_for_border(
                radius,
                state
                    .world
                    .border()
                    .distance_to_border(f64::from(spawn.x), f64::from(spawn.z)),
            );
            let first = held.unwrap_or_else(|| {
                let side = radius.max(0).saturating_mul(2).saturating_add(1);
                let count = side.saturating_mul(side).max(1);
                // `RandomSource.create()`: a fresh, unseeded start.
                state.block_changes.context.random.next_int_bounded(count)
            });
            let ceiling = state.world.spawn_ceiling();
            let missing = {
                let world = state.level_blocks();
                world_spawn_unloaded_chunk(&world, spawn, radius, ceiling, first)
            };
            if let Some(chunk) = missing {
                state.world.chunks.add_travel_ticket(chunk);
                let storage = std::sync::Arc::clone(&state.storage);
                state.world.chunks.issue_loads_now(storage.as_ref());
            }
            (first, missing.is_some())
        });
        let Some((first, missing)) = waiting else {
            return RespawnReadiness::Go(None);
        };
        if missing {
            return RespawnReadiness::Hold(Some(first));
        }
        RespawnReadiness::Go(Some(first))
    }

    /// Whether every chunk of `chunks` in the level worked on is loaded; the missing ones get
    /// travel tickets and their loads start at once.
    fn chunks_loaded_or_wait(&mut self, chunks: &[ChunkPos]) -> bool {
        let mut ready = true;
        for &pos in chunks {
            if !self.world.chunks.is_ready(pos) {
                self.world.chunks.add_travel_ticket(pos);
                ready = false;
            }
        }
        if !ready {
            let storage = std::sync::Arc::clone(&self.storage);
            self.world.chunks.issue_loads_now(storage.as_ref());
        }
        ready
    }

    /// Retries every held respawn once per tick, in connection order (see the module
    /// documentation). Runs while no player is parked.
    pub(in crate::game) fn tick_held_respawns(&mut self) {
        if self.held_respawns.is_empty() {
            return;
        }
        let mut held: Vec<ConnectionId> = self.held_respawns.keys().copied().collect();
        held.sort_unstable();
        for connection in held {
            let waiting = self
                .players
                .get(&connection)
                .is_some_and(|player| player.is_dead() || player.won_game());
            if !waiting {
                self.held_respawns.remove(&connection);
                continue;
            }
            self.respawn_player(connection);
        }
    }

    /// Whether the respawn of `connection` waits for its chunks.
    #[cfg(test)]
    pub(in crate::game) fn respawn_held(&self, connection: ConnectionId) -> bool {
        self.held_respawns.contains_key(&connection)
    }
}

/// The chunks holding the columns within `reach` blocks of `pos`.
fn chunks_around(pos: BlockPos, reach: i32) -> Vec<ChunkPos> {
    let (x0, x1) = ((pos.x - reach) >> 4, (pos.x + reach) >> 4);
    let (z0, z1) = ((pos.z - reach) >> 4, (pos.z + reach) >> 4);
    (x0..=x1)
        .flat_map(|x| (z0..=z1).map(move |z| ChunkPos::new(x, z)))
        .collect()
}
