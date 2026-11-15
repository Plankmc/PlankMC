//! A loaded world: its dimension, generator, stored level values and chunk lifecycle.

use std::sync::Arc;

use plank_data::dimension::{DimensionType, dimension_type};
use plank_ports::{ChunkGenerator, LevelId, WorldInfo};

use super::chunks::ChunkManager;
use crate::StorageTuning;

/// One dimension with its loaded chunks.
pub(crate) struct World {
    dimension_name: &'static str,
    /// The level's storage id.
    pub level: LevelId,
    dimension: &'static DimensionType,
    /// Makes chunks storage does not have.
    pub generator: Arc<dyn ChunkGenerator>,
    /// The loaded chunks and their lifecycle.
    pub chunks: ChunkManager,
    /// The world's stored values (seed, spawn, difficulty, ...), as opened. The running level
    /// state (game time, clocks) is still derived from the tick count.
    pub info: WorldInfo,
}

impl World {
    /// The overworld of the world described by `info`.
    pub fn overworld(
        info: WorldInfo,
        generator: Arc<dyn ChunkGenerator>,
        view_distance: u8,
        tuning: &StorageTuning,
    ) -> Self {
        let dimension = dimension_type("minecraft:overworld")
            .unwrap_or_else(|| panic!("generated data has no minecraft:overworld dimension type"));
        Self {
            dimension_name: "minecraft:overworld",
            level: LevelId::OVERWORLD,
            dimension,
            generator,
            chunks: ChunkManager::new(LevelId::OVERWORLD, dimension, view_distance, tuning),
            info,
        }
    }

    /// The dimension (level) identifier.
    pub fn name(&self) -> &'static str {
        self.dimension_name
    }

    /// The world's name (its folder name, vanilla's `level-name`).
    pub fn level_name(&self) -> &str {
        &self.info.level_name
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
