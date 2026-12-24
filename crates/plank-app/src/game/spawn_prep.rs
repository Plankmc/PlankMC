//! Holding a joining player until their spawn area exists (M12 SP): vanilla's
//! `PrepareSpawnTask`.
//!
//! Vanilla keeps a joining client in the configuration phase while it loads the player's data
//! and the chunks within 3 of the spawn chunk (a `player_spawn` ticket, loaded or generated to
//! `FULL`); only then does `JoinWorldTask` send `finish_configuration`, and the player is
//! placed when the client acknowledges it. The client shows its loading screen meanwhile and
//! the server sends nothing but configuration keep-alives, so a player who joins the moment a
//! new world reaches `Done` (or reconnects through a proxy right after a restart) is never
//! placed over terrain that is still being generated.
//!
//! Plank does the same without blocking the tick:
//!
//! 1. The network adapter asks for the preparation once the registries are sent
//!    ([`plank_ports::GameGateway::prepare_spawn`]); the join path loads the player's data
//!    (`ServerState::begin_join`, `finish_join`).
//! 2. The resolved spawn gets a `player_spawn` ticket in its level (radius 3, 20 ticks,
//!    `chunks::tickets`); its chunks load and generate through the level's usual chunk work,
//!    generation running on the generation workers.
//! 3. Every tick ([`ServerState::tick_spawn_preparations`], step 4) refreshes the ticket (the
//!    task's `keepAlive`) and checks the 7×7 square; once every chunk is `Ready` and lit (the
//!    official `FULL` the range future waits for) the gate opens
//!    ([`plank_ports::SpawnGate::Ready`]) and the adapter sends `finish_configuration`.
//! 4. The client's acknowledgement becomes the ordinary join ([`plank_ports::JoinRequest`]),
//!    which places the player at once with the prepared spawn (`ServerState::join`).
//!
//! A connection that closes while it waits is forgotten like any join that never entered the
//! game, and its ticket runs out 20 ticks later. Like vanilla, the wait has no time limit of
//! its own: the configuration keep-alives end a dead connection. A join that never went
//! through configuration (in-memory clients) is placed as soon as its data loads.
//!
//! Once the area is loaded, a new player whose walk has no square (`respawn_radius` 0) is
//! put where `PlayerSpawnFinder` puts it: on the surface of the spawn column.
//!
//! Known difference: with a larger radius a new player outside debug worlds starts in the
//! spawn column; vanilla's walk over the `respawn_radius` square is not run for first joins
//! (see `player::respawn`).

use std::time::Instant;

use plank_ports::{ConnectionId, LevelId, SpawnGate};
use plank_types::ChunkPos;
use uuid::Uuid;

use super::player_data::PlayerSpawn;
use super::{PendingJoin, ServerState};

/// The spawn of a join held in configuration.
#[derive(Debug)]
pub(super) struct Preparation {
    /// Where the player appears.
    spawn: PlayerSpawn,
    /// The spawn chunk: the centre of the `player_spawn` ticket.
    chunk: ChunkPos,
    /// Whether the spawn area is loaded and the gate opened.
    ready: bool,
}

impl Preparation {
    /// Whether the spawn area is loaded and the gate opened.
    pub(super) fn is_ready(&self) -> bool {
        self.ready
    }
}

/// The chunk holding the feet position `pos` (`ChunkPos.containing(BlockPos.containing)`).
#[allow(
    clippy::cast_possible_truncation,
    reason = "positions are clamped well inside i32"
)]
fn chunk_of(pos: plank_types::Vec3) -> ChunkPos {
    ChunkPos::new((pos.x.floor() as i32) >> 4, (pos.z.floor() as i32) >> 4)
}

impl ServerState {
    /// Starts waiting for the spawn area of the join of `uuid`, whose data resolved to
    /// `spawn` (`PrepareSpawnTask.Preparing`): the `player_spawn` ticket goes on at once and
    /// its loads start without waiting for the next tick.
    pub(super) fn start_spawn_preparation(
        &mut self,
        uuid: Uuid,
        mut pending: PendingJoin,
        mut spawn: PlayerSpawn,
    ) {
        if !self.has_level(spawn.level) {
            spawn.level = LevelId::OVERWORLD;
        }
        let chunk = chunk_of(spawn.pos);
        let level = spawn.level;
        let storage = std::sync::Arc::clone(&self.storage);
        if let Some(world) = self.level_world_mut(level) {
            world.chunks.add_spawn_ticket(chunk);
            world.chunks.issue_loads_now(storage.as_ref());
        }
        pending.spawn = Some(Preparation {
            spawn,
            chunk,
            ready: false,
        });
        self.pending_by_conn.insert(pending.joiner.connection, uuid);
        self.pending.insert(uuid, pending);
        // A spawn area already loaded opens the gate at once.
        self.advance_spawn_preparation(uuid, Instant::now());
    }

    /// The configuration tick of every join waiting for its spawn area, in connection order
    /// (see the module documentation).
    pub(super) fn tick_spawn_preparations(&mut self, now: Instant) {
        let mut waiting: Vec<(ConnectionId, Uuid)> = self
            .pending
            .iter()
            .filter(|(_, pending)| pending.spawn.is_some())
            .map(|(uuid, pending)| (pending.joiner.connection, *uuid))
            .collect();
        if waiting.is_empty() {
            return;
        }
        waiting.sort_unstable();
        for (_, uuid) in waiting {
            self.advance_spawn_preparation(uuid, now);
        }
    }

    /// One step of the join of `uuid`: refresh its ticket and, once the spawn area is loaded,
    /// open the gate (or place the player when the client already finished configuration).
    fn advance_spawn_preparation(&mut self, uuid: Uuid, now: Instant) {
        let Some((level, chunk, ready)) = self
            .pending
            .get(&uuid)
            .and_then(|pending| pending.spawn.as_ref())
            .map(|prep| (prep.spawn.level, prep.chunk, prep.ready))
        else {
            return;
        };
        let Some(world) = self.level_world_mut(level) else {
            return;
        };
        // `PrepareSpawnTask.keepAlive` / `Preparing.tick`: the ticket stays while the join waits.
        world.chunks.add_spawn_ticket(chunk);
        if ready || !world.chunks.spawn_area_ready(chunk) {
            return;
        }
        if let Some(mut spawn) = self
            .pending
            .get(&uuid)
            .and_then(|pending| pending.spawn.as_ref())
            .map(|prep| prep.spawn.clone())
        {
            self.stand_new_player_on_surface(&mut spawn);
            if let Some(prep) = self
                .pending
                .get_mut(&uuid)
                .and_then(|pending| pending.spawn.as_mut())
            {
                prep.spawn = spawn;
            }
        }
        let Some(pending) = self.pending.get_mut(&uuid) else {
            return;
        };
        if pending.joiner.play.is_some() {
            self.place_prepared(uuid, now);
            return;
        }
        let opened = pending
            .joiner
            .gate
            .as_ref()
            .is_some_and(|gate| gate.send(SpawnGate::Ready).is_ok());
        if opened {
            if let Some(prep) = pending.spawn.as_mut() {
                prep.ready = true;
            }
        } else {
            // The connection is gone (its leave follows); nothing waits for this spawn.
            let connection = pending.joiner.connection;
            self.pending.remove(&uuid);
            self.pending_by_conn.remove(&connection);
        }
    }

    /// Places the prepared join of `uuid` once its client finished configuration
    /// (`PrepareSpawnTask.spawnPlayer`).
    pub(super) fn place_prepared(&mut self, uuid: Uuid, now: Instant) {
        let Some(pending) = self.pending.remove(&uuid) else {
            return;
        };
        self.pending_by_conn.remove(&pending.joiner.connection);
        let PendingJoin {
            joiner,
            previous_name,
            spawn,
            ..
        } = pending;
        let (Some(request), Some(prep)) = (joiner.play, spawn) else {
            return;
        };
        self.place_player(request, prep.spawn, now, previous_name.as_deref());
    }
}
