//! `BreezeAi` (M11c2 BR): the breeze's brain and its behaviors.
//!
//! **The brain** ([`brain_spec`]). Sensors, in order: nearest living entities, hurt by, nearest
//! players, the breeze attack entity sensor (scan rate 20). CORE (0): swim (0.8), look at the
//! target (45..90). IDLE (0..3): start attacking `NEAREST_ATTACKABLE`, start attacking the
//! entity that hurt it, [`SlideToTargetSink`] (20..40), a run-one of do nothing (20..100,
//! weight 1) and random stroll (0.6, weight 2). FIGHT (0..4; an attack target, no walk
//! target): stop attacking an invalid target, [`Shoot`], [`LongJump`], [`ShootWhenStuck`],
//! [`Slide`]. The default activity is FIGHT (the brain starts core+fight), and after each
//! brain tick the activity is the first valid of FIGHT and IDLE.
//!
//! **The behaviors**:
//! * [`Shoot`]: while `BREEZE_SHOOT` is remembered, charges 15 ticks (`BREEZE_SHOOT_CHARGING`),
//!   then shoots a breeze wind charge at the attack target (speed 0.7, inaccuracy
//!   `5 - 4 × difficulty`) and recovers 4 ticks (`BREEZE_SHOOT_RECOVER`); on stop,
//!   `BREEZE_SHOOT_COOLDOWN` for 10 ticks and `BREEZE_SHOOT` forgotten. The target must be
//!   within 16 blocks (squared 256); out of range forgets `BREEZE_SHOOT`.
//! * [`LongJump`]: when the attack target is farther than 4 blocks and within the follow
//!   range, picks a surface behind it, inhales 10 ticks, then jumps with the optimal angle
//!   (one of 40, 55, 60, 75, 80 degrees, in a shuffled order); landing sets a 2-tick jump
//!   cooldown when hurt (10 otherwise) and remembers `BREEZE_SHOOT` for 100 ticks.
//! * [`ShootWhenStuck`]: remembers `BREEZE_SHOOT` for 60 ticks while riding, in water or
//!   levitating.
//! * [`Slide`]: strides to a spot around the target (away from it in the inner circle, behind
//!   it or at a middle-circle point), at speed 0.6, close enough 1.
//!
//! Known differences: a player target's head yaw reads 0 (the player facts carry no
//! rotation).

use plank_types::{BlockPos, Vec3};

use super::super::sounds::sound_id;
use super::breeze::{BreezePose, firing_y, has_line_of_sight, set_pose, within_inner_circle_range};
use crate::entity::EntityRef;
use crate::entity::ai::brain::behavior::{BehaviorKind, BehaviorNode, OneShotKind};
use crate::entity::ai::brain::behaviors::walk::MoveToTargetSink;
use crate::entity::ai::brain::behaviors::{bottom_center, containing, distance_sqr};
use crate::entity::ai::brain::memory::{
    Access, Memories, MemoryId, MemoryStatus, MemoryValue, PositionTracker, WalkTarget,
};
use crate::entity::ai::brain::{Brain, BrainSpec, activity::Activity, activity::ActivitySpec};
use crate::entity::ai::random_pos;
use crate::entity::ai::{AiCx, LivingFacts};
use crate::interaction::clip::clip_collider;
use crate::util::java_random::JavaRandom;

/// `BreezeAi.SPEED_MULTIPLIER_WHEN_SLIDING`.
pub const SPEED_MULTIPLIER_WHEN_SLIDING: f32 = 0.6;
/// `BreezeAi.JUMP_CIRCLE_INNER_RADIUS`.
pub const JUMP_CIRCLE_INNER_RADIUS: f32 = 4.0;
/// `BreezeAi.JUMP_CIRCLE_MIDDLE_RADIUS`.
pub const JUMP_CIRCLE_MIDDLE_RADIUS: f32 = 8.0;
/// `BreezeAi.JUMP_CIRCLE_OUTER_RADIUS`.
pub const JUMP_CIRCLE_OUTER_RADIUS: f32 = 24.0;
/// `BreezeAi.TICKS_TO_REMEMBER_SEEN_TARGET`.
pub const TICKS_TO_REMEMBER_SEEN_TARGET: i32 = 100;

/// `Shoot.ATTACK_RANGE_MAX_SQRT`: the squared attack range (16 blocks).
pub const ATTACK_RANGE_SQR: f64 = 256.0;
/// `Shoot.UNCERTAINTY_BASE`.
pub const UNCERTAINTY_BASE: i32 = 5;
/// `Shoot.UNCERTAINTY_MULTIPLIER`.
pub const UNCERTAINTY_MULTIPLIER: i32 = 4;
/// `Shoot.PROJECTILE_MOVEMENT_SCALE`.
pub const PROJECTILE_MOVEMENT_SCALE: f32 = 0.7;
/// `Shoot.SHOOT_INITIAL_DELAY_TICKS` (`Math.round(15.0F)`).
pub const SHOOT_INITIAL_DELAY_TICKS: i32 = 15;
/// `Shoot.SHOOT_RECOVER_DELAY_TICKS` (`Math.round(4.0F)`).
pub const SHOOT_RECOVER_DELAY_TICKS: i32 = 4;
/// `Shoot.SHOOT_COOLDOWN_TICKS` (`Math.round(10.0F)`).
pub const SHOOT_COOLDOWN_TICKS: i32 = 10;
/// The shoot behavior's own duration (`SHOOT_INITIAL_DELAY_TICKS + 1 + SHOOT_RECOVER_DELAY_TICKS`).
pub const SHOOT_DURATION: i32 = SHOOT_INITIAL_DELAY_TICKS + 1 + SHOOT_RECOVER_DELAY_TICKS;
/// The breeze's `getHeadRotSpeed` (the look control's y max).
pub const HEAD_ROT_SPEED: f32 = 25.0;
/// The breeze's `getMaxHeadXRot` (the default).
pub const MAX_HEAD_X_ROT: f32 = 40.0;

/// `LongJump.REQUIRED_AIR_BLOCKS_ABOVE`.
const REQUIRED_AIR_BLOCKS_ABOVE: i32 = 4;
/// `LongJump.JUMP_COOLDOWN_TICKS`.
pub const JUMP_COOLDOWN_TICKS: i64 = 10;
/// `LongJump.JUMP_COOLDOWN_WHEN_HURT_TICKS`.
pub const JUMP_COOLDOWN_WHEN_HURT_TICKS: i64 = 2;
/// `LongJump.INHALING_DURATION_TICKS` (`Math.round(10.0F)`).
pub const INHALING_DURATION_TICKS: i32 = 10;
/// `LongJump.MAX_JUMP_VELOCITY_MULTIPLIER`.
const MAX_JUMP_VELOCITY_MULTIPLIER: f32 = 0.058_333_334;
/// `LongJump.ALLOWED_ANGLES`.
pub const ALLOWED_ANGLES: [i32; 5] = [40, 55, 60, 75, 80];
/// `LongJump`'s own duration (`super(Map.of(...), 200)`).
pub const LONG_JUMP_DURATION: i32 = 200;

// =============================================================================================
// The brain
// =============================================================================================

/// The brain spec of a breeze (see the module documentation).
pub fn brain_spec() -> BrainSpec {
    use crate::entity::ai::brain::behaviors::combat::{StartAttacking, TargetFinder};
    use crate::entity::ai::brain::behaviors::look::LookAtTargetSink;
    use crate::entity::ai::brain::behaviors::stroll::RandomStroll;
    use crate::entity::ai::brain::behaviors::swim::Swim;
    use crate::entity::ai::brain::sensor::SensorKind;

    let core = ActivitySpec::from_priority(
        Activity::Core,
        0,
        vec![Swim::node(0.8), LookAtTargetSink::node(45, 90)],
    );
    let idle = ActivitySpec::from_priority(
        Activity::Idle,
        0,
        vec![
            StartAttacking::node(TargetFinder(nearest_attackable)),
            StartAttacking::node(TargetFinder(hurt_by_entity)),
            SlideToTargetSink::node(20, 40),
            BehaviorNode::Gate(crate::entity::ai::brain::behavior::GateBehavior::run_one(
                Vec::new(),
                vec![
                    (BehaviorNode::do_nothing(20, 100), 1),
                    (RandomStroll::node(0.6), 2),
                ],
            )),
        ],
    );
    let fight = ActivitySpec::from_priority(
        Activity::Fight,
        0,
        vec![
            stop_attacking_node(),
            Shoot::node(),
            LongJump::node(),
            ShootWhenStuck::node(),
            Slide::node(),
        ],
    )
    .with_requirements(vec![
        (MemoryId::AttackTarget, MemoryStatus::ValuePresent),
        (MemoryId::WalkTarget, MemoryStatus::ValueAbsent),
    ]);
    BrainSpec {
        sensors: &[
            SensorKind::NearestLivingEntities,
            SensorKind::HurtBy,
            SensorKind::NearestPlayers,
            SensorKind::BreezeAttackEntity,
        ],
        activities: vec![core, idle, fight],
        core: Activity::Core,
        default: Activity::Fight,
    }
}

/// `BreezeAi.updateActivity`.
pub fn update_activity(brain: &mut Brain) {
    brain.set_active_activity_to_first_valid(&[Activity::Fight, Activity::Idle]);
}

/// `StartAttacking`'s finder: the nearest visible attackable entity.
fn nearest_attackable(_: &mut AiCx<'_, '_>, memories: &mut Memories) -> Option<EntityRef> {
    memories.entity(MemoryId::NearestAttackable)
}

/// `StartAttacking`'s finder: the living entity that hurt the breeze.
fn hurt_by_entity(_: &mut AiCx<'_, '_>, memories: &mut Memories) -> Option<EntityRef> {
    memories.entity(MemoryId::HurtByEntity)
}

/// The `StopAttackingIfTargetInvalid` of the fight activity:
/// `StopAttackingIfTargetInvalid.create(Sensor.wasEntityAttackableLastNTicks(body, 100).negate())`.
fn stop_attacking_node() -> BehaviorNode {
    use crate::entity::ai::brain::behaviors::combat::{
        StopAttackingIfTargetInvalid, StopCondition,
    };
    StopAttackingIfTargetInvalid::node_with(StopAttackingIfTargetInvalid {
        stop_when: Some(StopCondition(stop_attacking_if_was_not_attackable)),
        ..StopAttackingIfTargetInvalid::default()
    })
}

/// `Sensor.wasEntityAttackableLastNTicks(body, 100).negate()`: the remembered positive
/// counter of `Sensor.rememberPositives` (kept in the breeze's fields).
fn stop_attacking_if_was_not_attackable(
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    facts: &LivingFacts,
) -> bool {
    let attack_target = memories.entity(MemoryId::AttackTarget);
    let attackable = crate::entity::ai::brain::sensors::players::is_entity_attackable(
        cx.mob,
        cx.sensing,
        attack_target,
        facts,
    );
    let Some(data) = super::breeze::data_mut(cx.mob.mob_mut()) else {
        return !attackable;
    };
    if attackable {
        data.attackable_ticks_left = TICKS_TO_REMEMBER_SEEN_TARGET;
        false
    } else {
        data.attackable_ticks_left -= 1;
        data.attackable_ticks_left < 0
    }
}

// =============================================================================================
// SlideToTargetSink
// =============================================================================================

/// `BreezeAi.SlideToTargetSink` (a `MoveToTargetSink` that slides): on start the breeze plays
/// its slide sound and takes the SLIDING pose; on stop it stands again and, with an attack
/// target, remembers `BREEZE_SHOOT` for 60 ticks.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SlideToTargetSink {
    /// The sink it extends.
    pub sink: MoveToTargetSink,
}

impl SlideToTargetSink {
    /// The node: a leaf timing out after `min..=max` ticks.
    pub const fn node(min: i32, max: i32) -> BehaviorNode {
        BehaviorNode::leaf(
            BehaviorKind::BreezeSlideToTargetSink(Self {
                sink: MoveToTargetSink::new(),
            }),
            min,
            max,
        )
    }

    /// The entry conditions (the sink's).
    pub fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        self.sink.entry_condition()
    }

    /// `checkExtraStartConditions` (the sink's).
    pub fn check_extra_start_conditions(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
    ) -> bool {
        self.sink.check_extra_start_conditions(cx, memories)
    }

    /// `start`: the sink's, then the slide sound and pose.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        self.sink.start(cx, memories, time);
        if let Some(sound) = sound_id("minecraft:entity.breeze.slide") {
            cx.mob.sound(sound, 1.0, 1.0);
        }
        set_pose(cx.mob, BreezePose::Sliding);
    }

    /// `canStillUse` (the sink's).
    pub fn can_still_use(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
        time: i64,
    ) -> bool {
        self.sink.can_still_use(cx, memories, time)
    }

    /// `tick` (the sink's).
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        self.sink.tick(cx, memories, time);
    }

    /// `stop`: the sink's, then standing and (with an attack target) `BREEZE_SHOOT` 60.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        self.sink.stop(cx, memories, time);
        set_pose(cx.mob, BreezePose::Standing);
        if memories.has(MemoryId::AttackTarget) {
            memories.set_with_expiry(MemoryId::BreezeShoot, MemoryValue::Bool(true), 60);
        }
    }
}

// =============================================================================================
// Shoot
// =============================================================================================

/// `Shoot`: charges, fires a breeze wind charge and recovers (see the module documentation).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Shoot;

const SHOOT_ENTRY: &[(MemoryId, MemoryStatus)] = &[
    (MemoryId::AttackTarget, MemoryStatus::ValuePresent),
    (MemoryId::BreezeShootCooldown, MemoryStatus::ValueAbsent),
    (MemoryId::BreezeShootCharging, MemoryStatus::ValueAbsent),
    (MemoryId::BreezeShootRecovering, MemoryStatus::ValueAbsent),
    (MemoryId::BreezeShoot, MemoryStatus::ValuePresent),
    (MemoryId::WalkTarget, MemoryStatus::ValueAbsent),
    (MemoryId::BreezeJumpTarget, MemoryStatus::ValueAbsent),
];

impl Shoot {
    /// The node.
    pub const fn node() -> BehaviorNode {
        BehaviorNode::leaf(
            BehaviorKind::BreezeShoot(Self),
            SHOOT_DURATION,
            SHOOT_DURATION,
        )
    }

    /// The entry conditions.
    pub const fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        SHOOT_ENTRY
    }

    /// `checkExtraStartConditions`: the breeze stands and its attack target is within 16
    /// blocks (else `BREEZE_SHOOT` is forgotten).
    pub fn check_extra_start_conditions(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
    ) -> bool {
        if cx.mob.mob().breeze_pose() != BreezePose::Standing {
            return false;
        }
        let Some(target) = memories.entity(MemoryId::AttackTarget) else {
            return false;
        };
        let within = cx
            .mob
            .living(target)
            .is_some_and(|facts| distance_sqr(cx.mob.base().pos, facts.pos) < ATTACK_RANGE_SQR);
        if !within {
            memories.erase(MemoryId::BreezeShoot);
        }
        within
    }

    /// `canStillUse`: an attack target and `BREEZE_SHOOT`.
    pub fn can_still_use(&mut self, _: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) -> bool {
        memories.has(MemoryId::AttackTarget) && memories.has(MemoryId::BreezeShoot)
    }

    /// `start`: the shooting pose, the 15-tick charge and the inhale sound.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        if memories.has(MemoryId::AttackTarget) {
            set_pose(cx.mob, BreezePose::Shooting);
        }
        memories.set_with_expiry(
            MemoryId::BreezeShootCharging,
            MemoryValue::Bool(true),
            i64::from(SHOOT_INITIAL_DELAY_TICKS),
        );
        if let Some(sound) = sound_id("minecraft:entity.breeze.inhale") {
            cx.mob.sound(sound, 1.0, 1.0);
        }
    }

    /// `stop`: standing, `BREEZE_SHOOT_COOLDOWN` 10 and `BREEZE_SHOOT` forgotten.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        if cx.mob.mob().breeze_pose() == BreezePose::Shooting {
            set_pose(cx.mob, BreezePose::Standing);
        }
        memories.set_with_expiry(
            MemoryId::BreezeShootCooldown,
            MemoryValue::Bool(true),
            i64::from(SHOOT_COOLDOWN_TICKS),
        );
        memories.erase(MemoryId::BreezeShoot);
    }

    /// `tick`: look at the target; once the charge is over (and not recovering), start the
    /// 4-tick recovery and shoot.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        let Some(target) = memories.entity(MemoryId::AttackTarget) else {
            return;
        };
        if let Some(facts) = cx.mob.living(target) {
            cx.look.set_look_at(
                facts.pos.x,
                facts.pos.y,
                facts.pos.z,
                HEAD_ROT_SPEED,
                MAX_HEAD_X_ROT,
            );
        }
        if memories.has(MemoryId::BreezeShootCharging)
            || memories.has(MemoryId::BreezeShootRecovering)
        {
            return;
        }
        memories.set_with_expiry(
            MemoryId::BreezeShootRecovering,
            MemoryValue::Bool(true),
            i64::from(SHOOT_RECOVER_DELAY_TICKS),
        );
        shoot_wind_charge(cx, target);
    }
}

/// `5 - difficulty id * 4`: the breeze shot's inaccuracy (1 on easy, −3 on normal, −7 on
/// hard; a negative spread mirrors the triangle distribution, as vanilla).
#[allow(clippy::cast_precision_loss, reason = "a small int as vanilla's float")]
pub fn uncertainty(difficulty: i32) -> f32 {
    (UNCERTAINTY_BASE - difficulty * UNCERTAINTY_MULTIPLIER) as f32
}

/// `spawnProjectileUsingShoot(new BreezeWindCharge(breeze, level), level, EMPTY, xd, yd, zd,
/// 0.7F, 5 - difficulty id * 4)`: a breeze wind charge at the breeze's firing height, shot
/// with the entity random.
fn shoot_wind_charge(cx: &mut AiCx<'_, '_>, target: EntityRef) {
    let Some(facts) = cx.mob.living(target) else {
        return;
    };
    let height = facts.bounding_box[4] - facts.bounding_box[1];
    let target_y = facts.pos.y
        + height
            * if cx.mob.base().vehicle.is_some() {
                0.8
            } else {
                0.3
            };
    let pos = cx.mob.base().pos;
    let firing = firing_y(cx.mob);
    let direction = Vec3::new(facts.pos.x - pos.x, target_y - firing, facts.pos.z - pos.z);
    let difficulty = cx.mob.environment().difficulty;
    let uncertainty = uncertainty(difficulty);
    let start = Vec3::new(pos.x, firing, pos.z);
    let owner = cx.mob.base().uuid;
    let Some(mut entity) = crate::interaction::shoot::fresh_projectile(
        cx.mob.world,
        "minecraft:breeze_wind_charge",
        start,
        owner,
    ) else {
        return;
    };
    crate::entity::projectile::shoot::shoot(
        &mut entity.base,
        cx.mob.e(),
        direction,
        PROJECTILE_MOVEMENT_SCALE,
        uncertainty,
    );
    crate::entity::add_fresh_entity(cx.mob.world, entity);
    if let Some(sound) = sound_id("minecraft:entity.breeze.shoot") {
        cx.mob.sound(sound, 1.5, 1.0);
    }
}

// =============================================================================================
// ShootWhenStuck
// =============================================================================================

/// `ShootWhenStuck`: riding, in water or levitating, remembers `BREEZE_SHOOT` for 60 ticks.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ShootWhenStuck;

const SHOOT_WHEN_STUCK: &[Access] = &[
    Access::Present(MemoryId::AttackTarget),
    Access::Absent(MemoryId::BreezeJumpInhaling),
    Access::Absent(MemoryId::BreezeJumpTarget),
    Access::Absent(MemoryId::WalkTarget),
    Access::Absent(MemoryId::BreezeShoot),
];

impl ShootWhenStuck {
    /// The node.
    pub const fn node() -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::BreezeShootWhenStuck(Self))
    }

    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] = &[
        MemoryId::AttackTarget,
        MemoryId::BreezeJumpInhaling,
        MemoryId::BreezeJumpTarget,
        MemoryId::WalkTarget,
        MemoryId::BreezeShoot,
    ];

    /// `checkExtraStartConditions` (the trigger of the one-shot).
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) -> bool {
        if !memories.accessors(SHOOT_WHEN_STUCK) {
            return false;
        }
        let levitating = plank_data::effects::mob_effect_id("minecraft:levitation")
            .is_some_and(|effect| cx.mob.mob().living.effects.get(u32::from(effect)).is_some());
        let stuck = cx.mob.base().vehicle.is_some() || cx.mob.base().physics.in_water || levitating;
        if stuck {
            memories.set_with_expiry(MemoryId::BreezeShoot, MemoryValue::Bool(true), 60);
        }
        stuck
    }
}

// =============================================================================================
// Slide
// =============================================================================================

/// `Slide`: sets a walk target around the attack target (see the module documentation).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Slide;

const SLIDE_ENTRY: &[(MemoryId, MemoryStatus)] = &[
    (MemoryId::AttackTarget, MemoryStatus::ValuePresent),
    (MemoryId::WalkTarget, MemoryStatus::ValueAbsent),
    (MemoryId::BreezeJumpCooldown, MemoryStatus::ValueAbsent),
    (MemoryId::BreezeShoot, MemoryStatus::ValueAbsent),
];

impl Slide {
    /// The node.
    pub const fn node() -> BehaviorNode {
        BehaviorNode::leaf(BehaviorKind::BreezeSlide(Self), 60, 60)
    }

    /// The entry conditions.
    pub const fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        SLIDE_ENTRY
    }

    /// `checkExtraStartConditions`: on the ground, not in water, standing.
    pub fn check_extra_start_conditions(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        _: &mut Memories,
    ) -> bool {
        cx.mob.base().on_ground
            && !cx.mob.base().physics.in_water
            && cx.mob.mob().breeze_pose() == BreezePose::Standing
    }

    /// `canStillUse`: false (it acts on start only).
    pub fn can_still_use(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) -> bool {
        false
    }

    /// `start`: the walk target.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        let Some(marked_target) = memories.entity(MemoryId::AttackTarget) else {
            return;
        };
        let Some(foe_facts) = cx.mob.living(marked_target) else {
            return;
        };
        let foe_position = foe_facts.pos;
        // A retreat point is only considered from inside the inner ring, and is
        // accepted only with a clear line of sight from a spot farther from the
        // foe than the breeze itself. The searches and tests run in this order.
        let mut retreat_point = || -> Option<Vec3> {
            if !within_inner_circle_range(cx.mob, foe_position) {
                return None;
            }
            let candidate = random_pos::default_pos_away(cx.mob, &*cx.nav, 5, 5, foe_position)?;
            if has_line_of_sight(cx.mob, candidate)
                && distance_sqr(foe_position, candidate)
                    > distance_sqr(foe_position, cx.mob.base().pos)
            {
                Some(candidate)
            } else {
                None
            }
        };
        let accepted_retreat = retreat_point();
        let foe_head_yaw = target_head_yaw(cx, marked_target);
        // Draw order matters: the boolean draw happens only when no retreat
        // point was accepted, and it picks behind the foe or the middle circle.
        let slide_destination = accepted_retreat.unwrap_or_else(|| {
            if cx.mob.e().next_boolean() {
                random_point_behind_target(&foe_facts, foe_head_yaw, cx.mob.e())
            } else {
                random_point_in_middle_circle(cx, foe_position)
            }
        });
        let destination_block = containing(slide_destination);
        memories.set(
            MemoryId::WalkTarget,
            MemoryValue::WalkTarget(WalkTarget {
                target: PositionTracker::Block(destination_block),
                speed: SPEED_MULTIPLIER_WHEN_SLIDING,
                close_enough: 1,
            }),
        );
    }

    /// `tick`: nothing.
    pub fn tick(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {}

    /// `stop`: nothing.
    pub fn stop(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {}
}

/// The target's `yHeadRot`: a stored mob's head yaw, 0 for a player (see the known
/// differences).
fn target_head_yaw(cx: &AiCx<'_, '_>, target: EntityRef) -> f32 {
    match target {
        EntityRef::Stored(id) => match cx.mob.world.context_ref().entities.get(id).map(|e| &e.kind)
        {
            Some(crate::entity::EntityKind::Mob(mob)) => mob.mob.body.head_yaw,
            _ => 0.0,
        },
        EntityRef::Player(_) => 0.0,
    }
}

/// `Slide.randomPointInMiddleCircle`.
fn random_point_in_middle_circle(cx: &mut AiCx<'_, '_>, foe_position: Vec3) -> Vec3 {
    let breeze_position = cx.mob.base().pos;
    let direction = Vec3::new(
        foe_position.x - breeze_position.x,
        foe_position.y - breeze_position.y,
        foe_position.z - breeze_position.z,
    );
    // The unit direction is worked out first; it draws nothing. Draw order
    // matters after it: this single double draw feeds the radius interpolation.
    let (unit_x, unit_y, unit_z) = normalize(direction);
    let radius_step = lerp(
        cx.mob.e().next_double(),
        f64::from(JUMP_CIRCLE_MIDDLE_RADIUS),
        f64::from(JUMP_CIRCLE_INNER_RADIUS),
    );
    let length =
        (direction.x * direction.x + direction.y * direction.y + direction.z * direction.z).sqrt();
    let distance = length - radius_step;
    Vec3::new(
        breeze_position.x + unit_x * distance,
        breeze_position.y + unit_y * distance,
        breeze_position.z + unit_z * distance,
    )
}

// =============================================================================================
// LongJump
// =============================================================================================

/// `LongJump`: inhales, then jumps towards a surface behind the attack target (see the module
/// documentation).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LongJump;

const LONG_JUMP_ENTRY: &[(MemoryId, MemoryStatus)] = &[
    (MemoryId::AttackTarget, MemoryStatus::ValuePresent),
    (MemoryId::BreezeJumpCooldown, MemoryStatus::ValueAbsent),
    (MemoryId::BreezeJumpInhaling, MemoryStatus::Registered),
    (MemoryId::BreezeJumpTarget, MemoryStatus::Registered),
    (MemoryId::BreezeShoot, MemoryStatus::ValueAbsent),
    (MemoryId::WalkTarget, MemoryStatus::ValueAbsent),
    (MemoryId::BreezeLeavingWater, MemoryStatus::Registered),
];

impl LongJump {
    /// The node.
    pub const fn node() -> BehaviorNode {
        BehaviorNode::leaf(
            BehaviorKind::BreezeLongJump(Self),
            LONG_JUMP_DURATION,
            LONG_JUMP_DURATION,
        )
    }

    /// The entry conditions.
    pub const fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        LONG_JUMP_ENTRY
    }

    /// `canRun` (the extra start condition): on the ground or in water, not deep in a
    /// floatable fluid or in lava; with a jump target, or a valid attack target to pick one
    /// behind.
    pub fn check_extra_start_conditions(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
    ) -> bool {
        if !cx.mob.base().on_ground && !cx.mob.base().physics.in_water {
            return false;
        }
        if crate::entity::ai::brain::behaviors::swim::should_swim(cx) {
            return false;
        }
        if memories.check(MemoryId::BreezeJumpTarget, MemoryStatus::ValuePresent) {
            return true;
        }
        let Some(target) = memories.entity(MemoryId::AttackTarget) else {
            return false;
        };
        let Some(facts) = cx.mob.living(target) else {
            return false;
        };
        let follow = cx.mob.attribute("minecraft:follow_range");
        let me = cx.mob.base().pos;
        if distance_sqr(me, facts.pos) >= follow * follow {
            memories.erase(MemoryId::AttackTarget);
            return false;
        }
        if distance_between(me, facts.pos) - 4.0 <= 0.0 {
            return false;
        }
        if !can_jump_from_current_position(cx) {
            return false;
        }
        let head_yaw = target_head_yaw(cx, target);
        let point = random_point_behind_target(&facts, head_yaw, cx.mob.e());
        let Some(target_pos) = snap_to_surface(cx.mob, point) else {
            return false;
        };
        let below = BlockPos::new(target_pos.x, target_pos.y - 1, target_pos.z);
        if is_block_dangerous(cx.mob, below) {
            return false;
        }
        let center = bottom_center(target_pos);
        let above = bottom_center(BlockPos::new(
            target_pos.x,
            target_pos.y + REQUIRED_AIR_BLOCKS_ABOVE,
            target_pos.z,
        ));
        if !has_line_of_sight(cx.mob, center) && !has_line_of_sight(cx.mob, above) {
            return false;
        }
        memories.set(MemoryId::BreezeJumpTarget, MemoryValue::Pos(target_pos));
        true
    }

    /// `canStillUse`: not standing and no jump cooldown.
    pub fn can_still_use(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
        _: i64,
    ) -> bool {
        cx.mob.mob().breeze_pose() != BreezePose::Standing
            && !memories.has(MemoryId::BreezeJumpCooldown)
    }

    /// `start`: inhale 10 ticks (once), the inhaling pose, the charge sound, looking at the
    /// jump target.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        if memories.check(MemoryId::BreezeJumpInhaling, MemoryStatus::ValueAbsent) {
            memories.set_with_expiry(
                MemoryId::BreezeJumpInhaling,
                MemoryValue::Bool(true),
                i64::from(INHALING_DURATION_TICKS),
            );
        }
        set_pose(cx.mob, BreezePose::Inhaling);
        if let Some(sound) = sound_id("minecraft:entity.breeze.charge") {
            cx.mob.sound(sound, 1.0, 1.0);
        }
        if let Some(target) = memories.pos(MemoryId::BreezeJumpTarget) {
            let center = bottom_center(target);
            cx.look
                .set_look_at(center.x, center.y, center.z, HEAD_ROT_SPEED, MAX_HEAD_X_ROT);
        }
    }

    /// `tick`: the water flag, the jump when inhaling finished, the landing.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        let in_water = cx.mob.base().physics.in_water;
        if !in_water && memories.check(MemoryId::BreezeLeavingWater, MemoryStatus::ValuePresent) {
            memories.erase(MemoryId::BreezeLeavingWater);
        }
        if is_finished_inhaling(cx, memories) {
            let velocity = memories
                .pos(MemoryId::BreezeJumpTarget)
                .and_then(|target| calculate_optimal_jump_vector(cx, bottom_center(target)));
            let Some(velocity) = velocity else {
                set_pose(cx.mob, BreezePose::Standing);
                return;
            };
            if in_water {
                memories.set(MemoryId::BreezeLeavingWater, MemoryValue::Bool(true));
            }
            if let Some(sound) = sound_id("minecraft:entity.breeze.jump") {
                cx.mob.sound(sound, 1.0, 1.0);
            }
            set_pose(cx.mob, BreezePose::LongJumping);
            // `LongJump.tick`: `setDiscardFriction(true)` for the whole jump.
            cx.mob.mob_mut().living.discard_friction = true;
            let body_yaw = cx.mob.mob().mob.body.body_yaw;
            let base = cx.mob.base_mut();
            base.yaw = body_yaw;
            base.motion = velocity;
            base.needs_sync = true;
        } else if is_finished_jumping(cx, memories) {
            if let Some(sound) = sound_id("minecraft:entity.breeze.land") {
                cx.mob.sound(sound, 1.0, 1.0);
            }
            set_pose(cx.mob, BreezePose::Standing);
            cx.mob.mob_mut().living.discard_friction = false;
            let hurt = memories.has(MemoryId::HurtBy);
            memories.set_with_expiry(
                MemoryId::BreezeJumpCooldown,
                MemoryValue::Bool(true),
                if hurt {
                    JUMP_COOLDOWN_WHEN_HURT_TICKS
                } else {
                    JUMP_COOLDOWN_TICKS
                },
            );
            memories.set_with_expiry(MemoryId::BreezeShoot, MemoryValue::Bool(true), 100);
        }
    }

    /// `stop`: standing, the jump memories forgotten.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        if matches!(
            cx.mob.mob().breeze_pose(),
            BreezePose::LongJumping | BreezePose::Inhaling
        ) {
            set_pose(cx.mob, BreezePose::Standing);
        }
        memories.erase(MemoryId::BreezeJumpTarget);
        memories.erase(MemoryId::BreezeJumpInhaling);
        memories.erase(MemoryId::BreezeLeavingWater);
    }
}

/// `isFinishedInhaling`: the inhaling memory gone while inhaling.
fn is_finished_inhaling(cx: &AiCx<'_, '_>, memories: &Memories) -> bool {
    !memories.has(MemoryId::BreezeJumpInhaling)
        && cx.mob.mob().breeze_pose() == BreezePose::Inhaling
}

/// `isFinishedJumping`: long jumping and landed on the ground (or in water that it did not
/// leave).
fn is_finished_jumping(cx: &AiCx<'_, '_>, memories: &Memories) -> bool {
    let jumping = cx.mob.mob().breeze_pose() == BreezePose::LongJumping;
    let on_ground = cx.mob.base().on_ground;
    let in_water = cx.mob.base().physics.in_water
        && memories.check(MemoryId::BreezeLeavingWater, MemoryStatus::ValueAbsent);
    jumping && (on_ground || in_water)
}

/// `canJumpFromCurrentPosition`: not inside a honey block, and four air (or water) blocks
/// above.
fn can_jump_from_current_position(cx: &mut AiCx<'_, '_>) -> bool {
    let pos = cx.mob.base().block_pos();
    let honey = plank_data::blocks::block_of_state(cx.mob.world.state(pos))
        .is_some_and(|block| block.name == "minecraft:honey_block");
    if honey {
        return false;
    }
    for i in 1..=REQUIRED_AIR_BLOCKS_ABOVE {
        let offset = BlockPos::new(pos.x, pos.y + i, pos.z);
        let state = cx.mob.world.state(offset);
        let air = crate::blocks::families::state::is_air(state);
        let water = crate::fluids::state::fluid_state(state).is_water();
        if !air && !water {
            return false;
        }
    }
    true
}

/// `snapToSurface`: the first surface within 10 blocks below the point, else above it.
fn snap_to_surface(mob: &crate::entity::mob::MobCtx<'_>, target: Vec3) -> Option<BlockPos> {
    let above = |pos: BlockPos| BlockPos::new(pos.x, pos.y + 1, pos.z);
    let down = Vec3::new(target.x, target.y - 10.0, target.z);
    if let Some(hit) = clip_collider(mob.world.as_dyn(), target, down, false) {
        return Some(above(containing(hit.location)));
    }
    let up = Vec3::new(target.x, target.y + 10.0, target.z);
    clip_collider(mob.world.as_dyn(), target, up, false).map(|hit| above(containing(hit.location)))
}

/// `BreezeUtil.randomPointBehindTarget`: a point 4..8 blocks from the target, in a direction
/// around its head yaw + 180 (a gaussian spread of 90 degrees).
pub fn random_point_behind_target(
    target: &LivingFacts,
    head_yaw: f32,
    random: &mut JavaRandom,
) -> Vec3 {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "vanilla's (float) gaussian"
    )]
    let spread = (random.next_gaussian() * 90.0 / 2.0) as f32;
    let view_angle = head_yaw + 180.0 + spread;
    let r = lerp(
        f64::from(random.next_float()),
        f64::from(JUMP_CIRCLE_INNER_RADIUS),
        f64::from(JUMP_CIRCLE_MIDDLE_RADIUS),
    );
    let direction = direction_from_rotation(0.0, view_angle);
    Vec3::new(
        target.pos.x + direction.x * r,
        target.pos.y + direction.y * r,
        target.pos.z + direction.z * r,
    )
}

/// `Vec3.directionFromRotation(pitch, yaw)` (degrees).
pub fn direction_from_rotation(pitch: f32, yaw: f32) -> Vec3 {
    // Vanilla's float radians, widened for the table reads.
    let pitch = f64::from(pitch * std::f32::consts::PI / 180.0);
    let yaw = f64::from(-yaw * std::f32::consts::PI / 180.0);
    let (sin_yaw, cos_yaw) = (
        crate::interaction::place_context::mth_sin(yaw),
        crate::interaction::place_context::mth_cos(yaw),
    );
    let (sin_pitch, cos_pitch) = (
        crate::interaction::place_context::mth_sin(pitch),
        crate::interaction::place_context::mth_cos(pitch),
    );
    Vec3::new(
        f64::from(sin_yaw * cos_pitch),
        -f64::from(sin_pitch),
        f64::from(cos_yaw * cos_pitch),
    )
}

/// `Mth.lerp(t, a, b)` in doubles.
fn lerp(t: f64, a: f64, b: f64) -> f64 {
    a + t * (b - a)
}

/// `Vec3.normalize` (a zero vector stays zero).
fn normalize(v: Vec3) -> (f64, f64, f64) {
    let length = (v.x * v.x + v.y * v.y + v.z * v.z).sqrt();
    if length < 1.0e-4 {
        (0.0, 0.0, 0.0)
    } else {
        (v.x / length, v.y / length, v.z / length)
    }
}

/// The distance between two points.
fn distance_between(a: Vec3, b: Vec3) -> f64 {
    distance_sqr(a, b).sqrt()
}

/// `Util.shuffledCopy(list, random)`: the list shuffled in place (Fisher-Yates from the end).
fn shuffled_angles(random: &mut JavaRandom) -> Vec<i32> {
    let mut angles = ALLOWED_ANGLES.to_vec();
    for i in (1..angles.len()).rev() {
        #[allow(
            clippy::cast_possible_wrap,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a small index"
        )]
        let j = random.next_int(i as i32 + 1) as usize;
        angles.swap(i, j);
    }
    angles
}

/// `calculateOptimalJumpVector`: the first allowed angle (in shuffled order) with a jump
/// vector, with the jump boost added along the vector's normal.
fn calculate_optimal_jump_vector(cx: &mut AiCx<'_, '_>, target: Vec3) -> Option<Vec3> {
    let follow = cx.mob.attribute("minecraft:follow_range");
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's float attribute")]
    let max_jump_velocity = MAX_JUMP_VELOCITY_MULTIPLIER * (follow as f32);
    let angles = shuffled_angles(cx.mob.e());
    for angle in angles {
        if let Some(vector) = calculate_jump_vector_for_angle(cx, target, max_jump_velocity, angle)
        {
            let boost = jump_boost_power(cx);
            if boost > 0.0 {
                let (_, ny, _) = normalize(vector);
                return Some(Vec3::new(
                    vector.x,
                    vector.y + ny * f64::from(boost),
                    vector.z,
                ));
            }
            return Some(vector);
        }
    }
    None
}

/// `getJumpBoostPower`: 0.1 × (amplifier + 1), 0 without the effect.
fn jump_boost_power(cx: &AiCx<'_, '_>) -> f32 {
    let Some(effect) = plank_data::effects::mob_effect_id("minecraft:jump_boost") else {
        return 0.0;
    };
    cx.mob
        .mob()
        .living
        .effects
        .amplifier(u32::from(effect))
        .map_or(0.0, |amplifier| {
            #[allow(clippy::cast_precision_loss, reason = "a small amplifier")]
            {
                0.1 * (amplifier as f32 + 1.0)
            }
        })
}

/// `LongJumpUtil.calculateJumpVectorForAngle(body, targetPos, maxJumpVelocity, angle, false)`.
fn calculate_jump_vector_for_angle(
    cx: &mut AiCx<'_, '_>,
    target: Vec3,
    max_jump_velocity: f32,
    angle: i32,
) -> Option<Vec3> {
    let mob_pos = cx.mob.base().pos;
    let dx = target.x - mob_pos.x;
    let dz = target.z - mob_pos.z;
    let horizontal = (dx * dx + dz * dz).sqrt();
    let plane = if horizontal < 1.0e-4 {
        (0.0, 0.0)
    } else {
        (dx / horizontal * 0.5, dz / horizontal * 0.5)
    };
    let target_pos = Vec3::new(target.x - plane.0, target.y, target.z - plane.1);
    let direction = Vec3::new(
        target_pos.x - mob_pos.x,
        target_pos.y - mob_pos.y,
        target_pos.z - mob_pos.z,
    );
    #[allow(clippy::cast_precision_loss, reason = "a small int angle")]
    let angrad = (angle as f32) * std::f32::consts::PI / 180.0;
    let xz_ang = crate::util::mth::atan2(direction.z, direction.x);
    let r2 = direction.x * direction.x + direction.z * direction.z;
    let r = r2.sqrt();
    let y = direction.y;
    let g = cx.mob.attribute("minecraft:gravity");
    let sin2ang = f64::from(2.0_f32 * angrad).sin();
    let angrad64 = f64::from(angrad);
    let cosangsqr = angrad64.cos().powi(2);
    let sinangrad = angrad64.sin();
    let cosangrad = angrad64.cos();
    let sinxz_ang = xz_ang.sin();
    let cosxz_ang = xz_ang.cos();
    let v0sqr = r2 * g / (r * sin2ang - 2.0 * y * cosangsqr);
    if v0sqr < 0.0 {
        return None;
    }
    let v0 = v0sqr.sqrt();
    if v0 > f64::from(max_jump_velocity) {
        return None;
    }
    let v0r = v0 * cosangrad;
    let v0y = v0 * sinangrad;
    Some(Vec3::new(
        v0r * cosxz_ang * 0.95,
        v0y * 0.95,
        v0r * sinxz_ang * 0.95,
    ))
}

/// `EntityType.isBlockDangerous(state)` of a breeze: a burning block, wither rose, sweet berry
/// bush, cactus or powder snow (the path type stands in for the block tests).
fn is_block_dangerous(mob: &mut crate::entity::mob::MobCtx<'_>, pos: BlockPos) -> bool {
    use crate::entity::ai::path::types::PathType;

    let mob_pos = mob.base().block_pos();
    let state = mob.world.state(pos);
    let path_type = crate::entity::ai::random_pos::static_path_type(mob.world, mob_pos, pos);
    if matches!(
        path_type,
        PathType::Fire | PathType::Lava | PathType::Damaging | PathType::PowderSnow
    ) {
        return true;
    }
    let name = crate::blocks::families::state::name(state);
    name == "minecraft:wither_rose" || name == "minecraft:sweet_berry_bush"
}

#[cfg(test)]
mod slide_middle_circle_tests {
    use super::*;
    use crate::entity::ai::test_support::Harness;

    /// With the enemy outside the inner ring and the fallback draw choosing the
    /// middle circle, the walk target is the containing block of the point reached
    /// by scaling the normalised direction to the enemy by the drawn distance:
    /// seed 4100 makes the boolean draw false, then the single double draw feeds
    /// the interpolation between the outer and inner radii.
    #[test]
    fn slide_middle_circle_walk_target_block() {
        let mut h = Harness::new("minecraft:breeze", Vec3::new(0.5, 64.0, 0.5));
        let stone = crate::entity::nbt::parse_state("minecraft:stone").unwrap();
        for x in -24..24 {
            for z in -24..24 {
                h.world.put(BlockPos::new(x, 63, z), stone);
            }
        }
        let target = h
            .world
            .add_mob("minecraft:zombie", Vec3::new(10.5, 64.0, 0.5));
        h.world.seed_randoms(4100, 22, 23);
        let mut memories = Memories::default();
        memories.register(MemoryId::AttackTarget);
        memories.register(MemoryId::WalkTarget);
        memories.set(
            MemoryId::AttackTarget,
            MemoryValue::Entity(EntityRef::Stored(target)),
        );
        let mut slide = Slide;
        h.run(|cx| slide.start(cx, &mut memories, 0));
        let Some(MemoryValue::WalkTarget(WalkTarget {
            target: PositionTracker::Block(block),
            speed,
            close_enough,
        })) = memories.get(MemoryId::WalkTarget)
        else {
            panic!("no walk target");
        };
        assert_eq!(*block, BlockPos::new(6, 64, 0));
        assert_eq!(*speed, SPEED_MULTIPLIER_WHEN_SLIDING);
        assert_eq!(*close_enough, 1);
    }
}
