//! The debug world (`minecraft:debug_all_block_states`): every block state of the game laid
//! out on a grid, as vanilla's debug generator does.
//!
//! The grid is one state per 2×2 columns at y=70, on odd positive world coordinates, with a
//! barrier floor at y=60 and plains biomes. The states are listed in protocol state order,
//! which is the order of the block registry and, inside a block, of its possible states.
//! Everything else is air. A grid cell whose block has a block entity (signs, banners, beds,
//! chests, ...) gets that block entity with its default fields, as vanilla's chunk promotion
//! creates it.

use plank_data::blocks;
use plank_data::dimension::DimensionType;
use plank_data::game_data;
use plank_data::game_version::GameVersion;
use plank_data::translation::BLOCK_STATES;
use plank_game::blocks::families::block_entity::new_for_block;
use plank_ports::ChunkGenerator;
use plank_types::{BlockPos, ChunkPos};
use plank_world::{Chunk, HeightmapKind, LocalPos};

use crate::plains_biome_id;

/// The Y of the block-state grid.
pub const GRID_Y: i32 = 70;
/// The Y of the barrier floor under the grid.
pub const BARRIER_Y: i32 = 60;
/// The fixed world spawn Y of a new debug world (`(0, 80, 0)`).
pub const SPAWN_Y: i32 = 80;

/// The generator of the debug world.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DebugGenerator {
    barrier: u16,
    /// Fill simple light into generated chunks (see the crate documentation).
    simple_light: bool,
}

impl Default for DebugGenerator {
    fn default() -> Self {
        Self::new()
    }
}

impl DebugGenerator {
    /// The debug generator.
    pub fn new() -> Self {
        Self {
            barrier: blocks::default_state("minecraft:barrier").unwrap_or_default(),
            simple_light: true,
        }
    }

    /// The same generator returning unlit chunks, for a server that lights them itself.
    #[must_use]
    pub fn unlit(mut self) -> Self {
        self.simple_light = false;
        self
    }

    /// The width of the grid in cells: the ceiling of the square root of the state count,
    /// taken in single precision as vanilla does.
    pub fn grid_width() -> i32 {
        grid_size().0
    }

    /// The height of the grid in cells.
    pub fn grid_height() -> i32 {
        grid_size().1
    }

    /// The number of block states the running version has: the canonical count in 26.4 mode,
    /// the 26.3 count in 26.3 mode (the grid holds only states its client knows).
    pub fn state_count() -> usize {
        match game_data::current() {
            GameVersion::V26_3 => BLOCK_STATES.from_26_3.len(),
            GameVersion::V26_4 => BLOCK_STATES.to_26_3.len(),
        }
    }

    /// The engine's block state at protocol index `index` of the running version: the
    /// canonical state in 26.4 mode, its canonical counterpart in 26.3 mode, so a 26.3 client
    /// (which sees the translated ids) gets its own state order.
    fn state_at_index(index: usize) -> Option<u16> {
        match game_data::current() {
            GameVersion::V26_3 => BLOCK_STATES
                .from_26_3
                .get(index)
                .copied()
                .flatten()
                .and_then(|id| u16::try_from(id).ok()),
            GameVersion::V26_4 => u16::try_from(index).ok(),
        }
    }

    /// The block state a debug level reads at `(x, y, z)`, whatever is stored: a barrier at
    /// [`BARRIER_Y`], [`DebugGenerator::state_at`] at [`GRID_Y`] and air elsewhere.
    pub fn block_at(x: i32, y: i32, z: i32) -> u16 {
        match y {
            BARRIER_Y => {
                static BARRIER: std::sync::OnceLock<u16> = std::sync::OnceLock::new();
                *BARRIER
                    .get_or_init(|| blocks::default_state("minecraft:barrier").unwrap_or_default())
            }
            GRID_Y => Self::state_at(x, z),
            _ => 0,
        }
    }

    /// The block state the debug world has at world column `(x, z)` on [`GRID_Y`]: the state
    /// at that cell's index, or air (0) outside the grid and on even or non-positive columns.
    pub fn state_at(x: i32, z: i32) -> u16 {
        let (width, height) = grid_size();
        if x > 0 && z > 0 && x % 2 != 0 && z % 2 != 0 {
            let (cell_x, cell_z) = (x / 2, z / 2);
            if cell_x <= width && cell_z <= height {
                let index = i64::from(cell_x) * i64::from(width) + i64::from(cell_z);
                if let Ok(index) = usize::try_from(index)
                    && index < Self::state_count()
                {
                    return Self::state_at_index(index).unwrap_or_default();
                }
            }
        }
        0
    }
}

/// `(width, height)`: `ceil(sqrt(n))` as an `f32`, then `ceil(n / width)` as an `f32` division.
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
fn grid_size() -> (i32, i32) {
    let count = DebugGenerator::state_count() as f32;
    let width = count.sqrt().ceil() as i32;
    let height = (count / width as f32).ceil() as i32;
    (width, height)
}

impl ChunkGenerator for DebugGenerator {
    fn generate(&self, pos: ChunkPos, dimension: &'static DimensionType) -> Chunk {
        let mut chunk = Chunk::empty(pos, dimension, plains_biome_id());
        // Vanilla's order (x outer, z inner, the barrier before the grid cell) fixes the order
        // of the sections' palettes.
        for x in 0..16usize {
            for z in 0..16usize {
                let world_x = pos.x * 16 + i32::try_from(x).unwrap_or(0);
                let world_z = pos.z * 16 + i32::try_from(z).unwrap_or(0);
                chunk.set_block(x, BARRIER_Y, z, self.barrier);
                let state = Self::state_at(world_x, world_z);
                if state != 0 {
                    chunk.set_block(x, GRID_Y, z, state);
                    // `WorldGenRegion.setBlock` leaves a placeholder that becomes the block's
                    // fresh block entity when the chunk is promoted (`newBlockEntity`, which
                    // makes none for a moving piston).
                    let at = BlockPos::new(world_x, GRID_Y, world_z);
                    let moving_piston = blocks::block_of_state(state)
                        .is_some_and(|block| block.name == "minecraft:moving_piston");
                    if let Some(entity) = plank_world::expected_block_entity(state)
                        .filter(|_| !moving_piston)
                        .and_then(|kind| new_for_block(kind, state, at))
                    {
                        chunk
                            .block_entities_mut()
                            .insert(LocalPos::from_block(at.x, at.y, at.z), entity);
                    }
                }
            }
        }
        chunk.prime_heightmaps(&HeightmapKind::FINAL);
        if self.simple_light {
            chunk.fill_simple_light(dimension.has_skylight);
        }
        crate::expand_biomes_if_26_4(&mut chunk);
        chunk
    }

    fn sea_level(&self) -> i32 {
        63
    }

    fn debug_blocks(&self) -> Option<plank_world::DebugBlocks> {
        Some(Self::block_at)
    }

    /// The world spawn of a new debug world is fixed at `(0, 80, 0)`.
    fn spawn_height(&self, _dimension: &'static DimensionType) -> i32 {
        SPAWN_Y
    }

    fn upscale_retrogen_biomes<'a>(
        &self,
        pos: ChunkPos,
        _dimension: &'static DimensionType,
        sections: std::ops::Range<i32>,
        stored_noise: &dyn Fn(i32, i32, i32) -> Option<u32>,
        finished: &dyn Fn(i32, i32) -> Option<&'a Chunk>,
    ) -> Option<Vec<Vec<u32>>> {
        Some(crate::biome_upscale::upscale_stored_biomes(
            0,
            pos,
            sections,
            stored_noise,
            finished,
            &|_, _, _| crate::plains_biome_id(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use plank_data::dimension::dimension_type;

    use super::*;

    #[test]
    fn the_grid_is_190_by_189() {
        // The 26.3 oracle's grid: 35 723 states laid out 190 by 189.
        game_data::with_version(GameVersion::V26_3, || {
            assert_eq!(DebugGenerator::state_count(), 35_723);
            assert_eq!(DebugGenerator::grid_width(), 190);
            assert_eq!(DebugGenerator::grid_height(), 189);
        });
    }

    #[test]
    fn the_canonical_grid_covers_every_state() {
        game_data::with_version(GameVersion::V26_4, || {
            let count = usize::try_from(blocks::STATE_COUNT).unwrap();
            assert_eq!(DebugGenerator::state_count(), count);
            let cells =
                i64::from(DebugGenerator::grid_width()) * i64::from(DebugGenerator::grid_height());
            let count = i64::try_from(count).unwrap();
            // Every state has a cell, and the grid is one row of slack at most.
            assert!(cells >= count);
            assert!(cells - count < i64::from(DebugGenerator::grid_width()));
            // The canonical order is the cell order.
            assert_eq!(DebugGenerator::state_at(1, 1), 0);
            assert_eq!(DebugGenerator::state_at(1, 3), 1);
        });
    }

    /// The canonical state with 26.3 id `old`, which is what the 26.3 grid stores.
    fn canonical(old: u32) -> u16 {
        plank_data::translation::BLOCK_STATES
            .from_26_3(old)
            .and_then(|id| u16::try_from(id).ok())
            .unwrap()
    }

    #[test]
    fn states_sit_on_odd_positive_columns_in_state_order() {
        // Cell (x / 2, z / 2) holds state x / 2 * width + z / 2, the 26.3 id.
        assert_eq!(DebugGenerator::state_at(1, 1), canonical(0));
        assert_eq!(DebugGenerator::state_at(1, 3), canonical(1));
        assert_eq!(DebugGenerator::state_at(1, 5), canonical(2));
        assert_eq!(DebugGenerator::state_at(3, 1), canonical(190));
        assert_eq!(DebugGenerator::state_at(3, 3), canonical(191));
        assert_eq!(DebugGenerator::state_at(5, 7), canonical(2 * 190 + 3));
        for (x, z) in [(0, 1), (2, 1), (1, 2), (-1, 1), (1, -1), (-3, -3), (4, 4)] {
            assert_eq!(DebugGenerator::state_at(x, z), 0, "({x}, {z})");
        }
    }

    #[test]
    fn the_grid_ends_at_the_last_state_or_the_edge() {
        plank_mojang::testing::install_templates().expect("official server jar");
        // The last state is 35722 = 188 * 190 + 2: cell (188, 2) is world (377, 5).
        assert_eq!(DebugGenerator::state_at(377, 5), canonical(35_722));
        // Cell (188, 3) would be state 35723, past the end.
        assert_eq!(DebugGenerator::state_at(377, 7), 0);
        // Cells past the width, or past the height, are empty.
        assert_eq!(DebugGenerator::state_at(2 * 191 + 1, 1), 0);
        assert_eq!(DebugGenerator::state_at(1, 2 * 190 + 1), 0);
    }

    #[test]
    fn grid_cells_with_a_block_entity_get_a_fresh_one() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let dimension = dimension_type("minecraft:overworld").unwrap();
        let generator = DebugGenerator::new().unlit();
        // Paper's chunk (2, 0) holds block entities at x 11 (world x 43).
        let chunk = generator.generate(ChunkPos::new(2, 0), dimension);
        let mut found = 0;
        for x in 0..16usize {
            for z in 0..16usize {
                let state = chunk.block(x, GRID_Y, z);
                let local = LocalPos {
                    y: GRID_Y,
                    z: u8::try_from(z).unwrap(),
                    x: u8::try_from(x).unwrap(),
                };
                let entity = chunk.block_entities().get(local);
                let moving_piston = blocks::block_of_state(state)
                    .is_some_and(|block| block.name == "minecraft:moving_piston");
                match plank_world::expected_block_entity(state).filter(|_| !moving_piston) {
                    Some(kind) => {
                        let entity = entity.unwrap();
                        assert_eq!(entity.kind, kind);
                        assert_eq!(entity.nbt.int("x"), Some(32 + i32::try_from(x).unwrap()));
                        found += 1;
                    }
                    None => assert!(entity.is_none()),
                }
            }
        }
        assert!(found > 0);
        assert!(
            chunk
                .block_entities()
                .get(LocalPos::from_block(43, GRID_Y, 1))
                .is_some()
        );
    }

    #[test]
    fn generated_chunks_hold_the_barrier_floor_and_the_grid() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let dimension = dimension_type("minecraft:overworld").unwrap();
        let barrier = blocks::default_state("minecraft:barrier").unwrap();
        let generator = DebugGenerator::new().unlit();
        let chunk = generator.generate(ChunkPos::new(0, 0), dimension);
        for z in 0..16usize {
            for x in 0..16usize {
                assert_eq!(chunk.block(x, BARRIER_Y, z), barrier);
                let (world_x, world_z) = (i32::try_from(x).unwrap(), i32::try_from(z).unwrap());
                let expected = DebugGenerator::state_at(world_x, world_z);
                assert_eq!(chunk.block(x, GRID_Y, z), expected, "({x}, {z})");
                assert_eq!(chunk.block(x, GRID_Y + 1, z), 0);
                assert_eq!(chunk.block(x, BARRIER_Y - 1, z), 0);
            }
        }
        // A negative chunk has the floor but no grid.
        let chunk = generator.generate(ChunkPos::new(-1, -1), dimension);
        assert_eq!(chunk.block(3, BARRIER_Y, 3), barrier);
        assert_eq!(chunk.block(3, GRID_Y, 3), 0);
        // A chunk inside the grid reads its cells in world coordinates.
        let chunk = generator.generate(ChunkPos::new(2, 1), dimension);
        assert_eq!(chunk.block(1, GRID_Y, 3), DebugGenerator::state_at(33, 19));
        assert_ne!(DebugGenerator::state_at(33, 19), 0);
    }

    #[test]
    fn the_first_states_follow_the_block_registry() {
        plank_mojang::testing::install_templates().expect("official server jar");
        assert_eq!(blocks::BLOCKS[0].name, "minecraft:air");
        assert_eq!(blocks::BLOCKS[1].name, "minecraft:stone");
        let stone = blocks::block_of_state(DebugGenerator::state_at(1, 3)).unwrap();
        assert_eq!(stone.name, "minecraft:stone");
    }

    #[test]
    fn a_debug_level_reads_barrier_grid_and_air() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let barrier = blocks::default_state("minecraft:barrier").unwrap();
        assert_eq!(DebugGenerator::block_at(-40, BARRIER_Y, 900), barrier);
        assert_eq!(
            DebugGenerator::block_at(5, GRID_Y, 7),
            DebugGenerator::state_at(5, 7)
        );
        assert_ne!(DebugGenerator::block_at(5, GRID_Y, 7), 0);
        assert_eq!(DebugGenerator::block_at(-5, GRID_Y, 7), 0);
        for y in [-64, 0, 59, 61, 69, 71, 300] {
            assert_eq!(DebugGenerator::block_at(5, y, 7), 0, "{y}");
        }
    }

    #[test]
    fn spawn_and_flags() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let dimension = dimension_type("minecraft:overworld").unwrap();
        let generator = DebugGenerator::new();
        assert_eq!(generator.spawn_height(dimension), 80);
        assert!(!generator.is_flat());
        assert!(generator.debug_blocks().is_some());
        assert!(generator.persistent());
    }
}
