//! Which chunks a player can see, and how fast they are sent (vanilla's `ChunkTrackingView`
//! and `PlayerChunkSender`).

use plank_types::ChunkPos;
use rustc_hash::FxHashSet;

/// A square-ish view around a center chunk (vanilla's rounded-corner distance check).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViewArea {
    /// Center chunk.
    pub center: ChunkPos,
    /// View distance in chunks.
    pub radius: i32,
}

impl ViewArea {
    /// `ChunkTrackingView.isWithinDistance` with a buffer of one chunk.
    pub fn contains(&self, pos: ChunkPos) -> bool {
        let dx = i64::from((pos.x - self.center.x).abs() - 1).max(0);
        let dz = i64::from((pos.z - self.center.z).abs() - 1).max(0);
        dx * dx + dz * dz < i64::from(self.radius) * i64::from(self.radius)
    }

    /// Every chunk in the view.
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

    /// `PlayerChunkSender.sendNextChunks`: the chunks to send this tick, closest first.
    /// Returns an empty list when nothing may be sent.
    pub fn next_batch(&mut self) -> Vec<ChunkPos> {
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
        let mut candidates: Vec<ChunkPos> = self.pending.iter().copied().collect();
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

    #[test]
    fn view_uses_rounded_corners() {
        let view = ViewArea {
            center: ChunkPos::new(0, 0),
            radius: 2,
        };
        // Distance uses (|d| - 1) per axis and a strict `< r²`.
        assert!(view.contains(ChunkPos::new(2, 0))); // (1, 0) → 1 < 4
        assert!(!view.contains(ChunkPos::new(3, 0))); // (2, 0) → 4, not < 4
        assert!(view.contains(ChunkPos::new(2, 2))); // (1, 1) → 2 < 4
        assert!(!view.contains(ChunkPos::new(3, 3))); // (2, 2) → 8
        assert_eq!(view.chunks().count(), 25); // every chunk with |dx|, |dz| <= 2
    }

    #[test]
    fn first_batch_waits_for_acknowledgement() {
        let mut tracker = ChunkTracker::new(ViewArea {
            center: ChunkPos::new(0, 0),
            radius: 10,
        });
        let first = tracker.next_batch();
        assert_eq!(first.len(), 9);
        assert_eq!(first[0], ChunkPos::new(0, 0)); // closest first
        assert_eq!(tracker.next_batch(), [] as [plank_types::ChunkPos; 0]); // one unacknowledged batch allowed
        tracker.on_batch_received(25.0);
        // Quota resets to 1, then becomes min(1 + 25, max(1, 25)) = 25.
        assert_eq!(tracker.next_batch().len(), 25);
        // Up to 10 batches may now be in flight.
        assert_eq!(tracker.next_batch().len(), 25);
    }

    #[test]
    fn moving_forgets_chunks_out_of_view() {
        let mut tracker = ChunkTracker::new(ViewArea {
            center: ChunkPos::new(0, 0),
            radius: 2,
        });
        tracker.on_batch_received(64.0);
        while !tracker.next_batch().is_empty() {
            tracker.on_batch_received(64.0);
        }
        assert_eq!(tracker.pending_count(), 0);
        let change = tracker.set_view(ViewArea {
            center: ChunkPos::new(10, 0),
            radius: 2,
        });
        assert_ne!(change.forget, [] as [plank_types::ChunkPos; 0]);
        assert!(tracker.pending_count() > 0);
    }
}
