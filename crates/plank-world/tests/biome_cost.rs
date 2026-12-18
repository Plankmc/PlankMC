//! Cost of a chunk's biome containers: 26.3 (64 cells per section) against 26.4 (4096
//! blocks). Run with `cargo nextest run -p plank-world --test biome_cost --run-ignored all`
//! (or `cargo test -p plank-world --test biome_cost -- --ignored --nocapture`).

#![allow(clippy::unwrap_used)]
#![allow(clippy::print_stdout)]

use std::hint::black_box;
use std::time::{Duration, Instant};

use plank_data::GameVersion;
use plank_data::dimension::dimension_type;
use plank_types::ChunkPos;
use plank_world::{Chunk, ContainerKind, Palette};

const SECTIONS: usize = 24;
const ROUNDS: usize = 100;

/// Heap bytes of the biome containers of `chunk`: packed longs plus indirect palettes.
fn storage_bytes(chunk: &Chunk) -> usize {
    chunk
        .sections()
        .iter()
        .map(|section| {
            let container = section.biomes();
            let palette = match container.palette() {
                Palette::Indirect(ids) => ids.capacity() * size_of::<u32>(),
                Palette::Single(_) | Palette::Global => 0,
            };
            size_of_val(container.storage().words()) + palette
        })
        .sum()
}

/// Fills every section of a fresh chunk with 16 distinct biomes, reads every entry back, and
/// returns the heap bytes of one chunk and the time one chunk took.
fn run(kind: ContainerKind) -> (usize, Duration) {
    let dimension = dimension_type("minecraft:overworld").unwrap();
    let version = match kind {
        ContainerKind::Biomes => GameVersion::V26_3,
        ContainerKind::BlockBiomes => GameVersion::V26_4,
        ContainerKind::BlockStates => unreachable!(),
    };
    let start = Instant::now();
    let mut bytes = 0;
    for round in 0..ROUNDS {
        let mut chunk = Chunk::empty_for(
            version,
            ChunkPos::new(i32::try_from(round).unwrap(), 0),
            dimension,
            1,
        );
        for index in 0..SECTIONS {
            let section = chunk.section_mut(index).unwrap();
            let kind = section.biomes().kind();
            let axis = 1usize << kind.axis_bits();
            for entry in 0..kind.size() {
                section.set_biome(
                    entry % axis,
                    entry / (axis * axis),
                    (entry / axis) % axis,
                    u32::try_from((entry / 7) % 16).unwrap(),
                );
            }
        }
        bytes += storage_bytes(&chunk);
        let mut sum = 0u32;
        for section in chunk.sections() {
            for entry in 0..section.biomes().kind().size() {
                sum += section.biomes().get(entry);
            }
        }
        black_box(sum);
    }
    (
        bytes / ROUNDS,
        start.elapsed() / u32::try_from(ROUNDS).unwrap(),
    )
}

#[test]
#[ignore = "measurement: run with --ignored"]
fn noise_biome_container_cost() {
    let (bytes, time) = run(ContainerKind::Biomes);
    println!("26.3 noise biomes: {bytes} bytes per chunk, {time:?} per chunk fill+read");
}

#[test]
#[ignore = "measurement: run with --ignored"]
fn block_biome_container_cost() {
    let (bytes, time) = run(ContainerKind::BlockBiomes);
    println!("26.4 block biomes: {bytes} bytes per chunk, {time:?} per chunk fill+read");
}
