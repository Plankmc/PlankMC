//! Temporary scan for ice feature blocks (not committed).

use plank_data::{GameVersion, game_data};
use plank_ports::ChunkGenerator;
use plank_types::ChunkPos;
use plank_worldgen::pipeline::{GeneratorSpec, NoiseChunkGenerator};

fn main() {
    let args: Vec<i32> = std::env::args()
        .skip(1)
        .filter_map(|a| a.parse().ok())
        .collect();
    let (cx, cz, radius) = (args[0], args[1], args[2]);
    let seed: i64 = args.get(3).map_or(1_234_567_890, |&s| i64::from(s));
    plank_mojang::testing::install_templates().expect("official server jar");
    game_data::with_version(GameVersion::V26_4, || {
        let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
        let generator =
            NoiseChunkGenerator::new(seed, GeneratorSpec::overworld().unwrap()).unwrap();
        let named = |state: u16, name: &str| {
            plank_data::blocks::block_of_state(state).is_some_and(|block| block.name == name)
        };
        let (mut brittle, mut icicle) = (0usize, 0usize);
        for z in cz - radius..=cz + radius {
            for x in cx - radius..=cx + radius {
                let chunk = generator.generate(ChunkPos::new(x, z), dimension);
                for y in chunk.min_y()..chunk.min_y() + i32::try_from(chunk.height()).unwrap() {
                    for zz in 0..16 {
                        for xx in 0..16 {
                            let state = chunk.block(xx, y, zz);
                            if named(state, "minecraft:brittle_ice") {
                                brittle += 1;
                            } else if named(state, "minecraft:icicle") {
                                icicle += 1;
                            }
                        }
                    }
                }
            }
        }
        println!(
            "center {cx},{cz} radius {radius} seed {seed}: brittle_ice {brittle}, icicle {icicle}"
        );
    });
}
