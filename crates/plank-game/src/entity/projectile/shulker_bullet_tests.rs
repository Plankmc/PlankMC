//! The shulker bullet (GS): its codec, its direction choices, its flight and its hits.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::players::NoPlayers;
use crate::world::memory::MemoryWorld;

fn state_of(name: &str) -> u16 {
    plank_data::blocks::default_state(&format!("minecraft:{name}")).unwrap()
}

fn bullet(world: &mut MemoryWorld, pos: Vec3, target: Option<u128>) -> i32 {
    let mut entity =
        crate::interaction::shoot::fresh_projectile(world, "minecraft:shulker_bullet", pos, 7)
            .unwrap();
    if let EntityKind::Projectile(projectile) = &mut entity.kind
        && let ProjectileKind::ShulkerBullet(bullet) = &mut projectile.kind
    {
        bullet.target = target;
    }
    crate::entity::add_fresh_entity(world, entity)
}

fn fields(world: &MemoryWorld, id: i32) -> ShulkerBulletState {
    state(world, id).unwrap().clone()
}

fn uuid_of(world: &MemoryWorld, id: i32) -> u128 {
    world.context_ref().entities.get(id).unwrap().base.uuid
}

#[test]
fn codec_round_trip_with_a_byte_direction() {
    let state = ShulkerBulletState {
        target: Some(0x0102_0304_0506_0708_090a_0b0c_0d0e_0f10),
        dir: Some(3),
        steps: 20,
        target_delta: Vec3::new(0.15, 0.0, -0.15),
    };
    let mut out = Compound::new();
    encode(&mut out, &state);
    assert_eq!(out.get("Dir"), Some(&Tag::Byte(3)));
    let mut back = ShulkerBulletState::default();
    decode(&out, &mut back);
    assert_eq!(back, state);
    // No target and no direction: both keys left out.
    let mut out = Compound::new();
    encode(&mut out, &ShulkerBulletState::default());
    assert!(!out.contains_key("Target") && !out.contains_key("Dir"));
    // `from3DDataValue`: abs(id % 6).
    let mut stored = Compound::new();
    stored.insert("Dir", Tag::Byte(-2));
    let mut read = ShulkerBulletState::default();
    decode(&stored, &mut read);
    assert_eq!(read.dir, Some(2));
}

#[test]
fn direction_choice_steps_toward_the_target() {
    let world = MemoryWorld::new();
    let pos = Vec3::new(0.5, 64.5, 0.5);
    let aim = Aim {
        pos: Vec3::new(10.5, 64.0, 0.5),
        height: 1.8,
    };
    for seed in 0..20 {
        let mut e = JavaRandom::new(seed);
        let choice = next_direction(&world, pos, None, Some(aim), &mut e);
        // Only east leads to the target (same y block, same z): it is the only option.
        assert_eq!(choice.dir, Some(5), "seed {seed}");
        assert!((choice.delta.x - SPEED).abs() < 1e-12 && choice.delta.y == 0.0);
        assert!((10..=50).contains(&choice.steps) && choice.steps % 10 == 0);
        // The draws: the random direction, the option, the steps.
        let mut probe = JavaRandom::new(seed);
        let _ = (probe.next_int(6), probe.next_int(1), probe.next_int(5));
        assert_eq!(e.next_long(), probe.next_long());
    }
    // Avoiding the x axis there is no option: the random direction (an air block) wins.
    let mut e = JavaRandom::new(1);
    let choice = next_direction(&world, pos, Some(0), Some(aim), &mut e);
    let mut probe = JavaRandom::new(1);
    let expected = Direction::ALL[usize::try_from(probe.next_int(6)).unwrap()];
    assert_eq!(choice.dir, Some(i32::try_from(expected.ordinal()).unwrap()));
    // Within 2 blocks of the goal: no direction, straight to its centre.
    let near = Aim {
        pos: Vec3::new(1.5, 64.0, 0.5),
        height: 1.0,
    };
    let mut e = JavaRandom::new(1);
    let choice = next_direction(&world, pos, None, Some(near), &mut e);
    assert_eq!(choice.dir, None);
    assert!((choice.delta.x - SPEED).abs() < 1e-12);
}

#[test]
fn homing_bullet_hits_and_levitates_its_target() {
    let mut world = MemoryWorld::new();
    world.context().environment.difficulty = 2;
    let pig = world.add_mob("minecraft:pig", Vec3::new(3.5, 64.0, 0.5));
    let target = uuid_of(&world, pig);
    let id = bullet(&mut world, Vec3::new(0.5, 64.5, 0.5), Some(target));
    if let Some(bullet) = state_mut(&mut world, id) {
        bullet.target_delta = Vec3::new(SPEED, 0.0, 0.0);
        bullet.steps = 30;
        bullet.dir = Some(5);
    }
    let mut players = NoPlayers;
    for _ in 0..60 {
        if world.context_ref().entities.get(id).is_none() {
            break;
        }
        tick(&mut world, &mut players, id);
    }
    assert!(
        world.context_ref().entities.get(id).is_none(),
        "the hit removed it"
    );
    let EntityKind::Mob(mob) = &world.context_ref().entities.get(pig).unwrap().kind else {
        unreachable!()
    };
    assert_eq!(mob.living.health, 6.0, "4 damage");
    let levitation = u32::from(plank_data::effects::mob_effect_id("minecraft:levitation").unwrap());
    let effect = mob.living.effects.active.get(&levitation).unwrap();
    assert_eq!(effect.duration, LEVITATION_TICKS);
}

#[test]
fn bullet_without_target_falls_and_hits_the_ground() {
    let mut world = MemoryWorld::new();
    world.context().environment.difficulty = 2;
    world.put(BlockPos::new(0, 60, 0), state_of("stone"));
    let id = bullet(&mut world, Vec3::new(0.5, 62.0, 0.5), None);
    let mut players = NoPlayers;
    tick(&mut world, &mut players, id);
    let motion = world.context_ref().entities.get(id).unwrap().base.motion;
    assert!((motion.y + GRAVITY).abs() < 1e-12);
    for _ in 0..20 {
        if world.context_ref().entities.get(id).is_none() {
            break;
        }
        tick(&mut world, &mut players, id);
    }
    assert!(world.context_ref().entities.get(id).is_none());
}

#[test]
fn any_hurt_destroys_the_bullet_and_peaceful_discards_it() {
    let mut world = MemoryWorld::new();
    world.context().environment.difficulty = 2;
    let id = bullet(&mut world, Vec3::new(0.5, 70.0, 0.5), None);
    assert!(is_bullet(&world, id));
    assert!(crate::entity::physics::inside::hurt_stored(
        &mut world,
        id,
        &DamageSource::of("minecraft:player_attack"),
        1.0
    ));
    assert!(world.context_ref().entities.get(id).is_none());
    // Pickable, so other projectiles and players can hit it.
    let id = bullet(&mut world, Vec3::new(0.5, 70.0, 0.5), None);
    assert!(crate::entity::projectile::is_pickable(
        &world,
        &NoPlayers,
        EntityRef::Stored(id)
    ));
    world.context().environment.difficulty = 0;
    let mut players = NoPlayers;
    tick(&mut world, &mut players, id);
    assert!(world.context_ref().entities.get(id).is_none());
}

/// `ShulkerBullet.destroy` posts `entity_damage` at the bullet with the bullet as its
/// source, after the discard: from a hurt, and on a hit after `projectile_land`.
#[test]
fn bullet_destroy_posts_entity_damage_and_land() {
    use crate::world::game_event::GameEvent;

    let mut world = MemoryWorld::new();
    world.context().environment.difficulty = 2;
    world.listen(BlockPos::new(0, 70, 0), 16);
    let id = bullet(&mut world, Vec3::new(0.5, 70.0, 0.5), None);
    assert!(crate::entity::physics::inside::hurt_stored(
        &mut world,
        id,
        &DamageSource::of("minecraft:player_attack"),
        1.0
    ));
    let posts = world.take_game_events();
    assert_eq!(
        posts.iter().map(|post| post.event).collect::<Vec<_>>(),
        [GameEvent::ENTITY_DAMAGE]
    );
    assert_eq!(posts[0].context.source, Some(EntityRef::Stored(id)));
    assert_eq!(posts[0].origin, Vec3::new(0.5, 70.0, 0.5));

    // A ground hit: land first, then the destroy post.
    let mut world = MemoryWorld::new();
    world.context().environment.difficulty = 2;
    world.put(BlockPos::new(0, 60, 0), state_of("stone"));
    world.listen(BlockPos::new(0, 60, 0), 16);
    let id = bullet(&mut world, Vec3::new(0.5, 62.0, 0.5), None);
    let mut players = NoPlayers;
    for _ in 0..20 {
        if world.context_ref().entities.get(id).is_none() {
            break;
        }
        tick(&mut world, &mut players, id);
    }
    assert!(world.context_ref().entities.get(id).is_none());
    let posts = world.take_game_events();
    assert_eq!(
        posts.iter().map(|post| post.event).collect::<Vec<_>>(),
        [
            GameEvent::PROJECTILE_SHOOT,
            GameEvent::PROJECTILE_LAND,
            GameEvent::ENTITY_DAMAGE
        ]
    );
}

#[test]
fn a_lost_target_is_forgotten() {
    let mut world = MemoryWorld::new();
    world.context().environment.difficulty = 2;
    let id = bullet(&mut world, Vec3::new(0.5, 70.0, 0.5), Some(42));
    let mut players = NoPlayers;
    tick(&mut world, &mut players, id);
    assert_eq!(fields(&world, id).target, None);
}

/// One bullet owned by a shulker hitting the chest cow: the cow's chestplate damage
/// and the shulker's health afterwards.
fn bullet_hit(seed: i64, thorns: bool) -> (i32, f32) {
    let mut world = MemoryWorld::new();
    world.seed_randoms(0, seed, 0);
    let shulker = world.add_mob("minecraft:shulker", Vec3::new(-10.5, 64.0, 0.5));
    let owner_uuid = world.context_ref().entities.get(shulker).unwrap().base.uuid;
    let cow = world.add_mob("minecraft:cow", Vec3::new(0.5, 64.0, 0.5));
    let chest = if thorns {
        crate::loot::tests::tool("minecraft:diamond_chestplate", &[("thorns", 3)])
    } else {
        crate::loot::tests::tool("minecraft:diamond_chestplate", &[])
    };
    match &mut world.context().entities.get_mut(cow).unwrap().kind {
        EntityKind::Mob(mob) => {
            mob.mob.equipment.set(
                plank_items::components::equippable::EquipmentSlot::Chest,
                chest,
            );
        }
        _ => unreachable!(),
    }
    let mut entity = crate::interaction::shoot::fresh_projectile(
        &mut world,
        "minecraft:shulker_bullet",
        Vec3::new(-2.5, 65.0, 0.5),
        owner_uuid,
    )
    .unwrap();
    if let EntityKind::Projectile(projectile) = &mut entity.kind
        && let ProjectileKind::ShulkerBullet(bullet) = &mut projectile.kind
    {
        bullet.target = Some(world.context_ref().entities.get(cow).unwrap().base.uuid);
    }
    let id = crate::entity::add_fresh_entity(&mut world, entity);
    let hit = MoveHit::Entity(crate::entity::projectile::hit::EntityHit {
        entity: EntityRef::Stored(cow),
        location: Vec3::new(0.0, 65.0, 0.5),
    });
    let mut players = NoPlayers;
    on_hit(&mut world, &mut players, id, &hit);
    let wear = match &world.context_ref().entities.get(cow).unwrap().kind {
        EntityKind::Mob(mob) => mob
            .mob
            .equipment
            .get(plank_items::components::equippable::EquipmentSlot::Chest)
            .damage(),
        _ => unreachable!(),
    };
    let health = match &world.context_ref().entities.get(shulker).unwrap().kind {
        EntityKind::Mob(mob) => mob.living.health,
        _ => unreachable!(),
    };
    (wear, health)
}

/// `ShulkerBullet.onHitEntity` runs the victim's post-attack effects: Thorns wears the
/// cow's chestplate by 2 more and damages the owning shulker when it triggers.
#[test]
fn shulker_bullet_hit_triggers_thorns() {
    let mut triggered = false;
    for i in 0..200 {
        let seed = i * 7_919 + 3;
        let (thorns_wear, thorns_owner) = bullet_hit(seed, true);
        let (plain_wear, plain_owner) = bullet_hit(seed, false);
        if thorns_wear > plain_wear {
            assert_eq!(thorns_wear - plain_wear, 2, "seed {seed}");
            assert!(thorns_owner < plain_owner, "Thorns damages the shulker");
            triggered = true;
            break;
        }
    }
    assert!(triggered, "Thorns triggers within 200 seeds");
}
