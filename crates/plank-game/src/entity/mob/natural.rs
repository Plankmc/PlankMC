//! Shared natural-spawning seams (M11b design §4).
//!
//! The package implementations fill these neutral records and entry points. Keeping the
//! scheduler-facing shapes here prevents the application from owning mob rules.

use plank_data::entities::MobCategory;
use plank_types::{BlockPos, ChunkPos};

use crate::world::BlockWorld;

/// The application-owned nearby-player index as the domain sees it.
pub trait NearbyPlayerAccess {
    /// Sorted player indices whose tick view owns `chunk`.
    fn owners(&self, chunk: ChunkPos) -> &[usize];
    /// Remaining per-player capacity for `category` in `chunk`.
    fn allowance(&self, chunk: ChunkPos, category: MobCategory) -> i32;
    /// Records a successful spawn for every owner of `chunk`.
    fn record_spawn(&mut self, chunk: ChunkPos, category: MobCategory);
    /// Records a cancelled or aborted attempt for every owner of `chunk`.
    fn record_backoff(&mut self, chunk: ChunkPos, category: MobCategory);
}

/// One weighted biome or structure spawn-list entry.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SpawnEntry {
    /// The `minecraft:entity_type` registry id.
    pub type_id: i32,
    /// The selection weight.
    pub weight: i32,
    /// Minimum pack size.
    pub min_count: i32,
    /// Maximum pack size.
    pub max_count: i32,
}

/// The counts returned by one category/chunk attempt.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SpawnOutcome {
    /// Mobs successfully added.
    pub spawned: i32,
    /// Candidates cancelled by a pre-spawn or add hook.
    pub cancelled: i32,
    /// Candidate attempts made.
    pub attempted: i32,
}

/// Counts and spawn-cost charge shared by every chunk of one spawn cycle.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpawnState {
    /// Existing mobs per category at the start of the cycle.
    pub category_counts: [i32; 8],
}

impl SpawnState {
    /// Builds one cycle's state. Package NP replaces this neutral body with the single store
    /// aggregation required by the design.
    pub fn build(
        _world: &mut dyn BlockWorld,
        _spawnable_chunks: &[ChunkPos],
        _nearby: &dyn NearbyPlayerAccess,
    ) -> Self {
        Self::default()
    }
}

/// Runs one category's pack attempts for one chunk.
#[allow(
    clippy::too_many_arguments,
    reason = "the seam keeps every spawn input explicit"
)]
pub fn spawn_category_for_chunk(
    _world: &mut dyn BlockWorld,
    _chunk: ChunkPos,
    _category: MobCategory,
    _state: &mut SpawnState,
    _nearby: &mut dyn NearbyPlayerAccess,
    _level_spawn: BlockPos,
) -> SpawnOutcome {
    SpawnOutcome::default()
}
