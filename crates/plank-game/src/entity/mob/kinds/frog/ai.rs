//! The frog's brain (M11d FR): `FrogAi`'s sensors and activities.
//!
//! Sensors, in list order (the oracle's `H` line): nearest living entities, hurt by, frog
//! attackables, frog temptations, is in water.
//!
//! Activities (requirements in the design note):
//! - `CORE` (0..4): panic (2.0), look at the target (45..90), move to the walk target
//!   (150..250), count down the temptation and long jump cooldowns.
//! - `IDLE` (0, 0, 1..4; no mid jump, not in water): look at a player sometimes, make love,
//!   follow a temptation (1.25), start attacking the nearest attackable unless breeding,
//!   find land (6, 1.0), then a run-one of stroll, walk to the look, croak and on-ground.
//! - `SWIM` (0..3, 5; no mid jump, in water): the same first steps with find land (8, 1.5),
//!   then an ordered try-all of swim-stroll, stroll, walk to the look and in-water.
//! - `LAY_SPAWN` (0..4; no mid jump, pregnant): find land near liquid (8, 1.0) then lay the
//!   spawn.
//! - `TONGUE` (0, 1; attack target, erased on stop): stop attacking an invalid target, then
//!   shoot the tongue.
//! - `LONG_JUMP` (0, 1; no tempting player, breed target, long jump cooldown or water): the
//!   mid jump and the preferred-block jump.
//!
//! After each brain tick the activity is the first valid of `TONGUE`, `LAY_SPAWN`,
//! `LONG_JUMP`, `SWIM` and `IDLE` (`updateActivity`).

use crate::entity::EntityRef;
use crate::entity::ai::brain::BrainSpec;
use crate::entity::ai::brain::activity::{Activity, ActivitySpec};
use crate::entity::ai::brain::behavior::{BehaviorNode, GateBehavior, OrderPolicy, RunningPolicy};
use crate::entity::ai::brain::behaviors::combat::{
    StartAttacking, StartCondition, StopAttackingIfTargetInvalid, TargetFinder,
};
use crate::entity::ai::brain::behaviors::cooldown::CountDownCooldownTicks;
use crate::entity::ai::brain::behaviors::frog::{
    Croak, LongJumpMidJump, LongJumpToPreferredBlock, ShootTongue, TryFindLand,
    TryFindLandNearLiquid, TryLaySpawnOnFluidNearLand, trigger_if_in_water, trigger_if_on_ground,
};
use crate::entity::ai::brain::behaviors::look::{
    LookAtTargetSink, SetEntityLookTargetSometimes, player_type,
};
use crate::entity::ai::brain::behaviors::love::AnimalMakeLove;
use crate::entity::ai::brain::behaviors::panic::{AnimalPanic, PanicCauses};
use crate::entity::ai::brain::behaviors::stroll::RandomStroll;
use crate::entity::ai::brain::behaviors::temptation::FollowTemptation;
use crate::entity::ai::brain::behaviors::walk::{MoveToTargetSink, SetWalkTargetFromLookTarget};
use crate::entity::ai::brain::memory::{MemoryId, MemoryStatus};
use crate::entity::ai::brain::sensor::SensorKind;
use crate::util::java_random::JavaRandom;

/// The frog's sensors, in list order.
pub const SENSORS: &[SensorKind] = &[
    SensorKind::NearestLivingEntities,
    SensorKind::HurtBy,
    SensorKind::FrogAttackables,
    SensorKind::FrogTemptations,
    SensorKind::IsInWater,
];

/// `FrogAi.TIME_BETWEEN_LONG_JUMPS`: 100 to 140 ticks.
pub const TIME_BETWEEN_LONG_JUMPS: (i32, i32) = (100, 140);

/// `FrogAi.getActivities`: the frog brain of type `type_id`.
#[allow(
    clippy::too_many_lines,
    reason = "one spec literal, one block per activity"
)]
pub fn brain_spec(type_id: i32) -> BrainSpec {
    let core = ActivitySpec::from_priority(
        Activity::Core,
        0,
        vec![
            AnimalPanic::node(2.0, PanicCauses::All),
            LookAtTargetSink::node(45, 90),
            MoveToTargetSink::node(150, 250),
            CountDownCooldownTicks::node(MemoryId::TemptationCooldownTicks),
            CountDownCooldownTicks::node(MemoryId::LongJumpCooldownTicks),
        ],
    );
    let idle = ActivitySpec::new(
        Activity::Idle,
        vec![
            (
                0,
                SetEntityLookTargetSometimes::node(player_type(), 6.0, (30, 60)),
            ),
            (0, AnimalMakeLove::node(type_id, 1.0, 2)),
            (1, FollowTemptation::node(FollowTemptation::new(1.25, 2.0))),
            (
                2,
                StartAttacking::node_if(
                    StartCondition(not_breeding),
                    TargetFinder(nearest_attackable),
                ),
            ),
            (3, TryFindLand::node(6, 1.0)),
            (
                4,
                BehaviorNode::Gate(GateBehavior::run_one(
                    vec![(MemoryId::WalkTarget, MemoryStatus::ValueAbsent)],
                    vec![
                        (RandomStroll::node(1.0), 1),
                        (SetWalkTargetFromLookTarget::node(1.0, 3), 1),
                        (Croak::node(), 3),
                        (trigger_if_on_ground(), 2),
                    ],
                )),
            ),
        ],
    )
    .with_requirements(vec![
        (MemoryId::LongJumpMidJump, MemoryStatus::ValueAbsent),
        (MemoryId::IsInWater, MemoryStatus::ValueAbsent),
    ]);
    let swim = ActivitySpec::new(
        Activity::Swim,
        vec![
            (
                0,
                SetEntityLookTargetSometimes::node(player_type(), 6.0, (30, 60)),
            ),
            (1, FollowTemptation::node(FollowTemptation::new(1.25, 2.0))),
            (
                2,
                StartAttacking::node_if(
                    StartCondition(not_breeding),
                    TargetFinder(nearest_attackable),
                ),
            ),
            (3, TryFindLand::node(8, 1.5)),
            (
                5,
                BehaviorNode::Gate(GateBehavior::new(
                    vec![(MemoryId::WalkTarget, MemoryStatus::ValueAbsent)],
                    Vec::new(),
                    OrderPolicy::Ordered,
                    RunningPolicy::TryAll,
                    vec![
                        (RandomStroll::swim_node(0.75), 1),
                        (RandomStroll::node(1.0), 1),
                        (SetWalkTargetFromLookTarget::node(1.0, 3), 1),
                        (trigger_if_in_water(), 5),
                    ],
                )),
            ),
        ],
    )
    .with_requirements(vec![
        (MemoryId::LongJumpMidJump, MemoryStatus::ValueAbsent),
        (MemoryId::IsInWater, MemoryStatus::ValuePresent),
    ]);
    let lay_spawn = ActivitySpec::new(
        Activity::LaySpawn,
        vec![
            (
                0,
                SetEntityLookTargetSometimes::node(player_type(), 6.0, (30, 60)),
            ),
            (
                1,
                StartAttacking::node_if(
                    StartCondition(not_breeding),
                    TargetFinder(nearest_attackable),
                ),
            ),
            (
                2,
                TryFindLandNearLiquid::node(8, 1.0, "minecraft:frog_tries_to_find_land_near"),
            ),
            (3, TryLaySpawnOnFluidNearLand::node("minecraft:frogspawn")),
            (
                4,
                BehaviorNode::Gate(GateBehavior::run_one(
                    Vec::new(),
                    vec![
                        (RandomStroll::node(1.0), 2),
                        (SetWalkTargetFromLookTarget::node(1.0, 3), 1),
                        (Croak::node(), 2),
                        (trigger_if_on_ground(), 1),
                    ],
                )),
            ),
        ],
    )
    .with_requirements(vec![
        (MemoryId::LongJumpMidJump, MemoryStatus::ValueAbsent),
        (MemoryId::IsPregnant, MemoryStatus::ValuePresent),
    ]);
    let tongue = ActivitySpec::new(
        Activity::Tongue,
        vec![
            (0, StopAttackingIfTargetInvalid::node()),
            (1, ShootTongue::node()),
        ],
    )
    .with_requirements(vec![(MemoryId::AttackTarget, MemoryStatus::ValuePresent)])
    .with_erase_on_stop(vec![MemoryId::AttackTarget]);
    let long_jump = ActivitySpec::new(
        Activity::LongJump,
        vec![
            (0, LongJumpMidJump::node(TIME_BETWEEN_LONG_JUMPS)),
            (1, LongJumpToPreferredBlock::frog_node()),
        ],
    )
    .with_requirements(vec![
        (MemoryId::TemptingPlayer, MemoryStatus::ValueAbsent),
        (MemoryId::BreedTarget, MemoryStatus::ValueAbsent),
        (MemoryId::LongJumpCooldownTicks, MemoryStatus::ValueAbsent),
        (MemoryId::IsInWater, MemoryStatus::ValueAbsent),
    ]);
    BrainSpec {
        sensors: SENSORS,
        activities: vec![core, idle, swim, lay_spawn, tongue, long_jump],
        core: Activity::Core,
        default: Activity::Idle,
    }
}

/// `FrogAi.updateActivity`: the first valid of `TONGUE`, `LAY_SPAWN`, `LONG_JUMP`, `SWIM`
/// and `IDLE`.
pub fn update_activity(brain: &mut crate::entity::ai::brain::Brain) {
    brain.set_active_activity_to_first_valid(&[
        Activity::Tongue,
        Activity::LaySpawn,
        Activity::LongJump,
        Activity::Swim,
        Activity::Idle,
    ]);
}

/// `Frog.canAttack`: not while breeding (`BehaviorUtils.isBreeding`).
pub fn not_breeding(
    _: &mut crate::entity::ai::AiCx<'_, '_>,
    memories: &mut crate::entity::ai::brain::memory::Memories,
) -> bool {
    !memories.has(MemoryId::BreedTarget)
}

/// `FrogAi`'s target: the nearest attackable entity of the attackables sensor.
pub fn nearest_attackable(
    _: &mut crate::entity::ai::AiCx<'_, '_>,
    memories: &mut crate::entity::ai::brain::memory::Memories,
) -> Option<EntityRef> {
    memories.entity(MemoryId::NearestAttackable)
}

/// The brain of a frog of type `type_id`, built without drawing: the constructor draws the
/// sensor delays from the entity random next.
pub fn register_goals(ai: &mut crate::entity::ai::MobAi, type_id: i32) {
    ai.brain = Some(Box::new(crate::entity::ai::brain::Brain::new(
        &brain_spec(type_id),
        &mut JavaRandom::new(0),
    )));
}
