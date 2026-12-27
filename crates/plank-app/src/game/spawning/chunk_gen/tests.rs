//! The chunk-generation creature pass against the vanilla oracle (`testdata/chunkgen.txt`).

use std::collections::HashMap;

use plank_data::GameVersion;
use plank_game::loot::random::{LegacyRandom, RandomSource};
use plank_game::world::memory::MemoryWorld;
use plank_ports::ChunkGenerator;
use plank_types::{BlockPos, ChunkPos};
use plank_world::Chunk;
use plank_worldgen::pipeline::{GeneratorSpec, NoiseChunkGenerator};

use super::*;

/// The oracle lines (`SpawnGolden` `chunkgen` cases).
const ORACLE: &str = include_str!("../testdata/chunkgen.txt");

/// The 26.4 official-server creature passes (see the fixture header).
const ORACLE_26_4: &str = include_str!("../testdata/chunkgen_26_4.txt");

/// The official 26.3 server's creature passes in bamboo jungle (see the fixture header).
const ORACLE_BAMBOO: &str = include_str!("../testdata/chunkgen_bamboo.txt");

/// The same for the official 26.4 server.
const ORACLE_BAMBOO_26_4: &str = include_str!("../testdata/chunkgen_bamboo_26_4.txt");

/// The official 26.3 server's creature passes per biome (see the fixture header).
const ORACLE_BIOMES: &str = include_str!("../testdata/chunkgen_biomes.txt");

/// The same for the official 26.4 server.
const ORACLE_BIOMES_26_4: &str = include_str!("../testdata/chunkgen_biomes_26_4.txt");

/// The oracle's chunk: fixture x and z 0..15 at world 64..79.
const CHUNK: ChunkPos = ChunkPos::new(4, 4);

fn state(name: &str) -> u16 {
    plank_data::blocks::default_state(name).unwrap_or_else(|| panic!("unknown block {name}"))
}

/// Fills the fixture box `from..=to` (fixture coordinates, world = fixture + 64).
fn fill(world: &mut MemoryWorld, from: (i32, i32, i32), to: (i32, i32, i32), block: u16) {
    for x in from.0..=to.0 {
        for y in from.1..=to.1 {
            for z in from.2..=to.2 {
                world.put(BlockPos::new(64 + x, 64 + y, 64 + z), block);
            }
        }
    }
}

/// The oracle's level for `fixture`: plains, a 48×48 grass layer at fixture y −1, normal
/// difficulty at time 18000, mob spawning on.
fn fixture_world(fixture: &str) -> MemoryWorld {
    plank_mojang::testing::install_registries().expect("official server jar");
    let mut world = MemoryWorld::new();
    world.fill_biome(plank_game::environment::climate::biome_id("minecraft:plains").unwrap());
    fill(
        &mut world,
        (0, -1, 0),
        (47, -1, 47),
        state("minecraft:grass_block"),
    );
    if fixture == "chunkgen_mixed" {
        fill(
            &mut world,
            (0, -1, 0),
            (4, -1, 15),
            state("minecraft:glass"),
        );
        fill(&mut world, (6, -1, 0), (9, -1, 6), state("minecraft:stone"));
        fill(
            &mut world,
            (11, 1, 0),
            (15, 1, 15),
            // Distance and persistence do not change a leaf block's collision or light.
            state("minecraft:oak_leaves"),
        );
    }
    world.light_all();
    let mut environment = world.context_ref().environment;
    environment.difficulty = 2;
    environment.day_time = 18_000;
    world.set_environment(environment);
    world.context().rules.spawn_mobs = true;
    world
}

/// One oracle line.
struct Line<'a> {
    fixture: &'a str,
    seed: i64,
    mobs: &'a str,
    generation: &'a str,
    level: &'a str,
}

fn lines() -> Vec<Line<'static>> {
    ORACLE
        .lines()
        .filter(|line| line.starts_with("G "))
        .map(|line| {
            let tokens: Vec<&str> = line.split(' ').collect();
            let field = |key: &str| {
                tokens
                    .iter()
                    .find_map(|token| token.strip_prefix(key))
                    .unwrap_or_else(|| panic!("{key} missing: {line}"))
            };
            Line {
                fixture: tokens[1],
                seed: tokens[4].parse().unwrap(),
                mobs: field("mobs="),
                generation: field("gr="),
                level: field("lr="),
            }
        })
        .collect()
}

fn describe(spawn: &GeneratedSpawn) -> String {
    let name = plank_game::entity::types::type_name(spawn.type_id).unwrap_or("?");
    format!(
        "{}@{:x},{:x},{:x},{:x}",
        name.trim_start_matches("minecraft:"),
        spawn.pos.x.to_bits(),
        spawn.pos.y.to_bits(),
        spawn.pos.z.to_bits(),
        spawn.yaw.to_bits()
    )
}

/// M11b CG: every member, position and yaw of the probability loop, the four-attempt retries
/// (an in-place retry after a collision or a failed rule, a move after a refused position) and
/// the edge redraws match vanilla, with the generation random left where vanilla leaves it;
/// the level random too when every member is a simulated kind.
#[test]
fn m11b_chunk_gen_matches_the_vanilla_oracle() {
    let lines = lines();
    assert!(lines.len() >= 20, "oracle data is incomplete");
    let mut checked_level = 0;
    for line in &lines {
        let mut world = fixture_world(line.fixture);
        let mut generation = LegacyRandom::new(line.seed);
        let mut level = LegacyRandom::new(line.seed.wrapping_add(1000));
        let placed = spawn_creatures(&mut world, CHUNK, &mut generation, &mut level);
        let described: Vec<String> = placed.iter().map(describe).collect();
        let context = format!("{} seed {}", line.fixture, line.seed);
        assert_eq!(described.join(";"), line.mobs, "{context}");
        assert_eq!(
            format!("{:x}", generation.next_long()),
            line.generation,
            "{context}: generation random"
        );
        if placed.iter().all(|spawn| spawn.added) {
            checked_level += 1;
            assert_eq!(
                format!("{:x}", level.next_long()),
                line.level,
                "{context}: level random"
            );
        }
        let added = placed.iter().filter(|spawn| spawn.added).count();
        assert_eq!(world.context_ref().entities.len(), added, "{context}");
    }
    assert!(checked_level > 0);
}

/// M11b CG: a supported member enters through `finalizeSpawn(CHUNK_GEN)` and the
/// `entity.spawn` hook with the chunk-generation reason, and the live level random is not
/// drawn from (the region random is).
#[test]
fn m11b_chunk_gen_spawns_with_the_chunk_gen_reason_and_keeps_the_level_random() {
    let line = lines()
        .into_iter()
        .find(|line| line.mobs.starts_with("chicken@"))
        .expect("a chicken pack in the oracle");
    let mut world = fixture_world(line.fixture);
    world.context().hooks =
        std::sync::Arc::new(plank_game::hooks::recording::RecordingHooks::new());
    world.context().random = LegacyRandom::new(99);
    let mut expected = LegacyRandom::new(99);
    let mut generation = LegacyRandom::new(line.seed);
    let mut level = LegacyRandom::new(line.seed.wrapping_add(1000));
    let placed = spawn_creatures(&mut world, CHUNK, &mut generation, &mut level);
    assert!(placed.iter().all(|spawn| spawn.added));
    assert_eq!(world.context().random.next_long(), expected.next_long());
    let spawned = world
        .context_ref()
        .events
        .observed
        .iter()
        .filter(|event| {
            matches!(
                event,
                plank_game::hooks::Observed::EntitySpawned {
                    reason: SpawnReason::ChunkGen,
                    ..
                }
            )
        })
        .count();
    assert_eq!(spawned, placed.len());
}

/// M11b CG: no pass without `spawn_mobs`, and no draw either.
#[test]
fn m11b_chunk_gen_needs_spawn_mobs() {
    let mut world = fixture_world("chunkgen_grass");
    world.context().rules.spawn_mobs = false;
    let line = lines()
        .into_iter()
        .find(|line| line.mobs.contains('@'))
        .unwrap();
    let mut generation = LegacyRandom::new(line.seed);
    let mut untouched = LegacyRandom::new(line.seed);
    let mut level = LegacyRandom::new(0);
    assert!(spawn_creatures(&mut world, CHUNK, &mut generation, &mut level).is_empty());
    assert_eq!(generation.next_long(), untouched.next_long());
    assert!(world.context_ref().entities.is_empty());
}

/// `setDecorationSeed`: the legacy seed of the chunk's corner.
#[test]
fn m11b_chunk_gen_decoration_seed() {
    // Two `nextLong`s of the world seed's legacy random, made odd, weigh the corner.
    let seed = 12_345_i64;
    let mut root = LegacyRandom::new(seed);
    let a = root.next_long() | 1;
    let b = root.next_long() | 1;
    let chunk = ChunkPos::new(-3, 7);
    let expected = (-48_i64)
        .wrapping_mul(a)
        .wrapping_add(112_i64.wrapping_mul(b))
        ^ seed;
    assert_eq!(
        decoration_random(seed, chunk).next_long(),
        LegacyRandom::new(expected).next_long()
    );
}

/// One line of a generated-chunk oracle: a generated chunk and the official creature pass over it.
struct Line26<'a> {
    dimension: &'a str,
    seed: i64,
    chunk: ChunkPos,
    biome: &'a str,
    mid_biome: &'a str,
    mobs: &'a str,
}

fn lines_of(oracle: &'static str) -> Vec<Line26<'static>> {
    oracle
        .lines()
        .filter(|line| line.starts_with("G "))
        .map(|line| {
            let tokens: Vec<&str> = line.split(' ').collect();
            let field = |key: &str| {
                tokens
                    .iter()
                    .find_map(|token| token.strip_prefix(key))
                    .unwrap_or_else(|| panic!("{key} missing: {line}"))
            };
            Line26 {
                dimension: tokens[1],
                seed: tokens[2].parse().unwrap(),
                chunk: ChunkPos::new(tokens[3].parse().unwrap(), tokens[4].parse().unwrap()),
                biome: tokens[5],
                mid_biome: tokens[6],
                mobs: field("mobs="),
            }
        })
        .collect()
}

/// The name of a generated chunk's biome: chunks hold the ids of the canonical release in
/// every mode.
fn biome_name(id: u32) -> &'static str {
    plank_data::registry::synced_registry_for(GameVersion::V26_4, "minecraft:worldgen/biome")
        .unwrap()
        .entries[usize::try_from(id).unwrap()]
}

/// The variant keys of an entity compound in the fixture's spelling.
fn variant_of(compound: &plank_nbt::Compound) -> String {
    let mut parts = Vec::new();
    if let Some(value) = compound.string("variant") {
        parts.push(format!("variant={value}"));
    }
    if let Some(value) = compound.string("sound_variant") {
        parts.push(format!("sound={value}"));
    }
    if let Some(value) = compound.byte("Color") {
        parts.push(format!("color={value}"));
    }
    if let Some(value) = compound.int("RabbitType") {
        parts.push(format!("rabbit={value}"));
    }
    if parts.is_empty() {
        "-".to_owned()
    } else {
        parts.join("+")
    }
}

/// One passed member as kind@x,y,z,yaw (hex bits)|variant.
fn describe_compound(compound: &plank_nbt::Compound) -> String {
    let kind = compound.string("id").expect("entity id");
    let pos = compound.numbers("Pos").expect("entity Pos");
    let rotation = compound.numbers("Rotation").expect("entity Rotation");
    let x = pos[0].to_bits();
    let y = pos[1].to_bits();
    let z = pos[2].to_bits();
    #[allow(clippy::cast_possible_truncation)]
    let yaw = (rotation[0] as f32).to_bits();
    format!("{kind}@{x:x},{y:x},{z:x},{yaw:x}|{}", variant_of(compound))
}

/// One passed member with, behind `^`, the fields only the per-biome oracle names: the age,
/// the looks of the other kinds and the passengers.
fn describe_with_looks(compound: &plank_nbt::Compound) -> String {
    let numbers = [
        "Age",
        "Variant",
        "Strength",
        "IsScreamingGoat",
        "HasLeftHorn",
        "HasRightHorn",
    ];
    let mut looks: Vec<String> = numbers
        .into_iter()
        .filter_map(|key| compound.int(key).map(|value| format!("{key}={value}")))
        .collect();
    for key in ["MainGene", "HiddenGene", "Type"] {
        if let Some(value) = compound.string(key) {
            looks.push(format!("{key}={value}"));
        }
    }
    for passenger in compound.list("Passengers").unwrap_or_default() {
        let plank_nbt::Tag::Compound(passenger) = passenger else {
            panic!("a passenger is a compound");
        };
        looks.push(format!("rider={}", passenger.string("id").unwrap_or("")));
    }
    let described = describe_compound(compound);
    if looks.is_empty() {
        described
    } else {
        format!("{described}^{}", looks.join("+"))
    }
}

/// Generates the chunks of an official-server oracle in `version`, runs the creature pass
/// over them and requires the corner and y-0 biomes and every member, as `describe` writes
/// it, to be the oracle's.
fn assert_matches_the_official_server(
    version: GameVersion,
    lines: &[Line26<'_>],
    describe: fn(&plank_nbt::Compound) -> String,
) {
    plank_mojang::testing::install_templates().expect("official server jar");
    plank_data::game_data::with_version(version, || {
        let mut generators: HashMap<(&str, i64), NoiseChunkGenerator> = HashMap::new();
        let mut failures = Vec::new();
        for line in lines {
            let generator = generators
                .entry((line.dimension, line.seed))
                .or_insert_with(|| {
                    let spec = match line.dimension {
                        "minecraft:overworld" => GeneratorSpec::overworld(),
                        "minecraft:the_nether" => GeneratorSpec::nether(),
                        _ => GeneratorSpec::end(),
                    }
                    .unwrap();
                    NoiseChunkGenerator::new(line.seed, spec).unwrap()
                });
            let dimension = generator.dimension();
            let chunks = generator.decorate_around(line.chunk, dimension, None, "", None);
            let mut lit: HashMap<ChunkPos, Chunk> = HashMap::new();
            let mut order = Vec::with_capacity(9);
            for dz in -1..=1 {
                for dx in -1..=1 {
                    let pos = ChunkPos::new(line.chunk.x + dx, line.chunk.z + dz);
                    let mut chunk = chunks[&pos].chunk.clone();
                    chunk.put_light(plank_world::ChunkLight::null(dimension.section_count() + 2));
                    lit.insert(pos, chunk);
                    order.push(pos);
                }
            }
            let mut engine = plank_world::light::LightEngine::new();
            crate::game::light::light_in_order(&mut engine, &mut lit, dimension, &order);
            let center = &lit[&line.chunk];
            let max_y = dimension.min_y + dimension.height - 1;
            let corner = biome_name(center.biome_at(
                line.chunk.min_block_x(),
                max_y,
                line.chunk.min_block_z(),
            ));
            let mid = biome_name(center.biome_at(
                line.chunk.min_block_x() + 8,
                0,
                line.chunk.min_block_z() + 8,
            ));
            let level = PregenLevel {
                seed: line.seed,
                difficulty: 1,
                spawn_mobs: true,
                sea_level: generator.sea_level(),
            };
            // The end's noise settings disable mob generation, so it has no pass at all;
            // the official server still lists the chunks as having placed nothing.
            let compounds = match generator.creature_spawn_random(line.chunk) {
                Some(region) => pregenerated_creatures(&lit, dimension, line.chunk, level, region),
                None => Vec::new(),
            };
            let passed: Vec<String> = compounds.iter().map(describe).collect();
            let context = format!(
                "{} seed {} chunk {},{}, corner {corner} (expected {}), y0 {mid} (expected {})",
                line.dimension, line.seed, line.chunk.x, line.chunk.z, line.biome, line.mid_biome
            );
            if passed.join(";") != line.mobs {
                failures.push(format!(
                    "{context}:\n  ours     {}\n  official {}",
                    passed.join(";"),
                    line.mobs
                ));
            }
            if corner != line.biome || mid != line.mid_biome {
                failures.push(format!("{context}: generated chunk biomes differ"));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    });
}

/// M11b C2: the 26.4 chunk-generation creature pass over real generated chunks matches the
/// official 26.4 server: corner and y-0 biomes, count, kind, position, yaw and variant of
/// every member, for forest, snowy, swamp, ice caves under the surface, nether, end and
/// chunks where the pass runs and adds nothing.
#[test]
fn m11b_chunk_gen_matches_the_official_26_4_server() {
    let lines = lines_of(ORACLE_26_4);
    assert!(lines.len() >= 20, "oracle data is incomplete");
    assert_matches_the_official_server(GameVersion::V26_4, &lines, describe_compound);
}

/// The pass in bamboo jungle, where bamboo's offset collision box obstructs placements
/// (pandas and every other kind without a rule of its own), against the official 26.3 and
/// 26.4 servers.
#[test]
fn m11b_chunk_gen_matches_the_official_servers_in_bamboo_jungle() {
    for (version, oracle) in [
        (GameVersion::V26_3, ORACLE_BAMBOO),
        (GameVersion::V26_4, ORACLE_BAMBOO_26_4),
    ] {
        let lines = lines_of(oracle);
        let pandas = lines
            .iter()
            .filter(|line| line.mobs.contains("minecraft:panda@"))
            .count();
        assert!(
            pandas >= 10,
            "oracle data is incomplete: {pandas} panda chunks"
        );
        assert_matches_the_official_server(version, &lines, describe_compound);
    }
}

/// The pass over the biomes of the overworld and the nether that list creatures or water
/// mobs, against the official 26.3 and 26.4 servers; in the badlands and the savanna with
/// armadillos, which stand on more than grass.
#[test]
fn m11b_chunk_gen_matches_the_official_servers_by_biome() {
    for (version, oracle) in [
        (GameVersion::V26_3, ORACLE_BIOMES),
        (GameVersion::V26_4, ORACLE_BIOMES_26_4),
    ] {
        let lines = lines_of(oracle);
        for biome in ["badlands", "eroded_badlands", "wooded_badlands", "savanna"] {
            let biome = format!("minecraft:{biome}");
            assert!(
                lines
                    .iter()
                    .any(|line| line.biome == biome && line.mobs.contains("minecraft:armadillo@")),
                "oracle data is incomplete: no armadillo in {biome}"
            );
        }
        assert_matches_the_official_server(version, &lines, describe_with_looks);
    }
}

/// M11d SK-M S2: a D1 kind without a codec has no behaviour yet, so it keeps the pre-seam
/// generic path: no type-rule call, the yaw draw and a static `GeneratedSpawn`. HA's horse,
/// packages land one by one, so the first D1 kind still without a codec covers the fallback
/// (none left ends the check).
#[test]
fn m11d_chunk_gen_pre_codec_d1_keeps_the_generic_fallback() {
    let Some(polar_bear) = [
        "panda",
        "sniffer",
        "allay",
        "happy_ghast",
        "nautilus",
        "dolphin",
        "mooshroom",
        "copper_golem",
    ]
    .into_iter()
    .filter_map(|name| plank_game::entity::types::type_id(&format!("minecraft:{name}")))
    .find(|&id| !plank_game::entity::mob::species::Species::for_type(id).has_runtime_codec()) else {
        return;
    };
    let entry = SpawnEntry {
        type_id: polar_bear,
        weight: 1,
        min_count: 1,
        max_count: 1,
    };
    let mut world = fixture_world("chunkgen_plain");
    let mut generation = LegacyRandom::new(7);
    let mut expected = LegacyRandom::new(7);
    let mut level = LegacyRandom::new(11);
    let mut group = spawn::SpawnGroupData::default();
    let attempt = attempt(
        &mut world,
        CHUNK,
        entry,
        (64, 64),
        &mut generation,
        &mut level,
        &mut group,
    );
    let Attempt::Placed(spawned) = attempt else {
        panic!("a pre-codec D1 kind keeps the static spawn fallback");
    };
    assert_eq!(spawned.type_id, polar_bear);
    assert!(!spawned.added);
    let yaw = expected.next_float() * 360.0;
    assert_eq!(spawned.yaw.to_bits(), yaw.to_bits());
    assert_eq!(
        generation.next_long(),
        expected.next_long(),
        "only the yaw draw was consumed"
    );
}
