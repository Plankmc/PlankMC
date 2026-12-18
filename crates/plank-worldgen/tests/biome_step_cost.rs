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
