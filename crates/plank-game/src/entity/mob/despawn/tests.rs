//! `Mob.checkDespawn`: peaceful, persistence, ranges and conditional random removal.

use plank_nbt::Tag;
use plank_types::{BlockPos, ChunkPos, Vec3};

use super::*;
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
