//! Heights structures read before any chunk exists (`getBaseHeight`, `getBaseColumn`,
//! `getFirstFreeHeight`, `getFirstOccupiedHeight`): the base noise column of one block
//! column, without surfaces, carvers or the beardifier, or a flat generator's layers. Starts
//! depend only on the seed, the biome source and the base terrain, so they can be computed
//! anywhere and in any order.

use plank_world::HeightmapKind;

use super::{BaseTerrain, StructureEnv};

/// `NoiseColumn`: the base states of one block column, bottom up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoiseColumn {
    /// The Y of the first state.
    pub min_y: i32,
    /// The states from `min_y` upwards.
    pub states: Vec<u16>,
}

impl NoiseColumn {
    /// `getBlock(y)`: the state at `y`, air outside the column.
    pub fn block(&self, y: i32) -> u16 {
        y.checked_sub(self.min_y)
            .and_then(|index| usize::try_from(index).ok())
            .and_then(|index| self.states.get(index).copied())
            .unwrap_or(0)
    }
}

impl StructureEnv<'_> {
    /// `getBaseHeight(x, z, type)`: one above the highest base-column block the heightmap
    /// `kind` counts, or the bottom of the level when none does.
    ///
    /// On a flat generator (`FlatLevelSource.getBaseHeight`) the walk starts at layer row
    /// `min(rows - 1, level max Y)` and the result counts rows from the bottom of the level.
    pub fn base_height(&self, x: i32, z: i32, kind: HeightmapKind) -> i32 {
        let heights = self.heights;
        match self.terrain {
            BaseTerrain::Noise(noise) => noise
                .walk_base_column(x, z, heights.min_y, heights.height, |_, state| {
                    kind.matches(state)
                })
                .map_or(self.level.min_y, |y| y + 1),
            BaseTerrain::Flat(rows) => {
                let max_y = self.level.min_y + self.level.height - 1;
                let top = i32::try_from(rows.len()).unwrap_or(i32::MAX) - 1;
                (0..=top.min(max_y))
                    .rev()
                    .find(|&row| {
                        usize::try_from(row)
                            .ok()
                            .and_then(|row| rows.get(row))
                            .is_some_and(|&state| state != 0 && kind.matches(state))
                    })
                    .map_or(self.level.min_y, |row| self.level.min_y + row + 1)
            }
        }
    }

    /// `getFirstFreeHeight(x, z, type)`: the base height.
    pub fn first_free_height(&self, x: i32, z: i32, kind: HeightmapKind) -> i32 {
        self.base_height(x, z, kind)
    }

    /// `getFirstOccupiedHeight(x, z, type)`: one below the base height.
    pub fn first_occupied_height(&self, x: i32, z: i32, kind: HeightmapKind) -> i32 {
        self.base_height(x, z, kind) - 1
    }

    /// `getBaseColumn(x, z)`: every base state of the column.
    ///
    /// On a flat generator: the layer rows from the bottom of the level, at most the level's
    /// height of them.
    pub fn base_column(&self, x: i32, z: i32) -> NoiseColumn {
        let heights = self.heights;
        let noise = match self.terrain {
            BaseTerrain::Noise(noise) => noise,
            BaseTerrain::Flat(rows) => {
                let count = usize::try_from(self.level.height).unwrap_or(0);
                return NoiseColumn {
                    min_y: self.level.min_y,
                    states: rows.iter().copied().take(count).collect(),
                };
            }
        };
        let mut states = Vec::with_capacity(usize::try_from(heights.height).unwrap_or(0));
        let mut min_y = heights.min_y + heights.height;
        noise.walk_base_column(x, z, heights.min_y, heights.height, |y, state| {
            states.push(state);
            min_y = y;
            false
        });
        states.reverse();
        NoiseColumn { min_y, states }
    }

    /// `getMeanFirstOccupiedHeight`: the mean first occupied `WORLD_SURFACE_WG` height of the
    /// four corners `(min_x, min_z)` to `(min_x + size_x, min_z + size_z)` (integer division).
    pub fn mean_first_occupied_height(
        &self,
        min_x: i32,
        size_x: i32,
        min_z: i32,
        size_z: i32,
    ) -> i32 {
        self.corner_heights(min_x, size_x, min_z, size_z)
            .iter()
            .sum::<i32>()
            / 4
    }

    /// `getLowestY(minX, minZ, sizeX, sizeZ)`: the lowest of the four corner heights.
    pub fn lowest_y(&self, min_x: i32, min_z: i32, size_x: i32, size_z: i32) -> i32 {
        self.corner_heights(min_x, size_x, min_z, size_z)
            .into_iter()
            .min()
            .unwrap_or(self.level.min_y)
    }

    /// The first occupied `WORLD_SURFACE_WG` heights of the corners, in vanilla's order.
    fn corner_heights(&self, min_x: i32, size_x: i32, min_z: i32, size_z: i32) -> [i32; 4] {
        let kind = HeightmapKind::WorldSurfaceWg;
        [
            self.first_occupied_height(min_x, min_z, kind),
            self.first_occupied_height(min_x, min_z + size_z, kind),
            self.first_occupied_height(min_x + size_x, min_z, kind),
            self.first_occupied_height(min_x + size_x, min_z + size_z, kind),
        ]
    }
}

#[cfg(test)]
mod tests {
    use plank_ports::ChunkGenerator;
    use plank_types::ChunkPos;
    use plank_world::HeightmapKind;

    use crate::density::NoiseGenerator;
    use crate::pipeline::OverworldGenerator;

    #[test]
    fn base_heights_match_the_noise_chunk() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let generator = OverworldGenerator::new(1234).unwrap();
        let env = generator.structure_env();
        let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
        let noise = NoiseGenerator::new(1234, "minecraft:overworld").unwrap();
        let chunk = noise.generate(ChunkPos::new(3, -2), dimension);
        for (x, z) in [(0, 0), (7, 9), (15, 15)] {
            let expected = chunk.min_y()
                + i32::try_from(
                    chunk
                        .primed_heightmap(HeightmapKind::WorldSurface)
                        .get(usize::try_from(x + z * 16).unwrap()),
                )
                .unwrap();
            let (bx, bz) = (48 + x, -32 + z);
            assert_eq!(
                env.base_height(bx, bz, HeightmapKind::WorldSurfaceWg),
                expected
            );
            let column = env.base_column(bx, bz);
            assert_eq!(column.min_y, env.heights.min_y);
            assert_eq!(
                column.block(expected - 1),
                chunk.block(
                    usize::try_from(x).unwrap(),
                    expected - 1,
                    usize::try_from(z).unwrap(),
                )
            );
        }
    }
}
