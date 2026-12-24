//! `Mob.checkDespawn`: peaceful, persistence, ranges and conditional random removal.

use plank_nbt::Tag;
use plank_types::{BlockPos, ChunkPos, Vec3};

use super::*;
use crate::entity::ai::goal::target::EntityClass;
use crate::entity::events::EntityEvent;
use crate::entity::index::Visibility;
use crate::entity::mob::spawn;
use crate::util::java_random::JavaRandom;
use crate::world::memory::MemoryWorld;
use crate::world::{DespawnShape, PlayerFacts};

fn zombie(world: &mut MemoryWorld, pos: Vec3) -> i32 {
    let ty = crate::entity::types::type_id("minecraft:zombie").unwrap();
    let mut entity = spawn::create(world, ty, pos);
    spawn::sync_data(&mut entity);
    crate::entity::add_fresh_entity(world, entity)
}

/// A stone floor 49 × 49 at y 63 around x, z 0.
fn floor_world() -> MemoryWorld {
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    let mut world = MemoryWorld::new();
    for x in -24..=24 {
        for z in -24..=24 {
            world.put(BlockPos::new(x, 63, z), stone);
        }
    }
    world
}

fn idle(world: &MemoryWorld, id: i32) -> i32 {
    match &world.context_ref().entities.get(id).unwrap().kind {
        EntityKind::Mob(mob) => mob.mob.body.no_action_time,
        _ => unreachable!(),
    }
}

fn set_idle(world: &mut MemoryWorld, id: i32, ticks: i32) {
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(id).unwrap().kind {
        mob.mob.body.no_action_time = ticks;
    }
}

fn exists(world: &MemoryWorld, id: i32) -> bool {
    world.context_ref().entities.get(id).is_some()
}

fn player_at_origin(world: &mut MemoryWorld) {
    world.add_player(PlayerFacts::standing(1000, Vec3::new(0.0, 64.0, 0.0)));
}

fn pillager(world: &mut MemoryWorld, pos: Vec3, raid: Option<i32>) -> i32 {
    let ty = crate::entity::types::type_id("minecraft:pillager").unwrap();
    let mut entity = spawn::create(world, ty, pos);
    spawn::sync_data(&mut entity);
    if let EntityKind::Mob(mob) = &mut entity.kind
        && let Some(data) = mob.species.raider_mut()
    {
        data.raid = raid;
    }
    crate::entity::add_fresh_entity(world, entity)
}

fn set_persistent(world: &mut MemoryWorld, id: i32) {
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(id).unwrap().kind {
        mob.mob.persistence_required = true;
    }
}

#[test]
fn peaceful_removal_precedes_persistence() {
    let mut world = MemoryWorld::new();
    world.context().environment.difficulty = 0;
    world.context().hooks = std::sync::Arc::new(crate::hooks::recording::RecordingHooks::new());
    world
        .context()
        .entities
        .set_chunk_level(ChunkPos::new(0, 0), Visibility::Ticking);
    let id = zombie(&mut world, Vec3::new(0.0, 64.0, 0.0));
    set_persistent(&mut world, id);

    check_despawn(&mut world, id);

    assert!(!exists(&world, id));
    assert!(world.context_ref().events.observed.iter().any(|event| {
        matches!(
            event,
            crate::hooks::Observed::EntityRemoved {
                entity,
                cause: crate::entity::RemovalReason::Despawn,
            } if *entity == id
        )
    }));
    assert!(
        world
            .context_ref()
            .events
            .entities
            .events()
            .contains(&EntityEvent::Removed {
                id,
                reason: crate::entity::RemovalReason::Despawn,
            })
    );
}

/// Persistence gates far removal (and its draw) entirely; a converting zombie is not
/// persistent (only `Mob`, `Raider`, fish, nautilus, axolotl, sulfur cube and enderman
/// override `requiresCustomPersistence`), so it despawns beyond the hard range mid-conversion.
#[test]
fn persistence_gates_far_removal_and_a_converting_zombie_despawns() {
    let mut world = MemoryWorld::new();
    player_at_origin(&mut world);
    let required = zombie(&mut world, Vec3::new(129.0, 64.0, 0.0));
    set_persistent(&mut world, required);
    let converting = zombie(&mut world, Vec3::new(129.0, 64.0, 2.0));
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(converting).unwrap().kind {
        mob.species.zombie_mut().unwrap().drowning.converting = true;
    }
    let skeleton_type = crate::entity::types::type_id("minecraft:skeleton").unwrap();
    let skeleton_entity = spawn::create(&mut world, skeleton_type, Vec3::new(129.0, 64.0, 4.0));
    let freezing = crate::entity::add_fresh_entity(&mut world, skeleton_entity);
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(freezing).unwrap().kind
        && let Species::Skeleton(data) = &mut mob.species
    {
        data.freezing.converting = true;
    }
    world.context().entity_random = JavaRandom::new(923);
    for id in [required, converting, freezing] {
        set_idle(&mut world, id, 601);
        check_despawn(&mut world, id);
    }
    assert!(exists(&world, required), "persistent zombie stays");
    assert!(!exists(&world, converting), "converting zombie despawns");
    assert!(!exists(&world, freezing), "converting skeleton despawns");
    assert_eq!(world.context().entity_random.next_int(800), 0);
}

/// `Mob.requiresCustomPersistence` includes being leashed: a leashed mob never despawns.
#[test]
fn a_leashed_mob_never_despawns_far_away() {
    let mut world = MemoryWorld::new();
    player_at_origin(&mut world);
    let leashed = zombie(&mut world, Vec3::new(129.0, 64.0, 0.0));
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(leashed).unwrap().kind {
        mob.mob.leash = Some(crate::entity::leash::LeashData::new(
            crate::entity::leash::Holder::Entity(1000),
        ));
    }
    set_idle(&mut world, leashed, 601);

    check_despawn(&mut world, leashed);

    assert!(exists(&world, leashed));
}

/// `Raider.removeWhenFarAway`/`requiresCustomPersistence`: a raider in a raid neither
/// hard-despawns beyond 128 blocks nor draws the soft despawn; the same pillager without a
/// raid is removed beyond the hard range.
#[test]
fn a_raider_in_a_raid_never_despawns_far_away() {
    let mut world = MemoryWorld::new();
    player_at_origin(&mut world);
    let in_raid = pillager(&mut world, Vec3::new(129.0, 64.0, 0.0), Some(1));
    let soft = pillager(&mut world, Vec3::new(40.0, 64.0, 0.0), Some(1));
    let raiderless = pillager(&mut world, Vec3::new(129.0, 64.0, 2.0), None);
    set_idle(&mut world, soft, 601);
    world.context().entity_random = JavaRandom::new(923);

    check_despawn(&mut world, in_raid);
    check_despawn(&mut world, soft);
    check_despawn(&mut world, raiderless);

    assert!(
        exists(&world, in_raid),
        "in-raid raider beyond the hard range"
    );
    assert!(exists(&world, soft), "in-raid raider in the soft range");
    assert!(!exists(&world, raiderless), "raidless pillager beyond 128");
    assert_eq!(
        world.context().entity_random.next_int(800),
        0,
        "no soft draw is consumed for either in-raid raider"
    );
}

fn set_name(world: &mut MemoryWorld, id: i32) {
    world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .custom_name = Some(Tag::String("Named".into()));
}

/// A `CustomName` (as `/summon` sets it) is not persistence: only the name tag item sets
/// `PersistenceRequired`. Fish read the name in `removeWhenFarAway` and stay.
#[test]
fn a_custom_name_keeps_only_a_fish_beyond_the_hard_range() {
    let mut world = MemoryWorld::new();
    player_at_origin(&mut world);
    let named = zombie(&mut world, Vec3::new(129.0, 64.0, 1.0));
    set_name(&mut world, named);
    let cod_type = crate::entity::types::type_id("minecraft:cod").unwrap();
    let cod_entity = spawn::create(&mut world, cod_type, Vec3::new(129.0, 64.0, 3.0));
    let cod = crate::entity::add_fresh_entity(&mut world, cod_entity);
    set_name(&mut world, cod);

    check_despawn(&mut world, named);
    check_despawn(&mut world, cod);

    assert!(!exists(&world, named));
    assert!(exists(&world, cod));
}

#[test]
fn species_far_removal_gate_runs_after_the_soft_random_draw() {
    let mut world = MemoryWorld::new();
    player_at_origin(&mut world);
    let cow_type = crate::entity::types::type_id("minecraft:cow").unwrap();
    let cow_entity = spawn::create(&mut world, cow_type, Vec3::new(129.0, 64.0, 0.0));
    let cow = crate::entity::add_fresh_entity(&mut world, cow_entity);
    set_idle(&mut world, cow, 601);
    world.context().entity_random = JavaRandom::new(923);

    check_despawn(&mut world, cow);

    assert!(exists(&world, cow));
    assert_ne!(world.context().entity_random.next_int(800), 0);
}

#[test]
fn no_player_neither_removes_nor_draws() {
    let mut world = MemoryWorld::new();
    let id = zombie(&mut world, Vec3::new(1000.0, 64.0, 0.0));
    set_idle(&mut world, id, 601);
    world.context().entity_random = JavaRandom::new(923);

    check_despawn(&mut world, id);

    assert!(exists(&world, id));
    assert_eq!(world.context().entity_random.next_int(800), 0);
}

#[test]
fn hard_range_is_exclusive_and_uses_the_configured_shape() {
    let mut sphere = MemoryWorld::new();
    player_at_origin(&mut sphere);
    let boundary = zombie(&mut sphere, Vec3::new(128.0, 64.0, 0.0));
    let outside = zombie(&mut sphere, Vec3::new(128.01, 64.0, 0.0));
    let diagonal = zombie(&mut sphere, Vec3::new(100.0, 164.0, 0.0));
    for id in [boundary, outside, diagonal] {
        check_despawn(&mut sphere, id);
    }
    assert!(exists(&sphere, boundary));
    assert!(!exists(&sphere, outside));
    assert!(!exists(&sphere, diagonal));

    let mut cylinder = MemoryWorld::new();
    cylinder.context().despawn_ranges.shape = DespawnShape::Cylinder;
    player_at_origin(&mut cylinder);
    let diagonal = zombie(&mut cylinder, Vec3::new(100.0, 164.0, 0.0));
    check_despawn(&mut cylinder, diagonal);
    assert!(exists(&cylinder, diagonal));
}

#[test]
fn soft_range_resets_inclusively_and_draws_only_after_600_idle_ticks() {
    let mut world = MemoryWorld::new();
    player_at_origin(&mut world);
    let boundary = zombie(&mut world, Vec3::new(32.0, 64.0, 0.0));
    set_idle(&mut world, boundary, 601);
    check_despawn(&mut world, boundary);
    assert_eq!(idle(&world, boundary), 0);

    let at_600 = zombie(&mut world, Vec3::new(32.01, 64.0, 0.0));
    set_idle(&mut world, at_600, 600);
    world.context().entity_random = JavaRandom::new(923);
    check_despawn(&mut world, at_600);
    assert!(exists(&world, at_600));
    assert_eq!(world.context().entity_random.next_int(800), 0);

    let at_601 = zombie(&mut world, Vec3::new(32.01, 64.0, 1.0));
    set_idle(&mut world, at_601, 601);
    world.context().entity_random = JavaRandom::new(923);
    check_despawn(&mut world, at_601);
    assert!(!exists(&world, at_601));
    assert_ne!(world.context().entity_random.next_int(800), 0);
}

#[test]
fn sphere_and_cylinder_soft_components_differ() {
    let mut sphere = MemoryWorld::new();
    player_at_origin(&mut sphere);
    let diagonal = zombie(&mut sphere, Vec3::new(24.0, 88.0, 0.0));
    set_idle(&mut sphere, diagonal, 150);
    check_despawn(&mut sphere, diagonal);
    assert_eq!(idle(&sphere, diagonal), 150);

    let mut cylinder = MemoryWorld::new();
    cylinder.context().despawn_ranges.shape = DespawnShape::Cylinder;
    player_at_origin(&mut cylinder);
    let diagonal = zombie(&mut cylinder, Vec3::new(24.0, 88.0, 0.0));
    set_idle(&mut cylinder, diagonal, 150);
    check_despawn(&mut cylinder, diagonal);
    assert_eq!(idle(&cylinder, diagonal), 0);
}

/// Within 32 blocks (inclusive) the counter resets even for persistent mobs; farther, or near
/// only a spectator or dead player, it is kept.
#[test]
fn resets_no_action_time_near_a_player() {
    let mut world = MemoryWorld::new();
    let near = zombie(&mut world, Vec3::new(0.0, 64.0, 32.0));
    let far = zombie(&mut world, Vec3::new(0.0, 64.0, 32.5));
    let diagonal = zombie(&mut world, Vec3::new(20.0, 84.0, 20.0));
    world.add_player(PlayerFacts::standing(1000, Vec3::new(0.0, 64.0, 0.0)));
    set_persistent(&mut world, near);
    for id in [near, far, diagonal] {
        set_idle(&mut world, id, 150);
        check_despawn(&mut world, id);
    }
    assert_eq!(idle(&world, near), 0);
    assert_eq!(idle(&world, far), 150);
    // 20² + 20² + 20² = 1200 > 1024: the vertical axis counts (Paper's ellipsoid).
    assert_eq!(idle(&world, diagonal), 150);

    for (alive, spectator) in [(false, false), (true, true)] {
        let mut player = PlayerFacts::standing(1000, Vec3::new(0.0, 64.0, 0.0));
        player.alive = alive;
        player.spectator = spectator;
        world.set_players(vec![player]);
        set_idle(&mut world, near, 150);
        check_despawn(&mut world, near);
        assert_eq!(
            idle(&world, near),
            150,
            "alive {alive}, spectator {spectator}"
        );
    }
}

/// The entity phase runs the check on every mob, so a mob next to a player never reaches the
/// 100 idle ticks that stop its wandering goals, while one with no player around does.
#[test]
fn the_entity_phase_keeps_a_watched_mob_from_idling() {
    let mut world = floor_world();
    let watched = zombie(&mut world, Vec3::new(0.5, 64.0, 6.5));
    world.add_player(PlayerFacts::standing(1000, Vec3::new(0.0, 64.0, 0.0)));
    world.step(300);
    // Reset before each tick; the tick then adds 1 and, in the light, `Monster`'s 2.
    assert!(idle(&world, watched) <= 3, "{}", idle(&world, watched));

    let mut alone = floor_world();
    let lonely = zombie(&mut alone, Vec3::new(0.5, 64.0, 6.5));
    alone.step(150);
    assert!(idle(&alone, lonely) >= 100, "{}", idle(&alone, lonely));
}

/// M11b (BJ): a chicken jockey is removable far away (`Chicken.removeWhenFarAway`), while its
/// rider is persistent (`requiresCustomPersistence`: a passenger).
#[test]
fn a_far_chicken_jockey_despawns_and_its_rider_stays() {
    let mut world = MemoryWorld::new();
    player_at_origin(&mut world);
    let chicken = world.add_mob("minecraft:chicken", Vec3::new(129.0, 64.0, 0.0));
    let rider = zombie(&mut world, Vec3::new(129.0, 64.0, 0.0));
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(chicken).unwrap().kind
        && let Species::Chicken(data) = &mut mob.species
    {
        data.jockey = true;
    }
    assert!(crate::entity::mount::mount(&mut world, rider, chicken));
    check_despawn(&mut world, rider);
    assert!(exists(&world, rider));
    check_despawn(&mut world, chicken);
    assert!(!exists(&world, chicken));
    assert_eq!(
        world
            .context_ref()
            .entities
            .get(rider)
            .unwrap()
            .base
            .vehicle,
        None
    );
}

/// The `removeWhenFarAway` a species inherits, as the answers for a fresh unnamed mob, an
/// old unnamed one and an old named one (no raid, not tamed, not a jockey, not from a bucket).
type Removal = [bool; 3];

/// `Mob`'s default, which the patrolling, raiding, converting and trading-up rules also
/// give a fresh mob.
const ALWAYS: Removal = [true, true, true];
/// `Animal`, `AbstractGolem`, `Allay`, `Warden`, the villagers, and the bucket-born tadpole.
/// The ender dragon and the wither too: their `checkDespawn` overrides never look at the
/// distance.
const NEVER: Removal = [false, false, false];
/// `AbstractFish` and `Axolotl`: not when named.
const UNNAMED: Removal = [true, true, false];
/// `Cat`: after 2400 ticks.
const AGED: Removal = [false, true, true];
/// `Ocelot` with Paper's patch: after 2400 ticks and not when named.
const AGED_UNNAMED: Removal = [false, true, false];

/// Every mob type with the official rule of its class chain.
const REMOVAL: &[(&str, Removal)] = &[
    ("allay", NEVER),
    ("armadillo", NEVER),
    ("axolotl", UNNAMED),
    ("bat", ALWAYS),
    ("bee", NEVER),
    ("blaze", ALWAYS),
    ("bogged", ALWAYS),
    ("breeze", ALWAYS),
    ("camel", NEVER),
    ("camel_husk", ALWAYS),
    ("cat", AGED),
    ("cave_spider", ALWAYS),
    ("chicken", NEVER),
    ("cod", UNNAMED),
    ("copper_golem", NEVER),
    ("cow", NEVER),
    ("creaking", ALWAYS),
    ("creeper", ALWAYS),
    ("dolphin", ALWAYS),
    ("donkey", NEVER),
    ("drowned", ALWAYS),
    ("elder_guardian", ALWAYS),
    ("ender_dragon", NEVER),
    ("enderman", ALWAYS),
    ("endermite", ALWAYS),
    ("evoker", ALWAYS),
    ("fox", NEVER),
    ("frog", NEVER),
    ("frostbite", ALWAYS),
    ("ghast", ALWAYS),
    ("giant", ALWAYS),
    ("glow_squid", ALWAYS),
    ("goat", NEVER),
    ("guardian", ALWAYS),
    ("happy_ghast", NEVER),
    ("hoglin", ALWAYS),
    ("horse", NEVER),
    ("husk", ALWAYS),
    ("illusioner", ALWAYS),
    ("iron_golem", NEVER),
    ("llama", NEVER),
    ("magma_cube", ALWAYS),
    ("mooshroom", NEVER),
    ("mule", NEVER),
    ("nautilus", ALWAYS),
    ("ocelot", AGED_UNNAMED),
    ("panda", NEVER),
    ("parched", ALWAYS),
    ("parrot", NEVER),
    ("phantom", ALWAYS),
    ("pig", NEVER),
    ("piglin", ALWAYS),
    ("piglin_brute", ALWAYS),
    ("pillager", ALWAYS),
    ("polar_bear", NEVER),
    ("pufferfish", UNNAMED),
    ("rabbit", NEVER),
    ("ravager", ALWAYS),
    ("salmon", UNNAMED),
    ("sheep", NEVER),
    ("shulker", NEVER),
    ("silverfish", ALWAYS),
    ("skeleton", ALWAYS),
    ("skeleton_horse", NEVER),
    ("slime", ALWAYS),
    ("sniffer", NEVER),
    ("snow_golem", NEVER),
    ("spider", ALWAYS),
    ("squid", ALWAYS),
    ("stray", ALWAYS),
    ("strider", NEVER),
    ("sulfur_cube", ALWAYS),
    ("tadpole", NEVER),
    ("trader_llama", NEVER),
    ("tropical_fish", UNNAMED),
    ("turtle", NEVER),
    ("vex", ALWAYS),
    ("villager", NEVER),
    ("vindicator", ALWAYS),
    ("wandering_trader", NEVER),
    ("warden", NEVER),
    ("witch", ALWAYS),
    ("wither", NEVER),
    ("wither_skeleton", ALWAYS),
    ("wolf", NEVER),
    ("zoglin", ALWAYS),
    ("zombie", ALWAYS),
    ("zombie_horse", ALWAYS),
    ("zombie_nautilus", ALWAYS),
    ("zombie_villager", ALWAYS),
    ("zombified_piglin", ALWAYS),
];

#[test]
fn every_species_follows_its_class_chain_when_far_away() {
    let mut wrong = Vec::new();
    for &(name, expected) in REMOVAL {
        let ty = crate::entity::types::type_id(&format!("minecraft:{name}")).unwrap();
        let species = Species::for_type(ty);
        assert!(species != Species::Generic, "{name}");
        let got = [
            remove_when_far_away(&species, false, 0),
            remove_when_far_away(&species, false, 100_000),
            remove_when_far_away(&species, true, 100_000),
        ];
        if got != expected {
            wrong.push((name, got));
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
    // A type with species fields that the table does not list.
    for ty in 0.. {
        let Some(full) = crate::entity::types::type_name(ty) else {
            break;
        };
        let name = full.trim_start_matches("minecraft:");
        assert!(
            Species::for_type(ty) == Species::Generic
                || REMOVAL.iter().any(|(listed, _)| *listed == name),
            "{name} is not listed"
        );
    }
}

/// A dolphin is an `AgeableWaterCreature`, not an `Animal`: it leaves beyond the hard range.
#[test]
fn a_far_dolphin_despawns() {
    let mut world = MemoryWorld::new();
    player_at_origin(&mut world);
    let dolphin = world.add_mob("minecraft:dolphin", Vec3::new(129.0, 64.0, 0.0));
    check_despawn(&mut world, dolphin);
    assert!(!exists(&world, dolphin));
}

/// A tadpole counts as from a bucket (`Tadpole.fromBucket` is always true): persistent.
#[test]
fn a_far_tadpole_stays() {
    let mut world = MemoryWorld::new();
    player_at_origin(&mut world);
    let tadpole = world.add_mob("minecraft:tadpole", Vec3::new(129.0, 64.0, 0.0));
    check_despawn(&mut world, tadpole);
    assert!(exists(&world, tadpole));
}

/// The mobs of the class `Monster`.
const MONSTERS: &[&str] = &[
    "blaze",
    "bogged",
    "breeze",
    "cave_spider",
    "creaking",
    "creeper",
    "drowned",
    "elder_guardian",
    "enderman",
    "endermite",
    "evoker",
    "frostbite",
    "giant",
    "guardian",
    "husk",
    "illusioner",
    "parched",
    "piglin",
    "piglin_brute",
    "pillager",
    "ravager",
    "silverfish",
    "skeleton",
    "spider",
    "stray",
    "vex",
    "vindicator",
    "warden",
    "witch",
    "wither",
    "wither_skeleton",
    "zoglin",
    "zombie",
    "zombie_villager",
    "zombified_piglin",
];

/// The mobs that are an `Enemy` without being a `Monster`.
const OTHER_ENEMIES: &[&str] = &[
    "ender_dragon",
    "ghast",
    "hoglin",
    "magma_cube",
    "phantom",
    "shulker",
    "slime",
];

#[test]
fn monsters_and_enemies_are_the_official_classes() {
    for &(name, _) in REMOVAL {
        let ty = crate::entity::types::type_id(&format!("minecraft:{name}")).unwrap();
        let species = Species::for_type(ty);
        let monster = MONSTERS.contains(&name);
        assert_eq!(species.is_monster(), monster, "{name}");
        assert_eq!(
            species.is_enemy(),
            monster || OTHER_ENEMIES.contains(&name),
            "{name}"
        );
        // `EntityType.Builder.notInPeaceful`: every enemy but the piglin, the shulker and
        // the dragon.
        assert_eq!(
            species.despawns_in_peaceful(),
            species.is_enemy() && !matches!(name, "piglin" | "shulker" | "ender_dragon"),
            "{name}"
        );
        // The class of the rabbit's and the panda's avoid goals (`Monster.class`).
        assert_eq!(EntityClass::Monster.matches(ty), monster, "{name}");
    }
}

/// `implements Enemy` by type id, over every type, in both versions.
#[test]
fn the_enemy_types_are_the_official_ones() {
    for version in [
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    ] {
        plank_data::game_data::with_version(version, || {
            let mut enemies = 0;
            for ty in 0.. {
                let Some(full) = crate::entity::types::type_name(ty) else {
                    break;
                };
                let name = full.trim_start_matches("minecraft:");
                let expected = MONSTERS.contains(&name) || OTHER_ENEMIES.contains(&name);
                assert_eq!(Species::type_is_enemy(ty), expected, "{version} {name}");
                enemies += usize::from(expected);
            }
            assert_eq!(enemies, MONSTERS.len() + OTHER_ENEMIES.len(), "{version}");
        });
    }
}

/// The rules that read the mob's state: the tame and trusting ones, the converting and the
/// trading zombie villager, the bucketed fish and axolotl, the tamed nautilus.
#[test]
fn the_state_of_a_mob_changes_its_removal() {
    let species = |name: &str| {
        Species::for_type(crate::entity::types::type_id(&format!("minecraft:{name}")).unwrap())
    };
    let far = |species: &Species| remove_when_far_away(species, false, 100_000);
    let mut cat = species("cat");
    assert!(far(&cat));
    if let Species::Cat(data) = &mut cat {
        data.tame.tame = true;
    }
    assert!(!far(&cat));
    let mut ocelot = species("ocelot");
    assert!(far(&ocelot));
    if let Species::Ocelot(data) = &mut ocelot {
        data.trusting = true;
    }
    assert!(!far(&ocelot));
    let mut converting = species("zombie_villager");
    let mut trading = converting.clone();
    if let Species::ZombieVillager(data) = &mut converting {
        data.cure.conversion_time = 200;
    }
    assert!(!far(&converting));
    if let Species::ZombieVillager(data) = &mut trading {
        data.xp = 1;
    }
    assert!(!far(&trading));
    let mut cod = species("cod");
    if let Species::Cod(data) = &mut cod {
        data.from_bucket = true;
    }
    assert!(!far(&cod) && requires_custom_persistence(&cod));
    let mut axolotl = species("axolotl");
    if let Species::Axolotl(data) = &mut axolotl {
        data.from_bucket = true;
    }
    assert!(!far(&axolotl) && requires_custom_persistence(&axolotl));
    // `AbstractNautilus`: far removal stays allowed, the tamed one is persistent.
    let mut nautilus = species("nautilus");
    assert!(far(&nautilus) && !requires_custom_persistence(&nautilus));
    if let Species::Nautilus(data) = &mut nautilus {
        data.base.tame.tame = true;
    }
    assert!(far(&nautilus) && requires_custom_persistence(&nautilus));
}
