//! The generic noise generator: other settings, biome sources and dimensions than the
//! overworld build and generate. Nether and end parity is checked elsewhere; these tests only
//! check the generator's shape (no panics, biomes from the source, air above the noise).

#![allow(missing_docs)]
#![allow(clippy::unwrap_used)]

use plank_ports::ChunkGenerator;
use plank_types::ChunkPos;
use plank_world::Chunk;
use plank_worldgen::biome::BiomeSource;
use plank_worldgen::biome_id;
use plank_worldgen::pipeline::{GeneratorSpec, NoiseChunkGenerator};

const SEED: i64 = 1_234_567_890;

/// Every biome cell of `chunk`.
fn biomes(chunk: &Chunk) -> Vec<u32> {
    chunk
        .sections()
        .iter()
        .flat_map(|section| (0..64).map(|index| section.biomes().get(index)))
        .collect()
}

/// The highest non-air Y in `chunk`, if any.
fn highest_block(chunk: &Chunk) -> Option<i32> {
    let top = chunk.min_y() + i32::try_from(chunk.height()).unwrap();
    (chunk.min_y()..top)
        .rev()
        .find(|&y| (0..16).any(|z| (0..16).any(|x| chunk.block(x, y, z) != 0)))
}

fn count(chunk: &Chunk, state: u16) -> usize {
    let top = chunk.min_y() + i32::try_from(chunk.height()).unwrap();
    (chunk.min_y()..top)
        .map(|y| {
            (0..16)
                .flat_map(|z| (0..16).map(move |x| (x, z)))
                .filter(|&(x, z)| chunk.block(x, y, z) == state)
                .count()
        })
        .sum()
}

#[test]
fn nether_chunks_generate_below_the_noise_ceiling() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let spec = GeneratorSpec::nether().unwrap();
    let dimension = spec.dimension;
    assert_eq!((dimension.min_y, dimension.height), (0, 256));
    let generator = NoiseChunkGenerator::new(SEED, spec).unwrap();
    assert_eq!(generator.sea_level(), 32);
    let possible = generator.biome_source().possible_biomes();
    assert_eq!(possible.len(), 5);
    let netherrack = plank_data::blocks::default_state("minecraft:netherrack").unwrap();
    for pos in [ChunkPos::new(0, 0), ChunkPos::new(-7, 12)] {
        let chunk = generator.generate(pos, dimension);
        assert_eq!(chunk.height(), 256);
        // The noise fills y 0..128; features may reach a little higher only through
        // structures, which are off here.
        let top = highest_block(&chunk).unwrap();
        assert!(top < 128, "chunk {pos:?}: block at y {top}");
        assert!(
            count(&chunk, netherrack) > 1000,
            "chunk {pos:?}: no netherrack"
        );
        assert!(
            biomes(&chunk).iter().all(|biome| possible.contains(biome)),
            "chunk {pos:?}: biome outside the nether preset"
        );
    }
}

#[test]
fn end_chunks_generate_with_end_biomes() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let spec = GeneratorSpec::end().unwrap();
    let dimension = spec.dimension;
    let generator = NoiseChunkGenerator::new(SEED, spec).unwrap();
    let the_end = biome_id("minecraft:the_end").unwrap();
    let possible = generator.biome_source().possible_biomes();
    assert_eq!(possible[0], the_end);
    let center = generator.generate(ChunkPos::new(0, 0), dimension);
    assert!(biomes(&center).iter().all(|&biome| biome == the_end));
    assert!(highest_block(&center).is_none_or(|top| top < 128));
    // Beyond the 64-chunk ring every cell takes one of the outer biomes.
    let outer = generator.generate(ChunkPos::new(100, -3), dimension);
    assert!(
        biomes(&outer)
            .iter()
            .all(|biome| possible[1..].contains(biome)),
        "outer chunk with the central island biome"
    );
    assert!(highest_block(&outer).is_none_or(|top| top < 128));
}

#[test]
fn fixed_biome_source_fills_one_biome() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let plains = biome_id("minecraft:plains").unwrap();
    let spec = GeneratorSpec::new(
        "minecraft:overworld",
        BiomeSource::fixed("plains").unwrap(),
        "minecraft:overworld",
    )
    .unwrap();
    let dimension = spec.dimension;
    let generator = NoiseChunkGenerator::new(SEED, spec)
        .unwrap()
        .without_features();
    assert_eq!(generator.biome_source().possible_biomes(), vec![plains]);
    let chunk = generator.generate(ChunkPos::new(3, -4), dimension);
    assert!(biomes(&chunk).iter().all(|&biome| biome == plains));
    assert!(highest_block(&chunk).is_some());
}

#[test]
fn unknown_specs_are_errors() {
    plank_mojang::testing::install_templates().expect("official server jar");
    assert!(BiomeSource::fixed("minecraft:not_a_biome").is_err());
    assert!(BiomeSource::multi_noise("minecraft:the_end").is_err());
    assert!(
        GeneratorSpec::new(
            "minecraft:overworld",
            BiomeSource::fixed("plains").unwrap(),
            "minecraft:nowhere"
        )
        .is_err()
    );
    let spec = GeneratorSpec::new(
        "minecraft:nowhere",
        BiomeSource::fixed("plains").unwrap(),
        "minecraft:overworld",
    )
    .unwrap();
    assert!(NoiseChunkGenerator::new(SEED, spec).is_err());
}
