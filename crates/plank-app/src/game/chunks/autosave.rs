//! Per-chunk autosave (R75).
//!
//! A chunk is due `autosave_period_ticks` after it became `Ready` (and after each autosave
//! check since). A dirty persistent chunk is snapshotted (a copy-on-write clone: about thirty
//! reference-count increments), handed to storage and marked saved; a clean one only has its
//! timer reset. At most `max_autosave_chunks_per_tick` saves are counted per tick (Moonrise
//! saves 24), and the whole step pauses while storage has more than `max_pending_writes`
//! writes queued, so autosave never outruns the disk (unloads continue: moving a chunk into a
//! save adds no memory). Each check also saves the chunk's entities when they may have changed
//! (M7 D27; not counted toward the cap), also when the chunk itself is not saved any more because
//! a save of it failed.

use plank_ports::ChunkSave;
use plank_types::ChunkPos;

use super::super::entities::AutosaveEntityIds;
use super::{
    ChunkCtx, ChunkManager, ChunkTickStats, HolderState, Persistence, Scheduled,
    save_holder_entities_with,
};

impl ChunkManager {
    /// Queues the next autosave check of `pos`, replacing any older entry.
    pub(super) fn schedule_autosave(&mut self, pos: ChunkPos, now: u64) {
        let epoch = self.epoch();
        let Some(holder) = self.holders.get_mut(&pos) else {
            return;
        };
        holder.autosave_epoch = epoch;
        let entry = Scheduled {
            due: now.saturating_add(self.tuning.autosave_period_ticks),
            pos,
            epoch,
        };
        self.autosaves.push_back(entry);
    }

    pub(super) fn run_autosave(
        &mut self,
        now: u64,
        ctx: &ChunkCtx<'_>,
        stats: &mut ChunkTickStats,
    ) {
        if !self.autosave || ctx.storage.backlog().writes > self.tuning.max_pending_writes {
            return;
        }
        let key_level = self.level;
        let mut saved = 0;
        // The store is immutable for this batch. Do not keep this snapshot across ticks.
        let mut entity_ids = AutosaveEntityIds::default();
        while saved < self.tuning.max_autosave_chunks_per_tick {
            let Some(entry) = self.autosaves.front().copied().filter(|e| e.due <= now) else {
                break;
            };
            self.autosaves.pop_front();
            let Some(holder) = self
                .holders
                .get_mut(&entry.pos)
                .filter(|h| h.autosave_epoch == entry.epoch)
            else {
                continue;
            };
            if !holder.saves_entities() {
                // Nothing of the other volatile chunks is saved, so they need no further checks.
                continue;
            }
            if let HolderState::Ready {
                chunk,
                persistence: Persistence::Persistent,
                intent,
            } = &mut holder.state
                && chunk.is_unsaved_at(ctx.game_time)
            {
                let request = ctx.storage.save_chunk(
                    plank_ports::ChunkKey::new(key_level, entry.pos),
                    ChunkSave {
                        chunk: chunk.clone(),
                        game_time: ctx.game_time,
                        intent: *intent,
                    },
                );
                holder.save_requests.chunk = request;
                chunk.mark_saved_at(ctx.game_time);
                saved += 1;
            }
            // M11e BR: the chunk's dirty POI sections (a bed ticket may be the only change).
            if holder.is_persistent()
                && let Some(request) = self.poi.save_poi(
                    ctx.storage,
                    plank_ports::ChunkKey::new(key_level, entry.pos),
                )
            {
                holder.save_requests.poi = request;
            }
            // M7 D27: the chunk's entities when they may have changed (not counted).
            save_holder_entities_with(
                holder,
                plank_ports::ChunkKey::new(key_level, entry.pos),
                ctx,
                |pos| {
                    self.items
                        .encode_autosave_chunk(pos, ctx.entities, &mut entity_ids)
                },
            );
            self.schedule_autosave(entry.pos, now);
        }
        stats.autosaved = u32::try_from(saved).unwrap_or(u32::MAX);
    }
}
