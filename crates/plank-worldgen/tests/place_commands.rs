//! `/place structure|jigsaw|template` at the world-generation level: the generator places
//! real structures, jigsaw pieces and templates into a live [`PlaceLevel`] (a
//! [`MemoryWorld`] with empty chunk snapshots).

#![allow(missing_docs)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::too_many_lines)]

use plank_data::dimension::dimension_type;
use plank_game::loot::random::{LegacyRandom, RandomSource};
use plank_game::world::BlockWorld;
use plank_game::world::memory::MemoryWorld;
use plank_nbt::Compound;
use plank_ports::{ChunkGenerator, LevelRandomState, PlaceLevel, PlaceOutcome};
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
    flat_chunks: bool,
    missing: Vec<ChunkPos>,
    block_entity_nbt: std::collections::HashMap<BlockPos, Compound>,
}

impl TestPlace {
    fn new() -> Self {
        Self {
            world: MemoryWorld::new(),
            entities: Vec::new(),
            random: LegacyRandom::new(0),
            writes: 0,
            flat_chunks: false,
            missing: Vec::new(),
            block_entity_nbt: std::collections::HashMap::new(),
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
        if self.missing.contains(&pos) {
            return None;
        }
        let dimension = dimension_type("minecraft:overworld")?;
        if self.flat_chunks {
            use plank_ports::ChunkGenerator as _;
            let flat = plank_worldgen::FlatGenerator::classic();
            return Some(flat.generate(pos, dimension));
        }
        Some(Chunk::empty(pos, dimension, 0))
    }

    fn set_block(&mut self, pos: BlockPos, state: u16, _flags: u32) -> bool {
        self.world.put(pos, state);
        self.writes += 1;
        true
    }

    fn set_block_entity(&mut self, pos: BlockPos, nbt: Compound) {
        self.block_entity_nbt.insert(pos, nbt.clone());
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

    fn level_random_state(&mut self) -> LevelRandomState {
        LevelRandomState {
            state: self.random.state(),
            float_double: self.random.float_double(),
        }
    }

    fn set_level_random_state(&mut self, state: LevelRandomState) {
        let random = LegacyRandom::from_state(state.state);
        self.random = if state.float_double {
            random.with_float_double()
        } else {
            random
        };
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

/// A 48-block stone wall template file (`size` [48, 1, 1], one stone palette entry).
fn wall_template_nbt() -> Compound {
    use plank_nbt::Tag;
    let ints = |values: [i32; 3]| Tag::List(values.iter().map(|v| Tag::Int(*v)).collect());
    let blocks: Vec<Tag> = (0..48)
        .map(|x| {
            Tag::Compound(
                Compound::new()
                    .with("pos", ints([x, 0, 0]))
                    .with("state", 0),
            )
        })
        .collect();
    Compound::new()
        .with("size", ints([48, 1, 1]))
        .with(
            "palette",
            Tag::List(vec![Tag::Compound(
                Compound::new().with("id", "minecraft:stone"),
            )]),
        )
        .with("blocks", Tag::List(blocks))
        .with("entities", Tag::List(Vec::new()))
        .with("DataVersion", 5023)
}

/// A template spanning more than the origin chunk and its neighbours places every
/// block it covers: the official placement writes straight to the level, so a wall
/// from the east edge of chunk (0, 0) to chunk (3, 0) stands whole.
#[test]
fn a_large_template_places_past_the_origin_neighbours() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let mut level = TestPlace::new();
    let placed = plank_worldgen::place_structure_template(
        &mut level,
        &wall_template_nbt(),
        BlockPos::new(14, 64, 0),
        0,
        0,
        false,
        1.0,
        0,
        false,
    );
    assert_eq!(placed, PlaceOutcome::Placed);
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in [14, 31, 32, 47, 61] {
        assert_eq!(
            level.world.state(BlockPos::new(x, 64, 0)),
            stone,
            "the wall is cut off before x={x}"
        );
    }
}

/// A structure block's load has no loaded-chunk precheck (that check is the command's
/// only): a one-block template on the last block of a loaded chunk places even though
/// the next chunk is not loaded, while `/place template` of the same corner refuses.
#[test]
fn structure_block_loads_skip_the_loaded_chunk_precheck() {
    use plank_nbt::Tag;
    plank_mojang::testing::install_templates().expect("official server jar");
    let ints = |values: [i32; 3]| Tag::List(values.iter().map(|v| Tag::Int(*v)).collect());
    let one_block = Compound::new()
        .with("size", ints([1, 1, 1]))
        .with(
            "palette",
            Tag::List(vec![Tag::Compound(
                Compound::new().with("id", "minecraft:stone"),
            )]),
        )
        .with(
            "blocks",
            Tag::List(vec![Tag::Compound(
                Compound::new()
                    .with("pos", ints([0, 0, 0]))
                    .with("state", 0),
            )]),
        )
        .with("entities", Tag::List(Vec::new()))
        .with("DataVersion", 5023);
    let pos = BlockPos::new(15, 64, 0);

    let mut level = TestPlace::new();
    level.missing.push(ChunkPos::new(1, 0));
    let placed = plank_worldgen::place_structure_template(
        &mut level, &one_block, pos, 0, 0, false, 1.0, 0, false,
    );
    assert_eq!(placed, PlaceOutcome::Placed);
    assert_eq!(
        level.world.state(pos),
        plank_data::blocks::default_state("minecraft:stone").unwrap()
    );

    // The jar-template block load skips the check too.
    let generator = generator();
    let mut level = TestPlace::new();
    level.missing.push(ChunkPos::new(1, 0));
    let placed = generator.place_jar_template(
        "minecraft:igloo/bottom",
        pos,
        0,
        0,
        false,
        1.0,
        0,
        false,
        &mut level,
    );
    assert_eq!(placed, PlaceOutcome::Placed);
    assert!(level.writes > 0);

    // The command path keeps its precheck.
    let mut level = TestPlace::new();
    level.missing.push(ChunkPos::new(1, 0));
    let placed = generator.place_template(
        "minecraft:igloo/bottom",
        pos,
        0,
        0,
        1.0,
        0,
        false,
        &mut level,
    );
    assert_eq!(placed, PlaceOutcome::NotLoaded);
}

/// Integrity and placement draw from separate random streams seeded alike: the palette
/// choice and the rot draws advance the integrity stream only, so a retained chest's
/// loot seed is still the placement stream's first long.
#[test]
fn integrity_and_placement_randoms_are_separate_streams() {
    use plank_nbt::Tag;
    plank_mojang::testing::install_templates().expect("official server jar");
    let ints = |values: [i32; 3]| Tag::List(values.iter().map(|v| Tag::Int(*v)).collect());
    let state = |id: &str| Tag::Compound(Compound::new().with("id", id.to_owned()));
    let nbt = Compound::new()
        .with("size", ints([3, 1, 1]))
        .with(
            "palettes",
            Tag::List(vec![
                Tag::List(vec![
                    state("minecraft:stone"),
                    state("minecraft:stone"),
                    state("minecraft:chest"),
                ]),
                Tag::List(vec![
                    state("minecraft:dirt"),
                    state("minecraft:dirt"),
                    state("minecraft:chest"),
                ]),
            ]),
        )
        .with(
            "blocks",
            Tag::List(vec![
                Tag::Compound(
                    Compound::new()
                        .with("pos", ints([0, 0, 0]))
                        .with("state", 0),
                ),
                Tag::Compound(
                    Compound::new()
                        .with("pos", ints([1, 0, 0]))
                        .with("state", 1),
                ),
                Tag::Compound(
                    Compound::new()
                        .with("pos", ints([2, 0, 0]))
                        .with("state", 2)
                        .with(
                            "nbt",
                            Compound::new()
                                .with("id", "minecraft:chest")
                                .with("LootTable", "minecraft:chests/igloo_chest"),
                        ),
                ),
            ]),
        )
        .with("entities", Tag::List(Vec::new()))
        .with("DataVersion", 5023);

    let mut level = TestPlace::new();
    let placed = plank_worldgen::place_structure_template(
        &mut level,
        &nbt,
        BlockPos::new(0, 64, 0),
        0,
        0,
        false,
        0.5,
        7,
        false,
    );
    assert_eq!(placed, PlaceOutcome::Placed);
    let chest_pos = BlockPos::new(2, 64, 0);
    let chest_state = plank_data::blocks::default_state("minecraft:chest").unwrap();
    assert_eq!(
        level.world.state(chest_pos),
        chest_state,
        "the chest was retained by the integrity draw"
    );
    let mut expected = LegacyRandom::new(7);
    let expected_seed = expected.next_long();
    let seed = level
        .block_entity_nbt
        .get(&chest_pos)
        .and_then(|nbt| nbt.long("LootTableSeed"));
    assert_eq!(
        seed,
        Some(expected_seed),
        "the chest loot seed must be the placement stream's first long"
    );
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

/// A level random state as the application hands it over (the live stream, seeded).
fn random_state(seed: i64) -> LevelRandomState {
    LevelRandomState {
        state: LegacyRandom::new(seed).state(),
        float_double: false,
    }
}

/// The number of jigsaw blocks around `center` within `radius`.
fn jigsaw_count(level: &TestPlace, center: BlockPos, radius: i32) -> usize {
    let mut found = 0;
    for x in -radius..=radius {
        for y in -radius..=radius {
            for z in -radius..=radius {
                let pos = BlockPos::new(center.x + x, center.y + y, center.z + z);
                let state = level.world.state(pos);
                if plank_data::blocks::block_of_state(state)
                    .is_some_and(|b| b.name == "minecraft:jigsaw")
                {
                    found += 1;
                }
            }
        }
    }
    found
}

#[test]
fn jigsaw_block_generation_anchors_and_keeps() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let generator = generator();
    let pos = BlockPos::new(0, 64, 0);

    // The pool is missing: nothing is generated (Paper returns without placing).
    let mut level = TestPlace::new();
    let mut random = random_state(7);
    let outcome = generator.generate_jigsaw_block(
        "minecraft:no_such_pool",
        "minecraft:bottom",
        3,
        pos,
        false,
        &mut random,
        &mut level,
    );
    assert_eq!(outcome, PlaceOutcome::Failed);
    assert_eq!(level.writes, 0);

    // The anchor jigsaw is not in the centre element: nothing is generated.
    let mut level = TestPlace::new();
    let mut random = random_state(7);
    let outcome = generator.generate_jigsaw_block(
        "minecraft:village/plains/town_centers",
        "minecraft:no_such_jigsaw",
        3,
        pos,
        false,
        &mut random,
        &mut level,
    );
    assert_eq!(outcome, PlaceOutcome::Failed);
    assert_eq!(level.writes, 0);

    // Levels 0 and below place nothing (vanilla's stub adds its pieces only inside the
    // depth guard) but still succeed: the layout draws come from the positional random,
    // so the handed-over live stream is untouched.
    let mut level_a = TestPlace::new();
    let mut random_a = random_state(7);
    assert_eq!(
        generator.generate_jigsaw_block(
            "minecraft:village/plains/town_centers",
            "minecraft:bottom",
            0,
            pos,
            false,
            &mut random_a,
            &mut level_a,
        ),
        PlaceOutcome::Placed
    );
    let mut level_b = TestPlace::new();
    let mut random_b = random_state(7);
    assert_eq!(
        generator.generate_jigsaw_block(
            "minecraft:village/plains/town_centers",
            "minecraft:bottom",
            -3,
            pos,
            false,
            &mut random_b,
            &mut level_b,
        ),
        PlaceOutcome::Placed
    );
    assert_eq!(level_a.writes, 0);
    assert_eq!(level_b.writes, 0);
    assert_eq!(random_a, random_state(7));
    assert_eq!(random_b, random_state(7));

    // Keep-jigsaws off: every template jigsaw became its final state.
    let mut level = TestPlace::new();
    assert_eq!(
        generator.generate_jigsaw_block(
            "minecraft:village/plains/town_centers",
            "minecraft:bottom",
            3,
            pos,
            false,
            &mut random_state(7),
            &mut level,
        ),
        PlaceOutcome::Placed
    );
    assert_eq!(jigsaw_count(&level, pos, 24), 0);
    assert!(level.filled(pos, 24) > 100);

    // Keep-jigsaws on: the same stream places the same pieces with their jigsaw
    // blocks standing (the writes differ only where a replaced jigsaw's final state
    // is a structure void, which places nothing).
    let mut kept = TestPlace::new();
    let mut kept_random = random_state(7);
    assert_eq!(
        generator.generate_jigsaw_block(
            "minecraft:village/plains/town_centers",
            "minecraft:bottom",
            3,
            pos,
            true,
            &mut kept_random,
            &mut kept,
        ),
        PlaceOutcome::Placed
    );
    assert!(
        jigsaw_count(&kept, pos, 24) > 0,
        "kept jigsaws {}",
        jigsaw_count(&kept, pos, 24)
    );
    let mut dropped_random = random_state(7);
    let mut dropped = TestPlace::new();
    assert_eq!(
        generator.generate_jigsaw_block(
            "minecraft:village/plains/town_centers",
            "minecraft:bottom",
            3,
            pos,
            false,
            &mut dropped_random,
            &mut dropped,
        ),
        PlaceOutcome::Placed
    );
    assert_eq!(kept_random, dropped_random);
}

#[test]
fn generate_reaches_the_bottom_layer() {
    // A generated piece reaching the world bottom stands whole there (vanilla places
    // generateJigsaw pieces with an infinite box, not the generation writable area,
    // which starts a block above the bottom).
    plank_mojang::testing::install_templates().expect("official server jar");
    let pos = BlockPos::new(0, -60, -1);
    let count_bottom = |level: &TestPlace| {
        let mut found = 0;
        for x in -70..=70 {
            for z in -70..=70 {
                let state = level.world.state(BlockPos::new(x, -64, z));
                if plank_data::blocks::block_of_state(state)
                    .is_some_and(|b| b.name == "minecraft:cobblestone")
                {
                    found += 1;
                }
            }
        }
        found
    };
    let noise = plank_worldgen::FlatGenerator::from_settings(
        &plank_ports::FlatSettings::classic(),
        dimension_type("minecraft:overworld").expect("the overworld dimension"),
        1_234_567_890,
    )
    .expect("the flat generator")
    .0;
    let mut level = TestPlace::new();
    level.flat_chunks = true;
    assert_eq!(
        noise.generate_jigsaw_block(
            "minecraft:village/plains/town_centers",
            "minecraft:bottom",
            3,
            pos,
            false,
            &mut random_state(424_242),
            &mut level,
        ),
        PlaceOutcome::Placed
    );
    assert!(
        count_bottom(&level) > 0,
        "the generation dropped the bottom layer"
    );
}

#[test]
fn place_jigsaw_draws_from_the_live_stream() {
    // `/place jigsaw` is vanilla's `generateJigsaw` with keep-jigsaws off: its
    // placement draws come from the level random as it stands (no reseeded stream),
    // so from the same stream state it ends in the same state with the same blocks
    // as a jigsaw block's generate button.
    plank_mojang::testing::install_templates().expect("official server jar");
    let generator = generator();
    let pos = BlockPos::new(0, 64, 0);

    let mut via_command = TestPlace::new();
    via_command.random = LegacyRandom::new(424_242);
    assert_eq!(
        generator.place_jigsaw_at(
            "minecraft:village/plains/town_centers",
            "minecraft:bottom",
            3,
            pos,
            &mut via_command,
        ),
        PlaceOutcome::Placed
    );

    let mut via_block = TestPlace::new();
    let mut state = random_state(424_242);
    assert_eq!(
        generator.generate_jigsaw_block(
            "minecraft:village/plains/town_centers",
            "minecraft:bottom",
            3,
            pos,
            false,
            &mut state,
            &mut via_block,
        ),
        PlaceOutcome::Placed
    );

    assert_eq!(via_command.random.state(), state.state);
    assert!(!state.float_double);
    for x in -40..=40 {
        for y in 40..=90 {
            for z in -40..=40 {
                let at = BlockPos::new(x, y, z);
                assert_eq!(
                    via_command.world.state(at),
                    via_block.world.state(at),
                    "block differs at {at}"
                );
            }
        }
    }

    // A second command generation continues the same stream (no reseed): it ends
    // where the block path ends from the first run's state.
    let after_first = via_command.random.state();
    assert_ne!(after_first, random_state(424_242).state);
    assert_eq!(
        generator.place_jigsaw_at(
            "minecraft:village/plains/town_centers",
            "minecraft:bottom",
            3,
            pos,
            &mut via_command,
        ),
        PlaceOutcome::Placed
    );
    let mut via_block = TestPlace::new();
    let mut state2 = LevelRandomState {
        state: after_first,
        float_double: false,
    };
    assert_eq!(
        generator.generate_jigsaw_block(
            "minecraft:village/plains/town_centers",
            "minecraft:bottom",
            3,
            pos,
            false,
            &mut state2,
            &mut via_block,
        ),
        PlaceOutcome::Placed
    );
    assert_eq!(via_command.random.state(), state2.state);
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

/// `/place structure` places its pieces with the live level random as it stands (and
/// leaves it advanced by the placement draws), not with a separate stream seeded from
/// a single drawn long.
#[test]
fn place_structure_draws_from_the_live_stream() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let generator = generator();
    let initial = LegacyRandom::new(424_242).state();
    let mut one_draw = LegacyRandom::new(424_242);
    one_draw.next_long();
    let one_draw_state = one_draw.state();

    // Some mineshafts' placements draw nothing (a room alone); find one whose corridor
    // draws from the placement random, from the same starting live stream each time.
    let mut placed = None;
    for cz in -10..=10 {
        for cx in -10..=10 {
            let pos = BlockPos::new(cx * 16 + 8, 64, cz * 16 + 8);
            let mut level = TestPlace::new();
            level.random = LegacyRandom::new(424_242);
            let outcome =
                ChunkGenerator::place_structure(&generator, "minecraft:mineshaft", pos, &mut level);
            if outcome == PlaceOutcome::Placed
                && level.writes > 0
                && level.random.state() != one_draw_state
            {
                assert_ne!(
                    level.random.state(),
                    initial,
                    "the live random did not advance"
                );
                placed = Some(pos);
                break;
            }
        }
        if placed.is_some() {
            break;
        }
    }
    assert!(
        placed.is_some(),
        "no mineshaft placement drew from the live stream (every one left it after a \
         single draw or untouched)"
    );
}

/// `/place structure` allows any biome: a desert pyramid places on a plains flat
/// world, where natural generation would refuse it for its biome.
#[test]
fn place_structure_allows_any_biome() {
    plank_mojang::testing::install_templates().expect("official server jar");
    // The classic flat preset is a plains world.
    let flat = plank_worldgen::FlatGenerator::classic();
    let mut level = TestPlace::new();
    let outcome = ChunkGenerator::place_structure(
        &flat,
        "minecraft:desert_pyramid",
        BlockPos::new(8, -60, 8),
        &mut level,
    );
    assert_eq!(outcome, PlaceOutcome::Placed);
    assert!(level.writes > 0, "the pyramid placed nothing");
    let sandstone = plank_data::blocks::default_state("minecraft:sandstone").unwrap();
    let mut found = 0;
    for y in -62..-40 {
        for x in -5..25 {
            for z in -5..25 {
                if level.world.state(BlockPos::new(x, y, z)) == sandstone {
                    found += 1;
                }
            }
        }
    }
    assert!(found > 0, "no sandstone of the pyramid was placed");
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

    fn level_random_state(&mut self) -> LevelRandomState {
        self.inner.level_random_state()
    }

    fn set_level_random_state(&mut self, state: LevelRandomState) {
        self.inner.set_level_random_state(state);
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
