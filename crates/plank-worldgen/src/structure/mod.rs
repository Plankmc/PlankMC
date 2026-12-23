//! Structures (M12 layer 7): where structure starts go, the pieces each structure type
//! builds, how they reshape the terrain and how they are written into chunks.
//!
//! * [`types`], the model: [`Structure`], [`StructureSet`], [`StructureStart`], the [`Piece`]
//!   trait, [`StructureGenerator`] (one per structure type) and the generation and
//!   post-processing contexts.
//! * [`registry`], [`StructureRegistry`], decoded from the built-in `structure` and
//!   `structure_set` data with biome tags resolved.
//! * [`bbox`], [`BoundingBox`].
//! * [`height`], base heights and columns from the noise alone (`getBaseHeight`), for starts.
//! * [`piece`], the `StructurePiece` base helpers ([`PieceExt`]).
//! * [`state`], block state rotation and mirroring.
//! * `template`: structure templates (`StructureTemplate`), shared with the template
//!   features of the decoration layer.
//! * [`placement`], [`rings`], [`starts`], structure placement, stronghold rings, the set
//!   walk and the start cache.
//! * [`beard`], the beardifier; [`nbt`], the chunk's `structures` compound.
//! * [`spawn`], the entities structures spawn (template entities and legacy mobs).
//! * [`jigsaw`] and [`pieces`], the jigsaw and legacy structure types.

pub mod bbox;
pub mod beard;
pub mod height;
pub mod jigsaw;
pub mod nbt;
pub mod piece;
pub mod pieces;
pub mod placement;
pub mod registry;
pub mod ring_cache;
pub mod rings;
pub mod spawn;
pub mod starts;
pub mod state;
pub(crate) mod template;
pub mod types;

use plank_types::ChunkPos;

use crate::biome::BiomeSource;
use crate::density::{NoiseGenerator, NoiseRouter};
use crate::feature::FeatureSet;
use crate::feature::provider::HeightContext;
use crate::random::Random;

pub use bbox::BoundingBox;
pub use height::NoiseColumn;
pub use piece::{BlockSelector, PieceExt};
pub use registry::StructureRegistry;
pub use starts::StartCache;
pub use types::{
    GenerationContext, GenerationStep, GenerationStub, JigsawJunction, JigsawPieceView, Mirror,
    Piece, PieceHeader, PiecesBuilder, PostProcessContext, Projection, Rotation, Structure,
    StructureError, StructureGenerator, StructurePlacement, StructureSet, StructureStart,
    StructureType, TerrainAdaptation,
};

/// What structure code reads from the generator: the seed, the base terrain (for base
/// heights), the biome source and its router (for biome checks), the compiled features (for
/// feature pool elements), the structure registry and the world's heights. Cheap to copy.
///
/// Vanilla reads two different heights while it builds structures, and so does this:
/// [`heights`](Self::heights) is the generation context (`WorldGenerationContext`: the noise
/// settings' bottom and height clamped to the level's), which height providers sample and
/// base columns walk; [`level`](Self::level) is the level's own height (the
/// `heightAccessor` of `Structure.GenerationContext`), which bounds biome column checks,
/// jigsaw height limits and the ruined portal's lowest height. The two differ in the nether
/// and the end, whose 128-block noise sits in a 256-block level.
#[derive(Clone, Copy)]
pub struct StructureEnv<'g> {
    /// The world seed.
    pub seed: i64,
    /// The base terrain base heights and columns come from.
    pub terrain: BaseTerrain<'g>,
    /// The biome source.
    pub biomes: &'g BiomeSource,
    /// The router the biome source samples; `None` for a generator without noise (flat), whose
    /// biome source must then be fixed.
    pub router: Option<&'g NoiseRouter>,
    /// The compiled features.
    pub features: &'g FeatureSet,
    /// The structures and sets.
    pub registry: &'g StructureRegistry,
    /// Bottom, height and sea level of the generation context (the noise inside the level).
    pub heights: HeightContext,
    /// Bottom and height of the level, with the generator's sea level.
    pub level: HeightContext,
}

impl std::fmt::Debug for StructureEnv<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("StructureEnv")
            .field("seed", &self.seed)
            .field("heights", &self.heights)
            .field("level", &self.level)
            .finish_non_exhaustive()
    }
}

/// The terrain a generator's base heights come from (`getBaseHeight`, `getBaseColumn`).
#[derive(Clone, Copy)]
pub enum BaseTerrain<'g> {
    /// A noise generator's base noise column (no surfaces, carvers or beardifier).
    Noise(&'g NoiseGenerator),
    /// A flat generator's layers: one state per layer row from the bottom of the level.
    /// `rows` holds the stored rows (air for the layers vanilla moves into decoration,
    /// those that do not block motion), which the 26.3 reads use; `layers` holds every
    /// layer state as written, which the 26.4 column kinds read.
    Flat {
        /// The stored motion-blocking rows, air where a fill layer goes.
        rows: &'g [u16],
        /// Every layer row as written.
        layers: &'g [u16],
    },
}

impl StructureEnv<'_> {
    /// The noise biome at quart coordinates, straight from the biome source
    /// (`BiomeSource.getNoiseBiome`), not from any chunk's stored biomes.
    pub fn noise_biome(&self, quart_x: i32, quart_y: i32, quart_z: i32) -> u32 {
        if let BiomeSource::Fixed(biome) = self.biomes {
            return *biome;
        }
        self.router
            .and_then(|router| self.biomes.biome_at(router, quart_x, quart_y, quart_z))
            .unwrap_or_else(crate::plains_biome_id)
    }
}

/// A legacy random reseeded with `WorldgenRandom.setLargeFeatureSeed(seed, x, z)`.
pub fn large_feature_random(seed: i64, chunk: ChunkPos) -> Random {
    use plank_game::loot::random::RandomSource;
    let mut random = Random::legacy(seed);
    let x_scale = random.next_long();
    let z_scale = random.next_long();
    random.set_seed(
        i64::from(chunk.x).wrapping_mul(x_scale) ^ i64::from(chunk.z).wrapping_mul(z_scale) ^ seed,
    );
    random
}

/// A legacy random reseeded with `WorldgenRandom.setLargeFeatureWithSalt(seed, x, z, salt)`.
pub fn large_feature_random_with_salt(
    seed: i64,
    region_x: i32,
    region_z: i32,
    salt: i32,
) -> Random {
    Random::legacy(
        i64::from(region_x)
            .wrapping_mul(341_873_128_712)
            .wrapping_add(i64::from(region_z).wrapping_mul(132_897_987_541))
            .wrapping_add(seed)
            .wrapping_add(i64::from(salt)),
    )
}

/// `Util.shuffle(list, random)`.
pub fn shuffle<T>(list: &mut [T], random: &mut Random) {
    use plank_game::loot::random::RandomSource;
    for i in (2..=list.len()).rev() {
        let swap = usize::try_from(random.next_int_bounded(i32::try_from(i).unwrap_or(i32::MAX)))
            .unwrap_or(0);
        list.swap(i - 1, swap);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_feature_seed_matches_the_formula() {
        use plank_game::loot::random::RandomSource;
        plank_mojang::testing::install_templates().expect("official server jar");
        let seed: i64 = 1234;
        let mut expected = Random::legacy(seed);
        let x_scale = expected.next_long();
        let z_scale = expected.next_long();
        let mut expected =
            Random::legacy(3i64.wrapping_mul(x_scale) ^ (-2i64).wrapping_mul(z_scale) ^ seed);
        let mut actual = large_feature_random(seed, ChunkPos::new(3, -2));
        assert_eq!(actual.next_long(), expected.next_long());
    }
}
