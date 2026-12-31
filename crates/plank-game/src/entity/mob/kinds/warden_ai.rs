//! `WardenAi` (M11c2 WD): the warden's brain and its behaviors.
//!
//! **The brain** ([`brain_spec`]). Sensors, in order: nearest players, the warden entity
//! sensor. Activities:
//! * CORE (0): swim (0.8), [`SetLookTarget`] (roar target or disturbance), look at the target
//!   (45..90), move to the target.
//! * EMERGE (5): [`Emerging`] (134 ticks), while `is_emerging`.
//! * DIG (0, 1): [`ForceUnmount`], [`Digging`] (100 ticks), while no roar target and no dig
//!   cooldown.
//! * IDLE (10): [`SetRoarTarget`], [`TryToSniff`], a run-one of do nothing (30..60) and random
//!   stroll (0.5).
//! * INVESTIGATE (5): [`SetRoarTarget`], go to the disturbance location (0.7).
//! * SNIFF (5): [`SetRoarTarget`], [`Sniffing`] (84 ticks), while `is_sniffing`.
//! * ROAR (10): [`Roar`] (84 ticks), while a roar target.
//! * FIGHT (10): the dig cooldown setter, stop attacking an invalid target, look at the
//!   attack target, walk to it (1.2), [`SonicBoom`], melee (18), while an attack target.
//!
//! The activity after each brain tick is the first valid of EMERGE, DIG, ROAR, FIGHT,
//! INVESTIGATE, SNIFF, IDLE ([`update_activity`]).
//!
//! Known differences: the chest attachment is the warden's position plus 1.6 (vanilla's
//! `WARDEN_CHEST`), the sonic boom's particles are not sent, and the plugin events
//! (`WardenAngerChangeEvent`) are not exposed.

use plank_types::Vec3;

use super::warden::{self, WardenPose, set_pose};
use crate::entity::EntityRef;
use crate::entity::ai::brain::behavior::{BehaviorKind, BehaviorNode, GateBehavior, OneShotKind};
use crate::entity::ai::brain::behaviors::combat::{
    MeleeAttack, SetWalkTargetFromAttackTargetIfTargetOutOfReach, StopAttackingIfTargetInvalid,
    StopCondition, TargetErased,
};
use crate::entity::ai::brain::behaviors::distance_sqr;
use crate::entity::ai::brain::behaviors::walk::MoveToTargetSink;
use crate::entity::ai::brain::memory::{
    Access, Memories, MemoryId, MemoryStatus, MemoryValue, PositionTracker,
};
use crate::entity::ai::brain::sensor::SensorKind;
use crate::entity::ai::brain::{Brain, BrainSpec, activity::Activity, activity::ActivitySpec};
use crate::entity::ai::control::{DEFAULT_HEAD_ROT_SPEED, DEFAULT_MAX_HEAD_X_ROT};
use crate::entity::ai::{AiCx, LivingFacts};
use crate::entity::mob::MobCtx;
use crate::entity::mob::kinds::piglin_ai::GoToTargetLocation;
use crate::loot::random::RandomSource;
use crate::world::events::{Particle, WorldEvent};

/// `WardenAi.SPEED_MULTIPLIER_WHEN_IDLING`.
pub const SPEED_MULTIPLIER_WHEN_IDLING: f32 = 0.5;
/// `WardenAi.SPEED_MULTIPLIER_WHEN_INVESTIGATING`.
pub const SPEED_MULTIPLIER_WHEN_INVESTIGATING: f32 = 0.7;
/// `WardenAi.SPEED_MULTIPLIER_WHEN_FIGHTING`.
pub const SPEED_MULTIPLIER_WHEN_FIGHTING: f32 = 1.2;
/// `WardenAi.MELEE_ATTACK_COOLDOWN`.
pub const MELEE_ATTACK_COOLDOWN: i32 = 18;
/// `WardenAi.DIGGING_DURATION` (`Mth.ceil(100.0F)`).
pub const DIGGING_DURATION: i32 = 100;
/// `WardenAi.EMERGE_DURATION` (`Mth.ceil(133.59999F)`).
pub const EMERGE_DURATION: i32 = 134;
/// `WardenAi.ROAR_DURATION` (`Mth.ceil(84.0F)`).
pub const ROAR_DURATION: i32 = 84;
/// `WardenAi.SNIFFING_DURATION` (`Mth.ceil(83.2F)`).
pub const SNIFFING_DURATION: i32 = 84;
/// `WardenAi.DIGGING_COOLDOWN`.
pub const DIGGING_COOLDOWN: i32 = 1200;
/// `WardenAi.DISTURBANCE_LOCATION_EXPIRY_TIME`.
pub const DISTURBANCE_LOCATION_EXPIRY: i64 = 100;

/// `Roar.TICKS_BEFORE_PLAYING_ROAR_SOUND`.
pub const TICKS_BEFORE_PLAYING_ROAR_SOUND: i64 = 25;
/// `Roar.ROAR_ANGER_INCREASE`.
pub const ROAR_ANGER_INCREASE: i32 = 20;

/// `Sniffing.ANGER_FROM_SNIFFING_MAX_DISTANCE_XZ`.
pub const ANGER_FROM_SNIFFING_MAX_DISTANCE_XZ: f64 = 6.0;
/// `Sniffing.ANGER_FROM_SNIFFING_MAX_DISTANCE_Y`.
pub const ANGER_FROM_SNIFFING_MAX_DISTANCE_Y: f64 = 20.0;

/// `TryToSniff.SNIFF_COOLDOWN` (`UniformInt.of(100, 200)`).
pub const SNIFF_COOLDOWN: (i32, i32) = (100, 200);

/// `SonicBoom.DISTANCE_XZ`.
pub const SONIC_BOOM_DISTANCE_XZ: f64 = 15.0;
/// `SonicBoom.DISTANCE_Y`.
pub const SONIC_BOOM_DISTANCE_Y: f64 = 20.0;
/// `SonicBoom.KNOCKBACK_VERTICAL`.
pub const SONIC_BOOM_KNOCKBACK_VERTICAL: f64 = 0.5;
/// `SonicBoom.KNOCKBACK_HORIZONTAL`.
pub const SONIC_BOOM_KNOCKBACK_HORIZONTAL: f64 = 2.5;
/// `SonicBoom.COOLDOWN`.
pub const SONIC_BOOM_COOLDOWN: i32 = 40;
/// `SonicBoom.TICKS_BEFORE_PLAYING_SOUND` (`Mth.ceil(34.0)`).
pub const SONIC_BOOM_TICKS_BEFORE_SOUND: i64 = 34;
/// `SonicBoom.DURATION` (`Mth.ceil(60.0F)`).
pub const SONIC_BOOM_DURATION: i32 = 60;
/// `SonicBoom`'s damage (`target.hurtServer(level, level.damageSources().sonicBoom(body),
/// 10.0F)`; the design's 34 is not what 26.3 or Paper does).
pub const SONIC_BOOM_DAMAGE: f32 = 10.0;
/// The warden's chest attachment height (`EntityTypes`: `WARDEN_CHEST` 0, 1.6, 0).
pub const WARDEN_CHEST_Y: f64 = 1.6;

/// A timed warden behavior.
#[derive(Debug, Clone, PartialEq)]
pub enum WardenBehavior {
    /// `WardenAi.Emerging`.
    Emerging(Emerging),
    /// `WardenAi.Digging`.
    Digging(Digging),
    /// `WardenAi.ForceUnmount`.
    ForceUnmount(ForceUnmount),
    /// `WardenAi.Roar`.
    Roar(Roar),
    /// `WardenAi.Sniffing`.
    Sniffing(Sniffing),
    /// `WardenAi.SonicBoom`.
    SonicBoom(SonicBoom),
}

impl WardenBehavior {
    /// The vanilla class name (trace lines and tests).
    pub fn java_name(&self) -> &'static str {
        match self {
            Self::Emerging(_) => "Emerging",
            Self::Digging(_) => "Digging",
            Self::ForceUnmount(_) => "ForceUnmount",
            Self::Roar(_) => "Roar",
            Self::Sniffing(_) => "Sniffing",
            Self::SonicBoom(_) => "SonicBoom",
        }
    }

    /// The behavior's memory requirements (`entryCondition`).
    pub fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        match self {
            Self::Emerging(b) => b.entry_condition(),
            Self::Digging(b) => b.entry_condition(),
            Self::ForceUnmount(b) => b.entry_condition(),
            Self::Roar(b) => b.entry_condition(),
            Self::Sniffing(b) => b.entry_condition(),
            Self::SonicBoom(b) => b.entry_condition(),
        }
    }

    /// `checkExtraStartConditions`.
    pub fn check_extra_start_conditions(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
    ) -> bool {
        match self {
            Self::Emerging(b) => b.check_extra_start_conditions(cx, memories),
            Self::Digging(b) => b.check_extra_start_conditions(cx, memories),
            Self::ForceUnmount(b) => b.check_extra_start_conditions(cx, memories),
            Self::Roar(b) => b.check_extra_start_conditions(cx, memories),
            Self::Sniffing(b) => b.check_extra_start_conditions(cx, memories),
            Self::SonicBoom(b) => b.check_extra_start_conditions(cx, memories),
        }
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        match self {
            Self::Emerging(b) => b.start(cx, memories, time),
            Self::Digging(b) => b.start(cx, memories, time),
            Self::ForceUnmount(b) => b.start(cx, memories, time),
            Self::Roar(b) => b.start(cx, memories, time),
            Self::Sniffing(b) => b.start(cx, memories, time),
            Self::SonicBoom(b) => b.start(cx, memories, time),
        }
    }

    /// `canStillUse`.
    pub fn can_still_use(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
        time: i64,
    ) -> bool {
        match self {
            Self::Emerging(b) => b.can_still_use(cx, memories, time),
            Self::Digging(b) => b.can_still_use(cx, memories, time),
            Self::ForceUnmount(b) => b.can_still_use(cx, memories, time),
            Self::Roar(b) => b.can_still_use(cx, memories, time),
            Self::Sniffing(b) => b.can_still_use(cx, memories, time),
            Self::SonicBoom(b) => b.can_still_use(cx, memories, time),
        }
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        match self {
            Self::Emerging(b) => b.tick(cx, memories, time),
            Self::Digging(b) => b.tick(cx, memories, time),
            Self::ForceUnmount(b) => b.tick(cx, memories, time),
            Self::Roar(b) => b.tick(cx, memories, time),
            Self::Sniffing(b) => b.tick(cx, memories, time),
            Self::SonicBoom(b) => b.tick(cx, memories, time),
        }
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        match self {
            Self::Emerging(b) => b.stop(cx, memories, time),
            Self::Digging(b) => b.stop(cx, memories, time),
            Self::ForceUnmount(b) => b.stop(cx, memories, time),
            Self::Roar(b) => b.stop(cx, memories, time),
            Self::Sniffing(b) => b.stop(cx, memories, time),
            Self::SonicBoom(b) => b.stop(cx, memories, time),
        }
    }
}

/// A warden one-shot.
#[derive(Debug, Clone, PartialEq)]
pub enum WardenOneShot {
    /// `SetWardenLookTarget` (the CORE) or the FIGHT's `SetEntityLookTarget` on the target.
    SetLookTarget(SetLookTarget),
    /// `SetRoarTarget`.
    SetRoarTarget(SetRoarTarget),
    /// `TryToSniff`.
    TryToSniff(TryToSniff),
    /// `WardenAi.DIG_COOLDOWN_SETTER`.
    DigCooldownSetter(DigCooldownSetter),
}

impl WardenOneShot {
    /// The vanilla class name (trace lines and tests).
    pub fn java_name(&self) -> &'static str {
        match self {
            Self::SetLookTarget(_) => "SetWardenLookTarget",
            Self::SetRoarTarget(_) => "SetRoarTarget",
            Self::TryToSniff(_) => "TryToSniff",
            Self::DigCooldownSetter(_) => "DigCooldownSetter",
        }
    }

    /// `trigger`: whether the one-shot ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) -> bool {
        match self {
            Self::SetLookTarget(b) => b.trigger(cx, memories, time),
            Self::SetRoarTarget(b) => b.trigger(cx, memories, time),
            Self::TryToSniff(b) => b.trigger(cx, memories, time),
            Self::DigCooldownSetter(b) => b.trigger(cx, memories, time),
        }
    }

    /// The memories the one-shot's accessors read.
    pub fn required_memories(&self, register: &mut dyn FnMut(MemoryId)) {
        match self {
            Self::SetLookTarget(b) => {
                for &memory in b.required() {
                    register(memory);
                }
            }
            Self::SetRoarTarget(_) => {
                for &memory in SetRoarTarget::REQUIRED {
                    register(memory);
                }
            }
            Self::TryToSniff(_) => {
                for &memory in TryToSniff::REQUIRED {
                    register(memory);
                }
            }
            Self::DigCooldownSetter(_) => {
                for &memory in DigCooldownSetter::REQUIRED {
                    register(memory);
                }
            }
        }
    }
}

// =============================================================================================
// The brain
// =============================================================================================

/// The brain spec of a warden (see the module documentation).
#[allow(clippy::too_many_lines, reason = "one activity after the other")]
pub fn brain_spec() -> BrainSpec {
    use crate::entity::ai::brain::behaviors::look::LookAtTargetSink;
    use crate::entity::ai::brain::behaviors::stroll::RandomStroll;
    use crate::entity::ai::brain::behaviors::swim::Swim;

    let core = ActivitySpec::from_priority(
        Activity::Core,
        0,
        vec![
            Swim::node(0.8),
            BehaviorNode::OneShot(OneShotKind::Warden(WardenOneShot::SetLookTarget(
                SetLookTarget { fight: false },
            ))),
            LookAtTargetSink::node(45, 90),
            MoveToTargetSink::node(150, 250),
        ],
    );
    let emerge =
        ActivitySpec::from_priority(Activity::Emerge, 5, vec![Emerging::node(EMERGE_DURATION)])
            .with_requirements(vec![(MemoryId::IsEmerging, MemoryStatus::ValuePresent)])
            .with_erase_on_stop(vec![MemoryId::IsEmerging]);
    let dig = ActivitySpec::new(
        Activity::Dig,
        vec![
            (0, ForceUnmount::node()),
            (1, Digging::node(DIGGING_DURATION)),
        ],
    )
    .with_requirements(vec![
        (MemoryId::RoarTarget, MemoryStatus::ValueAbsent),
        (MemoryId::DigCooldown, MemoryStatus::ValueAbsent),
    ]);
    let idle = ActivitySpec::from_priority(
        Activity::Idle,
        10,
        vec![
            SetRoarTarget::node(),
            TryToSniff::node(),
            BehaviorNode::Gate(GateBehavior::run_one(
                vec![(MemoryId::IsSniffing, MemoryStatus::ValueAbsent)],
                vec![
                    (RandomStroll::node(SPEED_MULTIPLIER_WHEN_IDLING), 2),
                    (BehaviorNode::do_nothing(30, 60), 1),
                ],
            )),
        ],
    );
    let investigate = ActivitySpec::from_priority(
        Activity::Investigate,
        5,
        vec![
            SetRoarTarget::node(),
            GoToTargetLocation::node(
                MemoryId::DisturbanceLocation,
                2,
                SPEED_MULTIPLIER_WHEN_INVESTIGATING,
            ),
        ],
    )
    .with_requirements(vec![(
        MemoryId::DisturbanceLocation,
        MemoryStatus::ValuePresent,
    )])
    .with_erase_on_stop(vec![MemoryId::DisturbanceLocation]);
    let sniff = ActivitySpec::from_priority(
        Activity::Sniff,
        5,
        vec![SetRoarTarget::node(), Sniffing::node(SNIFFING_DURATION)],
    )
    .with_requirements(vec![(MemoryId::IsSniffing, MemoryStatus::ValuePresent)])
    .with_erase_on_stop(vec![MemoryId::IsSniffing]);
    let roar = ActivitySpec::from_priority(Activity::Roar, 10, vec![Roar::node()])
        .with_requirements(vec![(MemoryId::RoarTarget, MemoryStatus::ValuePresent)])
        .with_erase_on_stop(vec![MemoryId::RoarTarget]);
    let fight = ActivitySpec::from_priority(
        Activity::Fight,
        10,
        vec![
            DigCooldownSetter::node(),
            stop_attacking_node(),
            BehaviorNode::OneShot(OneShotKind::Warden(WardenOneShot::SetLookTarget(
                SetLookTarget { fight: true },
            ))),
            SetWalkTargetFromAttackTargetIfTargetOutOfReach::node(SPEED_MULTIPLIER_WHEN_FIGHTING),
            SonicBoom::node(),
            MeleeAttack::node(MELEE_ATTACK_COOLDOWN),
        ],
    )
    .with_requirements(vec![(MemoryId::AttackTarget, MemoryStatus::ValuePresent)])
    .with_erase_on_stop(vec![MemoryId::AttackTarget]);
    BrainSpec {
        sensors: &[SensorKind::NearestPlayers, SensorKind::WardenEntity],
        activities: vec![core, emerge, dig, idle, roar, fight, investigate, sniff],
        core: Activity::Core,
        default: Activity::Idle,
    }
}

/// `WardenAi.updateActivity`.
pub fn update_activity(brain: &mut Brain) {
    brain.set_active_activity_to_first_valid(&[
        Activity::Emerge,
        Activity::Dig,
        Activity::Roar,
        Activity::Fight,
        Activity::Investigate,
        Activity::Sniff,
        Activity::Idle,
    ]);
}

/// The `StopAttackingIfTargetInvalid` of the fight activity.
fn stop_attacking_node() -> BehaviorNode {
    StopAttackingIfTargetInvalid::node_with(StopAttackingIfTargetInvalid {
        stop_when: Some(StopCondition(stop_attacking)),
        on_erased: Some(TargetErased(on_target_invalid)),
        can_grow_tired: false,
    })
}

/// `(level, target) -> !body.getAngerLevel().isAngry() || !body.canTargetEntity(target)`.
fn stop_attacking(cx: &mut AiCx<'_, '_>, _: &mut Memories, facts: &LivingFacts) -> bool {
    !warden::anger_level(cx.mob.world.as_dyn(), cx.mob.id).is_angry()
        || !warden::can_target(cx.mob, facts.entity)
}

/// `WardenAi.onTargetInvalid`: clear the anger when the target is no longer targetable, then
/// reset the dig cooldown.
fn on_target_invalid(cx: &mut AiCx<'_, '_>, _: &mut Memories, target: EntityRef) {
    if !warden::can_target(cx.mob, target)
        && let Some(data) = warden::data_mut(cx.mob.mob_mut())
    {
        data.anger.clear_anger(target);
    }
    warden::set_dig_cooldown(cx.mob);
}

// =============================================================================================
// Emerging
// =============================================================================================

/// `Emerging`: sets the emerging pose and plays the emerge sound; back to standing on stop.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Emerging;

const EMERGING: &[(MemoryId, MemoryStatus)] = &[
    (MemoryId::IsEmerging, MemoryStatus::ValuePresent),
    (MemoryId::WalkTarget, MemoryStatus::ValueAbsent),
    (MemoryId::LookTarget, MemoryStatus::Registered),
];

impl Emerging {
    /// The node: a leaf lasting `ticks`.
    pub const fn node(ticks: i32) -> BehaviorNode {
        BehaviorNode::leaf(
            BehaviorKind::Warden(WardenBehavior::Emerging(Self)),
            ticks,
            ticks,
        )
    }

    /// The entry conditions.
    pub const fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        EMERGING
    }

    /// `checkExtraStartConditions`: always.
    pub fn check_extra_start_conditions(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories) -> bool {
        true
    }

    /// `start`: the emerging pose and the emerge sound.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {
        set_pose(cx.mob, WardenPose::Emerging);
        if let Some(sound) = super::super::sounds::sound_id("minecraft:entity.warden.emerge") {
            cx.mob.sound(sound, 5.0, 1.0);
        }
    }

    /// `canStillUse`: always.
    pub fn can_still_use(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) -> bool {
        true
    }

    /// `tick`: nothing.
    pub fn tick(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {}

    /// `stop`: standing again.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {
        if cx.mob.mob().warden_pose() == WardenPose::Emerging {
            set_pose(cx.mob, WardenPose::Standing);
        }
    }
}

// =============================================================================================
// Digging
// =============================================================================================

/// `Digging`: on the ground it digs (pose and sound) and removes the warden when it stops;
/// not on the ground it plays the agitated sound and stops at once.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Digging;

const DIGGING: &[(MemoryId, MemoryStatus)] = &[
    (MemoryId::AttackTarget, MemoryStatus::ValueAbsent),
    (MemoryId::WalkTarget, MemoryStatus::ValueAbsent),
];

impl Digging {
    /// The node: a leaf lasting `ticks`.
    pub const fn node(ticks: i32) -> BehaviorNode {
        BehaviorNode::leaf(
            BehaviorKind::Warden(WardenBehavior::Digging(Self)),
            ticks,
            ticks,
        )
    }

    /// The entry conditions.
    pub const fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        DIGGING
    }

    /// `checkExtraStartConditions`: on the ground or in a liquid.
    pub fn check_extra_start_conditions(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        _: &mut Memories,
    ) -> bool {
        let base = cx.mob.base();
        base.on_ground || base.physics.in_water
    }

    /// `start`: digging on the ground, else the agitated sound and an immediate stop.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {
        if cx.mob.base().on_ground {
            set_pose(cx.mob, WardenPose::Digging);
            if let Some(sound) = super::super::sounds::sound_id("minecraft:entity.warden.dig") {
                cx.mob.sound(sound, 5.0, 1.0);
            }
        } else {
            if let Some(sound) = super::super::sounds::sound_id("minecraft:entity.warden.agitated")
            {
                cx.mob.sound(sound, 5.0, 1.0);
            }
            want_remove(cx.mob);
        }
    }

    /// `canStillUse`: the warden is not removed.
    pub fn can_still_use(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) -> bool {
        true
    }

    /// `tick`: nothing.
    pub fn tick(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {}

    /// `stop`: removes the warden (deferred to the end of its tick, see
    /// [`WardenData`](super::warden::WardenData)).
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {
        want_remove(cx.mob);
    }
}

/// Marks the warden for removal at the end of its tick.
fn want_remove(cx: &mut crate::entity::mob::MobCtx<'_>) {
    if let Some(data) = warden::data_mut(cx.mob_mut()) {
        data.wants_remove = true;
    }
}

// =============================================================================================
// ForceUnmount
// =============================================================================================

/// `ForceUnmount`: a passenger unmounts; the default 60-tick duration.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ForceUnmount;

impl ForceUnmount {
    /// The node: the default 60-tick leaf.
    pub fn node() -> BehaviorNode {
        BehaviorNode::leaf(
            BehaviorKind::Warden(WardenBehavior::ForceUnmount(Self)),
            crate::entity::ai::brain::behavior::DEFAULT_DURATION,
            crate::entity::ai::brain::behavior::DEFAULT_DURATION,
        )
    }

    /// The entry conditions: none.
    pub fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        &[]
    }

    /// `checkExtraStartConditions`: a passenger.
    pub fn check_extra_start_conditions(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        _: &mut Memories,
    ) -> bool {
        cx.mob.base().vehicle.is_some()
    }

    /// `start`: unmount.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {
        crate::entity::mount::dismount(&mut *cx.mob.world, cx.mob.id);
    }

    /// `canStillUse`: false (it acts on start only).
    pub fn can_still_use(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) -> bool {
        false
    }

    /// `tick`: nothing.
    pub fn tick(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {}

    /// `stop`: nothing.
    pub fn stop(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {}
}

// =============================================================================================
// Roar
// =============================================================================================

/// `Roar`: looks at the roar target, roars (81 ticks of pose), raises its anger by 20 and, at
/// the end, makes it the attack target.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Roar;

const ROAR: &[(MemoryId, MemoryStatus)] = &[
    (MemoryId::RoarTarget, MemoryStatus::ValuePresent),
    (MemoryId::AttackTarget, MemoryStatus::ValueAbsent),
    (MemoryId::RoarSoundCooldown, MemoryStatus::Registered),
    (MemoryId::RoarSoundDelay, MemoryStatus::Registered),
];

impl Roar {
    /// The node: a leaf lasting `ROAR_DURATION`.
    pub const fn node() -> BehaviorNode {
        BehaviorNode::leaf(
            BehaviorKind::Warden(WardenBehavior::Roar(Self)),
            ROAR_DURATION,
            ROAR_DURATION,
        )
    }

    /// The entry conditions.
    pub const fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        ROAR
    }

    /// `checkExtraStartConditions`: always.
    pub fn check_extra_start_conditions(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories) -> bool {
        true
    }

    /// `start`: the roar sound delay, the look at the target, the roaring pose, the anger.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        memories.set_with_expiry(
            MemoryId::RoarSoundDelay,
            MemoryValue::Bool(true),
            TICKS_BEFORE_PLAYING_ROAR_SOUND,
        );
        memories.erase(MemoryId::WalkTarget);
        let Some(target) = memories.entity(MemoryId::RoarTarget) else {
            return;
        };
        cx.look.set_look_at_entity(
            cx.mob,
            target,
            DEFAULT_HEAD_ROT_SPEED,
            DEFAULT_MAX_HEAD_X_ROT,
        );
        set_pose(cx.mob, WardenPose::Roaring);
        warden::increase_anger_at_in(
            cx.mob,
            Some(memories),
            Some(target),
            ROAR_ANGER_INCREASE,
            false,
        );
    }

    /// `canStillUse`: always.
    pub fn can_still_use(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) -> bool {
        true
    }

    /// `tick`: once the delay is over (and no sound cooldown), plays the roar.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        if !memories.has(MemoryId::RoarSoundDelay) && !memories.has(MemoryId::RoarSoundCooldown) {
            memories.set_with_expiry(
                MemoryId::RoarSoundCooldown,
                MemoryValue::Bool(true),
                i64::from(ROAR_DURATION) - TICKS_BEFORE_PLAYING_ROAR_SOUND,
            );
            if let Some(sound) = super::super::sounds::sound_id("minecraft:entity.warden.roar") {
                cx.mob.sound(sound, 3.0, 1.0);
            }
        }
    }

    /// `stop`: standing, the roar target as the attack target, then the roar target erased.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        if cx.mob.mob().warden_pose() == WardenPose::Roaring {
            set_pose(cx.mob, WardenPose::Standing);
        }
        if let Some(target) = memories.entity(MemoryId::RoarTarget) {
            warden::set_attack_target_in(memories, target);
        }
        memories.erase(MemoryId::RoarTarget);
    }
}

// =============================================================================================
// Sniffing
// =============================================================================================

/// `Sniffing`: sniffs for 84 ticks; on stop it forgets the sniffing flag and, when the
/// nearest attackable is close (6 horizontally, 20 vertically), raises its anger and sets a
/// disturbance location.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sniffing;

const SNIFFING: &[(MemoryId, MemoryStatus)] = &[
    (MemoryId::IsSniffing, MemoryStatus::ValuePresent),
    (MemoryId::AttackTarget, MemoryStatus::ValueAbsent),
    (MemoryId::WalkTarget, MemoryStatus::ValueAbsent),
    (MemoryId::LookTarget, MemoryStatus::Registered),
    (MemoryId::NearestAttackable, MemoryStatus::Registered),
    (MemoryId::DisturbanceLocation, MemoryStatus::Registered),
    (MemoryId::SniffCooldown, MemoryStatus::Registered),
];

impl Sniffing {
    /// The node: a leaf lasting `ticks`.
    pub const fn node(ticks: i32) -> BehaviorNode {
        BehaviorNode::leaf(
            BehaviorKind::Warden(WardenBehavior::Sniffing(Self)),
            ticks,
            ticks,
        )
    }

    /// The entry conditions.
    pub const fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        SNIFFING
    }

    /// `checkExtraStartConditions`: always.
    pub fn check_extra_start_conditions(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories) -> bool {
        true
    }

    /// `start`: the sniff sound.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {
        if let Some(sound) = super::super::sounds::sound_id("minecraft:entity.warden.sniff") {
            cx.mob.sound(sound, 5.0, 1.0);
        }
    }

    /// `canStillUse`: always.
    pub fn can_still_use(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) -> bool {
        true
    }

    /// `tick`: nothing.
    pub fn tick(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {}

    /// `stop`: standing, forget sniffing, anger at a close nearest attackable and a
    /// disturbance location.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        if cx.mob.mob().warden_pose() == WardenPose::Sniffing {
            set_pose(cx.mob, WardenPose::Standing);
        }
        memories.erase(MemoryId::IsSniffing);
        let Some(entity) = memories.entity(MemoryId::NearestAttackable) else {
            return;
        };
        let Some(facts) = cx.mob.living(entity) else {
            return;
        };
        let me = cx.mob.base().pos;
        let (dx, dz) = (facts.pos.x - me.x, facts.pos.z - me.z);
        if dx * dx + dz * dz
            < ANGER_FROM_SNIFFING_MAX_DISTANCE_XZ * ANGER_FROM_SNIFFING_MAX_DISTANCE_XZ
            && (facts.pos.y - me.y).abs() < ANGER_FROM_SNIFFING_MAX_DISTANCE_Y
        {
            warden::increase_anger_at_in(
                cx.mob,
                Some(memories),
                Some(entity),
                warden::DEFAULT_ANGER,
                true,
            );
        }
        if !memories.has(MemoryId::DisturbanceLocation) {
            let pos = block_pos(facts.pos);
            warden::set_disturbance_location_in(cx.mob, Some(memories), pos);
        }
    }
}

/// `Entity.blockPosition`.
fn block_pos(pos: Vec3) -> plank_types::BlockPos {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "saturating, like Mth.floor"
    )]
    plank_types::BlockPos::new(
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    )
}

// =============================================================================================
// SonicBoom
// =============================================================================================

/// `SonicBoom`: a 60-tick wind-up; at tick 34 it fires a sonic boom at the attack target
/// within 15 blocks horizontally and 20 vertically (10 damage, knockback scaled by the
/// target's knockback resistance), then cools down 40 ticks.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SonicBoom;

const SONIC_BOOM: &[(MemoryId, MemoryStatus)] = &[
    (MemoryId::AttackTarget, MemoryStatus::ValuePresent),
    (MemoryId::SonicBoomCooldown, MemoryStatus::ValueAbsent),
    (MemoryId::SonicBoomSoundCooldown, MemoryStatus::Registered),
    (MemoryId::SonicBoomSoundDelay, MemoryStatus::Registered),
];

/// The line of particles from the warden's chest through the target's eyes and on: one a
/// block, floor of the distance plus 6 of them.
fn draw_sonic_boom(mob: &mut MobCtx<'_>, chest: Vec3, delta: Vec3, (x, y, z): (f64, f64, f64)) {
    let Some(particle) = plank_data::registry::static_registry("minecraft:particle_type")
        .and_then(|registry| registry.id_of("minecraft:sonic_boom"))
    else {
        return;
    };
    let length = (delta.x * delta.x + delta.y * delta.y + delta.z * delta.z).sqrt();
    let mut block = 1.0;
    while block < length.floor() + 7.0 {
        mob.world.context().events.push(WorldEvent::Particles {
            particle: Particle::Simple(particle),
            override_limiter: false,
            always_show: false,
            pos: [
                chest.x + x * block,
                chest.y + y * block,
                chest.z + z * block,
            ],
            dist: [0.0; 3],
            max_speed: [0.0; 3],
            count: 1,
        });
        block += 1.0;
    }
}

impl SonicBoom {
    /// The node: a leaf lasting `SONIC_BOOM_DURATION`.
    pub const fn node() -> BehaviorNode {
        BehaviorNode::leaf(
            BehaviorKind::Warden(WardenBehavior::SonicBoom(Self)),
            SONIC_BOOM_DURATION,
            SONIC_BOOM_DURATION,
        )
    }

    /// The entry conditions.
    pub const fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        SONIC_BOOM
    }

    /// `checkExtraStartConditions`: the attack target within 15 blocks horizontally and 20
    /// vertically.
    pub fn check_extra_start_conditions(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
    ) -> bool {
        let Some(target) = memories.entity(MemoryId::AttackTarget) else {
            return false;
        };
        target_within_sonic_range(cx, target)
    }

    /// `canStillUse`: always.
    pub fn can_still_use(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) -> bool {
        true
    }

    /// `start`: the attack cooldown, the sound delay, entity event 62 and the charge sound.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        memories.set_with_expiry(
            MemoryId::AttackCoolingDown,
            MemoryValue::Bool(true),
            i64::from(SONIC_BOOM_DURATION),
        );
        memories.set_with_expiry(
            MemoryId::SonicBoomSoundDelay,
            MemoryValue::Bool(true),
            SONIC_BOOM_TICKS_BEFORE_SOUND,
        );
        cx.mob.entity_event(62);
        if let Some(sound) = super::super::sounds::sound_id("minecraft:entity.warden.sonic_charge")
        {
            cx.mob.sound(sound, 3.0, 1.0);
        }
    }

    /// `tick`: looks at the target, then at the end of the delay fires.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        let Some(target) = memories.entity(MemoryId::AttackTarget) else {
            return;
        };
        if let Some(facts) = cx.mob.living(target) {
            cx.look
                .set_look_at_default(facts.pos.x, facts.pos.y, facts.pos.z);
        }
        if memories.has(MemoryId::SonicBoomSoundDelay)
            || memories.has(MemoryId::SonicBoomSoundCooldown)
        {
            return;
        }
        memories.set_with_expiry(
            MemoryId::SonicBoomSoundCooldown,
            MemoryValue::Bool(true),
            i64::from(SONIC_BOOM_DURATION) - SONIC_BOOM_TICKS_BEFORE_SOUND,
        );
        if !warden::can_target(cx.mob, target) || !target_within_sonic_range(cx, target) {
            return;
        }
        let Some(facts) = cx.mob.living(target) else {
            return;
        };
        let source_pos = cx.mob.base().pos;
        let chest = Vec3::new(source_pos.x, source_pos.y + WARDEN_CHEST_Y, source_pos.z);
        let delta = Vec3::new(
            facts.eye_pos.x - chest.x,
            facts.eye_pos.y - chest.y,
            facts.eye_pos.z - chest.z,
        );
        let normalize = normalize(delta);
        draw_sonic_boom(cx.mob, chest, delta, normalize);
        if let Some(sound) = super::super::sounds::sound_id("minecraft:entity.warden.sonic_boom") {
            cx.mob.sound(sound, 3.0, 1.0);
        }
        let me = EntityRef::Stored(cx.mob.id);
        let mut source = crate::living::damage::DamageSource::of("minecraft:sonic_boom");
        source.direct = Some(me);
        source.causing = Some(me);
        let outcome = cx.mob.hurt(target, &source, SONIC_BOOM_DAMAGE);
        if outcome.hurt {
            let resistance = knockback_resistance(cx, target);
            let vertical = SONIC_BOOM_KNOCKBACK_VERTICAL * (1.0 - resistance);
            let horizontal = SONIC_BOOM_KNOCKBACK_HORIZONTAL * (1.0 - resistance);
            let push = Vec3::new(
                normalize.0 * horizontal,
                normalize.1 * vertical,
                normalize.2 * horizontal,
            );
            push_entity(cx, target, push);
        }
    }

    /// `stop`: the 40-tick cooldown.
    pub fn stop(&mut self, _cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        memories.set_with_expiry(
            MemoryId::SonicBoomCooldown,
            MemoryValue::Bool(true),
            i64::from(SONIC_BOOM_COOLDOWN),
        );
    }
}

/// `Warden.closerThan(target, distanceXZ, distanceY)`.
fn target_within_sonic_range(cx: &AiCx<'_, '_>, target: EntityRef) -> bool {
    let Some(facts) = cx.mob.living(target) else {
        return false;
    };
    let me = cx.mob.base().pos;
    let (dx, dz) = (facts.pos.x - me.x, facts.pos.z - me.z);
    dx * dx + dz * dz < SONIC_BOOM_DISTANCE_XZ * SONIC_BOOM_DISTANCE_XZ
        && (facts.pos.y - me.y).abs() < SONIC_BOOM_DISTANCE_Y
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

/// `target.getAttributeValue(KNOCKBACK_RESISTANCE)` (players have none here).
fn knockback_resistance(cx: &AiCx<'_, '_>, target: EntityRef) -> f64 {
    let _ = cx;
    match target {
        EntityRef::Stored(id) => cx
            .mob
            .world
            .context_ref()
            .entities
            .get(id)
            .and_then(|entity| match &entity.kind {
                crate::entity::EntityKind::Mob(mob) => Some(
                    mob.living
                        .attributes
                        .value(crate::attribute::definitions::names::KNOCKBACK_RESISTANCE),
                ),
                _ => None,
            })
            .unwrap_or(0.0),
        EntityRef::Player(_) => 0.0,
    }
}

/// `Entity.push(x, y, z)`.
fn push_entity(cx: &mut AiCx<'_, '_>, target: EntityRef, push: Vec3) {
    match target {
        EntityRef::Player(player) => {
            cx.mob.players.apply(
                &mut *cx.mob.world,
                player,
                crate::entity::players::PlayerChange::Push(push),
            );
        }
        EntityRef::Stored(id) => {
            if let Some(entity) = cx.mob.world.context().entities.get_mut(id) {
                let motion = entity.base.motion;
                entity.base.motion =
                    Vec3::new(motion.x + push.x, motion.y + push.y, motion.z + push.z);
                entity.base.sync_velocity = true;
            }
        }
    }
}

// =============================================================================================
// The one-shots
// =============================================================================================

/// `SetWardenLookTarget` (CORE: the roar target's or the disturbance location's block) or
/// the fight's `SetEntityLookTarget` of the attack target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SetLookTarget {
    /// The fight variant.
    pub fight: bool,
}

impl SetLookTarget {
    /// The memories its accessors read.
    pub fn required(&self) -> &'static [MemoryId] {
        if self.fight {
            &[
                MemoryId::LookTarget,
                MemoryId::AttackTarget,
                MemoryId::NearestVisibleLivingEntities,
            ]
        } else {
            &[
                MemoryId::LookTarget,
                MemoryId::DisturbanceLocation,
                MemoryId::RoarTarget,
                MemoryId::AttackTarget,
            ]
        }
    }

    /// `trigger`: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) -> bool {
        if self.fight {
            if !memories.accessors(&[
                Access::Registered(MemoryId::LookTarget),
                Access::Present(MemoryId::AttackTarget),
                Access::Present(MemoryId::NearestVisibleLivingEntities),
            ]) {
                return false;
            }
            let Some(target) = memories.entity(MemoryId::AttackTarget) else {
                return false;
            };
            let range = cx
                .mob
                .attribute(crate::entity::ai::brain::memory::FOLLOW_RANGE);
            let me = cx.mob.base().pos;
            let found = memories.find_visible(cx, &mut |facts| {
                facts.entity == target && distance_sqr(facts.pos, me) <= range * range
            });
            if found.is_none() {
                return false;
            }
            memories.set(
                MemoryId::LookTarget,
                MemoryValue::Look(PositionTracker::Entity(target, true)),
            );
            return true;
        }
        if !memories.accessors(&[
            Access::Registered(MemoryId::LookTarget),
            Access::Registered(MemoryId::DisturbanceLocation),
            Access::Registered(MemoryId::RoarTarget),
            Access::Absent(MemoryId::AttackTarget),
        ]) {
            return false;
        }
        let target = memories
            .entity(MemoryId::RoarTarget)
            .and_then(|entity| cx.mob.living(entity).map(|facts| block_pos(facts.pos)))
            .or_else(|| memories.pos(MemoryId::DisturbanceLocation));
        let Some(target) = target else {
            return false;
        };
        memories.set(
            MemoryId::LookTarget,
            MemoryValue::Look(PositionTracker::Block(target)),
        );
        true
    }
}

/// `SetRoarTarget.create(Warden::getEntityAngryAt)`: with no roar or attack target, the entity
/// the warden is angry at becomes the roar target.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SetRoarTarget;

impl SetRoarTarget {
    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] = &[
        MemoryId::RoarTarget,
        MemoryId::AttackTarget,
        MemoryId::CantReachWalkTargetSince,
    ];

    /// The node.
    pub fn node() -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::Warden(WardenOneShot::SetRoarTarget(Self)))
    }

    /// `trigger`: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) -> bool {
        if !memories.accessors(&[
            Access::Absent(MemoryId::RoarTarget),
            Access::Absent(MemoryId::AttackTarget),
            Access::Registered(MemoryId::CantReachWalkTargetSince),
        ]) {
            return false;
        }
        let target = warden::get_entity_angry_at(cx.mob);
        let Some(target) = target.filter(|&target| warden::can_target(cx.mob, target)) else {
            return false;
        };
        memories.set(MemoryId::RoarTarget, MemoryValue::Entity(target));
        memories.erase(MemoryId::CantReachWalkTargetSince);
        true
    }
}

/// `TryToSniff`: with a nearest attackable, no disturbance location and no sniff cooldown,
/// starts sniffing and draws the next cooldown from `L`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TryToSniff;

impl TryToSniff {
    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] = &[
        MemoryId::IsSniffing,
        MemoryId::WalkTarget,
        MemoryId::SniffCooldown,
        MemoryId::NearestAttackable,
        MemoryId::DisturbanceLocation,
    ];

    /// The node.
    pub fn node() -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::Warden(WardenOneShot::TryToSniff(Self)))
    }

    /// `trigger`: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) -> bool {
        if !memories.accessors(&[
            Access::Registered(MemoryId::IsSniffing),
            Access::Registered(MemoryId::WalkTarget),
            Access::Absent(MemoryId::SniffCooldown),
            Access::Present(MemoryId::NearestAttackable),
            Access::Absent(MemoryId::DisturbanceLocation),
        ]) {
            return false;
        }
        memories.set(MemoryId::IsSniffing, MemoryValue::Bool(true));
        let cooldown = {
            let (min, max) = SNIFF_COOLDOWN;
            cx.mob.l().next_int_between_inclusive(min, max)
        };
        memories.set_with_expiry(
            MemoryId::SniffCooldown,
            MemoryValue::Bool(true),
            i64::from(cooldown),
        );
        memories.erase(MemoryId::WalkTarget);
        set_pose(cx.mob, WardenPose::Sniffing);
        true
    }
}

/// `WardenAi.DIG_COOLDOWN_SETTER`: while the dig cooldown memory has a value, keeps it at
/// 1200 ticks.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DigCooldownSetter;

impl DigCooldownSetter {
    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] = &[MemoryId::DigCooldown];

    /// The node.
    pub fn node() -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::Warden(WardenOneShot::DigCooldownSetter(Self)))
    }

    /// `trigger`: always runs.
    pub fn trigger(&mut self, _: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) -> bool {
        if memories.has(MemoryId::DigCooldown) {
            memories.set_with_expiry(
                MemoryId::DigCooldown,
                MemoryValue::Bool(true),
                i64::from(DIGGING_COOLDOWN),
            );
        }
        true
    }
}
