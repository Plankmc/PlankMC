//! Biome lookup (M9b design D7): the noise biome of a quart cell (the section's biome
//! container) and the block biome by vanilla's fuzzy zoom (`BiomeManager.getBiome`) with the
//! hashed seed ([`crate::world::Environment::biome_zoom_seed`]).
//!
//! W0 stub: [`biome_at`] answers the noise biome of the cell that holds `pos`, without the
//! zoom; package TS ports the zoom.

use plank_types::{BlockPos, ChunkPos};
use plank_world::ContainerKind;

use crate::world::BlockWorld;

/// The noise biome (`minecraft:worldgen/biome` id) of the quart cell at quart coordinates
/// (`x >> 2`, `y >> 2`, `z >> 2` of a block), clamped to the chunk's sections like vanilla's
/// `getNoiseBiome`; 0 in a chunk that is not loaded.
pub fn noise_biome(world: &dyn BlockWorld, quart_x: i32, quart_y: i32, quart_z: i32) -> u32 {
    let Some(chunk) = world.chunk_at(ChunkPos::new(quart_x >> 2, quart_z >> 2)) else {
        return 0;
    };
    let sections = chunk.sections();
    let Some(last) = sections.len().checked_sub(1) else {
        return 0;
    };
    let min_quart = chunk.min_section_y() << 2;
    let quart_y = quart_y.clamp(
        min_quart,
        min_quart + 4 * i32::try_from(last).unwrap_or(0) + 3,
    );
    let offset = usize::try_from(quart_y - min_quart).unwrap_or(0);
    // Each part is masked to 0..=3.
    #[allow(clippy::cast_sign_loss)]
    let (x, z) = ((quart_x & 3) as usize, (quart_z & 3) as usize);
    sections[(offset >> 2).min(last)]
        .biomes()
        .get(ContainerKind::Biomes.index(x, offset & 3, z))
}

/// `BiomeManager.getBiome(pos)`: the biome at a block position. W0 stub: the noise biome of
/// the cell that holds `pos` (no fuzzy zoom).
pub fn biome_at(world: &dyn BlockWorld, pos: BlockPos) -> u32 {
    noise_biome(world, pos.x >> 2, pos.y >> 2, pos.z >> 2)
}
