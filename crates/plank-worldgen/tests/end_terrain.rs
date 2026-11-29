//! End terrain against the 26.3 jar: the `end_outer_islands` density (`EndIslandFunction`),
//! the end biome source's central disc and erosion bands, and the noise-filled, surfaced
//! chunks (no carvers, no decoration), at the oracle's points and chunks.

#![allow(missing_docs)]
#![allow(clippy::unwrap_used)]
#![allow(clippy::unreadable_literal)] // golden f32 bit patterns and hashes from the official jar

use plank_data::blocks;
use plank_data::dimension::dimension_type;
use plank_data::registry;
use plank_types::ChunkPos;
use plank_world::{Chunk, ContainerKind};
use plank_worldgen::biome::BiomeSource;
use plank_worldgen::density::{
    ChunkNoise, DensityCompiler, DensityContext, DensityPos, NoiseGenerator,
};
use plank_worldgen::material::SurfaceGenerator;
use plank_worldgen::plains_biome_id;

/// `seed x y z <final_density bits> <chunk_surface_level bits>`: the centre, the 64-chunk ring
/// at x=1024, a point past it, the float path far out, and a corner of the world.
const DENSITY: &[(i64, i32, i32, i32, i32, i32)] = &[
    (0, 0, 0, 0, -1114026017, 0),
    (0, 0, 64, 0, -1123787808, 0),
    (0, 1024, 64, 0, -1091917141, 0),
    (0, 1030, 100, -8, -1091917141, 0),
    (0, 2000000, 64, 16, -1097087825, 0),
    (0, -29999984, 64, 29999984, -1094131619, 0),
    (1234567, 0, 0, 0, -1114026017, 0),
    (1234567, 0, 64, 0, -1130223449, 0),
    (1234567, 1024, 64, 0, -1106526197, 0),
    (1234567, 1030, 100, -8, -1091917141, 0),
    (1234567, 2000000, 64, 16, -1111438597, 0),
    (1234567, -29999984, 64, 29999984, -1108930438, 0),
    (-4172144997902289642, 0, 0, 0, -1114026017, 0),
    (-4172144997902289642, 0, 64, 0, -1114324208, 0),
    (-4172144997902289642, 1024, 64, 0, -1092763173, 0),
    (-4172144997902289642, 1030, 100, -8, -1091917141, 0),
    (-4172144997902289642, 2000000, 64, 16, -1106678516, 0),
    (
        -4172144997902289642,
        -29999984,
        64,
        29999984,
        -1110382979,
        0,
    ),
];

/// `named <id> x y z <bits>` for seed 1234567.
const NAMED: &[(&str, i32, i32, i32, i32)] = &[
    ("minecraft:end/islands", 0, 0, 0, 1058013184),
    ("minecraft:end/islands", 0, 64, 0, 1058013184),
    ("minecraft:end/islands", 1024, 64, 0, 1047409252),
    ("minecraft:end/islands", 1030, 100, -8, 1049886720),
    ("minecraft:end/islands", 2000000, 64, 16, 1042284544),
    ("minecraft:end/islands", -29999984, 64, 29999984, 1044862972),
    ("minecraft:end/sloped_cheese", 0, 0, 0, 1055723084),
    ("minecraft:end/sloped_cheese", 0, 64, 0, 1060188946),
    ("minecraft:end/sloped_cheese", 1024, 64, 0, 1050690705),
    ("minecraft:end/sloped_cheese", 1030, 100, -8, 1047022588),
    ("minecraft:end/sloped_cheese", 2000000, 64, 16, 1055336356),
    (
        "minecraft:end/sloped_cheese",
        -29999984,
        64,
        29999984,
        1053291561,
    ),
    ("minecraft:end/base_3d_noise", 0, 0, 0, -1110718766),
    ("minecraft:end/base_3d_noise", 0, 64, 0, 1040501834),
    ("minecraft:end/base_3d_noise", 1024, 64, 0, 1034202492),
    ("minecraft:end/base_3d_noise", 1030, 100, -8, -1115762672),
    ("minecraft:end/base_3d_noise", 2000000, 64, 16, 1050093476),
    (
        "minecraft:end/base_3d_noise",
        -29999984,
        64,
        29999984,
        1044942934,
    ),
];

/// `seed cx cz <biome cell hash> <centre biome at y=64>`: the central disc and its edge on
/// both axes and the diagonal, then one located chunk per outer biome.
const BIOMES: &[(i64, i32, i32, i64, &str)] = &[
    (0, 0, 0, -221177788683070683, "minecraft:the_end"),
    (0, 64, 0, -221177788683070683, "minecraft:the_end"),
    (0, 65, 0, 2018907095554691877, "minecraft:small_end_islands"),
    (0, 45, 45, -221177788683070683, "minecraft:the_end"),
    (0, 46, 46, -3762689180341705947, "minecraft:end_highlands"),
    (0, 45, 46, -3762689180341705947, "minecraft:end_highlands"),
    (0, 44, 47, -1151319009675709659, "minecraft:end_midlands"),
    (
        0,
        -46,
        -46,
        2018907095554691877,
        "minecraft:small_end_islands",
    ),
    (0, 46, -46, 988104495431011109, "minecraft:end_barrens"),
    (1234567, 0, 0, -221177788683070683, "minecraft:the_end"),
    (1234567, 64, 0, -221177788683070683, "minecraft:the_end"),
    (
        1234567,
        65,
        0,
        -3762689180341705947,
        "minecraft:end_highlands",
    ),
    (1234567, 45, 45, -221177788683070683, "minecraft:the_end"),
    (
        1234567,
        46,
        46,
        -3762689180341705947,
        "minecraft:end_highlands",
    ),
    (
        1234567,
        -46,
        46,
        -3762689180341705947,
        "minecraft:end_highlands",
    ),
    (
        1234567,
        -45,
        46,
        -1151319009675709659,
        "minecraft:end_midlands",
    ),
    (
        1234567,
        -46,
        -46,
        2018907095554691877,
        "minecraft:small_end_islands",
    ),
    (
        1234567,
        47,
        -44,
        988104495431011109,
        "minecraft:end_barrens",
    ),
];

/// `seed cx cz <block hash> <end stone count>` for the same chunks.
const SURFACE: &[(i64, i32, i32, i64, usize)] = &[
    (0, 0, 0, 1897081004672095770, 13549),
    (0, 64, 0, -1511796402006121691, 0),
    (0, 65, 0, -1511796402006121691, 0),
    (0, 45, 45, -7758640659136628937, 12224),
    (0, 46, 46, -2022988669383183457, 9724),
    (0, 45, 46, -3754775554180487418, 8963),
    (0, 44, 47, -5559467560282865085, 5964),
    (0, -46, -46, -1511796402006121691, 0),
    (0, 46, -46, -1511796402006121691, 0),
    (1234567, 0, 0, -3877317348729427559, 12736),
    (1234567, 64, 0, -7142955895680580066, 11157),
    (1234567, 65, 0, 6704622319118696165, 11190),
    (1234567, 45, 45, 7057790419688630243, 7122),
    (1234567, 46, 46, -5457403624089361117, 5690),
    (1234567, -46, 46, -1722803905991354878, 10991),
    (1234567, -45, 46, -6743442037563423207, 10020),
    (1234567, -46, -46, -1511796402006121691, 0),
    (1234567, 47, -44, -500155106474117715, 3314),
];

const NAMED_SEED: i64 = 1_234_567;

#[test]
fn end_density_points_match_vanilla_26_3() {
    for &(seed, x, y, z, density_bits, surface_bits) in DENSITY {
        let settings = DensityCompiler::new(seed)
            .compile_settings("minecraft:end")
            .unwrap();
        let pos = DensityPos::new(x, y, z);
        let router = settings.router();
        assert_eq!(
            router.final_density(pos).to_bits().cast_signed(),
            density_bits,
            "final density at seed {seed}, {pos:?}"
        );
        assert_eq!(
            router.chunk_surface_level(pos).to_bits().cast_signed(),
            surface_bits,
            "surface level at seed {seed}, {pos:?}"
        );
    }
    let settings = DensityCompiler::new(NAMED_SEED)
        .compile_settings("minecraft:end")
        .unwrap();
    for &(id, x, y, z, bits) in NAMED {
        let pos = DensityPos::new(x, y, z);
        let value = settings.router().sample_density(id, pos).unwrap();
        assert_eq!(value.to_bits().cast_signed(), bits, "{id} at {pos:?}");
    }
    // The router's erosion is the islands function, which the biome source reads.
    for &(id, x, y, z, bits) in NAMED
        .iter()
        .filter(|case| case.0 == "minecraft:end/islands")
    {
        let pos = DensityPos::new(x, y, z);
        let value = settings.router().sample("erosion", pos).unwrap();
        assert_eq!(
            value.to_bits().cast_signed(),
            bits,
            "erosion ({id}) at {pos:?}"
        );
    }
}

/// The oracle's biome hash: FNV-1a over each quart cell's biome name, sections bottom up and
/// y, z, x inside, each name followed by a 0xff byte.
fn biome_hash(chunk: &Chunk) -> i64 {
    let names = registry::synced_registry("minecraft:worldgen/biome").unwrap();
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for section in chunk.sections() {
        for y in 0..4 {
            for z in 0..4 {
                for x in 0..4 {
                    let id = section.biomes().get(ContainerKind::Biomes.index(x, y, z));
                    for byte in names.entry(id).unwrap().bytes() {
                        hash ^= u64::from(byte);
                        hash = hash.wrapping_mul(0x100_0000_01b3);
                    }
                    hash ^= 0xff;
                    hash = hash.wrapping_mul(0x100_0000_01b3);
                }
            }
        }
    }
    hash.cast_signed()
}

#[test]
fn end_biome_chunks_match_vanilla_26_3() {
    let end = dimension_type("minecraft:the_end").unwrap();
    let names = registry::synced_registry("minecraft:worldgen/biome").unwrap();
    let source = BiomeSource::the_end().unwrap();
    for &(seed, chunk_x, chunk_z, expected_hash, centre) in BIOMES {
        let settings = DensityCompiler::new(seed)
            .compile_settings("minecraft:end")
            .unwrap();
        let mut chunk = Chunk::empty(ChunkPos::new(chunk_x, chunk_z), end, plains_biome_id());
        source.fill_chunk(settings.router(), &mut chunk);
        let at_centre = source
            .biome_at(settings.router(), chunk_x * 4 + 2, 16, chunk_z * 4 + 2)
            .unwrap();
        assert_eq!(
            names.entry(at_centre).unwrap(),
            centre,
            "centre biome at seed {seed}, chunk {chunk_x},{chunk_z}"
        );
        assert_eq!(
            biome_hash(&chunk),
            expected_hash,
            "biome cells at seed {seed}, chunk {chunk_x},{chunk_z}"
        );
    }
}

#[test]
fn end_surface_chunks_match_vanilla_26_3() {
    let end = dimension_type("minecraft:the_end").unwrap();
    let end_stone = blocks::default_state("minecraft:end_stone").unwrap();
    let source = BiomeSource::the_end().unwrap();
    for &(seed, chunk_x, chunk_z, expected_hash, expected_end_stone) in SURFACE {
        // As the oracle: the final density sampled block by block through one noise chunk,
        // no aquifer, then the end's surface rule.
        let generator = NoiseGenerator::new(seed, "minecraft:end").unwrap();
        let settings = generator.settings();
        let pos = ChunkPos::new(chunk_x, chunk_z);
        let volume = settings.chunk_volume(pos, end.min_y, end.height).unwrap();
        let noise = ChunkNoise::new(settings, volume, DensityContext::EMPTY);
        let mut chunk = generator.fill_per_block(&noise, pos, end);
        source.fill_chunk(settings.router(), &mut chunk);
        let surface = SurfaceGenerator::new(seed, "minecraft:end", settings).unwrap();
        surface.apply_with(&mut chunk, &noise);

        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        let mut count = 0;
        for y in chunk.min_y()..chunk.min_y() + i32::try_from(chunk.height()).unwrap() {
            for z in 0..16 {
                for x in 0..16 {
                    let state = chunk.block(x, y, z);
                    hash ^= u64::from(state);
                    hash = hash.wrapping_mul(0x100_0000_01b3);
                    count += usize::from(state == end_stone);
                }
            }
        }
        assert_eq!(
            count, expected_end_stone,
            "end stone at seed {seed}, chunk {chunk_x},{chunk_z}"
        );
        assert_eq!(
            hash.cast_signed(),
            expected_hash,
            "blocks at seed {seed}, chunk {chunk_x},{chunk_z}"
        );
    }
}
