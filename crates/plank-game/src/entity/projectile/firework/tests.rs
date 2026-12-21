//! Firework rockets (M10b design B30; package PH).

#![allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    reason = "test data; X1 S1's trajectories compare bit for bit"
)]

use std::sync::Arc;

use plank_items::ItemId;
use plank_items::components::firework::{FireworkExplosion, FireworkShape, Fireworks};
use plank_types::{BlockPos, GameMode, Vec3};

use super::super::hurting::tests::{
    add_player, base, block, present, removed, replay, rows, spawn, take_events, world,
};
use super::super::{get, get_mut};
use super::*;
use crate::world::PlayerFacts;
use crate::world::game_event::GameEvent;
use crate::world::memory::MemoryWorld;

/// A rocket stack with `flight` gunpowder and `explosions` small balls.
fn rocket_stack(flight: i32, explosions: usize, count: i32) -> ItemStack {
    let mut stack = ItemStack::of(
        ItemId::from_name("minecraft:firework_rocket").unwrap(),
        count,
    );
    let explosion = FireworkExplosion {
        shape: FireworkShape::SmallBall,
        colors: vec![0xFF_0000],
        fade_colors: Vec::new(),
        has_trail: false,
        has_twinkle: false,
    };
    stack.set(
        ComponentType::FIREWORKS,
        ComponentValue::Fireworks(Arc::new(Fireworks {
            flight_duration: flight,
            explosions: vec![explosion; explosions],
        })),
    );
    stack
}

/// The rocket state of record `id`.
fn state(world: &MemoryWorld, id: i32) -> FireworkState {
    match &get(world, id).unwrap().kind {
        ProjectileKind::FireworkRocket(state) => state.clone(),
        _ => panic!("not a rocket"),
    }
}

/// The rocket state of record `id`, mutable.
fn state_of(world: &mut MemoryWorld, id: i32) -> &mut FireworkState {
    match &mut get_mut(world, id).unwrap().kind {
        ProjectileKind::FireworkRocket(state) => state,
        _ => panic!("not a rocket"),
    }
}

/// A summoned rocket at `pos` with `motion` and `LifeTime` `lifetime`.
fn summoned(world: &mut MemoryWorld, pos: Vec3, motion: Vec3, lifetime: i32) -> i32 {
    let id = spawn(world, "minecraft:firework_rocket", pos, motion);
    state_of(world, id).lifetime = lifetime;
    id
}

fn launch_sounds(events: &[EntityEvent]) -> usize {
    let launch = crate::blocks::sign::sound_id(LAUNCH_SOUND).unwrap();
    events
        .iter()
        .filter(|event| {
            matches!(event, EntityEvent::Sound { sound, source: SoundSource::Ambient,
                volume, .. } if *sound == launch && *volume == LAUNCH_VOLUME)
        })
        .count()
}

/// B2, B30 (X1 S1): a summoned rocket replays the fixture through the whole tick (x and z ×
/// 1.15, y + 0.04, `move(SELF)`); a sideways collision drops the lateral factor to 1.0; the
/// launch sound plays on the first tick only.
#[test]
fn firework_flight_115_and_004() {
    let fixture =
        include_str!("../../../../../../tests/fixtures/26.3/m10b/x1/trajectory.firework.txt");
    let rows = rows(fixture);
    let mut world = world();
    let id = summoned(&mut world, rows[0].pos, rows[0].motion, 30);
    replay(&mut world, id, &rows);
    assert_eq!(launch_sounds(&take_events(&mut world)), 1);
    assert_eq!(
        state(&world, id).life,
        i32::try_from(rows.len()).unwrap() - 1
    );
    assert_eq!(
        firework_step(Vec3::new(0.1, 0.2, 0.3), false, true),
        Vec3::new(0.1, 0.240_000_000_000_000_02, 0.3)
    );

    // Against a wall the move stops sideways and the next tick does not speed up sideways.
    let mut world = super::super::hurting::tests::world();
    world.put(BlockPos::new(1, 70, 0), block("minecraft:stone"));
    let id = summoned(
        &mut world,
        Vec3::new(0.8, 70.0, 0.5),
        Vec3::new(0.2, 0.0, 0.0),
        30,
    );
    world.step(1);
    assert!(base(&world, id).horizontal_collision);
    let before = base(&world, id).motion;
    world.step(1);
    assert_eq!(base(&world, id).motion.x, before.x);
}

/// B30: `LifeTime = 10 × (1 + flight_duration) + nextInt(6) + nextInt(7)`; the construction
/// draws the UUID, the two launch triangles, then the lifetime from the entity random.
#[test]
fn firework_lifetime_formula() {
    let mut random = JavaRandom::new(42);
    let mut check = JavaRandom::new(42);
    let expected = 30 + check.next_int(6) + check.next_int(7);
    assert_eq!(lifetime(3, &mut random), expected);

    let mut world = world();
    let stack = rocket_stack(2, 0, 1);
    let (mut min, mut max) = (i32::MAX, i32::MIN);
    for _ in 0..2000 {
        let rocket = new_rocket(&mut world, Vec3::new(0.5, 70.0, 0.5), &stack, None, false);
        let EntityKind::Projectile(projectile) = &rocket.kind else {
            panic!()
        };
        let ProjectileKind::FireworkRocket(state) = &projectile.kind else {
            panic!()
        };
        assert_eq!(state.life, 0);
        assert!((30..=41).contains(&state.lifetime), "{}", state.lifetime);
        min = min.min(state.lifetime);
        max = max.max(state.lifetime);
        let motion = rocket.base.motion;
        assert_eq!(motion.y, LAUNCH_SPEED);
        assert!(motion.x.abs() < LAUNCH_DEVIATION && motion.z.abs() < LAUNCH_DEVIATION);
    }
    assert_eq!((min, max), (30, 41));

    // The draws' order: UUID (two longs), x triangle, z triangle, then the lifetime.
    let mut world = super::super::hurting::tests::world();
    let mut mirror = world.context_ref().entity_random.clone();
    let rocket = new_rocket(&mut world, Vec3::ZERO, &stack, None, false);
    mirror.next_long();
    mirror.next_long();
    let x = mirror.triangle(0.0, LAUNCH_DEVIATION);
    let z = mirror.triangle(0.0, LAUNCH_DEVIATION);
    assert_eq!(rocket.base.motion, Vec3::new(x, LAUNCH_SPEED, z));
}

/// B30 (X1 S9): `(5 + 2n) × sqrt((5 − d) / 5)` to players within 5 blocks seen from the
/// rocket (feet or mid-body), nothing behind a wall or beyond 5; then entity event 17 before
/// the rocket's removal.
#[test]
fn firework_damage_formula_and_wall_s9() {
    for (distance, damage) in [(1.519, 5.8406), (3.010, 4.4166), (4.007, 3.1192)] {
        let got = explosion_damage(1, distance);
        assert!((got - damage).abs() < 5e-3, "{distance}: {got}");
    }
    assert_eq!(explosion_damage(0, 1.0), 0.0);
    assert_eq!(explosion_damage(2, 0.0), 9.0);

    let mut world = world();
    let rocket = Vec3::new(0.5, 65.0, 0.5);
    add_player(&mut world, 5, Vec3::new(2.019, 65.0, 0.5));
    add_player(&mut world, 6, Vec3::new(0.5, 65.0, 6.0));
    add_player(&mut world, 7, Vec3::new(-3.5, 64.0, 0.5));
    for y in 63..68 {
        world.put(BlockPos::new(-2, y, 0), block("minecraft:stone"));
    }
    let id = summoned(&mut world, rocket, Vec3::ZERO, 30);
    state_of(&mut world, id).stack = rocket_stack(1, 1, 1);
    let mut players = world.memory_players().clone();
    explode(&mut world, &mut players, id);
    assert!(!present(&world, id));
    let health = |id: i32| players.get(id).unwrap().state.health;
    assert!((health(5) - (20.0 - explosion_damage(1, 1.519))).abs() < 1e-4);
    assert_eq!(health(6), 20.0);
    assert_eq!(health(7), 20.0);
    let (source, _) = players.get(5).unwrap().state.last_damage.clone().unwrap();
    assert_eq!(source.kind, "minecraft:fireworks");
    assert_eq!(source.direct, Some(EntityRef::Stored(id)));
    assert_eq!(source.causing, None);
    let events = take_events(&mut world);
    let event = events
        .iter()
        .position(|e| matches!(e, EntityEvent::EntityEvent { id: who, event: 17 } if *who == id))
        .unwrap();
    assert!(removed(&events[event..], id));
}

/// B2, B30: a rocket shot at an angle keeps its motion (no acceleration) and flies straight;
/// it explodes when it hits a player.
#[test]
fn firework_shot_at_angle_no_acceleration() {
    let mut world = world();
    let motion = Vec3::new(0.5, 0.25, 0.0);
    let id = summoned(&mut world, Vec3::new(0.5, 80.0, 0.5), motion, 100);
    state_of(&mut world, id).shot_at_angle = true;
    world.step(4);
    assert_eq!(base(&world, id).motion, motion);
    assert_eq!(base(&world, id).pos, Vec3::new(2.5, 81.0, 0.5));

    add_player(&mut world, 5, Vec3::new(4.5, 80.5, 0.5));
    state_of(&mut world, id).stack = rocket_stack(1, 1, 1);
    world.step(3);
    assert!(!present(&world, id));
    assert!(world.living(5).unwrap().health < 20.0);
}

/// B30: an attached rocket follows its holder: at the feet plus the hand offset while the
/// holder glides, at the feet otherwise, with the holder's motion; a gliding holder is boosted
/// first (`m + look × 0.1 + (look × 1.5 − m) × 0.5`, its server-side motion set) and the rocket
/// takes the boosted motion; its explosion hurts the holder by the full amount.
#[test]
fn firework_attached_follows_holder() {
    let mut world = world();
    let feet = Vec3::new(0.5, 100.0, 0.5);
    add_player(&mut world, 5, feet);
    let motion = Vec3::new(0.3, -0.1, 0.2);
    {
        let player = world.memory_players_mut().get_mut(5).unwrap();
        player.fall_flying = true;
        player.motion = motion;
        player.yaw = 0.0;
    }
    let stack = rocket_stack(1, 1, 1);
    let id = spawn_attached(&mut world, 5, 5, &stack).unwrap();
    assert_eq!(base(&world, id).pos, feet);
    assert_eq!(state(&world, id).attached_to, Some(5));
    assert_eq!(state(&world, id).spawning_entity, Some(5));
    world.step(1);
    let hand = scale(view_vector(0.0, HAND_YAW), 0.5);
    assert_eq!(base(&world, id).pos, add(feet, hand));
    // Yaw 0, pitch 0: the look is +z.
    let boosted = Vec3::new(0.3 * 0.5, -0.1 * 0.5, 0.1 + (1.5 - 0.2) * 0.5 + 0.2);
    let held = world.memory_players().get(5).unwrap().motion;
    assert!((held.x - boosted.x).abs() < 1e-9, "{held:?}");
    assert!((held.y - boosted.y).abs() < 1e-9, "{held:?}");
    assert!((held.z - boosted.z).abs() < 1e-9, "{held:?}");
    assert_eq!(held, super::boost(motion, view_vector(0.0, 0.0)));
    assert_eq!(base(&world, id).motion, held);
    // Not gliding: no boost, the holder's motion as it is.
    world.memory_players_mut().get_mut(5).unwrap().fall_flying = false;
    world.step(1);
    assert_eq!(base(&world, id).pos, feet);
    assert_eq!(world.memory_players().get(5).unwrap().motion, held);
    assert_eq!(base(&world, id).motion, held);
    assert!(spawn_attached(&mut world, 9, 9, &stack).is_none());

    let mut players = world.memory_players().clone();
    explode(&mut world, &mut players, id);
    assert_eq!(players.get(5).unwrap().state.health, 13.0);
}

/// B30: a rocket used on a block starts at the click plus 0.15 × the face normal, owned by
/// the player (Paper's `SpawningEntity` too); the stack shrinks unless the player has
/// infinite materials (Paper).
#[test]
fn firework_used_on_block_paper_creative() {
    let mut world = world();
    world.add_player(PlayerFacts {
        team: None,
        game_mode: GameMode::Creative,
        ..PlayerFacts::standing(5, Vec3::new(0.5, 65.0, 2.5))
    });
    let mut stack = rocket_stack(1, 0, 3);
    let click = Vec3::new(0.25, 65.0, 0.75);
    let id = use_on_block(&mut world, 5, click, Direction::Up, &mut stack, false).unwrap();
    assert_eq!(stack.count(), 2);
    assert_eq!(base(&world, id).pos, Vec3::new(0.25, 65.15, 0.75));
    let projectile = get(&world, id).unwrap();
    assert_eq!(projectile.common.owner, Some(5));
    assert_eq!(state(&world, id).spawning_entity, Some(5));
    assert!(!state(&world, id).shot_at_angle);

    let id = use_on_block(&mut world, 5, click, Direction::North, &mut stack, true).unwrap();
    assert_eq!(stack.count(), 2);
    let pos = base(&world, id).pos;
    assert!((pos.z - 0.6).abs() < 1e-12);
    assert!(
        take_events(&mut world)
            .iter()
            .any(|event| matches!(event, EntityEvent::Spawned { id: spawned } if *spawned == id))
    );
    let mut empty = ItemStack::EMPTY;
    assert!(use_on_block(&mut world, 5, click, Direction::Up, &mut empty, false).is_none());
}

/// 26.4's firework boost goes through `addDeltaMovement`, which refuses a non-finite
/// increment whole; 26.3's addition keeps it.
#[test]
fn boost_keeps_motion_for_a_non_finite_push_in_26_4() {
    use plank_data::{GameVersion, game_data};

    let motion = Vec3::new(1.0, 2.0, 3.0);
    let look = Vec3::new(f64::NAN, 0.0, 0.0);
    let boosted = super::boost(motion, look);
    assert!(
        boosted.x.is_nan(),
        "26.3 keeps the non-finite push: {boosted:?}"
    );
    game_data::with_version(GameVersion::V26_4, || {
        assert_eq!(super::boost(motion, look), motion);
    });
}

/// The health of the stored mob `id`.
fn mob_health(world: &MemoryWorld, id: i32) -> f32 {
    match &world.context_ref().entities.get(id).unwrap().kind {
        EntityKind::Mob(mob) => mob.living.health,
        other => panic!("not a mob: {other:?}"),
    }
}

/// Sets the stored mob `id`'s health.
fn set_mob_health(world: &mut MemoryWorld, id: i32, health: f32) {
    match &mut world.context().entities.get_mut(id).unwrap().kind {
        EntityKind::Mob(mob) => mob.living.health = health,
        other => panic!("not a mob: {other:?}"),
    }
}

/// `FireworkRocketEntity.explode`: the `EXPLODE` game event at the rocket, with its owner as
/// the source (a sculk sensor hears a firework burst).
#[test]
fn firework_burst_posts_the_explode_game_event() {
    let mut world = world();
    let rocket = Vec3::new(0.5, 65.0, 0.5);
    let id = summoned(&mut world, rocket, Vec3::ZERO, 30);
    if let Some(projectile) = get_mut(&mut world, id) {
        projectile.common.owner = Some(5);
    }
    add_player(&mut world, 5, Vec3::new(2.0, 65.0, 0.5));
    world.listen(BlockPos::new(0, 65, 0), 16);
    let mut players = world.memory_players().clone();
    explode(&mut world, &mut players, id);
    let posts = world.take_game_events();
    let post = posts
        .iter()
        .find(|post| post.event == GameEvent::EXPLODE)
        .unwrap();
    assert_eq!(post.origin, rocket);
    assert_eq!(post.context.source, Some(EntityRef::Player(5)));
}

/// `dealExplosionDamage` (`getEntitiesOfClass(LivingEntity.class, …)`): a cow and a zombie
/// beside the player take the distance damage, a cow behind a wall takes none, and a cow
/// at 1 health dies of it.
#[test]
fn firework_explosion_hurts_mobs() {
    let mut world = world();
    let rocket = Vec3::new(0.5, 65.0, 0.5);
    add_player(&mut world, 5, Vec3::new(2.019, 65.0, 0.5));
    let cow = world.add_mob("minecraft:cow", Vec3::new(0.5, 65.0, 2.019));
    let zombie = world.add_mob("minecraft:zombie", Vec3::new(0.5, 65.0, -1.5));
    let walled = world.add_mob("minecraft:cow", Vec3::new(-3.5, 65.0, 0.5));
    for y in 63..68 {
        world.put(BlockPos::new(-2, y, 0), block("minecraft:stone"));
    }
    set_mob_health(&mut world, cow, 1.0);
    // The zombie's default armor (2) would trim its damage; clear it for the exact figure.
    match &mut world.context().entities.get_mut(zombie).unwrap().kind {
        EntityKind::Mob(mob) => mob.living.attributes.set_base("minecraft:armor", 0.0),
        other => panic!("not a mob: {other:?}"),
    }
    let id = summoned(&mut world, rocket, Vec3::ZERO, 30);
    state_of(&mut world, id).stack = rocket_stack(1, 1, 1);
    let mut players = world.memory_players().clone();
    explode(&mut world, &mut players, id);
    // The cow died of the 1.519-block damage (the same as the player's), the zombie of
    // the 2-block one, the walled cow untouched; the player keeps its own damage.
    assert!(mob_health(&world, cow) <= 0.0, "cow died");
    let expected = 20.0 - explosion_damage(1, 2.0);
    assert!(
        (mob_health(&world, zombie) - expected).abs() < 1e-4,
        "zombie {}",
        mob_health(&world, zombie)
    );
    assert_eq!(mob_health(&world, walled), 10.0);
    let health = players.get(5).unwrap().state.health;
    assert!((health - (20.0 - explosion_damage(1, 1.519))).abs() < 1e-4);
}
