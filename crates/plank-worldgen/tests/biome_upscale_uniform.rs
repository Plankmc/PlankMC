//! The one-biome shortcuts of the 26.4 upscale against the block-by-block path they replace,
//! kept here unchanged as the oracle, over hand-made and random cell grids.

#![allow(missing_docs)]
#![allow(clippy::unwrap_used)]

use std::ops::Range;

use plank_game::environment::biome_zoom::{cell_fiddles, hashed_seed};
use plank_types::ChunkPos;
use plank_world::{ContainerKind, PalettedContainer};
use plank_worldgen::biome_upscale::{upscale_biomes, upscale_biomes_reusing};

/// The corner nearest to a block, as the upscale has always computed it.
fn oracle_nearest(corners: &[[f64; 3]; 8], block: [usize; 3]) -> usize {
    const QUARTERS: [f64; 4] = [0.0, 0.25, 0.5, 0.75];
    let [x, y, z] = block.map(|at| QUARTERS[(at + 2) & 3]);
    let square = |value: f64| value * value;
    let mut best = 0;
    let mut best_distance = f64::INFINITY;
    for (corner, [jitter_x, jitter_y, jitter_z]) in corners.iter().enumerate() {
        let side = |bit: usize, offset: f64| {
            if corner & bit == 0 {
                offset
            } else {
                offset - 1.0
            }
        };
        let distance = square(side(4, x) + jitter_x)
            + square(side(2, y) + jitter_y)
            + square(side(1, z) + jitter_z);
        if best_distance > distance {
            best = corner;
            best_distance = distance;
        }
    }
    best
}

/// The former path: every section written block by block, every corner jitter hashed.
fn oracle(
    noise: &dyn Fn(i32, i32, i32) -> u32,
    seed: i64,
    chunk: ChunkPos,
    sections: Range<i32>,
) -> Vec<Vec<u32>> {
    let zoom_seed = hashed_seed(seed);
    let group = |cell: usize| (cell * 4).saturating_sub(2)..(cell * 4 + 2).min(16);
    sections
        .map(|section| {
            let mut blocks = vec![0; 4096];
            for cell_x in 0..5 {
                for cell_z in 0..5 {
                    for cell_y in 0..5 {
                        let cells: [(i32, i32, i32); 8] = std::array::from_fn(|corner| {
                            let at = |cell: usize, bit: usize| {
                                i32::try_from(cell + usize::from(corner & bit != 0)).unwrap()
                            };
                            (
                                chunk.x * 4 - 1 + at(cell_x, 4),
                                section * 4 - 1 + at(cell_y, 2),
                                chunk.z * 4 - 1 + at(cell_z, 1),
                            )
                        });
                        let biomes = cells.map(|(x, y, z)| noise(x, y, z));
                        let fiddles = cells.map(|cell| cell_fiddles(zoom_seed, cell));
                        let first = biomes[0];
                        let uniform = biomes.iter().all(|&id| id == first);
                        for x in group(cell_x) {
                            for z in group(cell_z) {
                                for y in group(cell_y) {
                                    let biome = if uniform {
                                        first
                                    } else {
                                        biomes[oracle_nearest(&fiddles, [x, y, z])]
                                    };
                                    blocks[ContainerKind::BlockStates.index(x, y, z)] = biome;
                                }
                            }
                        }
                    }
                }
            }
            blocks
        })
        .collect()
}

/// Compares the containers the pipeline stores and the plain values with the oracle's.
fn check(
    what: &str,
    noise: &dyn Fn(i32, i32, i32) -> u32,
    seed: i64,
    chunk: ChunkPos,
    sections: Range<i32>,
) {
    let expected = oracle(noise, seed, chunk, sections.clone());
    assert_eq!(
        upscale_biomes(noise, seed, chunk, sections.clone()),
        expected,
        "values: {what}"
    );
    let mut got = Vec::new();
    upscale_biomes_reusing(noise, seed, chunk, sections, &mut |index, biomes| {
        assert_eq!(index, got.len(), "section order: {what}");
        got.push(biomes.to_container());
    });
    assert_eq!(got.len(), expected.len(), "section count: {what}");
    for (section, (new, values)) in got.iter().zip(&expected).enumerate() {
        let old = PalettedContainer::from_values(ContainerKind::BlockBiomes, values);
        let what = format!("{what}, section {section}");
        assert_eq!(new.palette(), old.palette(), "palette: {what}");
        assert_eq!(new.storage().bits(), old.storage().bits(), "bits: {what}");
        assert_eq!(
            new.storage().words(),
            old.storage().words(),
            "words: {what}"
        );
        assert_eq!(new.to_disk(), old.to_disk(), "disk: {what}");
        // The network form is a function of the container, so this covers it too.
        assert_eq!(new, &old, "container: {what}");
    }
}

const SEEDS: [i64; 4] = [0, 1_234_567_890, -77, i64::MIN + 5];
const CHUNKS: [(i32, i32); 4] = [(0, 0), (-1, -1), (-1234, 57), (312, -4096)];

#[test]
fn one_biome_everywhere() {
    plank_mojang::testing::install_registries().unwrap();
    for seed in SEEDS {
        for (x, z) in CHUNKS {
            check("one biome", &|_, _, _| 7, seed, ChunkPos::new(x, z), -4..20);
        }
    }
}

/// One cell differs, at each of the 216 corner cells of one section.
#[test]
fn one_odd_cell_at_every_position() {
    plank_mojang::testing::install_registries().unwrap();
    for (seed, (chunk_x, chunk_z)) in SEEDS.into_iter().zip(CHUNKS) {
        let chunk = ChunkPos::new(chunk_x, chunk_z);
        for dx in 0..6 {
            for dy in 0..6 {
                for dz in 0..6 {
                    let odd = (chunk_x * 4 - 1 + dx, -1 + dy, chunk_z * 4 - 1 + dz);
                    let noise = |x, y, z| if (x, y, z) == odd { 9 } else { 3 };
                    check(
                        &format!("odd cell {dx} {dy} {dz}"),
                        &noise,
                        seed,
                        chunk,
                        0..1,
                    );
                }
            }
        }
    }
}

/// The same odd cell in a column of sections: uniform and mixed sections side by side,
/// with rows of cells that two sections share.
#[test]
fn one_odd_cell_among_uniform_sections() {
    plank_mojang::testing::install_registries().unwrap();
    for row in -5..=12 {
        let noise = |x, y, z| if (x, y, z) == (1, row, 2) { 9 } else { 3 };
        check(
            &format!("odd row {row}"),
            &noise,
            -77,
            ChunkPos::new(0, 0),
            -1..3,
        );
    }
}

#[test]
fn layers_and_columns() {
    plank_mojang::testing::install_registries().unwrap();
    for seed in SEEDS {
        for (x, z) in CHUNKS {
            let chunk = ChunkPos::new(x, z);
            for thick in [1, 3, 4, 5, 17] {
                let by_y = |_, y: i32, _| u32::try_from(y.div_euclid(thick) & 7).unwrap();
                check(&format!("layers {thick}"), &by_y, seed, chunk, -4..8);
                let by_x = |x: i32, _, _| u32::try_from(x.div_euclid(thick) & 7).unwrap();
                check(&format!("columns x {thick}"), &by_x, seed, chunk, -1..2);
                let by_z = |_, _, z: i32| u32::try_from(z.div_euclid(thick) & 7).unwrap();
                check(&format!("columns z {thick}"), &by_z, seed, chunk, -1..2);
            }
        }
    }
}

/// Random grids, from one biome to 60, which reaches the linear and the hash-map palette, and
/// from blobs large enough to leave whole sections uniform to single cells. The global palette
/// starts at 257 biomes, more than the 216 cells of a section can hold.
#[test]
fn random_grids() {
    plank_mojang::testing::install_registries().unwrap();
    for (case, seed) in (0u64..96).zip(SEEDS.into_iter().cycle()) {
        let (x, z) = CHUNKS[usize::try_from(case / 4).unwrap() % CHUNKS.len()];
        let count = [1, 2, 3, 5, 17, 60][usize::try_from(case % 6).unwrap()];
        let shift = [0, 1, 3, 5][usize::try_from(case / 6 % 4).unwrap()];
        let noise = |x: i32, y: i32, z: i32| {
            let mut hash = case.wrapping_mul(0x9E37_79B9_7F4A_7C15);
            for value in [x >> shift, y >> shift, z >> shift] {
                hash = (hash ^ u64::from(value.cast_unsigned())).wrapping_mul(0x0100_0000_01b3);
                hash ^= hash >> 29;
            }
            u32::try_from(hash % count).unwrap()
        };
        check(
            &format!("random {case}"),
            &noise,
            seed,
            ChunkPos::new(x, z),
            -4..8,
        );
    }
}
