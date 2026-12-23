//! Delayed unloading (R74).
//!
//! A position whose last ticket goes away is unloaded `chunk_unload_delay_ticks` later unless a
//! player needs it again first (the ticket bump changes the holder's epoch, so the queued entry
//! no longer matches). Per tick at most `max(min_chunk_unloads_per_tick,
//! round(chunk_unload_fraction · due))` holders are processed, so a player flying away does not
//! unload hundreds of chunks in one tick.

use super::{
    ChunkCtx, ChunkManager, ChunkTickStats, ChunkTransition, HolderState, Scheduled, needs_save,
    save_holder_entities,
};

impl ChunkManager {
    /// Whether a queued unload entry still applies: the holder exists, nobody needs it and no
    /// ticket bump happened since the entry was queued.
    fn unload_applies(&self, entry: &Scheduled) -> bool {
        self.holders
            .get(&entry.pos)
            .is_some_and(|h| h.refs == 0 && h.unload_epoch == entry.epoch)
    }

    pub(super) fn run_unloads(&mut self, now: u64, ctx: &ChunkCtx<'_>, stats: &mut ChunkTickStats) {
        let due = self
            .unloads
            .iter()
            .take_while(|e| e.due <= now)
            .filter(|e| self.unload_applies(e))
            .count();
        #[allow(
            clippy::cast_precision_loss,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss
        )] // a count of loaded chunks: far below 2^52, and the product is non-negative
        let share = (self.tuning.chunk_unload_fraction * due as f64).round() as usize;
        let mut budget = share.max(self.tuning.min_chunk_unloads_per_tick);

        while budget > 0 {
            let Some(entry) = self.unloads.front().copied().filter(|e| e.due <= now) else {
                break;
            };
            self.unloads.pop_front();
            if !self.unload_applies(&entry) {
                continue;
            }
            budget -= 1;
            self.unload(entry.pos, ctx, stats);
        }
    }

    /// Unloads one holder whose unload applies.
    ///
    /// * `Loading`: the completion is still outstanding, so the holder stays (one load per
    ///   position) and is marked doomed; the completion removes it.
    /// * `Ready`, persistent and dirty: the chunk itself is moved into a save (no clone). So is a
    ///   dirty one that was too large before: this is its last try, and nothing waits for it.
    /// * `Ready`: its entities are saved when they may have changed and its items leave the
    ///   item store (M7 D27).
    /// * `GenerationPending`: removed and its request cancelled (a result that still arrives
    ///   finds no holder and is dropped).
    /// * Anything else: removed; volatile and clean chunks need no save.
    fn unload(
        &mut self,
        pos: plank_types::ChunkPos,
        ctx: &ChunkCtx<'_>,
        stats: &mut ChunkTickStats,
    ) {
        let Some(holder) = self.holders.get_mut(&pos) else {
            return;
        };
        if let HolderState::Loading { doomed } = &mut holder.state {
            *doomed = true;
            return;
        }
        let Some(mut holder) = self.holders.remove(&pos) else {
            return;
        };
        stats.unloaded += 1;
        // The stored noise of a chunk that leaves goes with it. A chunk waiting for this
        // position is woken (it reads the position again from the file if it still needs it);
        // the one this holder waited for keeps a stale entry that the wake skips. Each unload
        // touches one waiter list, not all of them.
        self.retrogen_noise.remove(&pos);
        self.retrogen_resolved.remove(&pos);
        self.forget_waiter(pos);
        self.wake_retrogen(pos);
        self.prune_retrogen(pos);
        if let HolderState::GenerationPending { cancel, .. } = &holder.state {
            cancel.cancel();
        }
        if holder.is_ready() {
            self.push_transition(ChunkTransition::Unloaded(pos));
        }
        // M7 D27: the entities first (they read the holder's state), then the chunk; the
        // chunk's items leave the store.
        let key = self.key(pos);
        save_holder_entities(&mut holder, &mut self.items, key, ctx);
        if holder.is_ready() {
            self.items.unload_chunk(pos);
        }
        let persistent = holder.is_persistent();
        if needs_save(&holder.state, ctx.game_time) {
            stats.saved_on_unload += 1;
            self.save_moved(pos, holder.state, ctx);
        }
        // M11e BR: the chunk's POI sections leave the index; changed ones are saved, unless the
        // terrain they belong to is not.
        if persistent {
            self.poi.unload_poi(ctx.storage, key);
        } else {
            self.poi.on_chunk_unload(pos);
        }
    }
}
