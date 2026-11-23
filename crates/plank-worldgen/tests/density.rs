//! M12 layer-3 contracts for compiling the extracted 26.3 density graph.

use plank_worldgen::density::{DensityCompiler, DensityPos};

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
