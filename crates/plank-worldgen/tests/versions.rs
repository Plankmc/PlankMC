//! Every supported version's embedded data decodes completely (ADR 0030 amendment A1,
//! stage D1): each game version's worldgen registries compile into a generator with no unknown
//! node type and no unresolved registry name.

#![allow(missing_docs)]
#![allow(clippy::unwrap_used)]

use plank_data::game_data;
use plank_ports::ChunkGenerator;
use plank_worldgen::pipeline::{GeneratorSpec, NoiseChunkGenerator};

const SEED: i64 = 1_234_567_890;

#[test]
fn every_version_decodes_every_dimension() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let mut failures = Vec::new();
    for version in plank_data::game_version::ALL {
        game_data::with_version(version, || {
            for (name, spec) in [
                ("overworld", GeneratorSpec::overworld()),
                ("nether", GeneratorSpec::nether()),
                ("end", GeneratorSpec::end()),
            ] {
                let result = spec.and_then(|spec| NoiseChunkGenerator::new(SEED, spec));
                if let Err(error) = result {
                    failures.push(format!("{version} {name}: {error}"));
                }
            }
        });
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn every_version_generates_terrain() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
    for version in plank_data::game_version::ALL {
        game_data::with_version(version, || {
            let spec = GeneratorSpec::overworld().unwrap();
            let generator = NoiseChunkGenerator::new(SEED, spec).unwrap();
            let chunk = generator.generate(plank_types::ChunkPos::new(0, 0), dimension);
            let mut non_air = 0usize;
            for y in chunk.min_y()..chunk.min_y() + i32::try_from(chunk.height()).unwrap() {
                for z in 0..16 {
                    for x in 0..16 {
                        non_air += usize::from(chunk.block(x, y, z) != 0);
                    }
                }
            }
            assert!(non_air > 1_000, "{version}: only {non_air} non-air blocks");
        });
    }
}
