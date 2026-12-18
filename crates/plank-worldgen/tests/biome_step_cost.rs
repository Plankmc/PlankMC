//! Cost of generating 26.4 chunks around the origin: the biomes step is the difference
//! between the base commit and this branch. Run with
//! `cargo nextest run -p plank-worldgen --test biome_step_cost --run-ignored all --no-capture`.

#![allow(missing_docs)]
#![allow(clippy::unwrap_used)]
#![allow(clippy::print_stdout)]

use std::hint::black_box;
use std::time::Instant;

use plank_data::{GameVersion, game_data};
use plank_ports::ChunkGenerator;
use plank_types::ChunkPos;
use plank_world::Chunk;
use plank_worldgen::pipeline::{GeneratorSpec, NoiseChunkGenerator};

#[test]
#[ignore = "measurement: run with --ignored --nocapture"]
fn generating_26_4_chunks() {
    game_data::with_version(GameVersion::V26_4, || {
        plank_mojang::testing::install_templates().unwrap();
        let seed = 1_234_567_890;
        let generator =
            NoiseChunkGenerator::new(seed, GeneratorSpec::overworld().unwrap()).unwrap();
        let dimension = generator.dimension();
        let start = Instant::now();
        let mut count = 0u32;
        for x in -1..=1 {
            for z in -1..=1 {
                black_box(generator.generate(ChunkPos::new(x, z), dimension));
                count += 1;
            }
        }
        let elapsed = start.elapsed();
        println!(
            "26.4 generation of {count} chunks: {elapsed:?} ({:?} each)",
            elapsed / count
        );
    });
}

/// The upgrade step alone (`ChunkStatusTasks.upscaleBiomes` in 26.4; 26.3 has no such step,
/// it zooms a biome on demand): one stored chunk's 24 sections (the full overworld height,
/// 98,304 blocks) from its stored noise biomes, through the generator entry the chunk
/// manager's retrogen work calls. The stored cells are the generator's own, as a stored
/// chunk's are; no neighbour is finished, so every cell answers from the stored noise.
#[test]
#[ignore = "measurement: run with --ignored --nocapture"]
fn upgrading_a_stored_chunk() {
    game_data::with_version(GameVersion::V26_4, || {
        plank_mojang::testing::install_templates().unwrap();
        let seed = 1_234_567_890;
        let generator =
            NoiseChunkGenerator::new(seed, GeneratorSpec::overworld().unwrap()).unwrap();
        let dimension = generator.dimension();
        let low = dimension.min_y.div_euclid(16);
        let sections = low..low + i32::try_from(dimension.section_count()).unwrap();
        assert_eq!(
            sections.end - sections.start,
            24,
            "the full overworld height"
        );
        // The stored cells, precomputed outside the timing the way the chunk manager has
        // them from the decoded containers when the pool work starts. Building them through
        // the generator here would time the biome source (with its per-chunk cache), which
        // a stored chunk does not pay.
        let mut cells = std::collections::HashMap::new();
        for x in -9..=36 {
            for z in -9..=36 {
                for y in sections.start * 4..sections.end * 4 {
                    cells.insert((x, y, z), generator.stored_noise_biome(x, y, z, dimension));
                }
            }
        }
        let stored_noise = |x: i32, y: i32, z: i32| cells.get(&(x, y, z)).copied();
        let finished = |_: i32, _: i32| -> Option<&Chunk> { None };
        let run = |pos: ChunkPos| {
            black_box(
                generator
                    .upscale_retrogen_biomes(
                        pos,
                        dimension,
                        sections.clone(),
                        &stored_noise,
                        &finished,
                    )
                    .unwrap(),
            )
        };
        // Warm-up, then three rounds over disjoint 3x3 groups (a stored chunk's cells are
        // answered once in a real upgrade, never reused from an earlier round).
        black_box(run(ChunkPos::new(0, 0)));
        for round in 0..3 {
            let base = i32::try_from(round).unwrap() * 3;
            let start = Instant::now();
            let mut total = 0u64;
            for x in -1..=1 {
                for z in -1..=1 {
                    let values = generator
                        .upscale_retrogen_biomes(
                            ChunkPos::new(base + x, base + z),
                            dimension,
                            sections.clone(),
                            &stored_noise,
                            &finished,
                        )
                        .unwrap();
                    total += values
                        .iter()
                        .flatten()
                        .map(|biome| u64::from(*biome))
                        .sum::<u64>();
                }
            }
            let elapsed = start.elapsed();
            println!(
                "round {round}: biomes step of 9 stored chunks (check {total}): {elapsed:?} ({:?} each)",
                elapsed / 9
            );
        }
    });
}
