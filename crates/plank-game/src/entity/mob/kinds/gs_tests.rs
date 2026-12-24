//! GS's suite: the guardian, the elder guardian and the shulker (the bullet's own tests are
//! in `projectile/shulker_bullet_tests.rs`). The oracle covers guardians only through spawn
//! (`R`) and trace lines, so their rules have unit tests of their own here.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use std::sync::Arc;

use plank_nbt::Compound;
use plank_types::{BlockPos, Vec3};

use crate::entity::ai::control::{LookControl, MoveControl, MoveOperation};
use crate::entity::ai::goal::GoalKind;
use crate::entity::ai::test_support::Harness;
use crate::entity::data::{DataValue, index};
use crate::entity::events::EntityEvent;
use crate::entity::mob::kinds::{elder_guardian, guardian, shulker};
use crate::entity::mob::species::Species;
use crate::entity::mob::{Mob, MobCtx};
use crate::entity::players::NoPlayers;
use crate::entity::{EntityKind, EntityRef};
use crate::hooks::recording::{Answer, RecordingHooks};
use crate::hooks::{HookId, SpawnReason};
use crate::living::damage::DamageSource;
use crate::loot::random::{LegacyRandom, RandomSource};
use crate::util::java_random::JavaRandom;
use crate::world::memory::MemoryWorld;
use crate::world::{BlockWorld, Direction, PlayerFacts};

const AT: Vec3 = Vec3::new(0.5, 64.0, 0.5);

fn state(name: &str) -> u16 {
    plank_data::blocks::default_state(&format!("minecraft:{name}")).unwrap()
}

fn ty(name: &str) -> i32 {
    crate::entity::types::type_id(&format!("minecraft:{name}")).unwrap()
}

fn mob(world: &mut MemoryWorld, id: i32) -> &mut Mob {
    match &mut world.context().entities.get_mut(id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => unreachable!(),
    }
}

fn base(world: &mut MemoryWorld, id: i32) -> &mut crate::entity::EntityBase {
    &mut world.context().entities.get_mut(id).unwrap().base
}

fn synched(world: &mut MemoryWorld, id: i32, name: &str) -> Option<DataValue> {
    let base = base(world, id);
    let slot = index(base.type_id, name).unwrap();
    base.data.get(slot).cloned()
}

fn fill(world: &mut MemoryWorld, from: BlockPos, to: BlockPos, name: &str) {
    let s = state(name);
    for x in from.x..=to.x {
        for y in from.y..=to.y {
            for z in from.z..=to.z {
                world.put(BlockPos::new(x, y, z), s);
            }
        }
    }
}

fn names(selector: &crate::entity::ai::goal::selector::GoalSelector) -> Vec<(i32, &'static str)> {
    selector
        .goals
        .iter()
        .map(|w| (w.priority, w.goal.java_name()))
        .collect()
}

fn ai(world: &mut MemoryWorld, id: i32) -> &mut crate::entity::ai::MobAi {
    mob(world, id).ai.as_deref_mut().unwrap()
}

fn count_of(world: &MemoryWorld, name: &str) -> usize {
    let id = ty(name);
    world
        .context_ref()
        .entities
        .iter()
        .filter(|e| e.base.type_id == id && e.base.is_alive())
        .count()
}

// =============================================================================================
// Guardian: registration, data, spawn rule
// =============================================================================================

#[test]
fn guardian_goals_targets_and_constructor() {
    for (name, interval) in [("guardian", 80), ("elder_guardian", 400)] {
        let mut world = MemoryWorld::new();
        let id = world.add_mob(&format!("minecraft:{name}"), AT);
        let ai = ai(&mut world, id);
        assert_eq!(
            names(&ai.goals),
            [
                (4, "GuardianAttackGoal"),
                (5, "MoveTowardsRestrictionGoal"),
                (7, "RandomStrollGoal"),
                (8, "LookAtPlayerGoal"),
                (8, "LookAtPlayerGoal"),
                (9, "RandomLookAroundGoal"),
            ],
            "{name}"
        );
        assert_eq!(names(&ai.targets), [(1, "NearestAttackableTargetGoal")]);
        let stroll = ai
            .goals
            .goals
            .iter()
            .find_map(|w| match &w.goal {
                GoalKind::Guardian(guardian::GuardianGoal::Stroll(goal)) => Some(goal.interval),
                _ => None,
            })
            .unwrap();
        assert_eq!(stroll, interval, "{name}");
        // The stroll and the restriction goal take the look too.
        let flags: Vec<u8> = ai.goals.goals.iter().map(|w| w.goal.flags()).collect();
        assert_eq!(&flags[..3], &[3, 3, 3], "{name}");
        let elder = name == "elder_guardian";
        assert_eq!(mob(&mut world, id).mob.persistence_required, elder);
        let attack = mob(&mut world, id)
            .living
            .attributes
            .value("minecraft:attack_damage");
        assert_eq!(attack, if elder { 8.0 } else { 6.0 });
    }
    // The constructor draws one float after the goals.
    let mut e = JavaRandom::new(5);
    let mut probe = JavaRandom::new(5);
    let _ = crate::entity::mob::spawn::construct(1, ty("guardian"), AT, &mut e);
    let _ = crate::entity::mob::spawn::construct(2, ty("zombie"), AT, &mut probe);
    // A zombie's constructor draws a UUID and a yaw; the guardian one float more.
    let _ = probe.next_float();
    assert_eq!(e.next_long(), probe.next_long());
}

#[test]
fn guardian_nbt_has_no_species_keys_and_sounds_follow_the_water() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:guardian", AT);
    let mut out = Compound::new();
    mob(&mut world, id).species.save(&mut out);
    assert!(out.is_empty());
    assert!(guardian::KEYS.is_empty());
    let land = guardian::sounds(mob(&mut world, id), ty("guardian"));
    assert_eq!(
        land.ambient,
        crate::entity::mob::sounds::sound_id("minecraft:entity.guardian.ambient_land")
    );
    guardian::data_mut(&mut mob(&mut world, id).species)
        .unwrap()
        .in_water = true;
    let water = guardian::sounds(mob(&mut world, id), ty("guardian"));
    assert_eq!(
        water.hurt,
        crate::entity::mob::sounds::sound_id("minecraft:entity.guardian.hurt")
    );
    assert_eq!(
        crate::entity::mob::sounds::ambient_interval(mob(&mut world, id)),
        160
    );
    let elder = world.add_mob("minecraft:elder_guardian", AT);
    let set = elder_guardian::sounds(mob(&mut world, elder), ty("elder_guardian"));
    assert_eq!(
        set.death,
        crate::entity::mob::sounds::sound_id("minecraft:entity.elder_guardian.death_land")
    );
    assert_eq!(
        crate::entity::mob::kinds::max_head_pitch(mob(&mut world, elder)),
        180.0
    );
}

#[test]
fn guardian_spawn_rule() {
    let rule = |world: &MemoryWorld, pos: BlockPos, reason: SpawnReason, seed: i64| {
        guardian::check_spawn_rules(
            world,
            ty("guardian"),
            reason,
            pos,
            &mut LegacyRandom::new(seed),
        )
    };
    // A seed whose first `nextInt(20)` is 0, and one whose is not.
    let lucky = (0..200)
        .find(|&s| LegacyRandom::new(s).next_int_bounded(20) == 0)
        .unwrap();
    let unlucky = (0..200)
        .find(|&s| LegacyRandom::new(s).next_int_bounded(20) != 0)
        .unwrap();
    let mut world = MemoryWorld::new();
    world.set_sea_level(62);
    world.context().environment.difficulty = 2;
    fill(
        &mut world,
        BlockPos::new(0, 40, 0),
        BlockPos::new(0, 61, 0),
        "water",
    );
    let pos = BlockPos::new(0, 50, 0);
    // Open water to the sky: the 1 in 20 only.
    assert!(guardian::can_see_sky_from_below_water(&world, pos));
    assert!(rule(&world, pos, SpawnReason::Natural, lucky));
    assert!(!rule(&world, pos, SpawnReason::Natural, unlucky));
    // A stone roof under the sea level hides the sky: any roll.
    world.put(BlockPos::new(0, 55, 0), state("stone"));
    assert!(!guardian::can_see_sky_from_below_water(&world, pos));
    assert!(rule(&world, pos, SpawnReason::Natural, unlucky));
    // Peaceful refuses; the cell and the one below must be water (any cell for a spawner).
    world.context().environment.difficulty = 0;
    assert!(!rule(&world, pos, SpawnReason::Natural, lucky));
    world.context().environment.difficulty = 2;
    world.put(pos, state("air"));
    assert!(!rule(&world, pos, SpawnReason::Natural, unlucky));
    assert!(rule(&world, pos, SpawnReason::Spawner, unlucky));
    world.put(BlockPos::new(0, 49, 0), state("stone"));
    assert!(!rule(&world, pos, SpawnReason::Spawner, unlucky));
}

// =============================================================================================
// Guardian: the beam, the spikes, the flop, the move control
// =============================================================================================

/// A guardian with a pig target 6 blocks away, the beam goal started.
fn beam(name: &str, difficulty: i32) -> (Harness, i32, guardian::GuardianAttack) {
    let mut h = Harness::new(&format!("minecraft:{name}"), AT);
    h.world.context().environment.difficulty = difficulty;
    let pig = h.world.add_mob("minecraft:pig", Vec3::new(6.5, 64.0, 0.5));
    mob(&mut h.world, h.id).mob.target = Some(EntityRef::Stored(pig));
    let mut goal =
        guardian::GuardianGoal::Attack(guardian::GuardianAttack::new(name == "elder_guardian"));
    assert!(h.run(|cx| goal.can_use(cx)));
    h.run(|cx| goal.start(cx));
    let guardian::GuardianGoal::Attack(attack) = goal else {
        unreachable!()
    };
    assert_eq!(attack.attack_time, -10);
    (h, pig, attack)
}

#[test]
fn guardian_beam_winds_up_then_hits() {
    let (mut h, pig, attack) = beam("guardian", 2);
    let mut goal = guardian::GuardianGoal::Attack(attack);
    for _ in 0..10 {
        h.run(|cx| goal.tick(cx));
    }
    // At 0 the beam target goes out with entity event 21.
    assert_eq!(
        synched(&mut h.world, h.id, "DATA_ID_ATTACK_TARGET"),
        Some(DataValue::Int(pig))
    );
    let events = h.world.context().events.entities.take();
    assert!(events.contains(&EntityEvent::EntityEvent {
        id: h.id,
        event: 21
    }));
    for _ in 0..79 {
        h.run(|cx| goal.tick(cx));
    }
    assert_eq!(mob(&mut h.world, pig).living.health, 10.0, "not before 80");
    h.run(|cx| goal.tick(cx));
    // Magic 1, then the bite (6) within the hurt cooldown: 6 − 1 more.
    assert_eq!(mob(&mut h.world, pig).living.health, 4.0);
    assert_eq!(mob(&mut h.world, h.id).mob.target, None);
    assert!(!h.run(|cx| goal.can_continue(cx)));
    h.run(|cx| goal.stop(cx));
    // No target is the default: the slot holds nothing.
    assert_eq!(synched(&mut h.world, h.id, "DATA_ID_ATTACK_TARGET"), None);
    // Stopping triggers the stroll.
    assert!(
        guardian::data(&mob(&mut h.world, h.id).species)
            .unwrap()
            .stroll_trigger
    );
}

#[test]
fn elder_beam_is_shorter_and_stronger_on_hard() {
    let (mut h, pig, attack) = beam("elder_guardian", 3);
    // A target with more health than the hits.
    let max = crate::attribute::definitions::names::MAX_HEALTH;
    mob(&mut h.world, pig)
        .living
        .attributes
        .set_base(max, 100.0);
    mob(&mut h.world, pig).living.health = 100.0;
    let mut goal = guardian::GuardianGoal::Attack(attack);
    for _ in 0..69 {
        h.run(|cx| goal.tick(cx));
    }
    assert_eq!(mob(&mut h.world, pig).living.health, 100.0);
    h.run(|cx| goal.tick(cx));
    // Magic 1 + 2 (hard) + 2 (elder), then the bite (8) above the cooldown's 5: 3 more.
    assert_eq!(mob(&mut h.world, pig).living.health, 92.0);
}

#[test]
fn guardian_beam_stops_near_and_without_sight() {
    let (mut h, pig, attack) = beam("guardian", 2);
    let mut goal = guardian::GuardianGoal::Attack(attack);
    base(&mut h.world, pig).pos = Vec3::new(2.5, 64.0, 0.5);
    h.world.context().entities.moved(pig);
    assert!(!h.run(|cx| goal.can_continue(cx)), "within 3 blocks");
    let (mut h, pig, attack) = beam("elder_guardian", 2);
    let mut goal = guardian::GuardianGoal::Attack(attack);
    base(&mut h.world, pig).pos = Vec3::new(2.5, 64.0, 0.5);
    h.world.context().entities.moved(pig);
    assert!(h.run(|cx| goal.can_continue(cx)), "the elder keeps going");
    // A wall between them: the target is lost.
    fill(
        &mut h.world,
        BlockPos::new(1, 60, -3),
        BlockPos::new(1, 70, 3),
        "stone",
    );
    h.run(|cx| goal.tick(cx));
    assert_eq!(mob(&mut h.world, h.id).mob.target, None);
}

#[test]
fn guardian_target_selector() {
    let mut h = Harness::new("minecraft:guardian", AT);
    h.world.context().environment.difficulty = 2;
    let _pig = h.world.add_mob("minecraft:pig", Vec3::new(5.5, 64.0, 0.5));
    let near = h
        .world
        .add_mob("minecraft:squid", Vec3::new(1.5, 64.0, 0.5));
    let squid = h
        .world
        .add_mob("minecraft:squid", Vec3::new(0.5, 64.0, 6.5));
    let mut goal = guardian::GuardianGoal::Target(guardian::GuardianTarget::NEW);
    let mut found = None;
    for _ in 0..200 {
        if h.run(|cx| goal.can_use(cx)) {
            let guardian::GuardianGoal::Target(target) = &goal else {
                unreachable!()
            };
            found = target.inner.target;
            break;
        }
    }
    // The pig is no prey and the near squid is within 3 blocks.
    assert_eq!(found, Some(EntityRef::Stored(squid)));
    assert_ne!(found, Some(EntityRef::Stored(near)));
}

/// The restriction goal: no home or a home it still stands in refuses without a
/// draw; outside its home it searches towards the home's bottom centre and stores
/// the step, and a refused search leaves the stored step alone.
#[test]
fn restriction_goal_refuses_at_home_and_stores_a_step_towards_home() {
    let mut h = Harness::new("minecraft:guardian", AT);
    let mut goal = guardian::MoveTowardsRestriction::NEW;
    h.world.context().entity_random = JavaRandom::new(4);
    assert!(!h.run(|cx| goal.can_use(cx)), "no home");
    assert_eq!(goal.wanted, Vec3::ZERO);
    assert_eq!(
        h.world.context().entity_random.next_long(),
        JavaRandom::new(4).next_long(),
        "no draw without a home"
    );
    mob(&mut h.world, h.id).mob.home = Some((BlockPos::new(0, 64, 0), 4));
    h.world.context().entity_random = JavaRandom::new(4);
    assert!(!h.run(|cx| goal.can_use(cx)), "still within its home");
    assert_eq!(goal.wanted, Vec3::ZERO);
    assert_eq!(
        h.world.context().entity_random.next_long(),
        JavaRandom::new(4).next_long(),
        "no draw within its home"
    );
    mob(&mut h.world, h.id).mob.home = Some((BlockPos::new(30, 64, 0), 10));
    h.nav.stable = true;
    assert!(h.run(|cx| goal.can_use(cx)), "outside its home");
    assert_ne!(goal.wanted, Vec3::ZERO);
    assert_eq!(goal.wanted.x.fract().abs(), 0.5, "a block bottom centre");
    assert_eq!(goal.wanted.y.fract(), 0.0);
    assert_eq!(goal.wanted.z.fract().abs(), 0.5);
    let stored = goal.wanted;
    h.nav.stable = false;
    assert!(!h.run(|cx| goal.can_use(cx)), "every candidate refused");
    assert_eq!(goal.wanted, stored);
}

#[test]
fn guardian_spikes_hurt_melee_attackers_while_still() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:guardian", AT);
    let zombie = world.add_mob("minecraft:zombie", Vec3::new(1.5, 64.0, 0.5));
    let source = DamageSource {
        direct: Some(EntityRef::Stored(zombie)),
        causing: Some(EntityRef::Stored(zombie)),
        ..DamageSource::of("minecraft:mob_attack")
    };
    crate::entity::mob::living::hurt_stored(&mut world, id, &source, 1.0);
    assert!(mob(&mut world, zombie).living.health < 20.0, "spiked");
    assert!(
        guardian::data(&mob(&mut world, id).species)
            .unwrap()
            .stroll_trigger
    );
    // Moving, the spikes are in.
    let before = mob(&mut world, zombie).living.health;
    guardian::set_moving(&mut world, id, true);
    mob(&mut world, id).living.invulnerable_time = 0;
    crate::entity::mob::living::hurt_stored(&mut world, id, &source, 1.0);
    assert_eq!(mob(&mut world, zombie).living.health, before, "moving");
    // A thorns source never spikes back.
    guardian::set_moving(&mut world, id, false);
    let thorns = DamageSource {
        direct: Some(EntityRef::Stored(zombie)),
        causing: Some(EntityRef::Stored(zombie)),
        ..DamageSource::of("minecraft:thorns")
    };
    assert!(
        guardian::before_hurt(&mut world, id, &thorns, 1.0).is_none(),
        "never answers the hurt"
    );
    assert_eq!(mob(&mut world, zombie).living.health, before);
    // A player attacker is hurt through the outbox.
    world.context().events.entities.take();
    let player = DamageSource {
        direct: Some(EntityRef::Player(900)),
        causing: Some(EntityRef::Player(900)),
        ..DamageSource::of("minecraft:player_attack")
    };
    guardian::before_hurt(&mut world, id, &player, 1.0);
    let events = world.context().events.entities.take();
    assert!(events.iter().any(|e| matches!(
        e,
        EntityEvent::PlayerHurt { target: 900, amount, source }
            if *amount == 2.0 && source.kind == "minecraft:thorns"
    )));
}

#[test]
fn guardian_flops_on_land_and_breathes_in_water() {
    let mut h = Harness::new("minecraft:guardian", AT);
    base(&mut h.world, h.id).on_ground = true;
    base(&mut h.world, h.id).air = 100;
    h.mob(guardian::pre_ai_step);
    let b = base(&mut h.world, h.id);
    assert!(!b.on_ground);
    assert_eq!(b.motion.y, 0.5);
    assert!(b.motion.x.abs() <= 0.4 && b.motion.z.abs() <= 0.4);
    assert!((0.0..360.0).contains(&b.yaw));
    assert_eq!(b.air, 100, "no air change on land");
    base(&mut h.world, h.id).physics.in_water = true;
    base(&mut h.world, h.id).motion = Vec3::ZERO;
    h.mob(guardian::pre_ai_step);
    let b = base(&mut h.world, h.id);
    assert_eq!(b.air, 300);
    assert_eq!(b.motion, Vec3::ZERO, "no flop in water");
    // With a beam target the yaw follows the head.
    guardian::set_moving(&mut h.world, h.id, false);
    let slot = index(ty("guardian"), "DATA_ID_ATTACK_TARGET").unwrap();
    base(&mut h.world, h.id).data.set(slot, DataValue::Int(77));
    mob(&mut h.world, h.id).mob.body.head_yaw = 33.0;
    h.mob(guardian::pre_ai_step);
    assert_eq!(base(&mut h.world, h.id).yaw, 33.0);
}

#[test]
fn guardian_move_control_bobs_and_sets_moving() {
    let mut h = Harness::new("minecraft:guardian", AT);
    let mut moves = MoveControl::default();
    moves.set_wanted_position(10.5, 66.0, 0.5, 1.0);
    assert_eq!(moves.operation, MoveOperation::MoveTo);
    let mut look = LookControl::default();
    h.mob(|cx| guardian::move_control(cx, &moves, &mut look, false));
    assert!(guardian::is_moving(&h.world, h.id));
    let body = mob(&mut h.world, h.id).mob.body;
    // Speed 0.5 eased by 1/8 from 0.
    assert_eq!(body.speed, 0.0625);
    assert!(look.is_looking_at_target());
    assert!(base(&mut h.world, h.id).motion.y != 0.0);
    // Done: no speed, not moving.
    h.mob(|cx| guardian::move_control(cx, &moves, &mut look, true));
    assert!(!guardian::is_moving(&h.world, h.id));
    assert_eq!(mob(&mut h.world, h.id).mob.body.speed, 0.0);
    // The travel sinks only an idle guardian without a target.
    let m = mob(&mut h.world, h.id).clone();
    assert_eq!(guardian::travel_swim(&h.world, h.id, &m), Some(true));
    guardian::set_moving(&mut h.world, h.id, true);
    assert_eq!(guardian::travel_swim(&h.world, h.id, &m), Some(false));
}

/// The exact heading, eased pace, bobbing motion and eased gaze of one swim tick: the
/// wanted heading is -90 (the target is due east), the 90-degree turn limit leaves -80
/// from a yaw of 10 (wrapped to 280), and the gaze eases from the previous wanted point
/// by 1/8.
#[test]
#[allow(
    clippy::cast_possible_truncation,
    reason = "expected pace narrows the same way"
)]
fn guardian_move_control_keeps_yaw_pace_bob_and_gaze_values() {
    let mut h = Harness::new("minecraft:guardian", AT);
    base(&mut h.world, h.id).yaw = 10.0;
    base(&mut h.world, h.id).tick_count = 7;
    base(&mut h.world, h.id).motion = Vec3::new(0.1, 0.2, 0.3);
    mob(&mut h.world, h.id).mob.body.speed = 0.13;
    let eye_y = h.mob(|cx| cx.eye_pos().y);
    let walk = h.mob(|cx| cx.attribute("minecraft:movement_speed"));
    let mut moves = MoveControl::default();
    moves.set_wanted_position(10.5, 66.0, 0.5, 1.0);
    let mut look = LookControl {
        wanted: Vec3::new(1.0, 70.0, 3.0),
        look_at_cooldown: 3,
        ..Default::default()
    };
    h.mob(|cx| guardian::move_control(cx, &moves, &mut look, false));

    let gap = Vec3::new(10.0, 2.0, 0.0);
    let span = (gap.x * gap.x + gap.y * gap.y + gap.z * gap.z).sqrt();
    let unit = Vec3::new(gap.x / span, gap.y / span, gap.z / span);
    let heading = 280.0_f32;
    let pace_target = (1.0 * walk) as f32;
    let pace = 0.13_f32 + 0.125 * (pace_target - 0.13);
    let body = mob(&mut h.world, h.id).mob.body;
    assert_eq!(body.speed.to_bits(), pace.to_bits());
    assert_eq!(body.zza.to_bits(), pace.to_bits());
    assert_eq!(base(&mut h.world, h.id).yaw.to_bits(), heading.to_bits());
    assert_eq!(body.body_yaw.to_bits(), heading.to_bits());

    let phase = f64::from(7_i32.wrapping_add(h.id));
    let push = (phase * 0.5).sin() * 0.05;
    let radians = f64::from(heading * (std::f32::consts::PI / 180.0));
    let (sine, cosine) = (radians.sin(), radians.cos());
    let lift = (phase * 0.75).sin() * 0.05;
    let expected_motion = Vec3::new(
        0.1 + push * cosine,
        0.2 + lift * (sine + cosine) * 0.25 + f64::from(pace) * unit.y * 0.1,
        0.3 + push * sine,
    );
    let motion = base(&mut h.world, h.id).motion;
    assert_eq!(motion.x.to_bits(), expected_motion.x.to_bits());
    assert_eq!(motion.y.to_bits(), expected_motion.y.to_bits());
    assert_eq!(motion.z.to_bits(), expected_motion.z.to_bits());

    let gaze = Vec3::new(
        AT.x + unit.x * 2.0,
        eye_y + unit.y / span,
        AT.z + unit.z * 2.0,
    );
    let eased = |from: f64, to: f64| from + 0.125 * (to - from);
    let expected_look = Vec3::new(eased(1.0, gaze.x), eased(70.0, gaze.y), eased(3.0, gaze.z));
    assert_eq!(look.wanted.x.to_bits(), expected_look.x.to_bits());
    assert_eq!(look.wanted.y.to_bits(), expected_look.y.to_bits());
    assert_eq!(look.wanted.z.to_bits(), expected_look.z.to_bits());
    assert_eq!(look.y_max_rot_speed.to_bits(), 10.0_f32.to_bits());
    assert_eq!(look.x_max_rot_angle.to_bits(), 40.0_f32.to_bits());
}

#[test]
fn guardian_walk_target_prefers_water() {
    let mut h = Harness::new("minecraft:guardian", AT);
    h.world.put(BlockPos::new(3, 64, 0), state("water"));
    let water = h.mob(|cx| guardian::walk_target_value(cx, BlockPos::new(3, 64, 0)));
    let air = h.mob(|cx| guardian::walk_target_value(cx, BlockPos::new(5, 64, 0)));
    assert!(water.unwrap() > 9.0);
    assert!(air.unwrap() < 1.0);
}

// =============================================================================================
// Elder guardian
// =============================================================================================

#[test]
fn elder_curse_rules() {
    use elder_guardian::curse_applies;
    assert!(curse_applies(None));
    assert!(curse_applies(Some((1, 6000))), "weaker");
    assert!(curse_applies(Some((2, 1199))), "about to end");
    assert!(!curse_applies(Some((2, 1200))));
    assert!(!curse_applies(Some((2, -1))), "infinite");
    assert!(curse_applies(Some((3, 10))), "stronger but about to end");
}

#[test]
fn elder_curses_survival_players_within_50() {
    let mut world = MemoryWorld::new();
    let elder = world.add_mob("minecraft:elder_guardian", AT);
    let near = PlayerFacts::standing(901, Vec3::new(20.5, 64.0, 0.5));
    let far = PlayerFacts::standing(902, Vec3::new(60.5, 64.0, 0.5));
    let mut creative = PlayerFacts::standing(903, Vec3::new(10.5, 64.0, 0.5));
    creative.game_mode = plank_types::GameMode::Creative;
    for facts in [near, far, creative] {
        world.add_player(facts);
    }
    let mut players = std::mem::take(world.memory_players_mut());
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id: elder,
    };
    elder_guardian::curse(&mut cx);
    *world.memory_players_mut() = players;
    let fatigue =
        u32::from(plank_data::effects::mob_effect_id("minecraft:mining_fatigue").unwrap());
    let effect = |world: &MemoryWorld, id| {
        world
            .living(id)
            .unwrap()
            .effects
            .active
            .get(&fatigue)
            .cloned()
    };
    let got = effect(&world, 901).unwrap();
    assert_eq!((got.amplifier, got.duration), (2, 6000));
    assert!(effect(&world, 902).is_none(), "too far");
    assert!(effect(&world, 903).is_none(), "creative");
    let events = world.context().events.entities.take();
    let games: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            EntityEvent::GameEventTo {
                player,
                event,
                value,
            } => Some((*player, *event, *value)),
            _ => None,
        })
        .collect();
    assert_eq!(games, [(901, 10, 1.0)]);
    // Cursed already: nothing again.
    let mut players = std::mem::take(world.memory_players_mut());
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id: elder,
    };
    elder_guardian::curse(&mut cx);
    *world.memory_players_mut() = players;
    let events = world.context().events.entities.take();
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, EntityEvent::GameEventTo { .. }))
    );
}

/// Puts the stored mob `id` on the scoreboard team "red" (its `stringUUID` is the member
/// name, `Entity.getScoreboardName` in both versions) and returns the team id.
fn mob_on_red_team(world: &mut MemoryWorld, id: i32) -> u16 {
    let uuid = world.context_ref().entities.get(id).unwrap().base.uuid;
    let name = crate::lockstep::java_uuid(uuid);
    let mut board = crate::scoreboard::Scoreboard::new();
    board.add_team(crate::scoreboard::Team::new("red"));
    board.join_team(&name, "red");
    let rules = crate::scoreboard::TeamRules::from_scoreboard(&board);
    let team = rules.member_id(&name).unwrap();
    world.context().teams = rules;
    team
}

/// `MobEffectUtil.addEffectToPlayersAround` skips players allied to the source
/// (`!source.isAlliedTo(player)`, both versions): a warden's darkness and the elder
/// guardian's curse miss a same-team player.
#[test]
fn darkness_and_the_curse_skip_teammates() {
    use crate::entity::mob::kinds::warden;

    // The elder guardian's curse.
    let mut world = MemoryWorld::new();
    let elder = world.add_mob("minecraft:elder_guardian", AT);
    let team = mob_on_red_team(&mut world, elder);
    let mut mate = PlayerFacts::standing(911, Vec3::new(20.5, 64.0, 0.5));
    mate.team = Some(team);
    let stranger = PlayerFacts::standing(912, Vec3::new(20.5, 64.0, 0.5));
    world.add_player(mate);
    world.add_player(stranger);
    let mut players = std::mem::take(world.memory_players_mut());
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id: elder,
    };
    elder_guardian::curse(&mut cx);
    *world.memory_players_mut() = players;
    let fatigue =
        u32::from(plank_data::effects::mob_effect_id("minecraft:mining_fatigue").unwrap());
    let has = |world: &MemoryWorld, id: i32, effect: u32| {
        world
            .living(id)
            .is_some_and(|state| state.effects.has(effect))
    };
    assert!(!has(&world, 911, fatigue), "the teammate is not cursed");
    assert!(has(&world, 912, fatigue), "the stranger is cursed");

    // The warden's darkness.
    let mut world = MemoryWorld::new();
    let warden = world.add_mob("minecraft:warden", AT);
    let team = mob_on_red_team(&mut world, warden);
    let mut mate = PlayerFacts::standing(921, Vec3::new(2.5, 64.0, 0.5));
    mate.team = Some(team);
    let stranger = PlayerFacts::standing(922, Vec3::new(2.5, 64.0, 0.5));
    world.add_player(mate);
    world.add_player(stranger);
    let mut players = std::mem::take(world.memory_players_mut());
    warden::apply_darkness(
        &mut world,
        &mut players,
        AT,
        10,
        300,
        Some(EntityRef::Stored(warden)),
    );
    *world.memory_players_mut() = players;
    let darkness = u32::from(plank_data::effects::mob_effect_id("minecraft:darkness").unwrap());
    assert!(!has(&world, 921, darkness), "the teammate stays lit");
    assert!(has(&world, 922, darkness), "the stranger gets darkness");
}

#[test]
fn elder_takes_a_home_and_drops_a_wet_sponge() {
    let mut h = Harness::new("minecraft:elder_guardian", AT);
    // Away from the curse tick.
    base(&mut h.world, h.id).tick_count = 1 - h.id;
    h.run(|cx| elder_guardian::custom_server_ai_step(cx, None));
    assert_eq!(
        mob(&mut h.world, h.id).mob.home,
        Some((BlockPos::new(0, 64, 0), 16))
    );
    // Its death drops a wet sponge when a player killed it: one the server still has
    // (`getLastHurtByPlayer`).
    let mut killer = crate::world::PlayerFacts::standing(900, AT);
    killer.uuid = 1;
    h.world.add_player(killer);
    mob(&mut h.world, h.id).mob.last_hurt_by_player = Some((1, 900, 100));
    let drops = crate::entity::mob::drops::capture_death_drops(
        &mut h.world,
        h.id,
        &DamageSource::of("minecraft:generic"),
    );
    assert!(
        drops
            .iter()
            .any(|stack| stack.item().name() == "minecraft:wet_sponge"),
        "{drops:?}"
    );
}

// =============================================================================================
// Shulker
// =============================================================================================

/// A shulker on a stone floor (and a 7×7 stone floor around it).
fn shulker_on_floor() -> Harness {
    let mut h = Harness::new("minecraft:shulker", AT);
    fill(
        &mut h.world,
        BlockPos::new(-8, 63, -8),
        BlockPos::new(8, 63, 8),
        "stone",
    );
    h
}

fn shulker_data(world: &mut MemoryWorld, id: i32) -> shulker::ShulkerData {
    shulker::data(&mob(world, id).species).unwrap().clone()
}

#[test]
fn shulker_nbt_round_trip() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:shulker", AT);
    let mut out = Compound::new();
    mob(&mut world, id).species.save(&mut out);
    assert_eq!(out.get("AttachFace"), Some(&plank_nbt::Tag::Byte(0)));
    assert_eq!(out.get("Peek"), Some(&plank_nbt::Tag::Byte(0)));
    assert_eq!(out.get("Color"), Some(&plank_nbt::Tag::Byte(16)));
    let mut stored = Compound::new();
    stored.insert("AttachFace", plank_nbt::Tag::Byte(5));
    stored.insert("Peek", plank_nbt::Tag::Byte(30));
    stored.insert("Color", plank_nbt::Tag::Byte(4));
    let mut data = shulker::ShulkerData::default();
    data.load(&stored);
    assert_eq!(data.attach_face, Direction::East);
    assert_eq!((data.peek, data.color, data.dye()), (30, 4, Some(4)));
    let mut again = Compound::new();
    data.save(&mut again);
    assert_eq!(again, stored);
    // `from3DDataValue`: abs(id % 6).
    assert_eq!(shulker::face_of(-1), Direction::Up);
    assert_eq!(shulker::face_of(7), Direction::Up);
    assert_eq!(shulker::KEYS, ["AttachFace", "Peek", "Color"]);
    let species = Species::Shulker(data);
    let mut synched = crate::entity::data::SynchedData::default();
    shulker::sync_data(
        ty("shulker"),
        shulker::data(&species).unwrap(),
        &mut synched,
    );
    let slot = index(ty("shulker"), "DATA_ATTACH_FACE_ID").unwrap();
    assert_eq!(synched.get(slot), Some(&DataValue::Encoded(vec![5])));
}

#[test]
fn shulker_goals_and_targets() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:shulker", AT);
    let ai = ai(&mut world, id);
    assert_eq!(
        names(&ai.goals),
        [
            (1, "LookAtPlayerGoal"),
            (4, "ShulkerAttackGoal"),
            (7, "ShulkerPeekGoal"),
            (8, "RandomLookAroundGoal"),
        ]
    );
    assert_eq!(
        names(&ai.targets),
        [
            (1, "HurtByTargetGoal"),
            (2, "ShulkerNearestAttackGoal"),
            (3, "ShulkerDefenseAttackGoal"),
        ]
    );
    assert_eq!(
        crate::entity::mob::kinds::max_head_yaw(mob(&mut world, id)),
        180.0
    );
    assert_eq!(
        crate::entity::mob::kinds::remove_when_far_away(&mob(&mut world, id).species, false, 0),
        Some(false)
    );
    assert_eq!(
        crate::entity::mob::sounds::ambient_interval(mob(&mut world, id)),
        120
    );
}

#[test]
fn shulker_peek_sets_armor_and_eases() {
    let mut h = shulker_on_floor();
    let armor = |h: &mut Harness| {
        mob(&mut h.world, h.id)
            .living
            .attributes
            .value("minecraft:armor")
    };
    h.mob(|cx| shulker::set_raw_peek(cx, 0));
    assert_eq!(armor(&mut h), 20.0, "closed");
    h.mob(|cx| shulker::set_raw_peek(cx, 100));
    assert_eq!(armor(&mut h), 0.0, "open");
    assert_eq!(
        synched(&mut h.world, h.id, "DATA_PEEK_ID"),
        Some(DataValue::Byte(100))
    );
    for expected in [0.05_f32, 0.1, 0.15, 0.2, 0.25] {
        h.mob(shulker::post_tick);
        let data = shulker_data(&mut h.world, h.id);
        assert!((data.current_peek - expected).abs() < 1e-6);
    }
    let height = base(&mut h.world, h.id).height;
    assert!((height - (1.0 + shulker::physical_peek(0.25))).abs() < 1e-6);
    // A closed shulker's ambient sound is muted (no pitch drawn).
    h.mob(|cx| shulker::set_raw_peek(cx, 0));
    assert!(shulker::is_closed(mob(&mut h.world, h.id)));
    let hurt = shulker::sounds(mob(&mut h.world, h.id), ty("shulker")).hurt;
    assert_eq!(
        hurt,
        crate::entity::mob::sounds::sound_id("minecraft:entity.shulker.hurt_closed")
    );
}

#[test]
fn shulker_attachment_and_progress_box() {
    let mut h = shulker_on_floor();
    let floor = h.mob(|cx| shulker::find_attachable_surface(cx, BlockPos::new(0, 64, 0)));
    assert_eq!(floor, Some(Direction::Down));
    // In the air: no face.
    let air = h.mob(|cx| shulker::find_attachable_surface(cx, BlockPos::new(0, 70, 0)));
    assert_eq!(air, None);
    // Under a low ceiling it cannot open upward on the floor, but can hang from it.
    h.world.put(BlockPos::new(0, 65, 0), state("stone"));
    let pinned = h.mob(|cx| shulker::can_stay_at(cx, BlockPos::new(0, 64, 0), Direction::Down));
    assert!(!pinned);
    assert_eq!(
        shulker::progress_aabb(Direction::Up, 1.0, Vec3::new(0.5, 64.0, 0.5)),
        [0.0, 64.0, 0.0, 1.0, 66.0, 1.0]
    );
    assert_eq!(
        shulker::progress_aabb(Direction::West, 0.5, Vec3::new(0.5, 64.0, 0.5)),
        [-0.5, 64.0, 0.0, 1.0, 65.0, 1.0]
    );
}

#[test]
fn shulker_teleports_to_a_face_and_the_hook_may_cancel() {
    let mut h = shulker_on_floor();
    h.world.context().entity_random = JavaRandom::new(3);
    let moved = h.mob(shulker::teleport_somewhere);
    if moved {
        let b = base(&mut h.world, h.id);
        let pos = b.pos;
        assert!(pos.x.fract().abs() == 0.5 && pos.z.fract().abs() == 0.5);
        assert!(pos.x.abs() <= 8.5 && pos.z.abs() <= 8.5);
        let face = shulker_data(&mut h.world, h.id).attach_face;
        let at = base(&mut h.world, h.id).block_pos();
        assert!(h.mob(|cx| shulker::can_stay_at(cx, at, face)));
        let events = h.world.context().events.take_level_events_from(0);
        assert!(events.iter().any(|(event, _, _)| *event == 2016));
    }
    let hooks = Arc::new(RecordingHooks::new());
    hooks.answer(HookId::EntityTeleport, Answer::Cancel);
    h.world.context().hooks = hooks.clone();
    let before = base(&mut h.world, h.id).pos;
    for _ in 0..20 {
        assert!(!h.mob(shulker::teleport_somewhere));
    }
    assert_eq!(base(&mut h.world, h.id).pos, before);
    assert!(!hooks.calls_of(HookId::EntityTeleport).is_empty());
    // No AI: no teleport, no draws.
    mob(&mut h.world, h.id).mob.no_ai = true;
    assert!(!h.mob(shulker::teleport_somewhere));
}

#[test]
fn shulker_closed_shell_refuses_arrows() {
    let mut h = shulker_on_floor();
    let arrow = crate::interaction::shoot::fresh_projectile(
        &mut h.world,
        "minecraft:arrow",
        Vec3::new(3.0, 64.5, 0.5),
        0,
    )
    .unwrap();
    let arrow = crate::entity::add_fresh_entity(&mut h.world, arrow);
    let source = DamageSource {
        direct: Some(EntityRef::Stored(arrow)),
        causing: None,
        ..DamageSource::of("minecraft:arrow")
    };
    assert!(shulker::before_hurt(&mut h.world, h.id, &source, 5.0).is_some());
    let outcome = crate::entity::mob::living::hurt_stored(&mut h.world, h.id, &source, 5.0);
    assert!(!outcome.hurt);
    // Open, the arrow goes through.
    h.mob(|cx| shulker::set_raw_peek(cx, 30));
    assert!(shulker::before_hurt(&mut h.world, h.id, &source, 5.0).is_none());
    let melee = DamageSource::of("minecraft:generic");
    assert!(shulker::before_hurt(&mut h.world, h.id, &melee, 5.0).is_none());
}

#[test]
fn shulker_hit_by_a_bullet_duplicates() {
    let mut h = shulker_on_floor();
    h.mob(|cx| shulker::set_raw_peek(cx, 30));
    shulker::data(&mob(&mut h.world, h.id).species).unwrap();
    match &mut mob(&mut h.world, h.id).species {
        Species::Shulker(data) => data.color = 3,
        _ => unreachable!(),
    }
    let bullet = crate::interaction::shoot::fresh_projectile(
        &mut h.world,
        "minecraft:shulker_bullet",
        Vec3::new(3.0, 64.5, 0.5),
        0,
    )
    .unwrap();
    let bullet = crate::entity::add_fresh_entity(&mut h.world, bullet);
    let source = DamageSource {
        direct: Some(EntityRef::Stored(bullet)),
        causing: None,
        ..DamageSource::of("minecraft:mob_projectile")
    };
    let mut duplicated = false;
    for seed in 0..10 {
        h.world.context().entity_random = JavaRandom::new(seed);
        mob(&mut h.world, h.id).living.invulnerable_time = 0;
        mob(&mut h.world, h.id).living.health = 30.0;
        let before = count_of(&h.world, "shulker");
        let outcome = crate::entity::mob::living::hurt_stored(&mut h.world, h.id, &source, 1.0);
        assert!(outcome.hurt);
        if count_of(&h.world, "shulker") > before {
            duplicated = true;
            break;
        }
        h.mob(|cx| shulker::set_raw_peek(cx, 30));
    }
    assert!(
        duplicated,
        "a lone open shulker always duplicates once it teleports"
    );
    let colors: Vec<i8> = h
        .world
        .context_ref()
        .entities
        .iter()
        .filter_map(|e| match &e.kind {
            EntityKind::Mob(m) => shulker::data(&m.species).map(|d| d.color),
            _ => None,
        })
        .collect();
    assert_eq!(colors, [3, 3]);
}

#[test]
fn shulker_look_yaw_in_the_frame_of_its_face() {
    let pos = Vec3::new(0.5, 64.0, 0.5);
    // On the floor (pointing up) the frame is the world's: east is −90°, south 0°.
    let east = shulker::wanted_yaw(Direction::Up, Vec3::new(5.5, 64.5, 0.5), pos, 64.5).unwrap();
    assert_eq!(east, -90.0);
    let south = shulker::wanted_yaw(Direction::Up, Vec3::new(0.5, 64.5, 5.5), pos, 64.5).unwrap();
    assert_eq!(south, 0.0);
    assert!(shulker::wanted_yaw(Direction::Up, Vec3::new(0.5, 70.0, 0.5), pos, 64.5).is_none());
    // The look control never pitches.
    let mut h = shulker_on_floor();
    let mut look = LookControl::default();
    look.set_look_at(5.5, 70.0, 0.5, 180.0, 180.0);
    h.mob(|cx| shulker::look_tick(cx, &mut look));
    assert_eq!(base(&mut h.world, h.id).pitch, 0.0);
    assert_eq!(mob(&mut h.world, h.id).mob.body.head_yaw, -90.0);
}

#[test]
fn shulker_attack_goal_opens_and_shoots() {
    let mut h = shulker_on_floor();
    h.world.context().environment.difficulty = 2;
    let pig = h.world.add_mob("minecraft:pig", Vec3::new(0.5, 64.0, 6.5));
    mob(&mut h.world, h.id).mob.target = Some(EntityRef::Stored(pig));
    let mut goal = shulker::ShulkerGoal::Attack(shulker::ShulkerAttack::NEW);
    assert!(h.run(|cx| goal.can_use(cx)));
    h.run(|cx| goal.start(cx));
    assert_eq!(shulker_data(&mut h.world, h.id).peek, 100);
    for _ in 0..20 {
        h.run(|cx| goal.tick(cx));
    }
    assert_eq!(count_of(&h.world, "shulker_bullet"), 1, "one shot at 20");
    let shulker::ShulkerGoal::Attack(attack) = &goal else {
        unreachable!()
    };
    assert!((20..=110).contains(&attack.attack_time));
    h.run(|cx| goal.stop(cx));
    assert_eq!(shulker_data(&mut h.world, h.id).peek, 0);
    // Peaceful: never.
    h.world.context().environment.difficulty = 0;
    assert!(!h.run(|cx| goal.can_use(cx)));
}

#[test]
fn shulker_spawn_rule_and_finalize_yaw() {
    let mut world = MemoryWorld::new();
    world.put(BlockPos::new(0, 63, 0), state("magma_block"));
    let rule = |world: &MemoryWorld| {
        shulker::check_spawn_rules(
            world,
            ty("shulker"),
            SpawnReason::Natural,
            BlockPos::new(0, 64, 0),
            &mut LegacyRandom::new(0),
        )
    };
    assert!(rule(&world), "fire immune: magma is fine");
    world.put(BlockPos::new(0, 63, 0), state("glass"));
    assert!(!rule(&world));
    let mut entity = crate::entity::mob::spawn::create(&mut world, ty("shulker"), AT);
    entity.base.yaw = 123.0;
    crate::entity::mob::spawn::finalize_spawn(
        &mut world,
        &mut entity,
        SpawnReason::Natural,
        &mut crate::entity::mob::spawn::SpawnGroupData::default(),
    );
    assert_eq!(entity.base.yaw, 0.0);
}

#[test]
fn shulker_stays_still() {
    let mut h = shulker_on_floor();
    base(&mut h.world, h.id).motion = Vec3::new(0.3, 0.2, 0.0);
    base(&mut h.world, h.id).pos = Vec3::new(0.7, 64.2, 0.1);
    h.mob(|cx| {
        shulker::pre_tick(cx);
    });
    let b = base(&mut h.world, h.id);
    assert_eq!(b.motion, Vec3::ZERO);
    assert_eq!(b.pos, Vec3::new(0.5, 64.0, 0.5));
    let mut players = NoPlayers;
    crate::entity::mob::tick::tick(&mut h.world, &mut players, h.id);
    let b = base(&mut h.world, h.id);
    assert_eq!(b.pos, Vec3::new(0.5, 64.0, 0.5), "no gravity, no travel");
}

// =============================================================================================
// The oracle
// =============================================================================================

/// The guardians' and the shulker's `A`, `S` and `P` lines hash to `mobdata_c1.digest`.
#[test]
fn m11c1_gs_mobdata_lines_match_the_oracle() {
    use crate::entity::mob::tests::{a_line, digest, spawn_line};
    let expected = crate::entity::ai::oracle_c1::entries(crate::entity::ai::oracle_c1::MOBDATA);
    let mut failures = Vec::new();
    let mut checked = 0;
    for (key, hash) in &expected {
        let parts: Vec<&str> = key.split(' ').collect();
        if !matches!(
            parts.get(1),
            Some(&("guardian" | "elder_guardian" | "shulker"))
        ) {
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
                // Neither kind reads the reason (the `P` lines are the structure spawns).
                spawn_line(
                    tag,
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
    assert_eq!(checked, 111, "A, S and P lines of the three kinds");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The guardians' and the shulker's spawn gates (`R` lines of `spawn_c1.digest`) on the
/// swamp, ocean and river fixtures: the placement, the type rule, the mob rule and the
/// obstruction, with the draws they make.
#[test]
fn m11c1_gs_spawn_gates_match_the_oracle() {
    use crate::entity::mob::placement::{
        check_mob_rule, check_obstruction, check_position, check_type_rule, placement_for,
    };
    let expected = crate::entity::ai::oracle_c1::entries(crate::entity::ai::oracle_c1::SPAWN);
    let script: String = crate::entity::ai::oracle_c1::script_of("c1s_")
        .lines()
        .filter(|line| !line.trim_start().starts_with("biome "))
        .collect::<Vec<_>>()
        .join("\n");
    let fixtures = crate::entity::ai::path::fixture::parse(&script);
    let mut failures = Vec::new();
    let mut checked = 0;
    for fixture in fixtures
        .iter()
        .filter(|f| matches!(f.name.as_str(), "c1s_swamp" | "c1s_ocean" | "c1s_river"))
    {
        // The top of the water, for the sky light the oracle's light engine settles.
        let top = fixture
            .ops
            .iter()
            .filter(|op| op[0] == "fill" && op[7] == "water")
            .map(|op| op[5].parse::<i32>().unwrap())
            .max();
        let placements = fixture.cases.iter().filter(|c| c[1] == "placement");
        for (idx, case) in placements.enumerate() {
            let (fx, fy, fz) = crate::entity::ai::path::fixture::ints(&case[2]);
            for name in ["guardian", "elder_guardian", "shulker"] {
                for seed in [0_i64, 1] {
                    let key = format!("R {} {idx} {name} {seed}", fixture.name);
                    let Some(hash) = expected.get(&key) else {
                        continue;
                    };
                    let mut world = fixture.world();
                    world.set_sea_level(-63);
                    let origin = crate::entity::ai::path::fixture::ORIGIN;
                    let pos = BlockPos::new(origin.x + fx, origin.y + fy, origin.z + fz);
                    if let Some(top) = top
                        && fy <= top
                    {
                        let level = 15 - (top - fy + 1);
                        world.set_sky_light(pos, u8::try_from(level.max(0)).unwrap());
                    }
                    let type_id = ty(name);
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
                    let placement = placement_for(type_id);
                    let position = check_position(&world, type_id, placement, pos);
                    let mut l =
                        std::mem::replace(&mut world.context().random, LegacyRandom::new(0));
                    let type_rule =
                        check_type_rule(&world, type_id, SpawnReason::Natural, pos, &mut l);
                    let mob_rule = check_mob_rule(&world, &entity, SpawnReason::Natural, &mut l);
                    world.context().random = l;
                    let obstruction = check_obstruction(&world, &entity);
                    let place = if name == "shulker" {
                        "no_restrictions"
                    } else {
                        "in_water"
                    };
                    let line = format!(
                        "R {} {idx} {name} {seed} pos={fx},{fy},{fz} place={place} \
                         height=MOTION_BLOCKING_NO_LEAVES ok={position}/{type_rule}/{mob_rule}/{obstruction} \
                         lr={:x} mr={:x}",
                        fixture.name,
                        world.context().random.next_long(),
                        world.context().entity_random.next_long()
                    );
                    checked += 1;
                    if &crate::entity::mob::tests::digest(&line) != hash {
                        failures.push(format!("{key}\n  plank: {line}"));
                    }
                }
            }
        }
    }
    assert_eq!(checked, 30, "5 placements × 3 kinds × 2 seeds");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The first tick of a trace case whose line differs from the oracle's (`None`: all match).
fn trace_divergence(fx: &str, idx: usize, ticks: usize) -> Option<(usize, String)> {
    let script = crate::entity::ai::oracle_c1::script_of("c1t_");
    let lines = crate::entity::mob::trace::run_case_in(&[script.as_str()], fx, idx);
    assert_eq!(lines.len(), ticks + 1);
    let expected = crate::entity::ai::oracle_c1::entries(crate::entity::ai::oracle_c1::TRACE);
    lines.into_iter().enumerate().find(|(tick, line)| {
        crate::entity::ai::path::fixture::sha16(line) != expected[&format!("{fx}:{idx}:{tick}")]
    })
}

/// The ticks of the shulker's idle trace (`c1t_flat` case 6) that match. At tick 24 the
/// oracle's peek goal starts on a full selector tick that is a partial one in Plank: the
/// oracle's shulker id has the other parity, because the earlier cases' projectiles (the
/// blaze's fireballs) took ids there and are not simulated here yet. The draws themselves
/// agree (a replay of the entity random with the oracle's parity starts the peek at 24).
const SHULKER_TRACE_MATCHED: usize = 23;
/// The ticks of the guardian's trace in water (`c1t_water` case 1) that match: the beam from
/// its start to its hit at tick 90. The stop and the triggered stroll come one tick later in
/// Plank for the same id parity reason.
const GUARDIAN_TRACE_MATCHED: usize = 90;

#[test]
fn m11c1_gs_shulker_trace_matches_the_oracle() {
    if let Some((tick, line)) = trace_divergence("c1t_flat", 6, 120) {
        assert!(
            tick > SHULKER_TRACE_MATCHED,
            "first divergence at tick {tick}:\n{line}"
        );
    }
}

#[test]
fn m11c1_gs_guardian_trace_matches_the_oracle() {
    if let Some((tick, line)) = trace_divergence("c1t_water", 1, 100) {
        assert!(
            tick > GUARDIAN_TRACE_MATCHED,
            "first divergence at tick {tick}:\n{line}"
        );
    }
}

#[test]
fn structure_gm32_shulker_peek_saves_the_old_value_and_closes_to_its_target() {
    let mut h = shulker_on_floor();
    h.mob(|cx| shulker::set_raw_peek(cx, 100));
    for _ in 0..3 {
        h.mob(shulker::post_tick);
    }
    let opened = shulker_data(&mut h.world, h.id).current_peek;
    h.mob(|cx| shulker::set_raw_peek(cx, 7));
    let mut expected = opened;
    for _ in 0..4 {
        let before = expected;
        h.mob(shulker::post_tick);
        let target = 7.0_f32 * 0.01;
        #[allow(clippy::float_cmp, reason = "the pinned exact compare")]
        if expected != target {
            expected = if expected > target {
                (expected - 0.05).clamp(target, 1.0)
            } else {
                (expected + 0.05).clamp(0.0, target)
            };
        }
        let data = shulker_data(&mut h.world, h.id);
        assert_eq!(
            (data.current_peek_old, data.current_peek),
            (before, expected)
        );
    }
    assert_eq!(expected, 7.0_f32 * 0.01);
}
