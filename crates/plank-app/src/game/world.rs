//! A loaded world: its dimension, generator and chunk cache.

use plank_data::dimension::{DimensionType, dimension_type};
use plank_ports::ChunkGenerator;
use plank_types::ChunkPos;
use plank_world::Chunk;
use rustc_hash::FxHashMap;

/// One dimension with its loaded chunks.
pub(crate) struct World {
    dimension_name: &'static str,
    dimension: &'static DimensionType,
    generator: Box<dyn ChunkGenerator>,
    chunks: FxHashMap<ChunkPos, Chunk>,
}

impl World {
    /// The overworld.
    pub fn overworld(generator: Box<dyn ChunkGenerator>) -> Self {
        let dimension = dimension_type("minecraft:overworld")
            .unwrap_or_else(|| panic!("generated data has no minecraft:overworld dimension type"));
        Self {
            dimension_name: "minecraft:overworld",
            dimension,
            generator,
            chunks: FxHashMap::default(),
        }
    }

    /// The dimension (level) identifier.
    pub fn name(&self) -> &'static str {
        self.dimension_name
    }

    /// The dimension type.
    pub fn dimension(&self) -> &'static DimensionType {
        self.dimension
    }

    /// The generator.
    pub fn generator(&self) -> &dyn ChunkGenerator {
        self.generator.as_ref()
    }

    /// The chunk at `pos`, generating it if needed.
    pub fn chunk(&mut self, pos: ChunkPos) -> &Chunk {
        let dimension = self.dimension;
        let generator = &self.generator;
        self.chunks
            .entry(pos)
            .or_insert_with(|| generator.generate(pos, dimension))
    }

    /// Keeps only chunks for which `keep` returns true.
    pub fn retain_chunks(&mut self, mut keep: impl FnMut(ChunkPos) -> bool) {
        self.chunks.retain(|pos, _| keep(*pos));
    }
}
