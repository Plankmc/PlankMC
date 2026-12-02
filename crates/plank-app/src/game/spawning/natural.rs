//! Per-level natural-spawn scheduler seam.

use plank_game::world::{PlayerFacts, WorldContext};
use plank_types::BlockPos;

use super::super::chunks::ChunkManager;
use super::NearbyPlayers;

/// State kept between natural-spawn ticks.
#[derive(Debug, Default)]
pub(crate) struct SpawnScheduler {
    nearby: NearbyPlayers,
}

impl SpawnScheduler {
    /// Runs the spawn phase. Package NP supplies cadence, chunk selection and domain calls.
    pub(crate) fn tick(
        &mut self,
        _chunks: &mut ChunkManager,
        _world: &mut WorldContext,
        players: &[PlayerFacts],
        _level_spawn: BlockPos,
    ) {
        self.nearby = NearbyPlayers::new(players);
    }
}
