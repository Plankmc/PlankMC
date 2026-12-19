//! BR's tests (`m11c2_br`): the breeze's attributes and brain, its shoot/jump/slide memory
//! flow, the breeze wind charge, deflection and immunity, and the M11c2 oracle lines of the
//! breeze (mob data, spawn gates and its brain trace).

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use plank_types::{BlockPos, Vec3};

use super::super::breeze_ai::{
    LongJump, Shoot, ShootWhenStuck, Slide, SlideToTargetSink, uncertainty,
};
use super::{BreezePose, deflection};
use crate::entity::ai::brain::Brain;
use crate::entity::ai::brain::activity::Activity;
use crate::entity::ai::brain::memory::{
    Memories, MemoryId, MemoryValue, PositionTracker, WalkTarget,
};
use crate::entity::ai::oracle_c2;
use crate::entity::ai::test_support::Harness;
use crate::entity::mob::Mob;
use crate::entity::mob::placement::{self, Placement};
use crate::entity::mob::species::Species;
use crate::entity::{EntityKind, EntityRef};
use crate::hooks::SpawnReason;
use crate::living::damage::DamageSource;
use crate::loot::random::{LegacyRandom, RandomSource};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;
use crate::world::memory::MemoryWorld;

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

fn breeze_type() -> i32 {
    type_of("breeze")
}

fn charge_type() -> i32 {
    type_of("breeze_wind_charge")
}

fn breeze_charges(world: &MemoryWorld) -> Vec<&crate::entity::Entity> {
    world
        .context_ref()
        .entities
        .iter()
        .filter(|entity| entity.base.type_id == charge_type())
        .collect()
}

// =============================================================================================
// Attributes, brain and identity
// =============================================================================================

#[test]
fn m11c2_br_attributes_brain_and_path_profile() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:breeze", Vec3::new(0.5, 64.0, 0.5));
    let mob = mob_in(&mut world, id);
    assert!(matches!(mob.species, Species::Breeze(_)));
    assert!(mob.species.is_monster());
    assert!(mob.species.has_runtime_codec());
    assert!(mob.species.is_c2());
    assert!(!mob.species.is_c1());
    assert!(!mob.species.is_ageable());
    let attributes = &mob.living.attributes;
    assert_eq!(attributes.value("minecraft:max_health"), 30.0);
    assert!((attributes.value("minecraft:movement_speed") - 0.63).abs() < 1.0e-7);
    assert_eq!(attributes.value("minecraft:follow_range"), 24.0);
    assert_eq!(attributes.value("minecraft:attack_damage"), 3.0);
    assert_eq!(mob.living.health, 30.0);
    assert_eq!(super::max_head_yaw(mob), 30.0);
    assert_eq!(super::XP_REWARD, 10);

    let brain = brain_of(&mut world, id);
    let sensors: Vec<&str> = brain.sensors().iter().map(|s| s.kind.name()).collect();
    assert_eq!(
        sensors,
        [
            "nearest_living_entities",
            "hurt_by",
            "nearest_players",
            "breeze_attack_entity_sensor"
        ]
    );
    // The default activity is FIGHT (the brain starts core+fight).
    assert!(brain.is_active(Activity::Core));
    assert!(brain.is_active(Activity::Fight));
    assert!(!brain.is_active(Activity::Idle));
    for memory in [
        MemoryId::AttackTarget,
        MemoryId::BreezeJumpCooldown,
        MemoryId::BreezeShoot,
        MemoryId::BreezeShootCharging,
        MemoryId::BreezeShootRecovering,
        MemoryId::BreezeShootCooldown,
        MemoryId::BreezeJumpInhaling,
        MemoryId::BreezeJumpTarget,
        MemoryId::BreezeLeavingWater,
        MemoryId::NearestAttackable,
    ] {
        assert!(brain.memories.is_registered(memory), "{memory:?}");
    }
    super::super::breeze_ai::update_activity(brain);
    assert!(brain.is_active(Activity::Idle));
    assert!(!brain.is_active(Activity::Fight));

    // The path profile: ground navigation with the two maluses.
    let profile = crate::entity::ai::path::types::profile(breeze_type()).unwrap();
    assert_eq!(
        profile
            .malus
            .get(crate::entity::ai::path::types::PathType::Fire),
        -1.0
    );
    assert_eq!(
        profile
            .malus
            .get(crate::entity::ai::path::types::PathType::OnTopOfTrapdoor),
        -1.0
    );
}

#[test]
fn m11c2_br_can_attack_only_players_and_golems() {
    let mut h = Harness::new("minecraft:breeze", Vec3::new(0.5, 64.0, 0.5));
    let zombie = h
        .world
        .add_mob("minecraft:zombie", Vec3::new(2.5, 64.0, 0.5));
    let golem = h
        .world
        .add_mob("minecraft:iron_golem", Vec3::new(3.5, 64.0, 0.5));
    h.world.add_player(crate::world::PlayerFacts::standing(
        900,
        Vec3::new(4.5, 64.0, 0.5),
    ));
    h.mob(|cx| {
        let zombie = cx.living(EntityRef::Stored(zombie)).unwrap();
        assert!(!super::can_attack(cx, &zombie));
        let golem = cx.living(EntityRef::Stored(golem)).unwrap();
        assert!(super::can_attack(cx, &golem));
        let player = cx.living(EntityRef::Player(900)).unwrap();
        assert!(super::can_attack(cx, &player));
    });
}

#[test]
fn m11c2_br_pose_is_synched_to_the_client() {
    use crate::entity::data::{DataValue, SynchedData, index};

    let type_id = breeze_type();
    let slot = index(type_id, "DATA_POSE").unwrap();
    let mut synched = SynchedData::default();
    // Standing is the definition's default: nothing is sent.
    super::sync_data(type_id, &super::BreezeData::default(), &mut synched);
    assert!(synched.values().is_empty());
    // A pose is the Pose id as a VarInt.
    super::sync_data(
        type_id,
        &super::BreezeData {
            pose: BreezePose::Inhaling,
            ..Default::default()
        },
        &mut synched,
    );
    assert_eq!(synched.get(slot), Some(&DataValue::Encoded(vec![17])));
    assert!(synched.is_dirty_at(slot));
    // `set_pose` writes it at once.
    let mut h = Harness::new("minecraft:breeze", Vec3::new(0.5, 64.0, 0.5));
    h.mob(|cx| super::set_pose(cx, BreezePose::Shooting));
    assert_eq!(
        h.world
            .context_ref()
            .entities
            .get(h.id)
            .and_then(|e| e.base.data.get(slot)),
        Some(&DataValue::Encoded(vec![16]))
    );
}

// =============================================================================================
// Shoot
// =============================================================================================

#[test]
fn m11c2_br_shoot_charges_recovers_and_cools_down() {
    let mut h = Harness::new("minecraft:breeze", Vec3::new(0.5, 64.0, 0.5));
    h.world.seed_randoms(7, 8, 9);
    let target = h
        .world
        .add_mob("minecraft:zombie", Vec3::new(8.5, 64.0, 0.5));
    let mut m = memories(&[
        MemoryId::AttackTarget,
        MemoryId::BreezeShoot,
        MemoryId::BreezeShootCharging,
        MemoryId::BreezeShootRecovering,
        MemoryId::BreezeShootCooldown,
        MemoryId::WalkTarget,
        MemoryId::BreezeJumpTarget,
    ]);
    let mut shoot = Shoot;
    // No target: no start.
    assert!(!h.run(|cx| shoot.check_extra_start_conditions(cx, &mut m)));
    m.set(
        MemoryId::AttackTarget,
        MemoryValue::Entity(EntityRef::Stored(target)),
    );
    m.set(MemoryId::BreezeShoot, MemoryValue::Bool(true));
    assert!(h.run(|cx| shoot.check_extra_start_conditions(cx, &mut m)));
    h.run(|cx| shoot.start(cx, &mut m, 0));
    assert_eq!(h.mob(|cx| cx.mob().breeze_pose()), BreezePose::Shooting);
    assert_eq!(m.ttl(MemoryId::BreezeShootCharging), Some(15));
    assert_eq!(
        h.world
            .context_ref()
            .events
            .entities
            .events()
            .iter()
            .filter(|e| matches!(e, crate::entity::events::EntityEvent::Sound { .. }))
            .count(),
        1,
        "the inhale sound"
    );
    // Charging: no shot yet.
    h.run(|cx| shoot.tick(cx, &mut m, 1));
    assert!(!m.has(MemoryId::BreezeShootRecovering));
    assert!(breeze_charges(&h.world).is_empty());
    // The charge expired: the tick shoots and starts the 4-tick recovery.
    m.erase(MemoryId::BreezeShootCharging);
    h.run(|cx| shoot.tick(cx, &mut m, 2));
    assert_eq!(m.ttl(MemoryId::BreezeShootRecovering), Some(4));
    let charges = breeze_charges(&h.world);
    assert_eq!(charges.len(), 1);
    let charge = charges[0];
    let speed = (charge.base.motion.x * charge.base.motion.x
        + charge.base.motion.y * charge.base.motion.y
        + charge.base.motion.z * charge.base.motion.z)
        .sqrt();
    assert!((speed - 0.7).abs() < 0.08, "{speed}");
    assert!((charge.base.pos.y - (64.0 + 1.77 / 2.0 + 0.3)).abs() < 1.0e-6);
    match &charge.kind {
        EntityKind::Projectile(projectile) => match &projectile.kind {
            crate::entity::projectile::ProjectileKind::WindCharge(charge) => {
                assert!(charge.breeze);
                assert_eq!(charge.acceleration_power, 0.0);
            }
            _ => panic!("not a wind charge"),
        },
        _ => panic!("not a projectile"),
    }
    // Stop: standing, the 10-tick cooldown, the shoot memory forgotten.
    h.run(|cx| shoot.stop(cx, &mut m, 3));
    assert_eq!(h.mob(|cx| cx.mob().breeze_pose()), BreezePose::Standing);
    assert_eq!(m.ttl(MemoryId::BreezeShootCooldown), Some(10));
    assert!(!m.has(MemoryId::BreezeShoot));
}

#[test]
fn m11c2_br_shoot_inaccuracy_by_difficulty() {
    // `5 - difficulty id * 4` (vanilla's negative spread on normal and hard included).
    assert_eq!(uncertainty(1), 1.0);
    assert_eq!(uncertainty(2), -3.0);
    assert_eq!(uncertainty(3), -7.0);
}

#[test]
fn m11c2_br_shoot_out_of_range_forgets_the_shoot_memory() {
    let mut h = Harness::new("minecraft:breeze", Vec3::new(0.5, 64.0, 0.5));
    let far = h
        .world
        .add_mob("minecraft:zombie", Vec3::new(40.5, 64.0, 0.5));
    let mut m = memories(&[
        MemoryId::AttackTarget,
        MemoryId::BreezeShoot,
        MemoryId::BreezeShootCharging,
        MemoryId::BreezeShootRecovering,
        MemoryId::BreezeShootCooldown,
        MemoryId::WalkTarget,
        MemoryId::BreezeJumpTarget,
    ]);
    m.set(
        MemoryId::AttackTarget,
        MemoryValue::Entity(EntityRef::Stored(far)),
    );
    m.set(MemoryId::BreezeShoot, MemoryValue::Bool(true));
    let mut shoot = Shoot;
    assert!(!h.run(|cx| shoot.check_extra_start_conditions(cx, &mut m)));
    assert!(!m.has(MemoryId::BreezeShoot));
}

// =============================================================================================
// Long jump
// =============================================================================================

#[test]
fn m11c2_br_long_jump_memory_flow() {
    let mut h = Harness::new("minecraft:breeze", Vec3::new(0.5, 64.0, 0.5));
    floor(&mut h.world);
    h.world.seed_randoms(11, 12, 13);
    let target = h
        .world
        .add_mob("minecraft:zombie", Vec3::new(10.5, 64.0, 0.5));
    let mut m = memories(&[
        MemoryId::AttackTarget,
        MemoryId::BreezeJumpCooldown,
        MemoryId::BreezeJumpInhaling,
        MemoryId::BreezeJumpTarget,
        MemoryId::BreezeShoot,
        MemoryId::WalkTarget,
        MemoryId::BreezeLeavingWater,
        MemoryId::HurtBy,
    ]);
    m.set(
        MemoryId::AttackTarget,
        MemoryValue::Entity(EntityRef::Stored(target)),
    );
    h.mob(|cx| cx.base_mut().on_ground = true);
    let mut jump = LongJump;
    assert!(h.run(|cx| jump.check_extra_start_conditions(cx, &mut m)));
    assert!(m.has(MemoryId::BreezeJumpTarget));
    h.run(|cx| jump.start(cx, &mut m, 0));
    assert_eq!(h.mob(|cx| cx.mob().breeze_pose()), BreezePose::Inhaling);
    assert_eq!(m.ttl(MemoryId::BreezeJumpInhaling), Some(10));
    // The inhale is over: the jump vector is set and the pose is long jumping.
    m.erase(MemoryId::BreezeJumpInhaling);
    h.run(|cx| jump.tick(cx, &mut m, 1));
    assert_eq!(h.mob(|cx| cx.mob().breeze_pose()), BreezePose::LongJumping);
    assert!(h.mob(|cx| cx.base().motion.y > 0.0));
    // `LongJump.tick` sets discard-friction for the jump (no air drag), cleared on landing.
    assert!(h.mob(|cx| cx.mob().living.discard_friction));
    // Landing: standing, the 10-tick cooldown and the shoot memory for 100 ticks.
    h.mob(|cx| cx.base_mut().on_ground = true);
    h.run(|cx| jump.tick(cx, &mut m, 2));
    assert_eq!(h.mob(|cx| cx.mob().breeze_pose()), BreezePose::Standing);
    assert!(!h.mob(|cx| cx.mob().living.discard_friction));
    assert_eq!(m.ttl(MemoryId::BreezeJumpCooldown), Some(10));
    assert_eq!(m.ttl(MemoryId::BreezeShoot), Some(100));
    // A hurt breeze lands with the 2-tick cooldown.
    m.erase(MemoryId::BreezeJumpCooldown);
    m.set(
        MemoryId::HurtBy,
        MemoryValue::Damage(DamageSource::of("minecraft:mob_attack")),
    );
    h.mob(|cx| {
        super::set_pose(cx, BreezePose::LongJumping);
        cx.base_mut().on_ground = true;
    });
    h.run(|cx| jump.tick(cx, &mut m, 3));
    assert_eq!(m.ttl(MemoryId::BreezeJumpCooldown), Some(2));
    // Stop forgets the jump memories.
    h.run(|cx| jump.stop(cx, &mut m, 4));
    assert!(!m.has(MemoryId::BreezeJumpTarget));
    assert!(!m.has(MemoryId::BreezeJumpInhaling));
    assert!(!m.has(MemoryId::BreezeLeavingWater));
}

// =============================================================================================
// Slide and shoot when stuck
// =============================================================================================

#[test]
fn m11c2_br_slide_sets_a_walk_target() {
    let mut h = Harness::new("minecraft:breeze", Vec3::new(0.5, 64.0, 0.5));
    floor(&mut h.world);
    h.world.seed_randoms(21, 22, 23);
    let target = h
        .world
        .add_mob("minecraft:zombie", Vec3::new(10.5, 64.0, 0.5));
    let mut m = memories(&[
        MemoryId::AttackTarget,
        MemoryId::WalkTarget,
        MemoryId::BreezeJumpCooldown,
        MemoryId::BreezeShoot,
    ]);
    m.set(
        MemoryId::AttackTarget,
        MemoryValue::Entity(EntityRef::Stored(target)),
    );
    h.mob(|cx| cx.base_mut().on_ground = true);
    let mut slide = Slide;
    assert!(h.run(|cx| slide.check_extra_start_conditions(cx, &mut m)));
    h.run(|cx| slide.start(cx, &mut m, 0));
    let Some(MemoryValue::WalkTarget(WalkTarget {
        target: PositionTracker::Block(_),
        speed,
        close_enough,
    })) = m.get(MemoryId::WalkTarget)
    else {
        panic!("no walk target");
    };
    assert_eq!(*speed, 0.6);
    assert_eq!(*close_enough, 1);
}

#[test]
fn m11c2_br_shoot_when_stuck_in_water() {
    let mut h = Harness::new("minecraft:breeze", Vec3::new(0.5, 64.0, 0.5));
    let mut m = memories(&[
        MemoryId::AttackTarget,
        MemoryId::BreezeJumpInhaling,
        MemoryId::BreezeJumpTarget,
        MemoryId::WalkTarget,
        MemoryId::BreezeShoot,
    ]);
    let target = h
        .world
        .add_mob("minecraft:zombie", Vec3::new(2.5, 64.0, 0.5));
    m.set(
        MemoryId::AttackTarget,
        MemoryValue::Entity(EntityRef::Stored(target)),
    );
    let mut stuck = ShootWhenStuck;
    // Dry and on the ground: no.
    assert!(!h.run(|cx| stuck.trigger(cx, &mut m, 0)));
    // In water: the shoot memory for 60 ticks.
    h.mob(|cx| cx.base_mut().physics.in_water = true);
    assert!(h.run(|cx| stuck.trigger(cx, &mut m, 1)));
    assert_eq!(m.ttl(MemoryId::BreezeShoot), Some(60));
}

#[test]
fn m11c2_br_slide_to_target_sink_sets_the_shoot_memory_on_stop() {
    let mut h = Harness::new("minecraft:breeze", Vec3::new(0.5, 64.0, 0.5));
    let mut m = memories(&[
        MemoryId::AttackTarget,
        MemoryId::WalkTarget,
        MemoryId::Path,
        MemoryId::BreezeShoot,
    ]);
    m.set(
        MemoryId::AttackTarget,
        MemoryValue::Entity(EntityRef::Stored(h.id)),
    );
    let mut sink = SlideToTargetSink {
        sink: crate::entity::ai::brain::behaviors::walk::MoveToTargetSink::new(),
    };
    // The pose and the sound on start (the navigation has no path: the sink still starts).
    h.run(|cx| sink.start(cx, &mut m, 0));
    assert_eq!(h.mob(|cx| cx.mob().breeze_pose()), BreezePose::Sliding);
    // The stop: standing and, with an attack target, the 60-tick shoot memory.
    h.run(|cx| sink.stop(cx, &mut m, 1));
    assert_eq!(h.mob(|cx| cx.mob().breeze_pose()), BreezePose::Standing);
    assert_eq!(m.ttl(MemoryId::BreezeShoot), Some(60));
}

// =============================================================================================
// Deflection and immunity
// =============================================================================================

#[test]
fn m11c2_br_deflects_projectiles_but_not_wind_charges() {
    let mut world = MemoryWorld::new();
    let breeze = world.add_mob("minecraft:breeze", Vec3::new(0.5, 64.0, 0.5));
    let arrow = crate::interaction::shoot::fresh_projectile(
        &mut world,
        "minecraft:arrow",
        Vec3::new(3.5, 64.5, 0.5),
        7,
    )
    .unwrap();
    let arrow = crate::entity::add_fresh_entity(&mut world, arrow);
    if let Some(entity) = world.context().entities.get_mut(arrow) {
        entity.base.motion = Vec3::new(1.0, 0.0, 0.0);
        entity.base.yaw = 90.0;
        entity.base.old_yaw = 90.0;
    }
    world.context().entity_random = JavaRandom::new(5);
    let mut reference = JavaRandom::new(5);
    let offset = 170.0 + reference.next_float() * 20.0;
    assert!(deflection(&mut world, EntityRef::Stored(breeze), arrow));
    let entity = world.context_ref().entities.get(arrow).unwrap();
    assert_eq!(entity.base.motion, Vec3::new(-0.5, 0.0, 0.0));
    assert_eq!(entity.base.yaw, 90.0 + offset);
    assert!(
        world
            .context_ref()
            .events
            .entities
            .events()
            .iter()
            .any(|e| matches!(e, crate::entity::events::EntityEvent::Sound { .. }))
    );
    // A wind charge is never deflected by a breeze.
    let charge = crate::interaction::shoot::fresh_projectile(
        &mut world,
        "minecraft:breeze_wind_charge",
        Vec3::new(3.5, 64.5, 0.5),
        7,
    )
    .unwrap();
    let charge = crate::entity::add_fresh_entity(&mut world, charge);
    if let Some(entity) = world.context().entities.get_mut(charge) {
        entity.base.motion = Vec3::new(1.0, 0.0, 0.0);
    }
    assert!(!deflection(&mut world, EntityRef::Stored(breeze), charge));
    assert_eq!(
        world
            .context_ref()
            .entities
            .get(charge)
            .unwrap()
            .base
            .motion,
        Vec3::new(1.0, 0.0, 0.0)
    );
}

#[test]
fn m11c2_br_is_invulnerable_to_its_own_kind() {
    let mut world = MemoryWorld::new();
    let breeze = world.add_mob("minecraft:breeze", Vec3::new(0.5, 64.0, 0.5));
    let zombie = world.add_mob("minecraft:zombie", Vec3::new(3.5, 64.0, 0.5));
    let mut source = DamageSource::of("minecraft:wind_charge");
    source.causing = Some(EntityRef::Stored(breeze));
    assert!(super::before_hurt(&mut world, breeze, &source, 1.0).is_some());
    let mut other = DamageSource::of("minecraft:mob_attack");
    other.causing = Some(EntityRef::Stored(zombie));
    assert!(super::before_hurt(&mut world, breeze, &other, 1.0).is_none());
}

// =============================================================================================
// The wind charge burst
// =============================================================================================

#[test]
fn m11c2_br_breeze_wind_charge_burst() {
    let burst = crate::world::explosion::ExplosionParams::breeze_wind_charge(
        Vec3::new(1.0, 2.0, 3.0),
        None,
    );
    assert_eq!(burst.radius, 3.0);
    assert_eq!(burst.damage, crate::world::explosion::ExplosionDamage::WIND);
    assert_eq!(
        burst.particles,
        crate::world::explosion::ExplosionVisuals::BREEZE
    );
    assert!(!burst.sets_impulse);
    assert!(!burst.damage.damages_entities);
    // The projectile kind of the type: a breeze wind charge, no acceleration.
    let kind = crate::entity::projectile::Projectile::for_type("minecraft:breeze_wind_charge")
        .unwrap()
        .kind;
    match kind {
        crate::entity::projectile::ProjectileKind::WindCharge(charge) => {
            assert!(charge.breeze);
            assert_eq!(charge.acceleration_power, 0.0);
        }
        _ => panic!("not a wind charge"),
    }
}

// =============================================================================================
// The oracle
// =============================================================================================

/// The breeze's `N` line (`MobDataGolden.attrs`'s second line).
fn n_line(path: &str) -> String {
    use std::fmt::Write;

    use crate::entity::ai::navigation::NavKind;
    use crate::entity::ai::path::types::{EvalKind, PathType};
    use crate::entity::mob::tests::hex_f32;

    let id = type_of(path);
    let profile = crate::entity::ai::path::types::profile(id).unwrap();
    let nav = match profile.nav {
        NavKind::Ground { .. } => "GroundPathNavigation",
        NavKind::Water => "WaterBoundPathNavigation",
        NavKind::Fly => "FlyingPathNavigation",
        NavKind::Amphibious => "AmphibiousPathNavigation",
        NavKind::WallClimber { .. } => "WallClimberNavigation",
    };
    let eval = match profile.eval {
        EvalKind::Walk => "WalkNodeEvaluator",
        EvalKind::Swim => "SwimNodeEvaluator",
        EvalKind::Fly => "FlyNodeEvaluator",
        EvalKind::Amphibious => "AmphibiousNodeEvaluator",
    };
    let mut malus = String::new();
    for t in PathType::ALL {
        let value = profile.malus.get(t);
        if value != t.default_malus() {
            let _ = write!(malus, " {}={}", t.java_name(), hex_f32(value));
        }
    }
    format!(
        "N {path} nav={nav} eval={eval} doors={}/{} float={} malus:{malus}",
        profile.can_open_doors, profile.can_pass_doors, profile.can_float
    )
}

/// The breeze's `A`, `N` and `S` lines hash to `mobdata_c2`.
#[test]
fn m11c2_br_mobdata_lines_match_the_oracle() {
    use crate::entity::mob::tests::{a_line, digest, spawn_line};

    let expected = oracle_c2::entries(oracle_c2::MOBDATA);
    let mut failures = Vec::new();
    let mut checked = 0;
    for (key, hash) in &expected {
        let parts: Vec<&str> = key.split(' ').collect();
        if parts.get(1) != Some(&"breeze") {
            continue;
        }
        let line = match parts.as_slice() {
            ["A", path] => a_line(path),
            ["N", path] => n_line(path),
            ["S", path, difficulty, seed] => {
                let level = match *difficulty {
                    "easy" => 1,
                    "normal" => 2,
                    _ => 3,
                };
                spawn_line(
                    "S",
                    path,
                    (difficulty, level),
                    seed.parse().unwrap(),
                    SpawnReason::Natural,
                )
            }
            _ => continue,
        };
        checked += 1;
        if &digest(&line) != hash {
            failures.push(format!("{key}\n  plank: {line}"));
        }
    }
    assert_eq!(checked, 20, "A, N and S lines of the breeze");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

fn placement_name(placement: Placement) -> &'static str {
    match placement {
        Placement::NoRestrictions => "no_restrictions",
        Placement::InWater => "in_water",
        Placement::InLava => "in_lava",
        Placement::OnGround => "on_ground",
    }
}

/// The oracle level of a `c2s_` fixture (as IP's): the fixture built, its biome everywhere,
/// sea level −63, normal difficulty at day time 18000, lit.
fn spawn_world(f: &crate::entity::ai::path::fixture::Fixture) -> MemoryWorld {
    let mut world = f.world();
    let biome = f.biome.as_deref().unwrap_or("plains");
    let id = crate::environment::climate::biome_id(&format!("minecraft:{biome}")).unwrap();
    for x in (0..=192).step_by(16) {
        for z in (0..=160).step_by(16) {
            let pos = BlockPos::new(x, 0, z);
            if world.state(pos) == 0 {
                world.put(pos, 0);
            }
        }
    }
    world.fill_biome(id);
    world.set_sea_level(-63);
    world.light_all();
    let context = world.context();
    context.environment.difficulty = 2;
    context.environment.day_time = 18_000;
    context.environment.sky_darken = 11;
    world
}

/// The breeze's `R` lines in every `c2s_` fixture hash to `spawn_c2`.
#[test]
fn m11c2_br_spawn_gates_match_the_oracle() {
    use crate::entity::ai::path::fixture;

    let digest = oracle_c2::entries(oracle_c2::SPAWN);
    let mut failures = Vec::new();
    let mut checked = 0;
    for f in fixture::parse(oracle_c2::SCRIPT)
        .iter()
        .filter(|f| f.name.starts_with("c2s_"))
    {
        let mut world = spawn_world(f);
        let cases = f.cases.iter().filter(|c| c[1] == "placement");
        for (idx, case) in cases.enumerate() {
            let cell = fixture::ints(&case[2]);
            let options = fixture::options(case, 3);
            for name in options["types"].split(',').filter(|n| *n == "breeze") {
                for seed in options["seeds"].split(',') {
                    let seed: i64 = seed.parse().unwrap();
                    let pos = BlockPos::new(64 + cell.0, 64 + cell.1, 64 + cell.2);
                    let type_id = type_of(name);
                    let entity = crate::entity::mob::spawn::create(
                        &mut world,
                        type_id,
                        Vec3::new(
                            f64::from(pos.x) + 0.5,
                            f64::from(pos.y),
                            f64::from(pos.z) + 0.5,
                        ),
                    );
                    world.context().random = LegacyRandom::new(seed);
                    world.context().entity_random = JavaRandom::new(seed + 1000);
                    let placement = placement::placement_for(type_id);
                    let position = placement::check_position(&world, type_id, placement, pos);
                    let mut l =
                        std::mem::replace(&mut world.context().random, LegacyRandom::new(0));
                    let type_rule = placement::check_type_rule(
                        &world,
                        type_id,
                        SpawnReason::Natural,
                        pos,
                        &mut l,
                    );
                    let mob_rule =
                        placement::check_mob_rule(&world, &entity, SpawnReason::Natural, &mut l);
                    world.context().random = l;
                    let obstruction = placement::check_obstruction(&world, &entity);
                    let height = match placement::heightmap_for(type_id, placement) {
                        plank_world::HeightmapKind::OceanFloor => "OCEAN_FLOOR",
                        _ => "MOTION_BLOCKING_NO_LEAVES",
                    };
                    let line = format!(
                        "R {} {idx} {name} {seed} pos={},{},{} place={} height={height} \
                         ok={position}/{type_rule}/{mob_rule}/{obstruction} lr={:x} mr={:x}",
                        f.name,
                        cell.0,
                        cell.1,
                        cell.2,
                        placement_name(placement),
                        world.context().random.next_long(),
                        world.context().entity_random.next_long()
                    );
                    let key = line.split(' ').take(5).collect::<Vec<_>>().join(" ");
                    checked += 1;
                    if digest.get(&key) != Some(&fixture::sha16(&line)) {
                        failures.push(line);
                    }
                }
            }
        }
    }
    assert_eq!(checked, 16, "two placements and two seeds in four fixtures");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The ticks of the breeze's brain trace (`c2t_flat` case 0) that match the oracle: it stands,
/// its nearest-living sensor writes `visible_mobs` at tick 14, and its idle run-one keeps
/// choosing do-nothing.
const TRACE_MATCHED: usize = 120;

/// The breeze's trace against `trace_c2`: its sensor delays come from `sseed` (14, 1, 5 and 19
/// in sensor order) and its idle run-one shuffles from `G` seeded with it.
#[test]
fn m11c2_br_trace_matches_the_oracle() {
    use crate::entity::ai::path::fixture;

    let script = oracle_c2::script_of("c2t_");
    let lines = crate::entity::mob::trace::run_case_in(&[script.as_str()], "c2t_flat", 0);
    assert_eq!(lines.len(), 121);
    let expected = oracle_c2::entries(oracle_c2::TRACE);
    let first = lines
        .iter()
        .enumerate()
        .find(|(tick, line)| fixture::sha16(line) != expected[&format!("c2t_flat:0:{tick}")]);
    if let Some((tick, line)) = first {
        assert!(
            tick > TRACE_MATCHED,
            "first divergence at tick {tick}:\n{line}"
        );
    }
    let mut brain = Brain::new(
        &super::super::breeze_ai::brain_spec(),
        &mut JavaRandom::new(0),
    );
    brain.delay_sensors(&mut JavaRandom::new(201));
    let delays: Vec<i64> = brain.sensors().iter().map(|s| s.time_to_tick).collect();
    assert_eq!(delays, [14, 1, 5, 19]);
}
