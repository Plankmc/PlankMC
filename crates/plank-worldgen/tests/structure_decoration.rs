//! Structure placement during decoration (M12 layer 7, the decoration hook).
//!
//! A stub generator stands in for `minecraft:village_plains`: its start holds a ground piece
//! (which only reshapes the terrain through the beardifier) and a 40×40 slab of gold high in
//! the air whose post-processing records the decoration random it receives. The tests check
//! the vanilla seed and index of each structure, the writable-area clipping, the
//! `References` reach (the start box grows by 12 for terrain-adapting structures), the
//! `structures` compound and the beardifier of the terrain chunks, and that preparing on
//! several threads gives the single-thread chunks.

#![allow(missing_docs)]
#![allow(clippy::unwrap_used)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use plank_data::dimension::dimension_type;
use plank_game::loot::random::RandomSource;
use plank_nbt::{Compound, Tag};
use plank_ports::ChunkGenerator;
use plank_types::{BlockPos, ChunkPos};
use plank_worldgen::pipeline::{OverworldGenerator, chunk_block_hash};
use plank_worldgen::random::Random;
use plank_worldgen::structure::{
    BoundingBox, GenerationContext, GenerationStep, GenerationStub, Piece, PieceHeader,
    PostProcessContext, StructureGenerator,
};

const SEED: i64 = 20_261_127;
const STRUCTURE: &str = "minecraft:village_plains";
const SET: &str = "minecraft:villages";
const SLAB_Y: i32 = 250;

type Seen = Arc<Mutex<HashMap<ChunkPos, Vec<i64>>>>;

/// A piece that reshapes the terrain only (the beardifier reads its box).
#[derive(Debug)]
struct GroundPiece(PieceHeader);

impl Piece for GroundPiece {
    fn header(&self) -> &PieceHeader {
        &self.0
    }
    fn header_mut(&mut self) -> &mut PieceHeader {
        &mut self.0
    }
    fn post_process(&mut self, _context: &mut PostProcessContext<'_, '_>) {}
    fn save(&self, _tag: &mut Compound) {}
}

/// A gold slab: writes every block of its box inside the chunk box and records the first
/// long of the decoration random.
#[derive(Debug)]
struct SlabPiece {
    header: PieceHeader,
    seen: Seen,
}

impl Piece for SlabPiece {
    fn header(&self) -> &PieceHeader {
        &self.header
    }
    fn header_mut(&mut self) -> &mut PieceHeader {
        &mut self.header
    }
    fn post_process(&mut self, context: &mut PostProcessContext<'_, '_>) {
        let value = context.random.next_long();
        self.seen
            .lock()
            .unwrap()
            .entry(context.chunk)
            .or_default()
            .push(value);
        let gold = plank_data::blocks::default_state("minecraft:gold_block").unwrap();
        let bbox = self.header.bbox;
        for y in bbox.min_y..=bbox.max_y {
            for z in bbox.min_z..=bbox.max_z {
                for x in bbox.min_x..=bbox.max_x {
                    if context.chunk_box.is_inside(BlockPos::new(x, y, z)) {
                        context.level.set_block(BlockPos::new(x, y, z), gold, 2);
                    }
                }
            }
        }
    }
    fn save(&self, tag: &mut Compound) {
        tag.insert("slab", 1i32);
    }
}

/// Starts in any chunk with a valid biome at its centre, on the surface.
#[derive(Debug)]
struct Stub {
    seen: Seen,
}

impl StructureGenerator for Stub {
    fn find_generation_point<'s>(
        &'s self,
        context: &mut GenerationContext<'_>,
    ) -> Option<GenerationStub<'s>> {
        let x = context.chunk.x * 16;
        let z = context.chunk.z * 16;
        let seen = Arc::clone(&self.seen);
        Some(GenerationStub {
            position: BlockPos::new(x + 8, 64, z + 8),
            generator: Box::new(move |builder, _| {
                builder.add(Box::new(GroundPiece(PieceHeader::new(
                    "test_ground",
                    0,
                    BoundingBox::new(x, 60, z, x + 19, 72, z + 19),
                ))));
                builder.add(Box::new(SlabPiece {
                    header: PieceHeader::new(
                        "test_slab",
                        1,
                        BoundingBox::new(x, SLAB_Y, z, x + 39, SLAB_Y + 1, z + 39),
                    ),
                    seen: Arc::clone(&seen),
                }));
            }),
        })
    }
}

fn stubbed(seen: &Seen) -> OverworldGenerator {
    OverworldGenerator::new(SEED)
        .unwrap()
        .with_structures(true)
        .with_structure_generator(
            STRUCTURE,
            Arc::new(Stub {
                seen: Arc::clone(seen),
            }),
        )
}

/// The first village start chunk near the origin (the stub is valid wherever the biome is).
fn start_chunk(generator: &OverworldGenerator) -> ChunkPos {
    let env = generator.structure_env();
    let cache = generator.structure_starts();
    let placement = cache.placement(env);
    let set = env.registry.set(SET).unwrap();
    for radius in 0..200i32 {
        for z in -radius..=radius {
            for x in -radius..=radius {
                if x.abs() != radius && z.abs() != radius {
                    continue;
                }
                let chunk = ChunkPos::new(x, z);
                if placement.is_structure_chunk(set, x, z)
                    && cache
                        .starts(&env, chunk)
                        .structures
                        .contains(&env.registry.structure(STRUCTURE).unwrap().index)
                {
                    return chunk;
                }
            }
        }
    }
    panic!("no village start near the origin");
}

fn gold_count(chunk: &plank_world::Chunk) -> usize {
    let gold = plank_data::blocks::default_state("minecraft:gold_block").unwrap();
    let mut count = 0;
    for y in SLAB_Y..=SLAB_Y + 1 {
        for z in 0..16 {
            for x in 0..16 {
                if chunk.block(x, y, z) == gold {
                    count += 1;
                }
            }
        }
    }
    count
}

fn references(chunk: &plank_world::Chunk) -> Vec<i64> {
    let structures = chunk.structures().unwrap();
    match structures
        .compound("References")
        .and_then(|references| references.get(STRUCTURE))
    {
        Some(Tag::LongArray(values)) => values.clone(),
        _ => Vec::new(),
    }
}

const fn pack(chunk: ChunkPos) -> i64 {
    (chunk.x as i64 & 0xFFFF_FFFF) | ((chunk.z as i64 & 0xFFFF_FFFF) << 32)
}

#[test]
fn starts_are_placed_with_the_vanilla_seed_inside_the_writable_area() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let dimension = dimension_type("minecraft:overworld").unwrap();
    let seen: Seen = Arc::default();
    let generator = stubbed(&seen);
    let start = start_chunk(&generator);
    let step = GenerationStep::SurfaceStructures;
    let index = generator
        .structure_registry()
        .structures_in_step(step)
        .position(|structure| structure.id == STRUCTURE)
        .unwrap();

    let at = |dx: i32| ChunkPos::new(start.x + dx, start.z);
    let chunks: Vec<_> = (0..=4)
        .map(|dx| {
            generator.prepare(at(dx), dimension);
            generator.generate(at(dx), dimension)
        })
        .collect();

    // The slab spans 40 blocks: two whole chunks and half of the third.
    assert_eq!(gold_count(&chunks[0]), 512);
    assert_eq!(gold_count(&chunks[1]), 512);
    assert_eq!(gold_count(&chunks[2]), 256);
    assert_eq!(gold_count(&chunks[3]), 0);

    // The start box grows by 12 for a terrain-adapting structure: the fourth chunk references
    // the start (and places nothing), the fifth does not.
    for (dx, chunk) in chunks.iter().enumerate() {
        let expected = if dx <= 3 {
            vec![pack(start)]
        } else {
            Vec::new()
        };
        assert_eq!(references(chunk), expected, "chunk +{dx}");
    }

    // Only the start chunk stores the start.
    let starts = chunks[0]
        .structures()
        .unwrap()
        .compound("starts")
        .unwrap()
        .compound(STRUCTURE)
        .unwrap()
        .clone();
    assert_eq!(starts.int("ChunkX"), Some(start.x));
    assert_eq!(starts.int("ChunkZ"), Some(start.z));
    assert_eq!(starts.int("references"), Some(0));
    for chunk in &chunks[1..] {
        let stored = chunk.structures().unwrap().compound("starts").unwrap();
        assert!(stored.get(STRUCTURE).is_none());
    }

    // Each decorated chunk the slab crosses sees `setFeatureSeed(decorationSeed, index, 4)`.
    let seen = seen.lock().unwrap();
    for dx in 0..=2 {
        let chunk = at(dx);
        let mut random = Random::worldgen(0);
        let decoration = random.set_decoration_seed(SEED, chunk.x * 16, chunk.z * 16);
        random.set_feature_seed(
            decoration,
            i32::try_from(index).unwrap(),
            i32::try_from(step.index()).unwrap(),
        );
        assert_eq!(
            seen.get(&chunk),
            Some(&vec![random.next_long()]),
            "{chunk:?}"
        );
    }
    assert!(!seen.contains_key(&at(3)));
}

#[test]
fn referenced_starts_shape_the_terrain() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let dimension = dimension_type("minecraft:overworld").unwrap();
    let seen: Seen = Arc::default();
    let generator = stubbed(&seen);
    let start = start_chunk(&generator);

    let beard = generator.beardifier(start);
    let boxes: Vec<BoundingBox> = beard.rigids().iter().map(|rigid| rigid.bbox).collect();
    assert_eq!(boxes.len(), 2);
    assert_eq!(boxes[0].min_y, 60);
    assert_eq!(boxes[1].min_y, SLAB_Y);
    let far = ChunkPos::new(start.x + 6, start.z);
    assert!(generator.beardifier(far).is_empty());

    let plain = OverworldGenerator::new(SEED).unwrap();
    assert_ne!(
        chunk_block_hash(&generator.terrain_chunk(start, dimension)),
        chunk_block_hash(&plain.terrain_chunk(start, dimension)),
    );
    assert_eq!(
        chunk_block_hash(&generator.terrain_chunk(far, dimension)),
        chunk_block_hash(&plain.terrain_chunk(far, dimension)),
    );
}

#[test]
fn concurrent_prepare_gives_the_single_thread_chunks() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let dimension = dimension_type("minecraft:overworld").unwrap();
    let seen: Seen = Arc::default();
    let alone = stubbed(&seen);
    let start = start_chunk(&alone);
    let positions: Vec<ChunkPos> = (0..4)
        .map(|i| ChunkPos::new(start.x + i % 2, start.z + i / 2))
        .collect();
    let expected: Vec<(i64, Option<Compound>)> = positions
        .iter()
        .map(|&pos| {
            let chunk = alone.generate(pos, dimension);
            (chunk_block_hash(&chunk), chunk.structures().cloned())
        })
        .collect();

    let seen: Seen = Arc::default();
    let shared = stubbed(&seen);
    std::thread::scope(|scope| {
        for &pos in &positions {
            let shared = &shared;
            scope.spawn(move || shared.prepare(pos, dimension));
        }
    });
    let actual: Vec<(i64, Option<Compound>)> = positions
        .iter()
        .map(|&pos| {
            let chunk = shared.generate(pos, dimension);
            (chunk_block_hash(&chunk), chunk.structures().cloned())
        })
        .collect();
    assert_eq!(actual, expected);
}

#[test]
fn structures_on_without_generators_only_add_the_compound() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let dimension = dimension_type("minecraft:overworld").unwrap();
    let pos = ChunkPos::new(2, -3);
    let off = OverworldGenerator::new(SEED).unwrap();
    let on = OverworldGenerator::new(SEED).unwrap().with_structures(true);
    let plain = off.generate(pos, dimension);
    let with = on.generate(pos, dimension);
    assert!(plain.structures().is_none());
    let structures = with.structures().unwrap();
    assert!(structures.compound("starts").is_some());
    let references = structures.compound("References").unwrap();
    // Nothing reshapes or decorates a chunk no start reaches.
    if references.iter().next().is_none() {
        assert_eq!(chunk_block_hash(&plain), chunk_block_hash(&with));
    }
}
