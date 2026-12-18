//! Brittle ice in the nine ice-caves chunks around (-80, 6), seed 1234567890, against the
//! official 26.4 server: right after decoration (structures on) it counted 20, 21, 0, 4, 0, 0,
//! 34, 0 and 0 in the chunks (-81..=-79, 5..=7), 79 in all. The full generation path counts
//! one more, written across a border by a neighbour's feature, as the official server's own
//! full generation does.

#![allow(missing_docs)]
#![allow(clippy::unwrap_used)]

use plank_data::{GameVersion, game_data};
use plank_ports::ChunkGenerator as _;
use plank_types::ChunkPos;
use plank_worldgen::pipeline::{GeneratorSpec, NoiseChunkGenerator};

fn count_brittle(chunk: &plank_world::Chunk) -> usize {
    let mut count = 0;
    for y in chunk.min_y()..chunk.min_y() + i32::try_from(chunk.height()).unwrap() {
        for z in 0..16 {
            for x in 0..16 {
                if plank_data::blocks::block_of_state(chunk.block(x, y, z))
                    .is_some_and(|block| block.name == "minecraft:brittle_ice")
                {
                    count += 1;
                }
            }
        }
    }
    count
}

#[test]
fn ice_caves_brittle_ice_matches_the_official_26_4_server() {
    game_data::with_version(GameVersion::V26_4, || {
        plank_mojang::testing::install_templates().unwrap();
        let seed = 1_234_567_890;
        let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
        let generator = NoiseChunkGenerator::new(seed, GeneratorSpec::overworld().unwrap())
            .unwrap()
            .with_structures(true);
        let expected = [20, 21, 0, 4, 0, 0, 34, 0, 0];
        let mut at = 0;
        let mut generated = 0;
        for z in 5..=7 {
            for x in -81..=-79 {
                let pos = ChunkPos::new(x, z);
                let chunks = generator.decorate_around(pos, dimension, None, "", None);
                assert_eq!(count_brittle(&chunks[&pos].chunk), expected[at], "{pos:?}");
                at += 1;
                generated += count_brittle(&generator.generate(pos, dimension));
            }
        }
        assert_eq!(generated, 80, "the full generation path, borders included");
    });
}
