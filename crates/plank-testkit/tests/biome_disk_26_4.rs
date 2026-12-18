//! The 26.4 section biome container through the Anvil disk codec: a generated region with
//! biome borders is saved and loaded, every block biome and every block equal.

#![allow(missing_docs)]
#![allow(clippy::unwrap_used)]

use std::path::Path;

use plank_anvil::codec::{CodecContext, decode_chunk, encode_chunk};
use plank_data::{GameVersion, game_data};
use plank_ports::{ChunkGenerator, ChunkLoadResult};
use plank_types::ChunkPos;
use plank_worldgen::pipeline::{GeneratorSpec, NoiseChunkGenerator};

const SEED: i64 = 1_234_567_890;

#[test]
fn a_generated_26_4_region_survives_save_and_load() {
    game_data::with_version(GameVersion::V26_4, || {
        plank_mojang::testing::install_templates().unwrap();
        let generator =
            NoiseChunkGenerator::new(SEED, GeneratorSpec::overworld().unwrap()).unwrap();
        let dimension = generator.dimension();
        let context = CodecContext {
            dimension,
            source: Path::new("generated"),
        };
        for dz in 0..6 {
            for dx in 0..6 {
                let pos = ChunkPos::new(dx, dz);
                let chunk = generator.generate(pos, dimension);
                let root = encode_chunk(&chunk, 0, &context).unwrap();
                let loaded = match decode_chunk(root, pos, &context) {
                    ChunkLoadResult::Loaded(loaded) => loaded,
                    other => panic!("{pos:?} does not load back: {other:?}"),
                };
                for (index, (before, after)) in
                    chunk.sections().iter().zip(loaded.sections()).enumerate()
                {
                    if before.has_block_biomes() {
                        assert_eq!(
                            after.biome_kind(),
                            plank_world::ContainerKind::BlockBiomes,
                            "{pos:?} {index}"
                        );
                    }
                    // The palette may be re-packed on disk (a global palette becomes
                    // indirect when fewer than 256 values are used): compare the values.
                    assert_eq!(before.biomes().kind().size(), after.biomes().kind().size());
                    for entry in 0..before.biomes().kind().size() {
                        assert_eq!(
                            before.biomes().get(entry),
                            after.biomes().get(entry),
                            "{pos:?} section {index} biome {entry}"
                        );
                    }
                    for entry in 0..4096 {
                        assert_eq!(
                            before.blocks().get(entry),
                            after.blocks().get(entry),
                            "{pos:?} section {index} block {entry}"
                        );
                    }
                    assert_eq!(before.non_air_count(), after.non_air_count());
                    assert_eq!(before.fluid_count(), after.fluid_count());
                }
                assert_eq!(chunk.sections().len(), loaded.sections().len());
            }
        }
    });
}
