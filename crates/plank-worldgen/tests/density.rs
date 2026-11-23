//! M12 layer-3 contracts for compiling the extracted 26.3 density graph.

use plank_data::blocks;
use plank_data::dimension::dimension_type;
use plank_ports::ChunkGenerator;
use plank_types::ChunkPos;
use plank_worldgen::density::{DensityCompiler, DensityPos, NoiseChunk, NoiseGenerator};

const SETTINGS: &[&str] = &[
    "minecraft:amplified",
    "minecraft:caves",
    "minecraft:end",
    "minecraft:floating_islands",
    "minecraft:large_biomes",
    "minecraft:nether",
    "minecraft:overworld",
];

#[test]
fn every_vanilla_noise_setting_compiles() {
    for id in SETTINGS {
        let compiler = DensityCompiler::new(1_234_567);
        compiler
            .compile_settings(id)
            .unwrap_or_else(|error| panic!("{id}: {error}"));
    }
}

#[test]
fn compiler_resolves_the_complete_extracted_graph() {
    let compiler = DensityCompiler::new(0);
    assert_eq!(compiler.density_function_count(), 55);
    assert_eq!(compiler.noise_count(), 64);
}

#[test]
fn overworld_router_exposes_base_terrain_inputs() {
    let settings = DensityCompiler::new(1_234_567)
        .compile_settings("minecraft:overworld")
        .unwrap();

    assert_eq!(settings.min_y(), -64);
    assert_eq!(settings.height(), 384);
    assert_eq!(settings.default_block(), "minecraft:stone");
    assert_eq!(settings.default_fluid(), "minecraft:water");
    assert!(!settings.legacy_random_source());

    for pos in [
        DensityPos::new(0, -64, 0),
        DensityPos::new(0, 64, 0),
        DensityPos::new(100, 128, -100),
    ] {
        assert!(settings.router().final_density(pos).is_finite());
        assert!(settings.router().chunk_surface_level(pos).is_finite());
    }
}

#[test]
fn noise_chunk_interpolation_preserves_cell_corners() {
    let settings = DensityCompiler::new(1_234_567)
        .compile_settings("minecraft:overworld")
        .unwrap();
    let chunk = NoiseChunk::new(settings.router(), ChunkPos::new(3, -2), -64, 384, 4, 8);

    for [x, y, z] in [[0, -64, 0], [4, 0, 8], [16, 320, 16]] {
        let world = DensityPos::new(3 * 16 + x, y, -2 * 16 + z);
        assert_eq!(
            chunk.final_density(x, y, z).to_bits(),
            settings.router().final_density(world).to_bits()
        );
    }
}

#[test]
fn noise_generator_fills_persistent_base_terrain() {
    let overworld = dimension_type("minecraft:overworld").unwrap();
    let generator = NoiseGenerator::new(1_234_567, "minecraft:overworld").unwrap();
    assert!(generator.persistent());
    assert!(!generator.is_flat());
    assert_eq!(generator.sea_level(), 63);

    let first = generator.generate(ChunkPos::new(0, 0), overworld);
    let again = generator.generate(ChunkPos::new(0, 0), overworld);
    assert_eq!(first.sections(), again.sections());
    assert!(
        first
            .sections()
            .iter()
            .any(|section| section.non_air_count() > 0)
    );

    for y in -64..320 {
        for z in 0..16 {
            for x in 0..16 {
                let name = blocks::block_of_state(first.block(x, y, z)).unwrap().name;
                assert!(
                    matches!(
                        name,
                        "minecraft:stone" | "minecraft:water" | "minecraft:air"
                    ),
                    "unexpected base block {name} at {x},{y},{z}"
                );
            }
        }
    }
}
