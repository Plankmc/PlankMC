//! The chunk-generation creature pass against the vanilla oracle (`testdata/chunkgen.txt`).

use plank_game::loot::random::{LegacyRandom, RandomSource};
use plank_game::world::memory::MemoryWorld;
use plank_types::{BlockPos, ChunkPos};

use super::*;

/// The oracle lines (`SpawnGolden` `chunkgen` cases).
const ORACLE: &str = include_str!("../testdata/chunkgen.txt");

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
