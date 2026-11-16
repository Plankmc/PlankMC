//! A loaded world: its dimension, generator, running level state and chunk lifecycle.

use std::sync::Arc;

use plank_data::dimension::{DimensionType, dimension_type};
use plank_ports::{ChunkGenerator, LevelId, WorldInfo};

use super::chunks::ChunkManager;
use super::level::LevelState;
use super::tick_rate::TickingView;
use crate::StorageTuning;

/// One dimension with its loaded chunks.
pub(crate) struct World {
    dimension_name: &'static str,
    /// The world's folder name (vanilla's `level-name`), for log lines.
    level_name: String,
    /// The level's storage id.
    pub level: LevelId,
    dimension: &'static DimensionType,
    /// Makes chunks storage does not have.
    pub generator: Arc<dyn ChunkGenerator>,
    /// The loaded chunks and their lifecycle.
    pub chunks: ChunkManager,
    /// The level values the game changes while it runs (game time, clocks) and the stored
    /// ones it reads (seed, spawn, difficulty). Built from the opened [`WorldInfo`] and saved
    /// back through [`LevelState::save_request`], so the opened info is not kept.
    pub level_state: LevelState,
    /// The server's tick rate state as of the last change or tick start (kept by the server
    /// state, which owns the manager): the join sequence sends it and movement validation
    /// reads `runs_normally`.
    pub ticking: TickingView,
}

impl World {
    /// The overworld of the world described by `info`.
    pub fn overworld(
        info: &WorldInfo,
        generator: Arc<dyn ChunkGenerator>,
        view_distance: u8,
        tuning: &StorageTuning,
    ) -> Self {
        let dimension = dimension_type("minecraft:overworld")
            .unwrap_or_else(|| panic!("generated data has no minecraft:overworld dimension type"));
        Self {
            dimension_name: "minecraft:overworld",
            level_name: info.level_name.clone(),
            level: LevelId::OVERWORLD,
            dimension,
            generator,
            chunks: ChunkManager::new(LevelId::OVERWORLD, dimension, view_distance, tuning),
            level_state: LevelState::new(info),
            ticking: TickingView::default(),
        }
    }

    /// The dimension (level) identifier.
    pub fn name(&self) -> &'static str {
        self.dimension_name
    }

    /// The world's name (its folder name, vanilla's `level-name`).
    pub fn level_name(&self) -> &str {
        &self.level_name
    }

    /// The dimension type.
    pub fn dimension(&self) -> &'static DimensionType {
        self.dimension
    }

    /// The generator.
    pub fn generator(&self) -> &dyn ChunkGenerator {
        self.generator.as_ref()
    }
}
