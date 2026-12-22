//! Which chunks a player can see, and how fast they are sent (vanilla's `ChunkTrackingView`
//! and `PlayerChunkSender`).

use plank_types::ChunkPos;
use rustc_hash::FxHashSet;

/// The chunks a player tracks around a center chunk: vanilla's `ChunkTrackingView.Positioned`.
///
/// Vanilla adds and drops tracked chunks with `contains(x, z)`, which passes
/// `includeNeighbors = true`, so the distance check uses a buffer of **two** chunks per axis
/// (R71). The result is a rounded square of 473, 213 and 49 chunks at radius 10, 6 and 2; Paper
/// sends the same counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViewArea {
    /// Center chunk.
    pub center: ChunkPos,
    /// View distance in chunks.
    pub radius: i32,
}

impl ViewArea {
    /// Chunks this far (per axis) from the center always count as in range: vanilla's
    /// `bufferRange` for `includeNeighbors = true`.
    const BUFFER: i64 = 2;

    /// `ChunkTrackingView.isWithinDistance(.., includeNeighbors = true)`: per axis the distance
    /// minus the buffer (never below 0), squared, summed and compared with `radius²`.
    pub fn contains(&self, pos: ChunkPos) -> bool {
        let axis = |d: i32| (i64::from(d).abs() - Self::BUFFER).max(0);
        let dx = axis(pos.x - self.center.x);
        let dz = axis(pos.z - self.center.z);
        let radius = i64::from(self.radius);
        dx * dx + dz * dz < radius * radius
    }

    /// `ChunkTrackingView.isInViewDistance`: like [`ViewArea::contains`] with a buffer of
    /// **one** chunk per axis (`includeNeighbors = false`). The locator bar uses it to choose
    /// between exact and chunk waypoints.
    pub fn in_view_distance(&self, pos: ChunkPos) -> bool {
        let axis = |d: i32| (i64::from(d).abs() - 1).max(0);
        let dx = axis(pos.x - self.center.x);
        let dz = axis(pos.z - self.center.z);
        let radius = i64::from(self.radius);
        dx * dx + dz * dz < radius * radius
    }

    /// Every chunk in the view, like `ChunkTrackingView.Positioned.forEach`.
    ///
    /// Vanilla scans `|d| <= radius + 1` per axis. That covers the whole view: at
    /// `|d| = radius + 2` one axis alone already contributes `radius²`, which fails the strict
    /// `< radius²` check.
    pub fn chunks(&self) -> impl Iterator<Item = ChunkPos> + '_ {
        let r = self.radius + 1;
        (self.center.x - r..=self.center.x + r)
            .flat_map(move |x| {
                (self.center.z - r..=self.center.z + r).map(move |z| ChunkPos::new(x, z))
            })
            .filter(|pos| self.contains(*pos))
    }
}

/// Tracks sent and pending chunks and paces chunk batches.
#[derive(Debug)]
pub struct ChunkTracker {
    view: ViewArea,
    sent: FxHashSet<ChunkPos>,
    pending: FxHashSet<ChunkPos>,
    desired_chunks_per_tick: f32,
    batch_quota: f32,
    unacknowledged_batches: u32,
    max_unacknowledged_batches: u32,
}

/// What changed when the view moved.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ViewChange {
    /// Chunks the client must forget.
    pub forget: Vec<ChunkPos>,
}

impl ChunkTracker {
    const MIN_CHUNKS_PER_TICK: f32 = 0.01;
    const MAX_CHUNKS_PER_TICK: f32 = 64.0;
    const START_CHUNKS_PER_TICK: f32 = 9.0;

    /// A tracker with everything in `view` pending.
    pub fn new(view: ViewArea) -> Self {
        Self {
            view,
            sent: FxHashSet::default(),
            pending: view.chunks().collect(),
            desired_chunks_per_tick: Self::START_CHUNKS_PER_TICK,
            batch_quota: 0.0,
            unacknowledged_batches: 0,
            max_unacknowledged_batches: 1,
        }
    }

    /// The current view.
    pub fn view(&self) -> ViewArea {
        self.view
    }

    /// Whether `pos` was sent to the client and not forgotten since: Paper's
    /// `isChunkSent`, the chunk condition of entity tracking (vanilla's `isChunkTracked`,
    /// "in the view and not pending", is the same set because Plank's pending chunks are
    /// never in `sent`).
    pub fn is_sent(&self, pos: ChunkPos) -> bool {
        self.sent.contains(&pos)
    }

    /// Moves or resizes the view. Newly visible chunks become pending; chunks that left the
    /// view are dropped (and returned for forgetting if they had been sent).
    pub fn set_view(&mut self, view: ViewArea) -> ViewChange {
        if view == self.view {
            return ViewChange::default();
        }
        self.view = view;
        let mut forget: Vec<ChunkPos> = self
            .sent
            .iter()
            .copied()
            .filter(|p| !view.contains(*p))
            .collect();
        forget.sort_unstable();
        for pos in &forget {
            self.sent.remove(pos);
        }
        self.pending.retain(|p| view.contains(*p));
        for pos in view.chunks() {
            if !self.sent.contains(&pos) {
                self.pending.insert(pos);
            }
        }
        ViewChange { forget }
    }

    /// `PlayerChunkSender.sendNextChunks`: the chunks to send this tick, closest first. Only
    /// chunks for which `sendable` returns true are taken (R72: the chunk and its 8 neighbours
    /// are ready); the others stay pending for a later tick.
    ///
    /// Vanilla's pending set only ever holds chunks that are already loaded (a chunk is marked
    /// pending when it becomes ready), and it picks the closest `floor(quota)` of them. Plank
    /// keeps every chunk of the view pending from the start, so it filters by `sendable` first
    /// and then picks the closest, which selects the same chunks.
    ///
    /// Returns an empty list when nothing may be sent. An empty batch is never sent, so it is
    /// not counted as unacknowledged and does not use the quota (vanilla sends a batch only
    /// when it has chunks).
    pub fn next_batch(&mut self, sendable: impl Fn(ChunkPos) -> bool) -> Vec<ChunkPos> {
        if self.unacknowledged_batches >= self.max_unacknowledged_batches {
            return Vec::new();
        }
        let desired = self.desired_chunks_per_tick;
        self.batch_quota = (self.batch_quota + desired).min(desired.max(1.0));
        if self.batch_quota < 1.0 || self.pending.is_empty() {
            return Vec::new();
        }
        // `batch_quota` is in [1, 64] here, so the cast cannot truncate meaningfully.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let max = self.batch_quota.floor() as usize;
        let center = self.view.center;
        let mut candidates: Vec<ChunkPos> = self
            .pending
            .iter()
            .copied()
            .filter(|pos| sendable(*pos))
            .collect();
        if candidates.is_empty() {
            return Vec::new();
        }
        candidates.sort_by_key(|p| {
            let dx = i64::from(p.x - center.x);
            let dz = i64::from(p.z - center.z);
            (dx * dx + dz * dz, p.x, p.z)
        });
        candidates.truncate(max);
        for pos in &candidates {
            self.pending.remove(pos);
            self.sent.insert(*pos);
        }
        #[allow(clippy::cast_precision_loss)]
        {
            self.batch_quota -= candidates.len() as f32;
        }
        self.unacknowledged_batches += 1;
        candidates
    }

    /// `PlayerChunkSender.onChunkBatchReceivedByClient`.
    pub fn on_batch_received(&mut self, desired_chunks_per_tick: f32) {
        self.unacknowledged_batches = self.unacknowledged_batches.saturating_sub(1);
        self.desired_chunks_per_tick = if desired_chunks_per_tick.is_nan() {
            Self::MIN_CHUNKS_PER_TICK
        } else {
            desired_chunks_per_tick.clamp(Self::MIN_CHUNKS_PER_TICK, Self::MAX_CHUNKS_PER_TICK)
        };
        if self.unacknowledged_batches == 0 {
            self.batch_quota = 1.0;
        }
        self.max_unacknowledged_batches = 10;
    }

    /// Number of chunks waiting to be sent.
    #[cfg(test)]
    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(radius: i32) -> ViewArea {
        ViewArea {
            center: ChunkPos::new(0, 0),
            radius,
        }
    }

    /// Sends batches (acknowledging each one at 64 chunks per tick) until nothing is left that
    /// `sendable` allows; returns every chunk sent.
    fn drain(tracker: &mut ChunkTracker, sendable: impl Fn(ChunkPos) -> bool) -> Vec<ChunkPos> {
        let mut sent = Vec::new();
        loop {
            let batch = tracker.next_batch(&sendable);
            if batch.is_empty() {
                return sent;
            }
            sent.extend(batch);
            tracker.on_batch_received(64.0);
        }
    }

    #[test]
    fn view_uses_a_two_chunk_buffer() {
        let view = view(2);
        // Distance uses max(0, |d| - 2) per axis and a strict `< r²`.
        assert!(view.contains(ChunkPos::new(2, 2))); // (0, 0) → 0 < 4
        assert!(view.contains(ChunkPos::new(3, 0))); // (1, 0) → 1 < 4
        assert!(view.contains(ChunkPos::new(-3, 3))); // (1, 1) → 2 < 4
        assert!(!view.contains(ChunkPos::new(4, 0))); // (2, 0) → 4, not < 4
        assert!(!view.contains(ChunkPos::new(4, 3))); // (2, 1) → 5
        // The center is not special: the rule is relative to it.
        let moved = ViewArea {
            center: ChunkPos::new(-100, 40),
            radius: 2,
        };
        assert!(moved.contains(ChunkPos::new(-97, 37)));
        assert!(!moved.contains(ChunkPos::new(-96, 40)));
    }

    #[test]
    fn chunk_counts_match_vanilla_and_paper() {
        // R71: the 473 chunks Paper sends at view distance 10 (213 at 6, 49 at 2).
        for (radius, count) in [(2, 49), (4, 117), (6, 213), (8, 329), (9, 401), (10, 473)] {
            let view = view(radius);
            assert_eq!(view.chunks().count(), count, "radius {radius}");
            // `chunks` misses nothing: no chunk further out is in the view.
            let outside = (-radius - 4..=radius + 4)
                .flat_map(|x| (-radius - 4..=radius + 4).map(move |z| ChunkPos::new(x, z)))
                .filter(|pos| view.contains(*pos))
                .count();
            assert_eq!(outside, count, "radius {radius}");
            // A new tracker starts with the whole view pending.
            assert_eq!(ChunkTracker::new(view).pending_count(), count);
        }
    }

    #[test]
    fn first_batch_waits_for_acknowledgement() {
        let mut tracker = ChunkTracker::new(view(10));
        let first = tracker.next_batch(|_| true);
        assert_eq!(first.len(), 9);
        assert_eq!(first[0], ChunkPos::new(0, 0)); // closest first
        assert_eq!(tracker.next_batch(|_| true), [] as [ChunkPos; 0]); // one unacknowledged batch allowed
        tracker.on_batch_received(25.0);
        // Quota resets to 1, then becomes min(1 + 25, max(1, 25)) = 25.
        assert_eq!(tracker.next_batch(|_| true).len(), 25);
        // Up to 10 batches may now be in flight.
        assert_eq!(tracker.next_batch(|_| true).len(), 25);
    }

    #[test]
    fn batch_receipt_saturates_falls_back_clamps_and_resets_quota() {
        let mut tracker = ChunkTracker::new(view(2));
        // No batch is in flight: the count stays at zero, a NaN rate falls back to the
        // minimum, the quota resets and the in-flight limit becomes ten.
        tracker.on_batch_received(f32::NAN);
        assert_eq!(tracker.unacknowledged_batches, 0);
        assert_eq!(
            tracker.desired_chunks_per_tick,
            ChunkTracker::MIN_CHUNKS_PER_TICK
        );
        assert_eq!(tracker.batch_quota, 1.0);
        assert_eq!(tracker.max_unacknowledged_batches, 10);
        // With batches in flight the quota is kept; rates clamp at both ends.
        tracker.unacknowledged_batches = 3;
        tracker.batch_quota = 5.0;
        tracker.on_batch_received(f32::INFINITY);
        assert_eq!(tracker.unacknowledged_batches, 2);
        assert_eq!(
            tracker.desired_chunks_per_tick,
            ChunkTracker::MAX_CHUNKS_PER_TICK
        );
        assert_eq!(tracker.batch_quota, 5.0);
        tracker.on_batch_received(-4.0);
        assert_eq!(tracker.unacknowledged_batches, 1);
        assert_eq!(
            tracker.desired_chunks_per_tick,
            ChunkTracker::MIN_CHUNKS_PER_TICK
        );
        assert_eq!(tracker.batch_quota, 5.0);
        // The last acknowledgement resets the quota again.
        tracker.on_batch_received(25.0);
        assert_eq!(tracker.unacknowledged_batches, 0);
        assert_eq!(tracker.desired_chunks_per_tick, 25.0);
        assert_eq!(tracker.batch_quota, 1.0);
    }

    #[test]
    fn only_sendable_chunks_are_sent() {
        let mut tracker = ChunkTracker::new(view(10));
        // Only a 3×3 block far from the center is ready: it is sent even though closer chunks
        // are pending, and nothing else is.
        let ready = |pos: ChunkPos| (5..=7).contains(&pos.x) && (5..=7).contains(&pos.z);
        let first = tracker.next_batch(ready);
        assert_eq!(first.len(), 9);
        assert!(first.iter().all(|pos| ready(*pos)));
        assert_eq!(first[0], ChunkPos::new(5, 5)); // still closest first
        tracker.on_batch_received(64.0);
        assert_eq!(drain(&mut tracker, ready), [] as [ChunkPos; 0]);
        assert_eq!(tracker.pending_count(), 473 - 9);

        // Once everything is ready, the rest follows, each chunk exactly once.
        let rest = drain(&mut tracker, |_| true);
        assert_eq!(rest.len(), 473 - 9);
        let unique: FxHashSet<ChunkPos> = rest.iter().chain(&first).copied().collect();
        assert_eq!(unique.len(), 473);
        assert_eq!(tracker.pending_count(), 0);
    }

    #[test]
    fn empty_batches_are_not_counted() {
        let mut tracker = ChunkTracker::new(view(10));
        // Nothing is ready for many ticks: no batch is sent, so none awaits an acknowledgement
        // (vanilla allows a single unacknowledged batch before the first acknowledgement).
        for _ in 0..20 {
            assert_eq!(tracker.next_batch(|_| false), [] as [ChunkPos; 0]);
        }
        // The first ready chunks are sent at once, with the quota capped at the starting 9.
        let batch = tracker.next_batch(|_| true);
        assert_eq!(batch.len(), 9);
        // That batch is now the one unacknowledged batch.
        assert_eq!(tracker.next_batch(|_| true), [] as [ChunkPos; 0]);
    }

    #[test]
    fn moving_forgets_chunks_out_of_view() {
        let mut tracker = ChunkTracker::new(view(2));
        tracker.on_batch_received(64.0);
        assert_eq!(drain(&mut tracker, |_| true).len(), 49);
        assert_eq!(tracker.pending_count(), 0);
        let change = tracker.set_view(ViewArea {
            center: ChunkPos::new(10, 0),
            radius: 2,
        });
        // The views do not overlap: every sent chunk is forgotten, the new view is pending.
        assert_eq!(change.forget.len(), 49);
        assert_eq!(tracker.pending_count(), 49);
    }
}
