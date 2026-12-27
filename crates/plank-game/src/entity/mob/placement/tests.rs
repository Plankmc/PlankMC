//! M11b placement and registry-backed spawn data.

use plank_data::entities::MobCategory;
use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::mob::spawn;
use crate::entity::mob::spawn_data::{
    PotentialCalculator, SpawnCost, biome_spawn_cost, biome_spawns, creature_spawn_probability,
    structure_override,
};
use crate::entity::mob::species::Species;
use crate::entity::types::type_id;
use crate::loot::random::LegacyRandom;
use crate::util::java_random::JavaRandom;
use crate::world::memory::MemoryWorld;

fn ty(name: &str) -> i32 {
    type_id(&format!("minecraft:{name}")).unwrap()
}

fn state(name: &str) -> u16 {
    plank_data::blocks::default_state(&format!("minecraft:{name}")).unwrap()
}

fn floor_world() -> MemoryWorld {
    let mut world = MemoryWorld::new();
    for x in 0..16 {
        for z in 0..16 {
            world.put(BlockPos::new(x, -1, z), state("stone"));
        }
    }
    world
}

#[test]
fn m11b_placement_types_and_fixture_columns_match_the_oracle() {
    let ground = [
        "zombie",
        "husk",
        "skeleton",
        "cow",
        "chicken",
        "armadillo",
        "creeper",
        "spider",
        "cave_spider",
        "enderman",
        "slime",
        "witch",
        "pig",
        "sheep",
        "bat",
    ];
    let water = [
        "squid",
        "glow_squid",
        "cod",
        "salmon",
        "pufferfish",
        "tropical_fish",
    ];
    for name in ground {
        assert_eq!(placement_for(ty(name)), Placement::OnGround, "{name}");
    }
    for name in water {
        assert_eq!(placement_for(ty(name)), Placement::InWater, "{name}");
    }

    let mut world = floor_world();
    let at = BlockPos::new(8, 0, 8);
    assert!(check_position(
        &world,
        ty("zombie"),
        Placement::OnGround,
        at
    ));
    assert!(!check_position(&world, ty("cod"), Placement::InWater, at));
    assert!(check_position(
        &world,
        ty("zombie"),
        Placement::NoRestrictions,
        at
    ));

    for x in 4..=12 {
        for y in 0..=3 {
            for z in 4..=12 {
                world.put(BlockPos::new(x, y, z), state("water"));
            }
        }
    }
    let water_at = BlockPos::new(8, 1, 8);
    assert!(check_position(
        &world,
        ty("cod"),
        Placement::InWater,
        water_at
    ));
    assert!(!check_position(
        &world,
        ty("zombie"),
        Placement::OnGround,
        water_at
    ));

    world.put(BlockPos::new(6, 1, 6), state("lava"));
    assert!(check_position(
        &world,
        ty("zombie"),
        Placement::InLava,
        BlockPos::new(6, 1, 6)
    ));
    world.put(BlockPos::new(12, 0, 12), state("stone"));
    assert!(!check_position(
        &world,
        ty("zombie"),
        Placement::OnGround,
        BlockPos::new(12, 0, 12)
    ));
}

#[test]
fn m11b_placement_rejects_dangerous_signal_solid_and_fluid_blocks() {
    let at = BlockPos::new(8, 0, 8);
    for bad in ["magma_block", "wither_rose", "stone", "water", "lever"] {
        let mut world = floor_world();
        world.put(at, state(bad));
        assert!(
            !check_position(&world, ty("zombie"), Placement::OnGround, at),
            "{bad}"
        );
    }
}

#[test]
fn m11b_placement_top_uses_motion_blocking_no_leaves() {
    let mut world = floor_world();
    world.put(BlockPos::new(3, 4, 5), state("stone"));
    world.put(BlockPos::new(3, 6, 5), state("oak_leaves"));
    assert_eq!(
        top_position(&world, ty("zombie"), Placement::OnGround, 3, 5),
        BlockPos::new(3, 5, 5)
    );
}

#[test]
fn m11b_placement_seeded_rules_cover_every_m11b_type_from_the_oracle() {
    let mut world = floor_world();
    let mut environment = world.context_ref().environment;
    environment.difficulty = 2;
    environment.day_time = 18_000;
    environment.sky_darken = 11;
    world.set_environment(environment);
    let at = BlockPos::new(8, 0, 8);
    let rules = [
        ("zombie", [true, false]),
        ("husk", [true, false]),
        ("skeleton", [true, false]),
        ("cow", [false, false]),
        ("chicken", [false, false]),
        ("armadillo", [false, false]),
        ("creeper", [true, false]),
        ("spider", [true, false]),
        ("cave_spider", [true, false]),
        ("enderman", [true, false]),
        ("slime", [false, false]),
        ("witch", [true, false]),
        ("pig", [false, false]),
        ("sheep", [false, false]),
        ("squid", [false, false]),
        ("glow_squid", [false, false]),
        ("cod", [false, false]),
        ("salmon", [false, false]),
        ("pufferfish", [false, false]),
        ("tropical_fish", [false, false]),
        ("bat", [false, false]),
    ];
    for (name, expected) in rules {
        let mut seed0 = LegacyRandom::new(0);
        let mut seed1 = LegacyRandom::new(1);
        assert_eq!(
            check_type_rule(&world, ty(name), SpawnReason::Natural, at, &mut seed0),
            expected[0],
            "{name}, seed 0",
        );
        assert_eq!(
            check_type_rule(&world, ty(name), SpawnReason::Natural, at, &mut seed1),
            expected[1],
            "{name}, seed 1",
        );
    }
}

#[test]
fn m11b_placement_mob_rule_and_obstruction_match_fixture_columns() {
    let world = floor_world();
    let at = Vec3::new(8.5, 0.0, 8.5);
    let mut e = JavaRandom::new(1000);
    let zombie = spawn::construct(1, ty("zombie"), at, &mut e);
    let mut random = LegacyRandom::new(1000);
    assert!(check_mob_rule(
        &world,
        &zombie,
        SpawnReason::Natural,
        &mut random
    ));
    assert!(check_obstruction(&world, &zombie));

    let mut e = JavaRandom::new(1000);
    let cow = spawn::construct(2, ty("cow"), at, &mut e);
    let mut random = LegacyRandom::new(1000);
    assert!(!check_mob_rule(
        &world,
        &cow,
        SpawnReason::Natural,
        &mut random
    ));
    assert!(check_obstruction(&world, &cow));

    let mut water = floor_world();
    for x in 4..=12 {
        for y in 0..=3 {
            for z in 4..=12 {
                water.put(BlockPos::new(x, y, z), state("water"));
            }
        }
    }
    let mut e = JavaRandom::new(1000);
    let fish = spawn::construct(3, ty("cod"), Vec3::new(8.5, 1.0, 8.5), &mut e);
    assert!(check_obstruction(&water, &fish));
    let mut e = JavaRandom::new(1000);
    let wet_zombie = spawn::construct(4, ty("zombie"), Vec3::new(8.5, 1.0, 8.5), &mut e);
    assert!(!check_obstruction(&water, &wet_zombie));
}

#[test]
fn m11b_spawn_data_decodes_registry_entries_costs_and_overrides() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let plains = plank_data::registry::synced_registry("minecraft:worldgen/biome")
        .unwrap()
        .id_of("minecraft:plains")
        .unwrap();
    let creatures = biome_spawns(plains, MobCategory::Creature);
    assert_eq!(
        creatures
            .iter()
            .take(4)
            .map(|entry| (
                entry.type_id,
                entry.weight,
                entry.min_count,
                entry.max_count
            ))
            .collect::<Vec<_>>(),
        vec![
            (ty("sheep"), 12, 4, 4),
            (ty("pig"), 10, 4, 4),
            (ty("chicken"), 10, 4, 4),
            (ty("cow"), 8, 4, 4),
        ]
    );
    assert_eq!(creature_spawn_probability(plains), 0.1);

    let soul_sand_valley = plank_data::registry::synced_registry("minecraft:worldgen/biome")
        .unwrap()
        .id_of("minecraft:soul_sand_valley")
        .unwrap();
    assert_eq!(
        biome_spawn_cost(soul_sand_valley, ty("skeleton")),
        Some(SpawnCost {
            energy_budget: 0.15,
            charge: 0.7,
        })
    );

    let hut = structure_override("minecraft:swamp_hut", MobCategory::Monster).unwrap();
    assert!(hut.spawns.iter().any(|entry| entry.type_id == ty("witch")));
    let ancient = structure_override("minecraft:ancient_city", MobCategory::Monster).unwrap();
    assert!(ancient.spawns.is_empty());
}

#[test]
fn m11b_spawn_potential_handles_zero_infinity_two_charges_and_equality() {
    let mut potential = PotentialCalculator::default();
    let origin = BlockPos::new(0, 0, 0);
    let cost = SpawnCost {
        energy_budget: 1.0,
        charge: 2.0,
    };
    assert_eq!(potential.potential_at(origin, 0.0), 0.0);
    potential.add(origin, 1.0);
    assert!(potential.potential_at(origin, 1.0).is_infinite());
    potential.add(BlockPos::new(0, 0, 16), 1.0);
    assert_eq!(potential.potential_at(BlockPos::new(0, 0, 8), 2.0), 0.5);
    assert!(potential.within_budget(BlockPos::new(0, 0, 8), cost));
    assert!(!potential.within_budget(
        BlockPos::new(0, 0, 8),
        SpawnCost {
            energy_budget: 0.5 - f64::EPSILON,
            ..cost
        }
    ));
}

/// M11d SK-M S2: a D1 kind without a codec has no behaviour yet, so the standard spawner
/// must refuse it as the pre-seam generic type did. HA's horse, HC's four horse-family kinds
/// and LL's llamas have all landed since (their codecs and type rules exist), so a
/// still-opaque kind of the family (the polar bear) covers the refusal.
///
/// The old "opaque C1 kind keeps its old answer" example was the zombie nautilus; M11d NT
/// gave it its codec, and every C1 kind is coded now, so that assertion was dropped.
#[test]
fn m11d_placement_pre_codec_d1_is_refused_by_the_standard_spawner() {
    // Whichever D1 kinds still have no codec (packages land one by one; none left ends the check).
    let opaque_d1: Vec<&str> = [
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
    .filter(|name| !Species::for_type(ty(name)).has_runtime_codec())
    .collect();
    let world = floor_world();
    for name in opaque_d1 {
        let mut e = JavaRandom::new(1000);
        let entity = spawn::construct(1, ty(name), Vec3::new(8.5, 0.0, 8.5), &mut e);
        let mut random = LegacyRandom::new(1000);
        assert!(
            !check_mob_rule(&world, &entity, SpawnReason::Spawner, &mut random),
            "{name}: a standard spawner refuses an opaque D1 kind"
        );
    }
    // The gate classifier: the pre-codec D1 skips it, a coded species keeps it.
    // HA's horse and LL's llamas have landed: they now have a type rule.
    assert!(has_type_rule(&Species::for_type(ty("horse"))));
    assert!(has_type_rule(&Species::for_type(ty("llama"))));
    assert!(has_type_rule(&Species::for_type(ty("trader_llama"))));
    assert!(has_type_rule(&Species::for_type(ty("zombie_nautilus"))));
    assert!(has_type_rule(&Species::for_type(ty("cow"))));
}

/// MV-B2: 26.4 gives the stray `Monster.checkColdVariantSpawnRules`, so the cold-variant
/// underground biome accepts it without the open-sky check; 26.3 keeps the sky-only rule.
#[test]
fn mv_b2_stray_reads_the_cold_variant_biome_only_in_26_4() {
    use plank_data::{GameVersion, game_data};

    let mut world = floor_world();
    let mut environment = world.context_ref().environment;
    environment.difficulty = 2;
    environment.day_time = 18_000;
    environment.sky_darken = 11;
    world.set_environment(environment);
    // A roof: the column over the spawn has no open sky.
    for x in 0..16 {
        for z in 0..16 {
            world.put(BlockPos::new(x, 5, z), state("stone"));
        }
    }
    let ice_caves = plank_data::registry::synced_registry("minecraft:worldgen/biome")
        .unwrap()
        .id_of("minecraft:ice_caves")
        .unwrap();
    world.fill_biome(ice_caves);
    // A lit chunk with no sky light: the column is covered.
    let chunk_pos = plank_types::ChunkPos::new(0, 0);
    let count = world.chunk(chunk_pos).unwrap().light().len();
    let dark = vec![plank_world::LightNibble::Init(plank_world::LightLayer::filled(0)); count];
    world.set_chunk_light(
        chunk_pos,
        plank_world::ChunkLight::new(plank_world::LightOrigin::Computed, dark.clone(), dark),
    );
    let at = BlockPos::new(8, 0, 8);
    let mut seed = LegacyRandom::new(0);
    assert!(!check_type_rule(
        &world,
        ty("stray"),
        SpawnReason::Natural,
        at,
        &mut seed
    ));
    game_data::with_version(GameVersion::V26_4, || {
        let mut seed = LegacyRandom::new(0);
        assert!(check_type_rule(
            &world,
            ty("stray"),
            SpawnReason::Natural,
            at,
            &mut seed
        ));
    });
}

/// The whole registered placement table (`SpawnPlacements` of both versions): every mob
/// type's placement type and heightmap. Unregistered types read the default
/// `NO_RESTRICTIONS` with `MOTION_BLOCKING_NO_LEAVES`; the two `MOTION_BLOCKING`
/// registrations are the ocelot and the parrot.
#[test]
#[allow(clippy::too_many_lines, reason = "one table row per registered type")]
fn placement_table_matches_spawn_placements_for_every_mob() {
    use plank_world::HeightmapKind;
    let on_ground = [
        "armadillo",
        "bat",
        "blaze",
        "bogged",
        "breeze",
        "camel",
        "camel_husk",
        "cat",
        "cave_spider",
        "chicken",
        "cow",
        "creaking",
        "creeper",
        "donkey",
        "ender_dragon",
        "enderman",
        "endermite",
        "frog",
        "frostbite",
        "ghast",
        "giant",
        "goat",
        "happy_ghast",
        "hoglin",
        "horse",
        "husk",
        "iron_golem",
        "llama",
        "magma_cube",
        "mooshroom",
        "mule",
        "ocelot",
        "parched",
        "parrot",
        "pig",
        "piglin",
        "pillager",
        "polar_bear",
        "rabbit",
        "ravager",
        "sheep",
        "silverfish",
        "skeleton",
        "skeleton_horse",
        "slime",
        "snow_golem",
        "spider",
        "stray",
        "sulfur_cube",
        "turtle",
        "villager",
        "wandering_trader",
        "witch",
        "wither",
        "wither_skeleton",
        "wolf",
        "zoglin",
        "zombie",
        "zombie_horse",
        "zombie_villager",
        "zombified_piglin",
    ];
    let in_water = [
        "axolotl",
        "cod",
        "dolphin",
        "drowned",
        "elder_guardian",
        "glow_squid",
        "guardian",
        "nautilus",
        "pufferfish",
        "salmon",
        "squid",
        "tropical_fish",
    ];
    let no_restrictions = [
        "allay",
        "bee",
        "copper_golem",
        "evoker",
        "fox",
        "illusioner",
        "panda",
        "phantom",
        "piglin_brute",
        "shulker",
        "sniffer",
        "tadpole",
        "trader_llama",
        "vex",
        "vindicator",
        "warden",
        "zombie_nautilus",
    ];
    for name in on_ground {
        let placement = placement_for(ty(name));
        assert_eq!(placement, Placement::OnGround, "{name} placement");
        let heightmap = if matches!(name, "ocelot" | "parrot") {
            HeightmapKind::MotionBlocking
        } else {
            HeightmapKind::MotionBlockingNoLeaves
        };
        assert_eq!(
            heightmap_for(ty(name), placement),
            heightmap,
            "{name} heightmap"
        );
    }
    for name in in_water {
        let placement = placement_for(ty(name));
        assert_eq!(placement, Placement::InWater, "{name} placement");
        assert_eq!(
            heightmap_for(ty(name), placement),
            HeightmapKind::MotionBlockingNoLeaves,
            "{name} heightmap"
        );
    }
    assert_eq!(placement_for(ty("strider")), Placement::InLava, "strider");
    for name in no_restrictions {
        let placement = placement_for(ty(name));
        assert_eq!(placement, Placement::NoRestrictions, "{name} placement");
        assert_eq!(
            heightmap_for(ty(name), placement),
            HeightmapKind::MotionBlockingNoLeaves,
            "{name} heightmap"
        );
    }
}

/// The fox keeps the official `NO_RESTRICTIONS` position gate: a candidate under a solid
/// overhang passes, where the on-ground test wants both blocks passable.
#[test]
fn fox_position_gate_has_no_restrictions() {
    let mut world = floor_world();
    let at = BlockPos::new(8, 0, 8);
    world.put(BlockPos::new(8, 1, 8), state("stone"));
    for name in ["fox", "trader_llama"] {
        assert!(
            check_position(&world, ty(name), placement_for(ty(name)), at),
            "{name} under the overhang"
        );
    }
}

/// The official default obstruction check refuses liquid anywhere in the mob's box for
/// every mob without an override, the panda included: its `NO_RESTRICTIONS` placement says
/// nothing about the check. The same rule serves the generation-region check.
#[test]
fn spawn_obstruction_liquid_test_applies_to_the_panda() {
    let mut world = floor_world();
    let at = Vec3::new(8.5, 0.0, 8.5);
    let mut e = JavaRandom::new(1000);
    let panda = spawn::construct(1, ty("panda"), at, &mut e);
    assert!(check_obstruction(&world, &panda), "dry ground");
    assert!(
        check_spawn_obstruction_in_generation(&world, &panda),
        "dry ground, generation"
    );

    // Shallow water in the neighbouring column the panda's box reaches into.
    world.put(BlockPos::new(9, 0, 8), state("water"));
    assert!(!check_obstruction(&world, &panda), "liquid in the box");
    assert!(
        !check_spawn_obstruction_in_generation(&world, &panda),
        "liquid in the box, generation"
    );
}

/// The ocelot's own obstruction override: unobstructed, no liquid, not below sea level,
/// and grass block or leaves under it.
#[test]
fn spawn_obstruction_ocelot_wants_grass_or_leaves_below() {
    let mut world = floor_world();
    world.set_sea_level(-63);
    let at = Vec3::new(8.5, 0.0, 8.5);
    let mut e = JavaRandom::new(1000);
    let ocelot = spawn::construct(1, ty("ocelot"), at, &mut e);
    assert!(
        !check_obstruction(&world, &ocelot),
        "stone under the ocelot"
    );
    world.put(BlockPos::new(8, -1, 8), state("grass_block"));
    assert!(check_obstruction(&world, &ocelot), "grass under the ocelot");
    assert!(
        check_spawn_obstruction_in_generation(&world, &ocelot),
        "grass under the ocelot, generation"
    );
}

/// Gates audit: brittle ice (26.4) accepts only polar bears as a spawn floor, like ice and
/// frosted ice; packed ice accepts monsters.
#[test]
fn gates_monsters_do_not_spawn_on_brittle_ice() {
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        let at = BlockPos::new(8, 64, 8);
        for (floor, expected) in [("packed_ice", true), ("ice", false), ("brittle_ice", false)] {
            let mut world = MemoryWorld::new();
            world.put(BlockPos::new(8, 63, 8), state(floor));
            for name in ["zombie", "frostbite"] {
                assert_eq!(
                    check_position(&world, ty(name), placement_for(ty(name)), at),
                    expected,
                    "{name} on {floor}"
                );
            }
        }
    });
}

/// `Camel.checkCamelSpawnRules` and the cat's `Animal.checkAnimalSpawnRules`: the block
/// below is in the kind's tag and the light is above 8.
#[test]
fn camels_and_cats_have_their_spawn_rules() {
    let at = BlockPos::new(8, 0, 8);
    let mut random = LegacyRandom::new(0);
    let mut rule = |name: &str, floor: &str| {
        let mut world = floor_world();
        world.put(BlockPos::new(8, -1, 8), state(floor));
        check_type_rule(&world, ty(name), SpawnReason::Natural, at, &mut random)
    };
    assert!(rule("camel", "sand"));
    assert!(!rule("camel", "stone"));
    assert!(rule("cat", "grass_block"));
    assert!(!rule("cat", "stone"));
}

/// The registrations of `SpawnPlacements` (both versions) the natural rule used to miss:
/// the animal rule gives a spawner no waiver of the ground (the skeleton horse's own rule
/// does), the ender dragon's is `Mob.checkMobSpawnRules`, and an unregistered type passes.
#[test]
fn spawn_rules_follow_the_registrations() {
    use plank_data::{GameVersion, game_data};
    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        game_data::with_version(version, || {
            let at = BlockPos::new(8, 0, 8);
            let rule = |name: &str, floor: &str, reason: SpawnReason| {
                let mut world = floor_world();
                world.put(BlockPos::new(8, -1, 8), state(floor));
                check_type_rule(&world, ty(name), reason, at, &mut LegacyRandom::new(0))
            };
            for name in ["horse", "donkey", "mule", "llama", "trader_llama", "cat"] {
                assert!(rule(name, "grass_block", SpawnReason::Natural), "{name}");
                assert!(!rule(name, "stone", SpawnReason::Natural), "{name}");
                assert!(!rule(name, "stone", SpawnReason::Spawner), "{name} spawner");
            }
            assert!(!rule("skeleton_horse", "stone", SpawnReason::Natural));
            assert!(rule("skeleton_horse", "stone", SpawnReason::Spawner));
            assert!(rule("ender_dragon", "stone", SpawnReason::Natural));
            assert!(!rule("ender_dragon", "air", SpawnReason::Natural));
            assert!(rule("ender_dragon", "air", SpawnReason::Spawner));
            for name in [
                "allay",
                "bee",
                "copper_golem",
                "piglin_brute",
                "sniffer",
                "tadpole",
                "zombie_nautilus",
            ] {
                assert!(rule(name, "air", SpawnReason::Natural), "{name}");
            }
        });
    }
}

/// The armadillo's own ground (`#armadillo_spawnable_on`, both versions): grass and the ground
/// of the badlands, for the rule of the type and for the made mob; and a trial spawner does not
/// lift its light rule, as it does for a cow.
#[test]
fn armadillos_spawn_on_the_ground_of_the_badlands() {
    use plank_data::{GameVersion, game_data};
    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        game_data::with_version(version, || {
            let at = BlockPos::new(8, 0, 8);
            let world_on = |floor: &str| {
                let mut world = floor_world();
                world.put(BlockPos::new(8, -1, 8), state(floor));
                world
            };
            let mut random = LegacyRandom::new(0);
            let mut rules = |floor: &str| {
                let world = world_on(floor);
                let mob = spawn::construct(
                    1,
                    ty("armadillo"),
                    Vec3::new(8.5, 0.0, 8.5),
                    &mut JavaRandom::new(0),
                );
                (
                    check_type_rule(
                        &world,
                        ty("armadillo"),
                        SpawnReason::ChunkGen,
                        at,
                        &mut random,
                    ),
                    check_mob_rule(&world, &mob, SpawnReason::ChunkGen, &mut random),
                )
            };
            for floor in [
                "grass_block",
                "red_sand",
                "coarse_dirt",
                "terracotta",
                "white_terracotta",
                "yellow_terracotta",
                "orange_terracotta",
                "red_terracotta",
                "brown_terracotta",
                "light_gray_terracotta",
            ] {
                assert_eq!(rules(floor), (true, true), "{version} {floor}");
            }
            for floor in ["stone", "sand", "blue_terracotta"] {
                assert!(!rules(floor).0, "{version} {floor}");
            }
            let mut dark = world_on("grass_block");
            dark.set_sky_light(at, 8);
            let mut at_trial_spawner = |name: &str| {
                check_type_rule(&dark, ty(name), SpawnReason::TrialSpawner, at, &mut random)
            };
            assert!(!at_trial_spawner("armadillo"), "{version}");
            assert!(at_trial_spawner("cow"), "{version}");
        });
    }
}

/// `BlockState.isValidSpawn(level, pos, type)`: the blocks with a predicate of their own in
/// the official `Blocks` ask the type, so each group is tried with a type that may stand on it
/// and one that may not, in both releases.
#[test]
fn spawn_floors_ask_the_entity_type() {
    use plank_data::GameVersion;

    let cases: &[(&[&str], &[&str], &[&str])] = &[
        (
            &[
                "jungle_leaves",
                "cherry_leaves",
                "pale_oak_leaves",
                "azalea_leaves",
            ],
            &["parrot", "ocelot"],
            &["pig", "zombie", "polar_bear"],
        ),
        (
            &["ice", "frosted_ice", "brittle_ice"],
            &["polar_bear"],
            &["pig", "zombie", "parrot"],
        ),
        (&["packed_ice", "blue_ice"], &["pig", "polar_bear"], &[]),
        (
            &["magma_block"],
            &["blaze", "zombified_piglin", "magma_cube"],
            &["pig", "zombie", "polar_bear"],
        ),
        (
            &[
                "bedrock",
                "barrier",
                "glass",
                "white_stained_glass",
                "tinted_glass",
                "oak_trapdoor",
                "iron_trapdoor",
                "copper_grate",
                "waxed_oxidized_copper_grate",
                "scaffolding",
                "honey_block",
            ],
            &[],
            &["pig", "zombie", "blaze", "parrot"],
        ),
        (
            &[
                "soul_sand",
                "carved_pumpkin",
                "jack_o_lantern",
                "redstone_lamp",
                "mud",
            ],
            &["pig", "zombie", "parrot"],
            &[],
        ),
    ];
    let mut wrong = Vec::new();
    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        plank_data::game_data::with_version(version, || {
            for (blocks, may, may_not) in cases {
                for block in *blocks {
                    let mut world = MemoryWorld::new();
                    world.put(BlockPos::new(0, -1, 0), state(block));
                    let types = may.iter().map(|t| (t, true));
                    for (name, expected) in types.chain(may_not.iter().map(|t| (t, false))) {
                        let got = check_position(
                            &world,
                            ty(name),
                            Placement::OnGround,
                            BlockPos::new(0, 0, 0),
                        );
                        if got != expected {
                            wrong.push(format!("{version:?} {name} on {block}: {got}"));
                        }
                    }
                }
            }
        });
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
