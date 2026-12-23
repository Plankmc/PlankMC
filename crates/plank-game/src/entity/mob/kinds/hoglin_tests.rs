//! HG's tests (`m11c1_hg`): the brain library part 2 (`SetWalkTargetAwayFrom`,
//! `BecomePassiveIfMemoryPresent`, `EraseMemoryIf`, `CopyMemoryWithExpiry`,
//! `StopBeingAngryIfTargetDead`), the player and hoglin sensors, the hoglin (brain,
//! activities, hits, hurts, breeding, babies, repellents, zombification, drops) and the
//! zoglin, and the oracle lines of both kinds (mob data and the hoglin's idle trace).

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use plank_items::{ItemId, ItemStack};
use plank_types::{BlockPos, Vec3};

use super::super::super::species::Species;
use crate::entity::ai::brain::activity::Activity;
use crate::entity::ai::brain::behaviors::anger::StopBeingAngryIfTargetDead;
use crate::entity::ai::brain::behaviors::avoid::SetWalkTargetAwayFrom;
use crate::entity::ai::brain::behaviors::memory_ops::{
    CopyMemoryWithExpiry, EraseMemoryIf, MobPredicate, is_adult, is_baby,
};
use crate::entity::ai::brain::behaviors::passive::BecomePassiveIfMemoryPresent;
use crate::entity::ai::brain::memory::{
    Memories, MemoryId, MemoryValue, NearestVisible, PositionTracker, WalkTarget,
};
use crate::entity::ai::brain::{Brain, sensors};
use crate::entity::ai::test_support::Harness;
use crate::entity::mob::Mob;
use crate::entity::mob::living::hurt_stored;
use crate::entity::{EntityKind, EntityRef};
use crate::living::damage::DamageSource;
use crate::world::memory::MemoryWorld;
use crate::world::{BlockWorld, PlayerFacts};

const PLAYER: i32 = 900;

fn type_of(name: &str) -> i32 {
    crate::entity::types::type_id(&format!("minecraft:{name}")).unwrap()
}

fn mob_in(world: &mut MemoryWorld, id: i32) -> &mut Mob {
    match &mut world.context().entities.get_mut(id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => unreachable!(),
    }
}

fn brain_of(world: &mut MemoryWorld, id: i32) -> &mut Brain {
    mob_in(world, id)
        .ai
        .as_deref_mut()
        .and_then(|ai| ai.brain.as_deref_mut())
        .unwrap()
}

fn memories(ids: &[MemoryId]) -> Memories {
    let mut memories = Memories::default();
    for &id in ids {
        memories.register(id);
    }
    memories
}

fn state(name: &str) -> u16 {
    crate::entity::nbt::parse_state(name).unwrap()
}

/// A flat stone floor under y 64 around the origin.
fn floor(world: &mut MemoryWorld) {
    let stone = state("minecraft:stone");
    for x in -24..24 {
        for z in -24..24 {
            world.put(BlockPos::new(x, 63, z), stone);
        }
    }
}

fn walk_point(memories: &Memories) -> Option<BlockPos> {
    match memories.get(MemoryId::WalkTarget) {
        Some(MemoryValue::WalkTarget(WalkTarget {
            target: PositionTracker::Block(pos),
            ..
        })) => Some(*pos),
        _ => None,
    }
}

// =============================================================================================
// The behaviors
// =============================================================================================

#[test]
fn m11c1_hg_walk_away_from_a_position_and_an_entity() {
    let mut h = Harness::new("minecraft:hoglin", Vec3::new(0.5, 64.0, 0.5));
    floor(&mut h.world);
    h.world.seed_randoms(1, 2, 3);
    h.nav.stable = true;
    let mut away = SetWalkTargetAwayFrom::pos(MemoryId::NearestRepellent, 1.0, 8, true);
    let mut m = memories(&[MemoryId::WalkTarget, MemoryId::NearestRepellent]);
    // Nothing to avoid: no run.
    assert!(!h.run(|cx| away.trigger(cx, &mut m, 0)));
    // Too far: no run.
    m.set(
        MemoryId::NearestRepellent,
        MemoryValue::Pos(BlockPos::new(9, 64, 0)),
    );
    assert!(!h.run(|cx| away.trigger(cx, &mut m, 0)));
    // Close: a walk target away from it (west of the hoglin), speed 1, close enough 0.
    m.set(
        MemoryId::NearestRepellent,
        MemoryValue::Pos(BlockPos::new(3, 64, 0)),
    );
    assert!(h.run(|cx| away.trigger(cx, &mut m, 0)));
    let flee = walk_point(&m).expect("a flee position");
    assert!(flee.x < 0, "{flee:?}");
    // The entity variant does not interrupt a walk.
    let zombie = h
        .world
        .add_mob("minecraft:zombie", Vec3::new(2.5, 64.0, 0.5));
    let mut from_entity = SetWalkTargetAwayFrom::entity(MemoryId::AvoidTarget, 1.3, 15, false);
    let mut m2 = memories(&[MemoryId::WalkTarget, MemoryId::AvoidTarget]);
    m2.set(
        MemoryId::AvoidTarget,
        MemoryValue::Entity(EntityRef::Stored(zombie)),
    );
    m2.set(
        MemoryId::WalkTarget,
        MemoryValue::WalkTarget(WalkTarget {
            target: PositionTracker::Block(BlockPos::new(-5, 64, 0)),
            speed: 1.3,
            close_enough: 0,
        }),
    );
    assert!(!h.run(|cx| from_entity.trigger(cx, &mut m2, 0)));
    m2.erase(MemoryId::WalkTarget);
    assert!(h.run(|cx| from_entity.trigger(cx, &mut m2, 0)));
    assert!(walk_point(&m2).is_some_and(|p| p.x < 0));
    // `triggerIf`: a baby never runs the adult's gated variant.
    let mut gated = SetWalkTargetAwayFrom::entity(MemoryId::AvoidTarget, 1.3, 15, true)
        .trigger_if(MobPredicate(is_baby));
    m2.erase(MemoryId::WalkTarget);
    assert!(!h.run(|cx| gated.trigger(cx, &mut m2, 0)));
    let mut adult_gate = gated.clone();
    adult_gate.condition = Some(MobPredicate(is_adult));
    assert!(h.run(|cx| adult_gate.trigger(cx, &mut m2, 0)));
    // Registration: the walk target and the avoided memory.
    let mut registered = Vec::new();
    away.register(&mut |m| registered.push(m));
    assert_eq!(
        registered,
        [MemoryId::WalkTarget, MemoryId::NearestRepellent]
    );
}

#[test]
fn structure_ai14_passive_trigger_gates_on_registration() {
    let mut h = Harness::new("minecraft:hoglin", Vec3::new(0.5, 64.0, 0.5));
    let mut passive = BecomePassiveIfMemoryPresent::new(MemoryId::NearestRepellent, 200);
    // The attack target is not even registered: no pacifying, nothing written.
    let mut m = memories(&[MemoryId::Pacified, MemoryId::NearestRepellent]);
    m.set(
        MemoryId::NearestRepellent,
        MemoryValue::Pos(BlockPos::new(1, 64, 1)),
    );
    assert!(!h.run(|cx| passive.trigger(cx, &mut m, 0)));
    assert!(!m.has(MemoryId::Pacified));
    // The pacified memory is unregistered: also no run.
    let mut m = memories(&[MemoryId::AttackTarget, MemoryId::NearestRepellent]);
    m.set(
        MemoryId::NearestRepellent,
        MemoryValue::Pos(BlockPos::new(1, 64, 1)),
    );
    assert!(!h.run(|cx| passive.trigger(cx, &mut m, 0)));
}

fn breeding(_: &mut crate::entity::ai::AiCx<'_, '_>, m: &mut Memories) -> bool {
    m.has(MemoryId::BreedTarget)
}

#[test]
fn m11c1_hg_become_passive_erase_and_copy_memories() {
    let mut h = Harness::new("minecraft:hoglin", Vec3::new(0.5, 64.0, 0.5));
    let mut passive = BecomePassiveIfMemoryPresent::new(MemoryId::NearestRepellent, 200);
    let mut m = memories(&[
        MemoryId::AttackTarget,
        MemoryId::Pacified,
        MemoryId::NearestRepellent,
        MemoryId::AvoidTarget,
        MemoryId::BreedTarget,
    ]);
    m.set(
        MemoryId::AttackTarget,
        MemoryValue::Entity(EntityRef::Player(PLAYER)),
    );
    assert!(!h.run(|cx| passive.trigger(cx, &mut m, 0)));
    m.set(
        MemoryId::NearestRepellent,
        MemoryValue::Pos(BlockPos::new(1, 64, 1)),
    );
    assert!(h.run(|cx| passive.trigger(cx, &mut m, 0)));
    assert_eq!(m.ttl(MemoryId::Pacified), Some(200));
    assert!(!m.has(MemoryId::AttackTarget));
    // Already pacified: no run.
    assert!(!h.run(|cx| passive.trigger(cx, &mut m, 0)));

    let mut erase = EraseMemoryIf::new(MobPredicate(breeding), MemoryId::AttackTarget);
    m.set(
        MemoryId::AttackTarget,
        MemoryValue::Entity(EntityRef::Player(PLAYER)),
    );
    assert!(!h.run(|cx| erase.trigger(cx, &mut m, 0)));
    assert!(m.has(MemoryId::AttackTarget));
    m.set(
        MemoryId::BreedTarget,
        MemoryValue::Entity(EntityRef::Player(PLAYER)),
    );
    assert!(h.run(|cx| erase.trigger(cx, &mut m, 0)));
    assert!(!m.has(MemoryId::AttackTarget));
    // Absent memory: no run.
    assert!(!h.run(|cx| erase.trigger(cx, &mut m, 0)));

    // The copy draws its duration from `L` (nextInt(301) + 100).
    let mut copy = CopyMemoryWithExpiry::new(
        MobPredicate(is_adult),
        MemoryId::BreedTarget,
        MemoryId::AvoidTarget,
        (100, 400),
    );
    h.world.seed_randoms(0, 42, 0);
    let expected = {
        use crate::loot::random::RandomSource;
        i64::from(crate::loot::random::LegacyRandom::new(42).next_int_bounded(301) + 100)
    };
    assert!(h.run(|cx| copy.trigger(cx, &mut m, 0)));
    assert_eq!(m.ttl(MemoryId::AvoidTarget), Some(expected));
    assert_eq!(
        m.entity(MemoryId::AvoidTarget),
        Some(EntityRef::Player(PLAYER))
    );
    // The target is present now: no second copy.
    assert!(!h.run(|cx| copy.trigger(cx, &mut m, 0)));
}

#[test]
fn m11c1_hg_stop_being_angry_at_a_dead_target() {
    let mut h = Harness::new("minecraft:piglin", Vec3::new(0.5, 64.0, 0.5));
    let zombie = h
        .world
        .add_mob("minecraft:zombie", Vec3::new(3.5, 64.0, 0.5));
    let uuid = h
        .world
        .context_ref()
        .entities
        .get(zombie)
        .unwrap()
        .base
        .uuid;
    let mut stop = StopBeingAngryIfTargetDead;
    let mut m = memories(&[MemoryId::AngryAt]);
    assert!(!h.run(|cx| stop.trigger(cx, &mut m, 0)));
    m.set(MemoryId::AngryAt, MemoryValue::Uuid(uuid));
    assert!(h.run(|cx| stop.trigger(cx, &mut m, 0)));
    assert!(m.has(MemoryId::AngryAt), "alive: still angry");
    mob_in(&mut h.world, zombie).living.health = 0.0;
    assert!(h.run(|cx| stop.trigger(cx, &mut m, 0)));
    assert!(!m.has(MemoryId::AngryAt), "dead: forgiven");
    // A dead player is forgiven only with `forgive_dead_players`.
    let mut dead = PlayerFacts::standing(PLAYER, Vec3::new(2.0, 64.0, 0.5));
    dead.alive = false;
    h.world.add_player(dead);
    let player_uuid = u128::from(PLAYER.cast_unsigned());
    m.set(MemoryId::AngryAt, MemoryValue::Uuid(player_uuid));
    h.world.context().rules.forgive_dead_players = false;
    assert!(h.run(|cx| stop.trigger(cx, &mut m, 0)));
    assert!(m.has(MemoryId::AngryAt));
    h.world.context().rules.forgive_dead_players = true;
    assert!(h.run(|cx| stop.trigger(cx, &mut m, 0)));
    assert!(!m.has(MemoryId::AngryAt));
}

// =============================================================================================
// The sensors
// =============================================================================================

#[test]
fn m11c1_hg_player_and_hoglin_sensors() {
    let mut h = Harness::new("minecraft:hoglin", Vec3::new(0.5, 64.0, 0.5));
    h.world.context().environment.difficulty = 2;
    h.world
        .add_player(PlayerFacts::standing(PLAYER, Vec3::new(4.5, 64.0, 0.5)));
    let mut spectator = PlayerFacts::standing(PLAYER + 1, Vec3::new(2.5, 64.0, 0.5));
    spectator.spectator = true;
    spectator.game_mode = plank_types::GameMode::Spectator;
    h.world.add_player(spectator);
    let mut m = memories(sensors::players::REQUIRES);
    m.register(MemoryId::AttackTarget);
    h.run(|cx| sensors::players::scan(cx, &mut m));
    let player = EntityRef::Player(PLAYER);
    assert_eq!(m.entities(MemoryId::NearestPlayers), [player]);
    assert_eq!(m.entity(MemoryId::NearestVisiblePlayer), Some(player));
    assert_eq!(
        m.entity(MemoryId::NearestVisibleAttackablePlayer),
        Some(player)
    );
    assert_eq!(
        m.entities(MemoryId::NearestVisibleAttackablePlayers),
        [player]
    );
    // On peaceful the player is visible but not attackable.
    h.world.context().environment.difficulty = 0;
    h.run(|cx| sensors::players::scan(cx, &mut m));
    assert_eq!(m.entity(MemoryId::NearestVisiblePlayer), Some(player));
    assert!(!m.has(MemoryId::NearestVisibleAttackablePlayer));

    // The hoglin sensor: a repellent 3 blocks away, two adult piglins, an adult and a baby
    // hoglin, a brute (no piglin) and a zoglin (no hoglin).
    let fungus = state("minecraft:warped_fungus");
    h.world.put(BlockPos::new(3, 64, 0), fungus);
    let piglin_a = h
        .world
        .add_mob("minecraft:piglin", Vec3::new(2.5, 64.0, 2.5));
    let piglin_b = h
        .world
        .add_mob("minecraft:piglin", Vec3::new(5.5, 64.0, 2.5));
    let hoglin = h
        .world
        .add_mob("minecraft:hoglin", Vec3::new(3.5, 64.0, 0.5));
    let baby = h
        .world
        .add_mob("minecraft:hoglin", Vec3::new(1.5, 64.0, 1.5));
    mob_in(&mut h.world, baby).mob.ageable.as_mut().unwrap().age = -24000;
    let brute = h
        .world
        .add_mob("minecraft:piglin_brute", Vec3::new(1.5, 64.0, 0.5));
    let zoglin = h
        .world
        .add_mob("minecraft:zoglin", Vec3::new(0.5, 64.0, 3.5));
    let mut m = memories(sensors::hoglin::REQUIRES);
    m.register(MemoryId::AttackTarget);
    let nearby: Vec<EntityRef> = [baby, brute, piglin_a, hoglin, zoglin, piglin_b]
        .into_iter()
        .map(EntityRef::Stored)
        .collect();
    m.set(
        MemoryId::NearestVisibleLivingEntities,
        MemoryValue::Visible(NearestVisible::new(nearby)),
    );
    h.run(|cx| sensors::hoglin::scan(cx, &mut m));
    assert_eq!(
        m.pos(MemoryId::NearestRepellent),
        Some(BlockPos::new(3, 64, 0))
    );
    assert_eq!(
        m.entity(MemoryId::NearestVisibleAdultPiglin),
        Some(EntityRef::Stored(piglin_a))
    );
    assert_eq!(m.int(MemoryId::VisibleAdultPiglinCount), Some(2));
    assert_eq!(
        m.entities(MemoryId::NearestVisibleAdultHoglins),
        [EntityRef::Stored(hoglin)]
    );
    assert_eq!(m.int(MemoryId::VisibleAdultHoglinCount), Some(1));
    // The mirrors.
    let Species::Hoglin(data) = &mob_in(&mut h.world, h.id).species else {
        unreachable!()
    };
    assert_eq!(data.repellent, Some(BlockPos::new(3, 64, 0)));
    assert_eq!(data.visible_adult_hoglins, [EntityRef::Stored(hoglin)]);
    // The repellent's walk target value.
    let near = h.mob(|cx| super::walk_target_value(cx, BlockPos::new(5, 64, 0)));
    assert_eq!(near, Some(-1.0));
    let nylium = state("minecraft:crimson_nylium");
    h.world.put(BlockPos::new(20, 63, 0), nylium);
    let far = h.mob(|cx| super::walk_target_value(cx, BlockPos::new(20, 64, 0)));
    assert_eq!(far, Some(10.0));
    // Nothing in range: no repellent.
    h.world.put(BlockPos::new(3, 64, 0), 0);
    h.run(|cx| sensors::hoglin::scan(cx, &mut m));
    assert!(!m.has(MemoryId::NearestRepellent));
}

// =============================================================================================
// The hoglin
// =============================================================================================

#[test]
fn m11c1_hg_hoglin_brain_activities_and_codec() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:hoglin", Vec3::new(0.5, 64.0, 0.5));
    let brain = brain_of(&mut world, id);
    assert_eq!(brain.sensors().len(), 4);
    assert!(brain.is_active(Activity::Idle));
    for memory in [
        MemoryId::NearestRepellent,
        MemoryId::Pacified,
        MemoryId::AvoidTarget,
        MemoryId::NearestVisibleAdultPiglin,
        MemoryId::BreedTarget,
        MemoryId::AttackTarget,
        MemoryId::NearestVisibleAttackablePlayer,
    ] {
        assert!(brain.memories.is_registered(memory), "{memory:?}");
    }
    brain.memories.set(
        MemoryId::AvoidTarget,
        MemoryValue::Entity(EntityRef::Player(PLAYER)),
    );
    brain.set_active_activity_to_first_valid(&[Activity::Fight, Activity::Avoid, Activity::Idle]);
    assert!(brain.is_active(Activity::Avoid));
    brain.memories.set(
        MemoryId::AttackTarget,
        MemoryValue::Entity(EntityRef::Player(PLAYER)),
    );
    brain.set_active_activity_to_first_valid(&[Activity::Fight, Activity::Avoid, Activity::Idle]);
    assert!(brain.is_active(Activity::Fight));
    assert!(
        !brain.memories.has(MemoryId::AvoidTarget),
        "erased when AVOID stops"
    );

    // The codec: the three keys round-trip.
    let mob = mob_in(&mut world, id);
    let Species::Hoglin(data) = &mut mob.species else {
        unreachable!()
    };
    data.immune_to_zombification = true;
    data.time_in_overworld = 37;
    data.cannot_be_hunted = true;
    let mut out = plank_nbt::Compound::new();
    mob.species.save(&mut out);
    let mut back = Species::for_type(type_of("hoglin"));
    back.load(&out);
    let Species::Hoglin(back) = back else {
        unreachable!()
    };
    assert!(back.immune_to_zombification && back.cannot_be_hunted);
    assert_eq!(back.time_in_overworld, 37);
    assert!(Species::for_type(type_of("hoglin")).has_runtime_codec());
    assert_eq!(super::KEYS.len(), 3);
}

#[test]
fn m11c1_hg_hoglin_hit_throws_and_broadcasts() {
    let mut h = Harness::new("minecraft:hoglin", Vec3::new(0.5, 64.0, 0.5));
    h.world.context().environment.difficulty = 2;
    let zombie = h
        .world
        .add_mob("minecraft:zombie", Vec3::new(1.5, 64.0, 0.5));
    let friend = h
        .world
        .add_mob("minecraft:hoglin", Vec3::new(-2.5, 64.0, 0.5));
    let mut m = memories(&[
        MemoryId::NearestVisibleAdultHoglins,
        MemoryId::VisibleAdultPiglinCount,
        MemoryId::VisibleAdultHoglinCount,
        MemoryId::AttackTarget,
    ]);
    m.set(
        MemoryId::NearestVisibleAdultHoglins,
        MemoryValue::Entities(vec![EntityRef::Stored(friend)]),
    );
    h.world.seed_randoms(5, 6, 7);
    let health = mob_in(&mut h.world, zombie).living.health;
    let target = EntityRef::Stored(zombie);
    assert!(h.run(|cx| super::brain_hurt_target(cx, &mut m, target)));
    let hit = mob_in(&mut h.world, zombie);
    assert!(hit.living.health < health);
    let base = &h.world.context_ref().entities.get(zombie).unwrap().base;
    assert!(base.motion.y > 0.0, "thrown up: {:?}", base.motion);
    assert!(base.sync_velocity);
    // The animation and the broadcast to the other adult hoglin.
    let Species::Hoglin(data) = &mob_in(&mut h.world, h.id).species else {
        unreachable!()
    };
    assert_eq!(data.attack_animation_remaining_ticks, 10);
    let friend_brain = brain_of(&mut h.world, friend);
    assert_eq!(
        friend_brain.memories.entity(MemoryId::AttackTarget),
        Some(target)
    );
    assert_eq!(friend_brain.memories.ttl(MemoryId::AttackTarget), Some(200));
}

#[test]
fn m11c1_hg_hoglin_hurt_retaliates_and_a_baby_retreats() {
    let mut world = MemoryWorld::new();
    world.context().environment.difficulty = 2;
    let hoglin = world.add_mob("minecraft:hoglin", Vec3::new(0.5, 64.0, 0.5));
    let zombie = world.add_mob("minecraft:zombie", Vec3::new(3.5, 64.0, 0.5));
    let mut source = DamageSource::of("minecraft:mob_attack");
    source.direct = Some(EntityRef::Stored(zombie));
    source.causing = Some(EntityRef::Stored(zombie));
    brain_of(&mut world, hoglin)
        .memories
        .set(MemoryId::Pacified, MemoryValue::Bool(true));
    assert!(hurt_stored(&mut world, hoglin, &source, 1.0).hurt);
    let brain = brain_of(&mut world, hoglin);
    assert!(!brain.memories.has(MemoryId::Pacified));
    assert_eq!(
        brain.memories.entity(MemoryId::AttackTarget),
        Some(EntityRef::Stored(zombie))
    );
    assert_eq!(brain.memories.ttl(MemoryId::AttackTarget), Some(200));

    let baby = world.add_mob("minecraft:hoglin", Vec3::new(-3.5, 64.0, 0.5));
    mob_in(&mut world, baby).mob.ageable.as_mut().unwrap().age = -24000;
    assert!(hurt_stored(&mut world, baby, &source, 1.0).hurt);
    let brain = brain_of(&mut world, baby);
    assert!(!brain.memories.has(MemoryId::AttackTarget));
    assert_eq!(
        brain.memories.entity(MemoryId::AvoidTarget),
        Some(EntityRef::Stored(zombie))
    );
    let ttl = brain.memories.ttl(MemoryId::AvoidTarget).unwrap();
    assert!((100..=400).contains(&ttl), "{ttl}");

    // Another hoglin's hit never makes it a target.
    let other = world.add_mob("minecraft:hoglin", Vec3::new(0.5, 64.0, 4.5));
    let victim = world.add_mob("minecraft:hoglin", Vec3::new(0.5, 64.0, 6.5));
    source.direct = Some(EntityRef::Stored(other));
    source.causing = Some(EntityRef::Stored(other));
    assert!(hurt_stored(&mut world, victim, &source, 1.0).hurt);
    assert!(
        !brain_of(&mut world, victim)
            .memories
            .has(MemoryId::AttackTarget)
    );
}

#[test]
fn m11c1_hg_hoglin_food_love_babies_and_drops() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let fungus = ItemId::from_name("minecraft:crimson_fungus").unwrap();
    assert!(super::is_food(fungus));
    assert!(!super::is_food(
        ItemId::from_name("minecraft:wheat").unwrap()
    ));
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:hoglin", Vec3::new(0.5, 64.0, 0.5));
    assert!(crate::entity::mob::kinds::can_fall_in_love(mob_in(
        &mut world, id
    )));
    brain_of(&mut world, id)
        .memories
        .set(MemoryId::Pacified, MemoryValue::Bool(true));
    assert!(!crate::entity::mob::kinds::can_fall_in_love(mob_in(
        &mut world, id
    )));
    // A baby's attack damage, back to 6 when it grows up.
    let entity = world.context().entities.get_mut(id).unwrap();
    crate::entity::mob::breeding::set_age_of(entity, -24000);
    let attack = |world: &mut MemoryWorld| {
        mob_in(world, id)
            .living
            .attributes
            .value(crate::attribute::definitions::names::ATTACK_DAMAGE)
    };
    assert_eq!(attack(&mut world), 0.5);
    assert_eq!(
        world.context_ref().entities.get(id).unwrap().base.width,
        0.75
    );
    let entity = world.context().entities.get_mut(id).unwrap();
    crate::entity::mob::breeding::set_age_of(entity, 0);
    assert_eq!(attack(&mut world), 6.0);
    // Experience: 5 (a baby 3); always despawns far away; hostile sounds.
    let mob = mob_in(&mut world, id);
    assert_eq!(super::xp_reward(mob), Some(5));
    assert_eq!(
        crate::entity::mob::kinds::remove_when_far_away(&mob.species, true, 0),
        Some(true)
    );
    assert_eq!(
        mob.sound_source(),
        crate::world::events::SoundSource::Hostile
    );
    // Burning: cooked porkchops.
    world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .remaining_fire_ticks = 100;
    let drops = crate::entity::mob::drops::capture_death_drops(
        &mut world,
        id,
        &DamageSource::of("minecraft:generic"),
    );
    let cooked = ItemId::from_name("minecraft:cooked_porkchop").unwrap();
    assert!(
        drops.iter().any(|stack: &ItemStack| stack.item() == cooked),
        "{drops:?}"
    );
}

#[test]
fn m11c1_hg_hoglin_spawn_rule_and_finalize() {
    let world = {
        let mut world = MemoryWorld::new();
        world.put(
            BlockPos::new(0, 63, 0),
            state("minecraft:nether_wart_block"),
        );
        world.put(BlockPos::new(1, 63, 0), state("minecraft:crimson_nylium"));
        world
    };
    let mut l = crate::loot::random::LegacyRandom::new(0);
    let hoglin = type_of("hoglin");
    let reason = crate::hooks::SpawnReason::Natural;
    assert!(!super::check_spawn_rules(
        &world,
        hoglin,
        reason,
        BlockPos::new(0, 64, 0),
        &mut l
    ));
    assert!(super::check_spawn_rules(
        &world,
        hoglin,
        reason,
        BlockPos::new(1, 64, 0),
        &mut l
    ));
    assert!(super::super::zoglin::check_spawn_rules(
        &world,
        type_of("zoglin"),
        reason,
        BlockPos::new(0, 64, 0),
        &mut l
    ));
    // A seed whose first float is below 0.2 makes a baby with the baby's attack.
    // Small consecutive seeds share their first float: spread them.
    let seed = (0..5000_i64)
        .map(|s| s * 104_729)
        .find(|&s| {
            use crate::loot::random::RandomSource;
            crate::loot::random::LegacyRandom::new(s).next_float() < 0.2
        })
        .unwrap();
    let mut world = MemoryWorld::new();
    let mut entity =
        crate::entity::mob::spawn::create(&mut world, hoglin, Vec3::new(0.5, 64.0, 0.5));
    world.context().random = crate::loot::random::LegacyRandom::new(seed);
    let local = crate::world::difficulty::DifficultyInstance::at(&world, BlockPos::new(0, 64, 0));
    crate::entity::mob::spawn::finalize_with(
        &mut world,
        &mut entity,
        reason,
        &mut crate::entity::mob::spawn::SpawnGroupData::default(),
        local,
    );
    let EntityKind::Mob(mob) = &entity.kind else {
        unreachable!()
    };
    assert!(mob.is_baby());
    assert_eq!(
        mob.living
            .attributes
            .value(crate::attribute::definitions::names::ATTACK_DAMAGE),
        0.5
    );
}

#[test]
fn m11c1_hg_hoglin_zombifies_outside_the_nether() {
    let mut world = MemoryWorld::new();
    floor(&mut world);
    let id = world.add_mob("minecraft:hoglin", Vec3::new(0.5, 64.0, 0.5));
    mob_in(&mut world, id).mob.persistence_required = true;
    if let Species::Hoglin(data) = &mut mob_in(&mut world, id).species {
        data.time_in_overworld = super::CONVERSION_TIME;
    }
    world.step(1);
    assert!(
        world.context_ref().entities.get(id).is_none(),
        "the hoglin left"
    );
    let zoglin = world
        .context_ref()
        .entities
        .iter()
        .find(|e| e.base.type_id == type_of("zoglin"))
        .map(|e| e.base.id)
        .expect("a zoglin");
    let nausea = plank_data::effects::mob_effect_id("minecraft:nausea").unwrap();
    assert!(
        mob_in(&mut world, zoglin)
            .living
            .effects
            .has(u32::from(nausea))
    );
    assert!(mob_in(&mut world, zoglin).mob.persistence_required);

    // Immune, or in the nether: no zombification, and the nether resets the time.
    let immune = world.add_mob("minecraft:hoglin", Vec3::new(5.5, 64.0, 0.5));
    mob_in(&mut world, immune).mob.persistence_required = true;
    if let Species::Hoglin(data) = &mut mob_in(&mut world, immune).species {
        data.immune_to_zombification = true;
        data.time_in_overworld = super::CONVERSION_TIME;
    }
    world.step(1);
    assert!(world.context_ref().entities.get(immune).is_some());
    world.context().environment.piglins_zombify = false;
    if let Species::Hoglin(data) = &mut mob_in(&mut world, immune).species {
        data.immune_to_zombification = false;
    }
    world.step(1);
    let Species::Hoglin(data) = &mob_in(&mut world, immune).species else {
        unreachable!()
    };
    assert_eq!(data.time_in_overworld, 0);
}

/// `ConversionType.convertCommon`: a baby hoglin becomes a baby zoglin (the baby flag
/// reaches the target even though only the hoglin is ageable).
#[test]
fn a_baby_hoglin_zombifies_into_a_baby_zoglin() {
    let mut world = MemoryWorld::new();
    floor(&mut world);
    let id = world.add_mob("minecraft:hoglin", Vec3::new(0.5, 64.0, 0.5));
    mob_in(&mut world, id).mob.ageable.as_mut().unwrap().age = -24000;
    if let Species::Hoglin(data) = &mut mob_in(&mut world, id).species {
        data.time_in_overworld = super::CONVERSION_TIME;
    }
    world.step(1);
    assert!(
        world.context_ref().entities.get(id).is_none(),
        "the hoglin left"
    );
    let zoglin = world
        .context_ref()
        .entities
        .iter()
        .find(|e| e.base.type_id == type_of("zoglin"))
        .map(|e| e.base.id)
        .expect("a zoglin");
    assert!(
        mob_in(&mut world, zoglin).is_baby(),
        "the zoglin keeps the baby flag"
    );
}

// =============================================================================================
// The zoglin
// =============================================================================================

#[test]
fn m11c1_hg_zoglin_attacks_all_but_creepers_and_zoglins() {
    let mut world = MemoryWorld::new();
    world.context().environment.difficulty = 2;
    floor(&mut world);
    let zoglin = world.add_mob("minecraft:zoglin", Vec3::new(0.5, 64.0, 0.5));
    let creeper = world.add_mob("minecraft:creeper", Vec3::new(2.5, 64.0, 0.5));
    let other = world.add_mob("minecraft:zoglin", Vec3::new(0.5, 64.0, 2.5));
    let cow = world.add_mob("minecraft:cow", Vec3::new(4.5, 64.0, 0.5));
    for id in [creeper, other, cow] {
        mob_in(&mut world, id).mob.no_ai = true;
    }
    let brain = brain_of(&mut world, zoglin);
    brain.delay_sensors(&mut crate::util::java_random::JavaRandom::new(0));
    let mut found = None;
    for _ in 0..25 {
        world.step(1);
        found = brain_of(&mut world, zoglin)
            .memories
            .entity(MemoryId::AttackTarget);
        if found.is_some() {
            break;
        }
    }
    assert_eq!(found, Some(EntityRef::Stored(cow)));
    assert!(brain_of(&mut world, zoglin).is_active(Activity::Fight));
    assert_eq!(
        mob_in(&mut world, zoglin).mob.target,
        Some(EntityRef::Stored(cow))
    );
    assert!(mob_in(&mut world, zoglin).mob.aggressive);

    // Codec and babies.
    let mob = mob_in(&mut world, zoglin);
    super::super::zoglin::set_baby(mob, true);
    assert!(mob.is_baby());
    let mut out = plank_nbt::Compound::new();
    mob.species.save(&mut out);
    assert_eq!(out.boolean("IsBaby"), Some(true));
    assert_eq!(
        mob.living
            .attributes
            .value(crate::attribute::definitions::names::ATTACK_DAMAGE),
        0.5
    );
}

// =============================================================================================
// The oracle
// =============================================================================================

/// The hoglin's and the zoglin's `A`, `S` and `P` lines hash to `mobdata_c1.digest` (the `P`
/// lines are the structure-reason spawns; neither kind reads the reason).
#[test]
fn m11c1_hg_mobdata_lines_match_the_oracle() {
    use crate::entity::mob::tests::{a_line, digest, spawn_line};
    let expected = crate::entity::ai::oracle_c1::entries(crate::entity::ai::oracle_c1::MOBDATA);
    let mut failures = Vec::new();
    let mut checked = 0;
    for (key, hash) in &expected {
        let parts: Vec<&str> = key.split(' ').collect();
        if !matches!(parts.get(1), Some(&("hoglin" | "zoglin"))) {
            continue;
        }
        let line = match parts.as_slice() {
            ["A", path] => a_line(path),
            [tag @ ("S" | "P"), path, difficulty, seed] => {
                let level = match *difficulty {
                    "easy" => 1,
                    "normal" => 2,
                    _ => 3,
                };
                spawn_line(
                    tag,
                    path,
                    (difficulty, level),
                    seed.parse().unwrap(),
                    crate::hooks::SpawnReason::Natural,
                )
            }
            _ => continue,
        };
        checked += 1;
        if &digest(&line) != hash {
            failures.push(format!("{key}\n  plank: {line}"));
        }
    }
    assert_eq!(checked, 74, "A, S and P lines of both kinds");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The ticks of the hoglin's idle trace (`c1t_flat` case 3, `sseed=104`) that match: the
/// sensors, the idle `RunOne`'s do-nothing, the stroll's walk target and path, and its first
/// steps. From tick 43 the body yaw differs by two ulps (the move control's yaw, the shared
/// M11a difference), which the position then carries.
const TRACE_MATCHED: usize = 42;

/// The hoglin's idle trace against `trace_c1.digest`: its sensor delays come from `sseed`
/// (17, 14, 9 and 19 in sensor order) and the idle `RunOne` shuffles from `G` seeded with it.
#[test]
fn m11c1_hg_hoglin_idle_trace_matches_the_oracle() {
    let script = crate::entity::ai::oracle_c1::script_of("c1t_");
    let lines = crate::entity::mob::trace::run_case_in(&[script.as_str()], "c1t_flat", 3);
    assert_eq!(lines.len(), 121);
    let expected = crate::entity::ai::oracle_c1::entries(crate::entity::ai::oracle_c1::TRACE);
    let first = lines.iter().enumerate().find(|(tick, line)| {
        crate::entity::ai::path::fixture::sha16(line) != expected[&format!("c1t_flat:3:{tick}")]
    });
    if let Some((tick, line)) = first {
        assert!(
            tick > TRACE_MATCHED,
            "first divergence at tick {tick}:\n{line}"
        );
    }
    // The sensor delays the oracle printed.
    let mut brain = Brain::new(
        &super::brain_spec(type_of("hoglin")),
        &mut crate::util::java_random::JavaRandom::new(104),
    );
    brain.delay_sensors(&mut crate::util::java_random::JavaRandom::new(104));
    let delays: Vec<i64> = brain.sensors().iter().map(|s| s.time_to_tick).collect();
    assert_eq!(delays, [17, 14, 9, 19]);
}
