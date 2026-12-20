//! Asking for a chunk again after the generator dropped its finished copy. The spawn search
//! generates the chunks around the spawn before pregeneration, and lit pregeneration
//! generates every region's one-chunk margin, which belongs to the next region: those chunks
//! are asked for twice, often after more than the cached number of other chunks. The second
//! answer used to be an empty chunk (all air, plains), which the server saved and the
//! client showed as a hole near the spawn.

#![allow(missing_docs)]
#![allow(clippy::unwrap_used)]

use plank_data::dimension::{DimensionType, dimension_type};
use plank_ports::ChunkGenerator;
use plank_types::ChunkPos;
use plank_world::Chunk;
use plank_worldgen::pipeline::{OverworldGenerator, chunk_block_hash};

/// The play-test world whose spawn chunks came out empty.
const SEED: i64 = 20_261_129;

fn overworld() -> &'static DimensionType {
    dimension_type("minecraft:overworld").unwrap()
}

/// Whether the chunk has terrain: bedrock-or-anything at the bottom of every corner column.
fn has_ground(chunk: &Chunk) -> bool {
    let bottom = chunk.min_y();
    [(0, 0), (15, 0), (0, 15), (15, 15)]
        .iter()
        .all(|&(x, z)| chunk.block(x, bottom, z) != 0)
}

/// Generates chunks far from `near` so that a cache of a few chunks drops it.
fn evict(generator: &OverworldGenerator, near: ChunkPos, count: i32) {
    for i in 0..count {
        let far = ChunkPos::new(near.x + 40 + 6 * i, near.z + 40);
        assert!(has_ground(&generator.generate(far, overworld())));
    }
}

#[test]
fn a_chunk_asked_for_again_after_leaving_the_cache_is_the_same_chunk() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let dimension = overworld();
    // A chunk next to the play-test spawn, found by the spawn search first.
    let pos = ChunkPos::new(-16, 4);
    let generator = OverworldGenerator::new(SEED)
        .unwrap()
        .with_structures(true)
        .with_finished_cache(2);
    let first = generator.generate(pos, dimension);
    assert!(has_ground(&first));

    evict(&generator, pos, 3);
    let again = generator.generate(pos, dimension);
    assert!(has_ground(&again), "the chunk came back without terrain");
    assert_eq!(chunk_block_hash(&again), chunk_block_hash(&first));
}

#[test]
fn a_dropped_chunk_read_by_a_later_decoration_still_comes_back_whole() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let dimension = overworld();
    let pos = ChunkPos::new(0, 0);
    let generator = OverworldGenerator::new(SEED)
        .unwrap()
        .with_finished_cache(1);
    let first = generator.generate(pos, dimension);
    evict(&generator, pos, 2);
    // (2, 0) decorates (1, -1..=1), whose windows hold the dropped (0, 0).
    assert!(has_ground(
        &generator.generate(ChunkPos::new(2, 0), dimension)
    ));
    evict(&generator, pos, 2);
    let again = generator.generate(pos, dimension);
    assert!(has_ground(&again));
    assert_eq!(chunk_block_hash(&again), chunk_block_hash(&first));
}

/// Chunks on region corners and edges (the lines lit pregeneration asks twice: a margin
/// chunk of one region is an interior or margin chunk of the next) come back whole in both
/// versions, whether their finished copy was retained or had to be rebuilt: the retained
/// chunk is the chunk a rebuild produces. Each chunk is asked first on its own generator,
/// as in the tests above: a chunk first decorated through a neighbour's window is
/// decorated in that neighbour's order, which a rebuild does not repeat.
#[test]
fn region_border_chunks_come_back_the_same_retained_or_rebuilt() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let dimension = overworld();
    // The corners and edges of the 32x32 regions around the origin.
    let positions = [
        ChunkPos::new(31, 31),
        ChunkPos::new(31, 32),
        ChunkPos::new(32, 32),
        ChunkPos::new(-1, -1),
        ChunkPos::new(0, -1),
    ];
    for version in [
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    ] {
        plank_data::game_data::with_version(version, || {
            for pos in positions {
                // Retained: a cache holding the chunk answers the re-ask.
                let retained = OverworldGenerator::new(SEED)
                    .unwrap()
                    .with_finished_cache(64);
                // Rebuilt: a cache of two drops the chunk before its re-ask.
                let rebuilt = OverworldGenerator::new(SEED)
                    .unwrap()
                    .with_finished_cache(2);
                let retained_first = retained.generate(pos, dimension);
                let rebuilt_first = rebuilt.generate(pos, dimension);
                assert!(has_ground(&retained_first), "{pos:?} in {version:?}");
                assert_eq!(
                    chunk_block_hash(&retained_first),
                    chunk_block_hash(&rebuilt_first),
                    "{pos:?} differs between generators in {version:?}"
                );
                let first = chunk_block_hash(&retained_first);
                evict(&retained, pos, 2);
                evict(&rebuilt, pos, 2);
                assert_eq!(
                    chunk_block_hash(&retained.generate(pos, dimension)),
                    first,
                    "{pos:?} retained differently in {version:?}"
                );
                assert_eq!(
                    chunk_block_hash(&rebuilt.generate(pos, dimension)),
                    first,
                    "{pos:?} rebuilt differently in {version:?}"
                );
            }
        });
    }
}

/// Requests whose 7×7 areas do not overlap decorate at the same time: chunks generated far
/// apart on several threads of one generator are the chunks a generator makes for each alone.
#[test]
fn far_apart_chunks_generated_on_several_threads_match_one_at_a_time() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let dimension = overworld();
    let groups = [
        [ChunkPos::new(0, 0), ChunkPos::new(1, 0)],
        [ChunkPos::new(40, 0), ChunkPos::new(40, 1)],
        [ChunkPos::new(-40, 25), ChunkPos::new(-41, 25)],
    ];
    let shared = OverworldGenerator::new(SEED).unwrap().with_structures(true);
    let together: Vec<Vec<i64>> = std::thread::scope(|scope| {
        let handles: Vec<_> = groups
            .iter()
            .map(|group| {
                let shared = &shared;
                scope.spawn(move || {
                    group
                        .iter()
                        .map(|&pos| chunk_block_hash(&shared.generate(pos, dimension)))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    for (group, hashes) in groups.iter().zip(together) {
        let alone = OverworldGenerator::new(SEED).unwrap().with_structures(true);
        let expected: Vec<i64> = group
            .iter()
            .map(|&pos| chunk_block_hash(&alone.generate(pos, dimension)))
            .collect();
        assert_eq!(hashes, expected, "{group:?}");
    }
}
