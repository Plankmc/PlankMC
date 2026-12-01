//! `checkDespawn`'s `noActionTime` reset.

use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::mob::spawn;
use crate::world::PlayerFacts;
use crate::world::memory::MemoryWorld;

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

/// Within 32 blocks (inclusive) of an alive, non-spectator player the counter resets;
/// farther, or near only a spectator or a dead player, it is kept.
#[test]
fn resets_no_action_time_near_a_player() {
    let mut world = MemoryWorld::new();
    let near = zombie(&mut world, Vec3::new(0.0, 64.0, 32.0));
    let far = zombie(&mut world, Vec3::new(0.0, 64.0, 32.5));
    let diagonal = zombie(&mut world, Vec3::new(20.0, 84.0, 20.0));
    world.add_player(PlayerFacts::standing(1000, Vec3::new(0.0, 64.0, 0.0)));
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
    assert!(idle(&world, watched) <= 1, "{}", idle(&world, watched));

    let mut alone = floor_world();
    let lonely = zombie(&mut alone, Vec3::new(0.5, 64.0, 6.5));
    alone.step(150);
    assert!(idle(&alone, lonely) >= 100, "{}", idle(&alone, lonely));
}
