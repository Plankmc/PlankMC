//! Generation cost of one chunk, by stage, in release: terrain (with the biomes fill, and
//! the 26.4 upscale inside it), decoration (the whole 5x5 around a centre), and the 26.4
//! biomes upscale on its own. Seven interleaved rounds over both versions; run with
//! `cargo nextest run --release -p plank-worldgen --test stage_cost --run-ignored all
//! --no-capture`. The scenes are fixed: seed 1234567890, structures off, the 25 chunks of
//! the 5x5 at the origin for terrain, and the centres (0, 0) and (40, -24) for decoration.

#![allow(missing_docs)]
#![allow(clippy::unwrap_used)]
#![allow(clippy::print_stdout)]

use std::hint::black_box;
use std::time::{Duration, Instant};

use plank_data::{GameVersion, game_data};
use plank_types::ChunkPos;
use plank_worldgen::biome_upscale::{clamp_cell, upscale_biomes};
use plank_worldgen::pipeline::{GeneratorSpec, NoiseChunkGenerator};

const SEED: i64 = 1_234_567_890;
const TERRAIN_CHUNKS: [(i32, i32); 25] = chunk_grid();
const CENTRES: [ChunkPos; 2] = [ChunkPos::new(0, 0), ChunkPos::new(40, -24)];

const fn chunk_grid() -> [(i32, i32); 25] {
    let mut chunks = [(0, 0); 25];
    let mut at = 0;
    let mut x = -2;
    while x <= 2 {
        let mut z = -2;
        while z <= 2 {
            chunks[at] = (x, z);
            at += 1;
            z += 1;
        }
        x += 1;
    }
    chunks
}

fn spec(dim: &str) -> GeneratorSpec {
    match dim {
        "nether" => GeneratorSpec::nether().unwrap(),
        "end" => GeneratorSpec::end().unwrap(),
        _ => GeneratorSpec::overworld().unwrap(),
    }
}

fn median(mut rounds: Vec<Duration>) -> Duration {
    rounds.sort();
    rounds[rounds.len() / 2]
}

#[allow(clippy::cast_precision_loss)] // the chunk counts here are scene constants far below 2^52
fn report(label: &str, rounds: &[Duration], chunks: usize) {
    let med = median(rounds.to_vec());
    let ms: Vec<String> = rounds
        .iter()
        .map(|d| format!("{:.1}", d.as_secs_f64() * 1e3))
        .collect();
    println!(
        "COST {label} chunks={chunks} rounds_ms=[{}] median_ms={:.1} per_chunk_ms={:.3}",
        ms.join(", "),
        med.as_secs_f64() * 1e3,
        med.as_secs_f64() * 1e3 / chunks as f64,
    );
}

fn rounds_of<'a>(
    rows: &'a mut [(GameVersion, &'static str, Vec<Duration>)],
    version: GameVersion,
    dim: &str,
) -> &'a mut Vec<Duration> {
    &mut rows
        .iter_mut()
        .find(|(ver, d, _)| *ver == version && *d == dim)
        .unwrap()
        .2
}

/// One timed pass over one dimension's scenes; the upscale runs in 26.4 only.
fn measure_dim(
    version: GameVersion,
    dim: &str,
    dimension: &'static plank_data::dimension::DimensionType,
) -> (Duration, Duration, Option<Duration>) {
    let generator = NoiseChunkGenerator::new(SEED, spec(dim)).unwrap();
    let start = Instant::now();
    for (x, z) in TERRAIN_CHUNKS {
        black_box(generator.terrain_chunk(ChunkPos::new(x, z), dimension));
    }
    let terrain = start.elapsed();

    let generator = NoiseChunkGenerator::new(SEED, spec(dim)).unwrap();
    let start = Instant::now();
    for centre in CENTRES {
        black_box(generator.decorate_around(centre, dimension, None, "", None));
    }
    let decorated = start.elapsed();

    let upscale = if version == GameVersion::V26_4 {
        // The biomes upscale alone, over the same 25 chunks, the noise cells read from a
        // table filled before the timed region.
        let generator = NoiseChunkGenerator::new(SEED, spec(dim)).unwrap();
        let kind = generator.dimension();
        let low = kind.min_y.div_euclid(16);
        let sections = low..low + i32::try_from(kind.section_count()).unwrap();
        let mut table = std::collections::HashMap::new();
        for (x, z) in TERRAIN_CHUNKS {
            for cx in x * 4 - 1..x * 4 + 5 {
                for cz in z * 4 - 1..z * 4 + 5 {
                    for cy in sections.start * 4 - 1..=sections.end * 4 {
                        table.entry((cx, cy, cz)).or_insert_with(|| {
                            generator.stored_noise_biome(cx, clamp_cell(cy, &sections), cz, kind)
                        });
                    }
                }
            }
        }
        let start = Instant::now();
        for (x, z) in TERRAIN_CHUNKS {
            black_box(upscale_biomes(
                |cx, cy, cz| table.get(&(cx, cy, cz)).copied().unwrap_or(0),
                SEED,
                ChunkPos::new(x, z),
                sections.clone(),
            ));
        }
        Some(start.elapsed())
    } else {
        None
    };
    (terrain, decorated, upscale)
}

#[test]
#[ignore = "measurement: run with --ignored --no-capture in release"]
fn generation_stage_costs() {
    plank_mojang::testing::install_templates().unwrap();
    let dims = ["overworld", "nether", "end"];
    let mut terrain: Vec<(GameVersion, &str, Vec<Duration>)> = Vec::new();
    let mut decorated: Vec<(GameVersion, &str, Vec<Duration>)> = Vec::new();
    let mut upscale: Vec<(&str, Vec<Duration>)> = Vec::new();
    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        for dim in dims {
            terrain.push((version, dim, Vec::new()));
            decorated.push((version, dim, Vec::new()));
            if version == GameVersion::V26_4 {
                upscale.push((dim, Vec::new()));
            }
        }
    }
    for round in 0..7 {
        let mut versions = [GameVersion::V26_3, GameVersion::V26_4];
        if round % 2 == 1 {
            versions.reverse();
        }
        for version in versions {
            game_data::with_version(version, || {
                for dim in dims {
                    let dimension = plank_data::dimension::dimension_type(match dim {
                        "nether" => "minecraft:the_nether",
                        "end" => "minecraft:the_end",
                        _ => "minecraft:overworld",
                    })
                    .unwrap();
                    let (terrain_d, decorated_d, upscale_d) = measure_dim(version, dim, dimension);
                    rounds_of(&mut terrain, version, dim).push(terrain_d);
                    rounds_of(&mut decorated, version, dim).push(decorated_d);
                    if let Some(upscale_d) = upscale_d {
                        upscale
                            .iter_mut()
                            .find(|(d, _)| *d == dim)
                            .unwrap()
                            .1
                            .push(upscale_d);
                    }
                }
            });
        }
    }

    for (version, dim, rounds) in &terrain {
        report(
            &format!("{version:?} {dim} terrain"),
            rounds,
            TERRAIN_CHUNKS.len(),
        );
    }
    for (version, dim, rounds) in &decorated {
        report(
            &format!("{version:?} {dim} decorated"),
            rounds,
            CENTRES.len() * 25,
        );
    }
    for (dim, rounds) in &upscale {
        report(
            &format!("V26_4 {dim} upscale"),
            rounds,
            TERRAIN_CHUNKS.len(),
        );
    }
}
