//! The application side of the entities in chunks that are not loaded
//! ([`super::super::chunks`]): where the store saw them go, and their removal once written.

use std::sync::Arc;

use plank_game::entity::RemovalReason;
use plank_game::entity::store::Stray;
use plank_ports::{EntityLoadResult, LevelId};
use plank_types::ChunkPos;

use super::super::ServerState;
use super::super::chunks::ChunkCtx;

impl ServerState {
    /// Whether `level` has records that moved or spawned where no chunk is loaded.
    pub(in crate::game) fn has_strays(&self, level: LevelId) -> bool {
        self.level_store(level)
            .is_some_and(|(world, store)| store.has_strayed() || world.chunks.has_strays())
    }

    /// Queues the read of each chunk a record strayed into and, once read, writes the records
    /// there and drops them from the level worked on.
    pub(in crate::game) fn settle_strays(&mut self) {
        self.note_strays();
        let read = self.world.chunks.poll_strays(self.storage.as_ref());
        self.write_read_strays(read);
    }

    /// [`ServerState::settle_strays`] for a save: the records are written before it returns.
    pub(in crate::game) fn flush_strays(&mut self) {
        self.note_strays();
        let storage = Arc::clone(&self.storage);
        let generator = Arc::clone(&self.world.generator);
        let mob_griefing = self.block_changes.context.rules.mob_griefing;
        let read = self.world.chunks.read_strays_now(
            storage.as_ref(),
            generator.as_ref(),
            self.tick_count,
            mob_griefing,
        );
        self.write_read_strays(read);
    }

    fn note_strays(&mut self) {
        let chunks = &mut self.world.chunks;
        for Stray { to, from } in self.block_changes.context.entities.drain_strayed() {
            if !chunks.is_ready(to) {
                chunks.add_stray(to, from.filter(|&from| chunks.is_ready(from)));
            }
        }
    }

    fn write_read_strays(&mut self, read: Vec<(ChunkPos, Vec<ChunkPos>, EntityLoadResult)>) {
        if read.is_empty() {
            return;
        }
        // The chunks left behind are encoded from the current records.
        self.refresh_store_records();
        let game_time = self.game_time();
        let mut written = Vec::new();
        for (pos, sources, stored) in read {
            let ctx = ChunkCtx {
                storage: self.storage.as_ref(),
                generator: self.world.generator.as_ref(),
                game_time,
                entities: Some(&self.block_changes.context.entities),
            };
            written.extend(self.world.chunks.write_strays(pos, &sources, stored, &ctx));
        }
        for id in written {
            self.block_changes
                .context
                .entities
                .remove(id, RemovalReason::UnloadedToChunk);
            self.entities.store_tracked.swap_remove(&id);
            self.tracking.remove_entity(id, &mut self.players);
            self.forget_frame_markers(id);
        }
        self.refresh_store_records();
    }
}
