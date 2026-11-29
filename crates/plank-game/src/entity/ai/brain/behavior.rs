//! Behaviors (M11a design §3.4): the behavior tree nodes, the combinators (BR) and the
//! dispatch of the concrete behaviors to their owners' files (SK: [`super::behaviors`] for
//! BH, `entity::mob::kinds::armadillo` for CC).
#![allow(
    dead_code,
    unused_imports,
    unused_variables,
    clippy::unused_self,
    clippy::needless_pass_by_value,
    clippy::trivially_copy_pass_by_ref,
    clippy::unnecessary_wraps,
    clippy::too_many_arguments,
    clippy::return_self_not_must_use,
    reason = "SK stub: BR fills the combinators and drops this allow"
)]

use super::behaviors;
use super::memory::{Memories, MemoryId, MemoryStatus};
use crate::entity::ai::AiCx;
use crate::entity::mob::kinds::armadillo;

/// `Behavior.Status`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum BehaviorStatus {
    /// `STOPPED`.
    #[default]
    Stopped,
    /// `RUNNING`.
    Running,
}

/// A behavior with vanilla's timing (`Behavior`: the duration drawn from `L` at start, the
/// status and the end timestamp).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Timed<T> {
    /// The behavior.
    pub behavior: T,
    /// `minDuration`.
    pub min_duration: i32,
    /// `maxDuration`.
    pub max_duration: i32,
    /// The status.
    pub status: BehaviorStatus,
    /// `endTimestamp`.
    pub end_timestamp: i64,
}

/// `GateBehavior.OrderPolicy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrderPolicy {
    /// `ORDERED`.
    Ordered,
    /// `SHUFFLED` (draws from `G`, design D14).
    Shuffled,
}

/// `GateBehavior.RunningPolicy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunningPolicy {
    /// `RUN_ONE`.
    RunOne,
    /// `TRY_ALL`.
    TryAll,
}

/// `GateBehavior` (also `RunOne`): weighted children under one gate.
#[derive(Debug, Clone, PartialEq)]
pub struct GateBehavior {
    /// The gate's own memory conditions.
    pub entry_condition: Vec<(MemoryId, MemoryStatus)>,
    /// The memories erased when it stops.
    pub exit_erased: Vec<MemoryId>,
    /// The order policy.
    pub order: OrderPolicy,
    /// The running policy.
    pub running: RunningPolicy,
    /// The children with their weights, in list order.
    pub children: Vec<(BehaviorNode, i32)>,
    /// The status.
    pub status: BehaviorStatus,
}

/// A node of a brain's behavior tree.
#[derive(Debug, Clone, PartialEq)]
pub enum BehaviorNode {
    /// A timed behavior.
    Leaf(Timed<BehaviorKind>),
    /// A one-shot (`OneShot`, built with `BehaviorBuilder`).
    OneShot(OneShotKind),
    /// A gate.
    Gate(GateBehavior),
}

/// The timed behaviors (BH's generic ones, then CC's).
#[derive(Debug, Clone, PartialEq)]
pub enum BehaviorKind {
    /// `Swim`.
    Swim(behaviors::swim::Swim),
    /// `AnimalPanic`.
    AnimalPanic(behaviors::panic::AnimalPanic),
    /// `LookAtTargetSink`.
    LookAtTargetSink(behaviors::look::LookAtTargetSink),
    /// `MoveToTargetSink`.
    MoveToTargetSink(behaviors::walk::MoveToTargetSink),
    /// `CountDownCooldownTicks`.
    CountDownCooldownTicks(behaviors::cooldown::CountDownCooldownTicks),
    /// `AnimalMakeLove`.
    AnimalMakeLove(behaviors::love::AnimalMakeLove),
    /// `FollowTemptation`.
    FollowTemptation(behaviors::temptation::FollowTemptation),
    /// `RandomLookAround`.
    RandomLookAround(behaviors::look::RandomLookAround),
    /// `DoNothing`.
    DoNothing(behaviors::idle::DoNothing),
    /// `ArmadilloAi.ArmadilloBallUp` (CC).
    ArmadilloBallUp(armadillo::ArmadilloBallUp),
}

/// The one-shots (BH's generic ones, then CC's).
#[derive(Debug, Clone, PartialEq)]
pub enum OneShotKind {
    /// `SetEntityLookTargetSometimes`.
    SetEntityLookTargetSometimes(behaviors::look::SetEntityLookTargetSometimes),
    /// `BabyFollowAdult`.
    BabyFollowAdult(behaviors::walk::BabyFollowAdult),
    /// `RandomStroll`.
    RandomStroll(behaviors::stroll::RandomStroll),
    /// `SetWalkTargetFromLookTarget`.
    SetWalkTargetFromLookTarget(behaviors::walk::SetWalkTargetFromLookTarget),
    /// The armadillo's rolling-out one-shot (CC).
    ArmadilloRollingOut,
}

impl BehaviorKind {
    /// The behavior's memory requirements (`entryCondition`).
    pub fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        match self {
            Self::Swim(b) => b.entry_condition(),
            Self::AnimalPanic(b) => b.entry_condition(),
            Self::LookAtTargetSink(b) => b.entry_condition(),
            Self::MoveToTargetSink(b) => b.entry_condition(),
            Self::CountDownCooldownTicks(b) => b.entry_condition(),
            Self::AnimalMakeLove(b) => b.entry_condition(),
            Self::FollowTemptation(b) => b.entry_condition(),
            Self::RandomLookAround(b) => b.entry_condition(),
            Self::DoNothing(b) => b.entry_condition(),
            Self::ArmadilloBallUp(b) => b.entry_condition(),
        }
    }

    /// `checkExtraStartConditions`.
    pub fn check_extra_start_conditions(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
    ) -> bool {
        match self {
            Self::Swim(b) => b.check_extra_start_conditions(cx, memories),
            Self::AnimalPanic(b) => b.check_extra_start_conditions(cx, memories),
            Self::LookAtTargetSink(b) => b.check_extra_start_conditions(cx, memories),
            Self::MoveToTargetSink(b) => b.check_extra_start_conditions(cx, memories),
            Self::CountDownCooldownTicks(b) => b.check_extra_start_conditions(cx, memories),
            Self::AnimalMakeLove(b) => b.check_extra_start_conditions(cx, memories),
            Self::FollowTemptation(b) => b.check_extra_start_conditions(cx, memories),
            Self::RandomLookAround(b) => b.check_extra_start_conditions(cx, memories),
            Self::DoNothing(b) => b.check_extra_start_conditions(cx, memories),
            Self::ArmadilloBallUp(b) => b.check_extra_start_conditions(cx, memories),
        }
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        match self {
            Self::Swim(b) => b.start(cx, memories, time),
            Self::AnimalPanic(b) => b.start(cx, memories, time),
            Self::LookAtTargetSink(b) => b.start(cx, memories, time),
            Self::MoveToTargetSink(b) => b.start(cx, memories, time),
            Self::CountDownCooldownTicks(b) => b.start(cx, memories, time),
            Self::AnimalMakeLove(b) => b.start(cx, memories, time),
            Self::FollowTemptation(b) => b.start(cx, memories, time),
            Self::RandomLookAround(b) => b.start(cx, memories, time),
            Self::DoNothing(b) => b.start(cx, memories, time),
            Self::ArmadilloBallUp(b) => b.start(cx, memories, time),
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
            Self::Swim(b) => b.can_still_use(cx, memories, time),
            Self::AnimalPanic(b) => b.can_still_use(cx, memories, time),
            Self::LookAtTargetSink(b) => b.can_still_use(cx, memories, time),
            Self::MoveToTargetSink(b) => b.can_still_use(cx, memories, time),
            Self::CountDownCooldownTicks(b) => b.can_still_use(cx, memories, time),
            Self::AnimalMakeLove(b) => b.can_still_use(cx, memories, time),
            Self::FollowTemptation(b) => b.can_still_use(cx, memories, time),
            Self::RandomLookAround(b) => b.can_still_use(cx, memories, time),
            Self::DoNothing(b) => b.can_still_use(cx, memories, time),
            Self::ArmadilloBallUp(b) => b.can_still_use(cx, memories, time),
        }
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        match self {
            Self::Swim(b) => b.tick(cx, memories, time),
            Self::AnimalPanic(b) => b.tick(cx, memories, time),
            Self::LookAtTargetSink(b) => b.tick(cx, memories, time),
            Self::MoveToTargetSink(b) => b.tick(cx, memories, time),
            Self::CountDownCooldownTicks(b) => b.tick(cx, memories, time),
            Self::AnimalMakeLove(b) => b.tick(cx, memories, time),
            Self::FollowTemptation(b) => b.tick(cx, memories, time),
            Self::RandomLookAround(b) => b.tick(cx, memories, time),
            Self::DoNothing(b) => b.tick(cx, memories, time),
            Self::ArmadilloBallUp(b) => b.tick(cx, memories, time),
        }
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        match self {
            Self::Swim(b) => b.stop(cx, memories, time),
            Self::AnimalPanic(b) => b.stop(cx, memories, time),
            Self::LookAtTargetSink(b) => b.stop(cx, memories, time),
            Self::MoveToTargetSink(b) => b.stop(cx, memories, time),
            Self::CountDownCooldownTicks(b) => b.stop(cx, memories, time),
            Self::AnimalMakeLove(b) => b.stop(cx, memories, time),
            Self::FollowTemptation(b) => b.stop(cx, memories, time),
            Self::RandomLookAround(b) => b.stop(cx, memories, time),
            Self::DoNothing(b) => b.stop(cx, memories, time),
            Self::ArmadilloBallUp(b) => b.stop(cx, memories, time),
        }
    }
}

impl OneShotKind {
    /// `trigger`: whether the one-shot ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) -> bool {
        match self {
            Self::SetEntityLookTargetSometimes(b) => b.trigger(cx, memories, time),
            Self::BabyFollowAdult(b) => b.trigger(cx, memories, time),
            Self::RandomStroll(b) => b.trigger(cx, memories, time),
            Self::SetWalkTargetFromLookTarget(b) => b.trigger(cx, memories, time),
            Self::ArmadilloRollingOut => armadillo::rolling_out_trigger(cx, memories, time),
        }
    }
}
