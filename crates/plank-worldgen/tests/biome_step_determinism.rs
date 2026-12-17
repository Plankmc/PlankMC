//! The 26.4 biomes step depends on the world, not on caches, order or threads: the same
//! region generated with the default caches and with the smallest finished cache, in another
//! order and on several threads, must give the same block biomes for every chunk.
//!
//! Blocks are compared only between runs of the same request order: decoration order (which
//! another order changes) legitimately changes cross-chunk feature writes, as the pipeline's
//! module docs say. The biomes step must be the same in every order.

#![allow(missing_docs)]
#![allow(clippy::unwrap_used)]
#![allow(clippy::cast_possible_wrap)]

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use plank_data::{GameVersion, game_data};
use plank_ports::ChunkGenerator;
use plank_types::ChunkPos;
use plank_world::Chunk;
use plank_worldgen::pipeline::{GeneratorSpec, NoiseChunkGenerator, chunk_block_hash};

const SEED: i64 = 1_234_567_890;
/// A region whose chunks cross biomes (the upscale probe found a border around here).
const ORIGIN: (i32, i32) = (8, -22);
const SIDE: i32 = 6;

/// One chunk's blocks and its per-section biome hash.
type Fingerprint = (i64, Vec<i64>);

fn fingerprint(chunk: &Chunk) -> Fingerprint {
    let biomes = chunk
        .sections()
        .iter()
        .map(|section| {
            let mut hash = 0xcbf2_9ce4_8422_2325_u64;
            for at in 0..section.biomes().kind().size() {
                hash = (hash ^ u64::from(section.biomes().get(at))).wrapping_mul(0x0100_0000_01b3);
            }
            hash.cast_signed()
        })
        .collect();
    (chunk_block_hash(chunk), biomes)
}

/// Generates `order` with the smallest finished cache (or the defaults) on `threads` threads.
fn run(order: &[ChunkPos], small: bool, threads: usize) -> BTreeMap<(i32, i32), Fingerprint> {
    let generator = NoiseChunkGenerator::new(SEED, GeneratorSpec::overworld().unwrap()).unwrap();
    let generator = if small {
        generator.with_finished_cache(1)
    } else {
        generator
    };
    let dimension = generator.dimension();
    let next = AtomicUsize::new(0);
    let out = Mutex::new(BTreeMap::new());
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                // The version override is per thread.
                game_data::with_version(GameVersion::V26_4, || {
                    loop {
                        let index = next.fetch_add(1, Ordering::SeqCst);
                        let Some(pos) = order.get(index) else {
                            break;
                        };
                        let chunk = generator.generate(*pos, dimension);
                        out.lock()
                            .unwrap()
                            .insert((pos.x, pos.z), fingerprint(&chunk));
                    }
                });
            });
        }
    });
    out.into_inner().unwrap()
}

#[test]
fn a_26_4_region_is_the_same_whatever_the_caches_order_and_threads() {
    game_data::with_version(GameVersion::V26_4, || {
        plank_mojang::testing::install_templates().unwrap();
        let positions: Vec<ChunkPos> = (0..SIDE)
            .flat_map(|dz| (0..SIDE).map(move |dx| ChunkPos::new(ORIGIN.0 + dx, ORIGIN.1 + dz)))
            .collect();
        let forward = run(&positions, false, 1);
        // The cache size must change nothing, blocks included: this is the bug the
        // generated-neighbour rule removes (a chunk this generator made was answered by its
        // blocks once the finished cache held it).
        assert_eq!(
            run(&positions, true, 1),
            forward,
            "smallest finished cache, same order"
        );

        let mut reversed = positions.clone();
        reversed.reverse();
        for (label, actual) in [
            ("reversed, one thread", run(&reversed, false, 1)),
            ("four threads", run(&positions, false, 4)),
            (
                "smallest finished cache, four threads",
                run(&positions, true, 4),
            ),
        ] {
            let mut wrong = Vec::new();
            for (pos, expected) in &forward {
                match actual.get(pos) {
                    Some(got) if got.1 == expected.1 => {}
                    Some(_) => wrong.push(format!("{pos:?}")),
                    None => wrong.push(format!("{pos:?}: missing")),
                }
            }
            assert!(
                wrong.is_empty(),
                "{label}: {} chunks with other biomes: {}",
                wrong.len(),
                wrong.join(" ")
            );
        }
    });
}
