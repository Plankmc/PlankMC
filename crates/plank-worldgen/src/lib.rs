//! # plank-worldgen
//!
//! **Layer:** adapter (implements the `ChunkGenerator` port).
//!
//! Only the superflat generator exists today. Vanilla noise generation (bit-exact with vanilla
//! seeds) is roadmap phase M12; until then, worlds can be pre-generated with Paper.

#![forbid(unsafe_code)]

use plank_data::dimension::DimensionType;
use plank_data::{blocks, registry};
use plank_ports::ChunkGenerator;
use plank_types::ChunkPos;
use plank_world::{Chunk, HeightmapKind};

/// A layer of a flat world: a block state repeated `height` times.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlatLayer {
    /// Block state id.
    pub state: u16,
    /// Number of blocks.
    pub height: u32,
}

/// Superflat terrain: horizontal layers from the bottom of the world, one biome everywhere.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlatGenerator {
    layers: Vec<FlatLayer>,
    biome: u32,
}

impl FlatGenerator {
    /// Builds a generator from layers (bottom first) and a biome network id.
    pub fn new(layers: Vec<FlatLayer>, biome: u32) -> Self {
        Self { layers, biome }
    }

    /// Vanilla's default superflat preset ("Classic Flat"): bedrock, 2 dirt, grass block,
    /// plains.
    pub fn classic() -> Self {
        let state = |name: &str| {
            blocks::default_state(name).unwrap_or_else(|| panic!("generated data lacks {name}"))
        };
        let plains = registry::synced_registry("minecraft:worldgen/biome")
            .and_then(|r| r.id_of("minecraft:plains"))
            .unwrap_or_default();
        Self::new(
            vec![
                FlatLayer {
                    state: state("minecraft:bedrock"),
                    height: 1,
                },
                FlatLayer {
                    state: state("minecraft:dirt"),
                    height: 2,
                },
                FlatLayer {
                    state: state("minecraft:grass_block"),
                    height: 1,
                },
            ],
            plains,
        )
    }

    fn total_height(&self) -> i32 {
        i32::try_from(self.layers.iter().map(|l| l.height).sum::<u32>()).unwrap_or(i32::MAX)
    }
}

impl ChunkGenerator for FlatGenerator {
    fn generate(&self, pos: ChunkPos, dimension: &'static DimensionType) -> Chunk {
        let mut chunk = Chunk::empty(pos, dimension, self.biome);
        let mut y = dimension.min_y;
        for layer in &self.layers {
            for _ in 0..layer.height {
                for z in 0..16 {
                    for x in 0..16 {
                        chunk.set_block(x, y, z, layer.state);
                    }
                }
                y += 1;
            }
        }
        // `set_block` already maintains the FINAL heightmaps; priming states the vanilla
        // values outright, as a generated chunk must carry them (R16, R26).
        chunk.prime_heightmaps(&HeightmapKind::FINAL);
        chunk.fill_simple_light(dimension.has_skylight);
        chunk
    }

    fn is_flat(&self) -> bool {
        true
    }

    fn sea_level(&self) -> i32 {
        -63
    }

    fn spawn_height(&self, dimension: &'static DimensionType) -> i32 {
        dimension.min_y + self.total_height()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plank_data::dimension::dimension_type;
    use plank_world::{LightNibble, LightOrigin};

    #[test]
    fn classic_flat_layers() {
        let overworld = dimension_type("minecraft:overworld").unwrap();
        let generator = FlatGenerator::classic();
        let chunk = generator.generate(ChunkPos::new(0, 0), overworld);
        let name = |y| blocks::block_of_state(chunk.block(0, y, 0)).unwrap().name;
        assert_eq!(name(-64), "minecraft:bedrock");
        assert_eq!(name(-63), "minecraft:dirt");
        assert_eq!(name(-62), "minecraft:dirt");
        assert_eq!(name(-61), "minecraft:grass_block");
        assert_eq!(name(-60), "minecraft:air");
        assert_eq!(chunk.sections()[0].non_air_count(), 4 * 256);
        assert_eq!(generator.spawn_height(overworld), -60);
    }

    #[test]
    fn sky_light_above_the_surface() {
        let overworld = dimension_type("minecraft:overworld").unwrap();
        let chunk = FlatGenerator::classic().generate(ChunkPos::new(0, 0), overworld);
        // Light section 1 is the first world section (y -64..-49): surface at local y 4.
        let layer = chunk.light().sky()[1].layer().unwrap();
        assert_eq!(layer.get(0, 3, 0), 0);
        assert_eq!(layer.get(0, 4, 0), 15);
        assert_eq!(chunk.light().sky()[2].layer().unwrap().uniform(), Some(15));
        // Below the world: dark, sent as an "empty" section; block light is empty throughout.
        assert_eq!(chunk.light().sky()[0], LightNibble::Uninit);
        assert!(
            chunk.light().block()[..3]
                .iter()
                .all(|n| *n == LightNibble::Uninit)
        );
        assert_eq!(chunk.light().origin(), LightOrigin::Computed);
    }

    #[test]
    fn generated_chunks_carry_primed_final_heightmaps() {
        let overworld = dimension_type("minecraft:overworld").unwrap();
        let chunk = FlatGenerator::classic().generate(ChunkPos::new(0, 0), overworld);
        assert!(!chunk.heightmaps_stale());
        let kinds: Vec<HeightmapKind> = chunk.heightmaps().iter().map(|(k, _)| k).collect();
        assert_eq!(kinds, HeightmapKind::FINAL);
        for kind in HeightmapKind::FINAL {
            let map = chunk.heightmaps().get(kind).unwrap();
            // First free block above the grass at y = -61, counted from y = -64.
            assert!((0..256).all(|i| map.get(i) == 4), "{kind:?}");
            assert_eq!(map, &chunk.primed_heightmap(kind));
        }
        assert!(chunk.is_unsaved(), "generated content is new");
    }
}
