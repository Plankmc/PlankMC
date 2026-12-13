//! Generating on several threads (ADR 0004): the server runs `prepare` for many chunks at once
//! on workers and `generate` one chunk at a time in request order, and the chunks must be the
//! ones a single thread makes.

#![allow(missing_docs)]
#![allow(clippy::unwrap_used)]

use plank_data::dimension::dimension_type;
use plank_ports::ChunkGenerator;
use plank_types::ChunkPos;
use plank_worldgen::pipeline::{OverworldGenerator, chunk_block_hash};

const SEED: i64 = 1_234_567_890;

#[test]
fn concurrent_terrain_builds_give_the_single_thread_chunks() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let dimension = dimension_type("minecraft:overworld").unwrap();
    let positions = [
        ChunkPos::new(0, 0),
        ChunkPos::new(1, 0),
        ChunkPos::new(0, 1),
        ChunkPos::new(1, 1),
    ];
    let alone = OverworldGenerator::new(SEED).unwrap();
    let expected: Vec<i64> = positions
        .iter()
        .map(|&pos| chunk_block_hash(&alone.terrain_chunk(pos, dimension)))
        .collect();

    let shared = OverworldGenerator::new(SEED).unwrap();
    std::thread::scope(|scope| {
        // Every thread asks for every position, in another order: each chunk is built once
        // and the others wait for it.
        for shift in 0..positions.len() {
            let shared = &shared;
            scope.spawn(move || {
                for index in 0..positions.len() {
                    let pos = positions[(index + shift) % positions.len()];
                    shared.terrain_chunk(pos, dimension);
                }
            });
        }
    });
    let hashes: Vec<i64> = positions
        .iter()
        .map(|&pos| chunk_block_hash(&shared.terrain_chunk(pos, dimension)))
        .collect();
    assert_eq!(hashes, expected);
}

#[test]
fn prepared_then_generated_equals_generated_alone_for_terrain_only_chunks() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let dimension = dimension_type("minecraft:overworld").unwrap();
    let positions = [
        ChunkPos::new(-1, 0),
        ChunkPos::new(0, 0),
        ChunkPos::new(0, 1),
    ];
    let alone = OverworldGenerator::new(SEED).unwrap().without_features();
    let expected: Vec<i64> = positions
        .iter()
        .map(|&pos| chunk_block_hash(&alone.generate(pos, dimension)))
        .collect();

    let pooled = OverworldGenerator::new(SEED).unwrap().without_features();
    assert!(pooled.offload());
    std::thread::scope(|scope| {
        for &pos in &positions {
            let pooled = &pooled;
            scope.spawn(move || pooled.prepare(pos, dimension));
        }
    });
    let hashes: Vec<i64> = positions
        .iter()
        .map(|&pos| chunk_block_hash(&pooled.generate(pos, dimension)))
        .collect();
    assert_eq!(hashes, expected);
}
