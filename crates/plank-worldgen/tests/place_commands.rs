//! `/place structure|jigsaw|template` at the world-generation level: the generator places
//! real structures, jigsaw pieces and templates into a live [`PlaceLevel`] (a
//! [`MemoryWorld`] with empty chunk snapshots).

#![allow(missing_docs)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use plank_data::dimension::dimension_type;
use plank_game::loot::random::{LegacyRandom, RandomSource};
use plank_game::world::BlockWorld;
use plank_game::world::memory::MemoryWorld;
use plank_nbt::Compound;
use plank_ports::{ChunkGenerator, PlaceLevel, PlaceOutcome};
use plank_types::{BlockPos, ChunkPos};
use plank_world::Chunk;
use plank_worldgen::pipeline::{GeneratorSpec, NoiseChunkGenerator};

/// A live level over an in-memory world; chunks are empty (placement writes are recorded by
/// the world, which is all the tests read back).
struct TestPlace {
    world: MemoryWorld,
    entities: Vec<Compound>,
    random: LegacyRandom,
    writes: usize,
}

impl TestPlace {
    fn new() -> Self {
        Self {
            world: MemoryWorld::new(),
            entities: Vec::new(),
            random: LegacyRandom::new(0),
            writes: 0,
        }
    }

    /// The number of non-air blocks around `center` within `radius`.
    fn filled(&self, center: BlockPos, radius: i32) -> usize {
        let air = plank_data::blocks::default_state("minecraft:air").unwrap();
        let mut found = 0;
        for x in -radius..=radius {
            for y in -radius..=radius {
                for z in -radius..=radius {
                    let pos = BlockPos::new(center.x + x, center.y + y, center.z + z);
                    if self.world.state(pos) != air {
                        found += 1;
                    }
                }
            }
        }
        found
    }
}

impl PlaceLevel for TestPlace {
    fn chunk(&mut self, pos: ChunkPos) -> Option<Chunk> {
        let dimension = dimension_type("minecraft:overworld")?;
        Some(Chunk::empty(pos, dimension, 0))
    }

    fn set_block(&mut self, pos: BlockPos, state: u16, _flags: u32) -> bool {
        self.world.put(pos, state);
        self.writes += 1;
        true
    }

    fn set_block_entity(&mut self, pos: BlockPos, nbt: Compound) {
        if let Some(entity) = self.world.block_entity_mut(pos) {
            entity.nbt = nbt;
        }
    }

    fn add_entity(&mut self, nbt: Compound) {
        self.entities.push(nbt);
    }

    fn schedule_block_tick(&mut self, _pos: BlockPos, _block: u32, _delay: i32) {}

    fn schedule_fluid_tick(&mut self, _pos: BlockPos, _fluid: u32, _delay: i32) {}

    fn min_y(&self) -> i32 {
        self.world.min_y()
    }

    fn height(&self) -> i32 {
        self.world.height()
    }

    fn sea_level(&self) -> i32 {
        self.world.context_ref().environment.sea_level
    }

    fn biome_zoom_seed(&self) -> i64 {
        0
    }

    fn seed(&self) -> i64 {
        0
    }

    fn next_random(&mut self) -> i64 {
        self.random.next_long()
    }
}

fn generator() -> NoiseChunkGenerator {
    NoiseChunkGenerator::new(1_234_567, GeneratorSpec::overworld().unwrap()).unwrap()
}

#[test]
fn places_a_template_with_rotation_and_integrity() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let generator = generator();
    let mut level = TestPlace::new();
    let placed = generator.place_template(
        "minecraft:igloo/bottom",
        BlockPos::new(0, 64, 0),
        0,
        0,
        1.0,
        0,
        false,
        &mut level,
    );
    assert_eq!(placed, PlaceOutcome::Placed);
    assert!(level.writes > 100, "{} writes", level.writes);
    assert!(level.filled(BlockPos::new(0, 64, 0), 12) > 100);
}

#[test]
fn places_a_jigsaw_structure() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let generator = generator();
    let mut level = TestPlace::new();
    let placed = generator.place_jigsaw_at(
        "minecraft:village/plains/town_centers",
        "minecraft:bottom",
        1,
        BlockPos::new(0, 64, 0),
        &mut level,
    );
    assert_eq!(placed, PlaceOutcome::Placed);
    assert!(level.writes > 100, "{} writes", level.writes);
}

#[test]
fn places_a_structure_found_by_locate() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let generator = generator();
    let id = plank_types::Identifier::minecraft("mineshaft").unwrap();
    let Some((pos, _)) = generator.locate_structure(
        std::slice::from_ref(&id),
        BlockPos::new(0, 64, 0),
        8,
        &|_| true,
    ) else {
        // No mineshaft within eight chunks of the origin for this seed: nothing to place.
        return;
    };
    let mut level = TestPlace::new();
    assert_eq!(
        ChunkGenerator::place_structure(&generator, id.as_str(), pos, &mut level),
        PlaceOutcome::Placed
    );
    assert!(level.writes > 0);
}

/// A level filled with water of `level` (0 is a source) around the origin.
struct Flooded {
    inner: TestPlace,
    water: u16,
}

impl PlaceLevel for Flooded {
    fn chunk(&mut self, pos: ChunkPos) -> Option<Chunk> {
        let mut chunk = self.inner.chunk(pos)?;
        for y in 40..90 {
            for z in 0..16 {
                for x in 0..16 {
                    chunk.set_block(x, y, z, self.water);
                }
            }
        }
        Some(chunk)
    }

    fn set_block(&mut self, pos: BlockPos, state: u16, flags: u32) -> bool {
        self.inner.set_block(pos, state, flags)
    }

    fn set_block_entity(&mut self, pos: BlockPos, nbt: Compound) {
        self.inner.set_block_entity(pos, nbt);
    }

    fn add_entity(&mut self, nbt: Compound) {
        self.inner.add_entity(nbt);
    }

    fn schedule_block_tick(&mut self, _pos: BlockPos, _block: u32, _delay: i32) {}

    fn schedule_fluid_tick(&mut self, _pos: BlockPos, _fluid: u32, _delay: i32) {}

    fn min_y(&self) -> i32 {
        self.inner.min_y()
    }

    fn height(&self) -> i32 {
        self.inner.height()
    }

    fn sea_level(&self) -> i32 {
        self.inner.sea_level()
    }

    fn biome_zoom_seed(&self) -> i64 {
        0
    }

    fn seed(&self) -> i64 {
        0
    }

    fn next_random(&mut self) -> i64 {
        self.inner.next_random()
    }
}

/// How many waterlogged blocks a village house placed into water of `level` has.
fn waterlogged_in(level: &str) -> usize {
    let water = plank_data::blocks::block("minecraft:water")
        .unwrap()
        .state_with(&[("level", level)])
        .unwrap();
    let mut flooded = Flooded {
        inner: TestPlace::new(),
        water,
    };
    let placed = generator().place_template(
        "minecraft:village/plains/houses/plains_small_house_1",
        BlockPos::new(0, 60, 0),
        0,
        0,
        1.0,
        0,
        false,
        &mut flooded,
    );
    assert_eq!(placed, PlaceOutcome::Placed);
    let mut count = 0;
    for x in -2..16 {
        for y in 58..80 {
            for z in -2..16 {
                let state = flooded.inner.world.state(BlockPos::new(x, y, z));
                count += usize::from(
                    plank_game::blocks::families::state::get(state, "waterlogged") == Some("true"),
                );
            }
        }
    }
    count
}

/// `SimpleWaterloggedBlock.placeLiquid` takes a water source only, in both versions.
fn templates_stay_dry_in_flowing_water(version: plank_data::GameVersion) {
    plank_mojang::testing::install_templates().expect("official server jar");
    plank_data::game_data::with_version(version, || {
        assert!(waterlogged_in("0") > 0, "{version}: sources waterlog");
        assert_eq!(waterlogged_in("1"), 0, "{version}: flowing water does not");
    });
}

#[test]
fn templates_stay_dry_in_flowing_water_in_26_3() {
    templates_stay_dry_in_flowing_water(plank_data::GameVersion::V26_3);
}

#[test]
fn templates_stay_dry_in_flowing_water_in_26_4() {
    templates_stay_dry_in_flowing_water(plank_data::GameVersion::V26_4);
}
