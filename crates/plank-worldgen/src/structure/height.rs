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
    /// The entry kind of each state, in the same order (the 26.4 column's three kinds).
    pub kinds: Vec<crate::density::BaseColumnKind>,
}

impl NoiseColumn {
    /// `getBlock(y)`: the state at `y`, air outside the column.
    pub fn block(&self, y: i32) -> u16 {
        y.checked_sub(self.min_y)
            .and_then(|index| usize::try_from(index).ok())
            .and_then(|index| self.states.get(index).copied())
            .unwrap_or(0)
    }

    /// The entry kind at `y`; air outside the column, like `getBlock` there.
    pub fn kind(&self, y: i32) -> crate::density::BaseColumnKind {
        y.checked_sub(self.min_y)
            .and_then(|index| usize::try_from(index).ok())
            .and_then(|index| self.kinds.get(index).copied())
            .unwrap_or(crate::density::BaseColumnKind::Air)
    }

    /// 26.4 `isSolid(y)`: the entry is a solid density entry, whatever block the material
    /// rule will make of it. A fluid entry is not solid.
    pub fn is_solid(&self, y: i32) -> bool {
        self.kind(y) == crate::density::BaseColumnKind::Solid
    }

    /// 26.4 `isEmpty(y)`: the entry is air. A fluid entry is not empty.
    pub fn is_empty(&self, y: i32) -> bool {
        self.kind(y) == crate::density::BaseColumnKind::Air
    }
}

/// The 26.4 entry kind of one flat layer: air for air, fluid for a liquid block layer
/// (water or lava), solid for every other non-air layer.
fn flat_entry_kind(state: u16) -> crate::density::BaseColumnKind {
    use crate::density::BaseColumnKind;
    if state == 0 || plank_data::blocks::is_air(state) {
        BaseColumnKind::Air
    } else if plank_data::physics::block_of_state(state)
        .is_some_and(|block| block.class == "LiquidBlock")
    {
        BaseColumnKind::Fluid
    } else {
        BaseColumnKind::Solid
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
            BaseTerrain::Noise(noise) => {
                // 26.4 `getFirstFreeHeight` reads the column kinds: the top non-air entry for
                // the surface kinds, the top solid entry for every other kind (a fluid entry
                // is neither). 26.3 tests the heightmap's predicate on the concrete state,
                // which counts fluids for the motion-blocking kinds.
                let version_26_4 =
                    plank_data::game_data::current() == plank_data::GameVersion::V26_4;
                noise
                    .walk_base_column(x, z, heights.min_y, heights.height, |_, state, entry| {
                        if version_26_4 {
                            use crate::density::BaseColumnKind;
                            match kind {
                                HeightmapKind::WorldSurfaceWg | HeightmapKind::WorldSurface => {
                                    entry != BaseColumnKind::Air
                                }
                                _ => entry == BaseColumnKind::Solid,
                            }
                        } else {
                            kind.matches(state)
                        }
                    })
                    .map_or(self.level.min_y, |y| y + 1)
            }
            BaseTerrain::Flat { rows, layers } => {
                // 26.4 `getFirstFreeHeight` reads the flat column's kinds over every layer
                // (a liquid layer is a fluid entry, neither solid nor empty); 26.3 walks
                // the stored rows with the heightmap predicate, as it always has.
                let version_26_4 =
                    plank_data::game_data::current() == plank_data::GameVersion::V26_4;
                let (source, top) = if version_26_4 {
                    // The 26.4 column holds every configured layer, unclipped by the level
                    // height (`FlatLevelSource.getBaseColumn`), so the search is not bounded
                    // by the level's maximum Y either.
                    (layers, i32::try_from(layers.len()).unwrap_or(i32::MAX) - 1)
                } else {
                    // 26.3 `FlatLevelSource.getBaseHeight` clips the zero-based layer index
                    // to the level's maximum Y, an absolute Y: with a negative minimum Y
                    // that cuts layers that are inside the level.
                    let max_y = self.level.min_y + self.level.height - 1;
                    (
                        rows,
                        (i32::try_from(rows.len()).unwrap_or(i32::MAX) - 1).min(max_y),
                    )
                };
                (0..=top)
                    .rev()
                    .find(|&row| {
                        usize::try_from(row)
                            .ok()
                            .and_then(|row| source.get(row))
                            .is_some_and(|&state| {
                                if version_26_4 {
                                    let entry = flat_entry_kind(state);
                                    match kind {
                                        HeightmapKind::WorldSurfaceWg
                                        | HeightmapKind::WorldSurface => {
                                            entry != crate::density::BaseColumnKind::Air
                                        }
                                        _ => entry == crate::density::BaseColumnKind::Solid,
                                    }
                                } else {
                                    state != 0 && kind.matches(state)
                                }
                            })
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
            BaseTerrain::Flat { rows, layers } => {
                let count = usize::try_from(self.level.height).unwrap_or(0);
                // 26.4 `getBaseColumn` walks every layer: a liquid layer is a fluid entry,
                // every other non-air layer is solid. 26.3 keeps the stored rows (only the
                // motion-blocking layers, the rest air fill), so a stored row is a solid
                // entry and a missing one is air, as the flat heights have always read.
                let version_26_4 =
                    plank_data::game_data::current() == plank_data::GameVersion::V26_4;
                let source = if version_26_4 { layers } else { rows };
                let kinds = source
                    .iter()
                    .take(count)
                    .map(|&state| {
                        if version_26_4 {
                            flat_entry_kind(state)
                        } else if state == 0 {
                            crate::density::BaseColumnKind::Air
                        } else {
                            crate::density::BaseColumnKind::Solid
                        }
                    })
                    .collect();
                return NoiseColumn {
                    min_y: self.level.min_y,
                    states: source.iter().copied().take(count).collect(),
                    kinds,
                };
            }
        };
        let mut states = Vec::with_capacity(usize::try_from(heights.height).unwrap_or(0));
        let mut kinds = Vec::with_capacity(usize::try_from(heights.height).unwrap_or(0));
        let mut min_y = heights.min_y + heights.height;
        noise.walk_base_column(x, z, heights.min_y, heights.height, |y, state, kind| {
            states.push(state);
            kinds.push(kind);
            min_y = y;
            false
        });
        states.reverse();
        kinds.reverse();
        NoiseColumn {
            min_y,
            states,
            kinds,
        }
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

    /// A flat world's liquid layers are fluid entries in 26.4 (`FlatLevelSource` marks a
    /// `LiquidBlock` layer fluid and every other non-air layer solid) and the first free
    /// height reads the column kinds; 26.3 keeps the heightmap predicate over the stored
    /// motion-blocking rows. Layers bottom up: bedrock, two stone, one short grass (a
    /// fill layer, not a stored row), two water, one lava.
    #[test]
    fn flat_liquid_layers_are_fluid_entries_in_26_4() {
        use plank_data::game_data;
        use plank_ports::{FlatLayerSpec, FlatSettings};

        use crate::density::BaseColumnKind;
        use crate::structure::NoiseColumn;

        plank_mojang::testing::install_templates().expect("official server jar");
        let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
        let settings = FlatSettings {
            layers: [
                ("minecraft:bedrock", 1),
                ("minecraft:stone", 2),
                ("minecraft:short_grass", 1),
                ("minecraft:water", 2),
                ("minecraft:lava", 1),
            ]
            .iter()
            .map(|(block, height)| FlatLayerSpec::new(*block, *height))
            .collect(),
            biome: "minecraft:plains".to_owned(),
            features: false,
            lakes: false,
            structure_overrides: None,
            generate_structures: true,
        };
        let (generator, _) = crate::FlatGenerator::from_settings(&settings, dimension, 7).unwrap();
        let world = generator.world().expect("decorated flat world");
        let env = world.structure_env();
        let min_y = env.level.min_y;
        let at = |row: i32| min_y + row;

        // 26.3: the stored rows and the heightmap predicates over them.
        game_data::with_version(plank_data::GameVersion::V26_3, || {
            let column: NoiseColumn = env.base_column(0, 0);
            assert_eq!(column.kind(at(4)), BaseColumnKind::Solid, "water row, 26.3");
            assert_eq!(
                column.block(at(3)),
                0,
                "short grass row is a fill row, 26.3"
            );
            assert_eq!(
                env.base_height(0, 0, HeightmapKind::MotionBlocking),
                at(7),
                "motion blocking counts the lava row, 26.3"
            );
            assert_eq!(
                env.base_height(0, 0, HeightmapKind::OceanFloorWg),
                at(3),
                "ocean floor stops at the stone, 26.3"
            );
        });

        // 26.4: fluid entries for the liquid layers, solid for the rest, read by kind.
        game_data::with_version(plank_data::GameVersion::V26_4, || {
            let column: NoiseColumn = env.base_column(0, 0);
            assert_eq!(column.kind(at(4)), BaseColumnKind::Fluid, "water row, 26.4");
            assert_eq!(column.kind(at(6)), BaseColumnKind::Fluid, "lava row, 26.4");
            assert_eq!(
                column.kind(at(3)),
                BaseColumnKind::Solid,
                "short grass row, 26.4"
            );
            assert_ne!(column.block(at(3)), 0, "short grass layer state, 26.4");
            assert_eq!(
                env.base_height(0, 0, HeightmapKind::MotionBlocking),
                at(4),
                "motion blocking stops at the top solid entry, 26.4"
            );
            assert_eq!(
                env.base_height(0, 0, HeightmapKind::WorldSurfaceWg),
                at(7),
                "the surface kinds count the top non-air entry, 26.4"
            );
            assert_eq!(
                env.base_height(0, 0, HeightmapKind::OceanFloorWg),
                at(4),
                "ocean floor counts the short grass as solid, 26.4"
            );
        });
    }

    /// A flat world taller than the level's maximum Y. 26.4 builds the whole column from
    /// every configured layer (`FlatLevelSource.getBaseColumn`) and searches it
    /// (`ChunkGenerator.getFirstFreeHeight`), so the first free height is above the level
    /// top; 26.3 clips the zero-based layer index to the level's maximum Y
    /// (`FlatLevelSource.getBaseHeight`), an official quirk that keeps the old height.
    #[test]
    fn a_tall_flat_world_searches_every_layer_in_26_4() {
        use plank_data::game_data;
        use plank_ports::{FlatLayerSpec, FlatSettings};

        plank_mojang::testing::install_templates().expect("official server jar");
        let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
        let settings = FlatSettings {
            layers: [("minecraft:stone", 330)]
                .iter()
                .map(|(block, height)| FlatLayerSpec::new(*block, *height))
                .collect(),
            biome: "minecraft:plains".to_owned(),
            features: false,
            lakes: false,
            structure_overrides: None,
            generate_structures: true,
        };
        let (generator, _) = crate::FlatGenerator::from_settings(&settings, dimension, 7).unwrap();
        let world = generator.world().expect("decorated flat world");
        let env = world.structure_env();
        assert_eq!(env.level.min_y, -64);
        assert_eq!(env.level.height, 384);

        // 330 stone layers from Y -64 end at Y 265; the level stops at Y 319.
        game_data::with_version(plank_data::GameVersion::V26_3, || {
            assert_eq!(
                env.base_height(0, 0, HeightmapKind::WorldSurfaceWg),
                256,
                "26.3 clips the layer index to the level's maximum Y"
            );
        });
        game_data::with_version(plank_data::GameVersion::V26_4, || {
            assert_eq!(
                env.base_height(0, 0, HeightmapKind::WorldSurfaceWg),
                266,
                "26.4 searches every configured layer"
            );
            assert_eq!(
                env.base_height(0, 0, HeightmapKind::MotionBlocking),
                266,
                "every stone layer is solid"
            );
        });
    }

    /// The 26.4 column kinds against the 26.3 state predicates: in a warm-ocean column the
    /// top entry is fluid water over solid stone, so the motion-blocking first free height
    /// counts the water in 26.3 (its predicate includes fluids) and stops at the stone in
    /// 26.4 (its top solid entry). A fluid entry is neither solid nor empty.
    #[test]
    fn motion_blocking_height_stops_at_the_solid_entry_in_26_4() {
        use crate::density::BaseColumnKind;
        use crate::pipeline::NoiseChunkGenerator;

        plank_mojang::testing::install_templates().expect("official server jar");
        let seed = 1_234_567_890;
        // Chunk (62, -16) is warm ocean in the official 26.4 whole-chunk goldens.
        let (bx, bz, fluid_top, solid_top) =
            plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
                let generator = NoiseChunkGenerator::new(
                    seed,
                    crate::pipeline::GeneratorSpec::overworld().unwrap(),
                )
                .unwrap();
                let env = generator.structure_env();
                for bx in 62 * 16..62 * 16 + 16 {
                    for bz in -16 * 16..-16 * 16 + 16 {
                        let column = env.base_column(bx, bz);
                        let fluid = (column.min_y..column.min_y + 384)
                            .rev()
                            .find(|&y| column.kind(y) == BaseColumnKind::Fluid);
                        let solid = (column.min_y..column.min_y + 384)
                            .rev()
                            .find(|&y| column.is_solid(y));
                        if let (Some(fluid), Some(solid)) = (fluid, solid)
                            && solid < fluid
                            && (solid + 1..=fluid).all(|y| column.kind(y) == BaseColumnKind::Fluid)
                        {
                            assert!(!column.is_empty(fluid) && !column.is_solid(fluid));
                            assert!(column.is_solid(solid));
                            return (bx, bz, fluid, solid);
                        }
                    }
                }
                panic!("no fluid-topped column in the warm ocean chunk");
            });
        for (version, expected) in [
            (plank_data::GameVersion::V26_3, fluid_top + 1),
            (plank_data::GameVersion::V26_4, solid_top + 1),
        ] {
            plank_data::game_data::with_version(version, || {
                let generator = NoiseChunkGenerator::new(
                    seed,
                    crate::pipeline::GeneratorSpec::overworld().unwrap(),
                )
                .unwrap();
                let env = generator.structure_env();
                assert_eq!(
                    env.base_height(bx, bz, HeightmapKind::MotionBlocking),
                    expected
                );
                // The surface kinds count the fluid in both versions.
                assert_eq!(
                    env.base_height(bx, bz, HeightmapKind::WorldSurfaceWg),
                    fluid_top + 1
                );
            });
        }
    }
}
