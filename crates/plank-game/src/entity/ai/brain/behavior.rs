//! Behaviors (M11a design §3.4): the behavior tree nodes, the combinators (BR) and the
//! dispatch of the concrete behaviors to their owners' files (SK: [`super::behaviors`] for
//! BH, `entity::mob::kinds::armadillo` for CC).
//!
//! The combinators follow A6.4:
//! - a [`Timed`] leaf (`Behavior`) starts when its entry conditions hold (in order) and
//!   `checkExtraStartConditions` agrees; it then draws its duration from `L`
//!   (`nextInt(max + 1 - min)`, drawn even when `min == max`), sets `end = now + min + draw`
//!   and calls `start`. Each tick it ticks while `now <= end` and `canStillUse`, else stops;
//! - a one-shot (`OneShot`) is RUNNING only between the start pass and the tick pass of one
//!   brain tick, and its stop has no effect, so Plank keeps no status for it:
//!   [`BehaviorNode::status`] reads `Stopped` for a one-shot, which is what every vanilla
//!   status check outside that window sees;
//! - a [`GateBehavior`] starts (RUNNING) when its own entry conditions hold, even when no
//!   child starts; SHUFFLED reorders its children in place from `G` (design D14), `RUN_ONE`
//!   starts the first stopped child that starts, `TRY_ALL` tries every stopped child. Its tick
//!   ticks the running children in list order and stops it when none runs any more; its stop
//!   stops the running children and erases its exit memories.
//!
//! Behaviors with vanilla's `DoNothing(min, max)` are [`BehaviorNode::do_nothing`]: a timed
//! leaf whose behavior always starts and can always go on.

use super::behaviors;
use super::memory::{Memories, MemoryId, MemoryStatus};
use crate::entity::ai::AiCx;
use crate::entity::mob::kinds::{armadillo, breeze_ai, camel, warden_ai};
use crate::loot::random::RandomSource;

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
    /// A scripted timed leaf (combinator tests).
    #[cfg(test)]
    Test(Timed<scripted::ScriptedLeaf>),
    /// A scripted one-shot (combinator tests).
    #[cfg(test)]
    TestOneShot(scripted::ScriptedOneShot),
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
    /// `CrossbowAttack` (M11c1).
    CrossbowAttack(behaviors::crossbow_attack::CrossbowAttack),
    /// `SpearApproach` (M11c1).
    SpearApproach(behaviors::spear::SpearApproach),
    /// `SpearAttack` (M11c1).
    SpearAttack(behaviors::spear::SpearAttack),
    /// `SpearRetreat` (M11c1).
    SpearRetreat(behaviors::spear::SpearRetreat),
    /// `ChargeAttack` (M11c1).
    ChargeAttack(behaviors::charge::ChargeAttack),
    /// `CamelAi.CamelPanic` (M11c1 MR).
    CamelPanic(camel::CamelPanic),
    /// `CamelAi.RandomSitting` (M11c1 MR).
    CamelRandomSitting(camel::RandomSitting),
    /// `Croak` (M11d FR).
    Croak(behaviors::frog::Croak),
    /// `LongJumpMidJump` (M11d FR).
    LongJumpMidJump(behaviors::frog::LongJumpMidJump),
    /// `LongJumpToPreferredBlock` (M11d FR).
    LongJumpToPreferredBlock(behaviors::frog::LongJumpToPreferredBlock),
    /// `ShootTongue` (M11d FR).
    ShootTongue(behaviors::frog::ShootTongue),
    /// Reserved, neutral M11e villager timed behavior.
    Villager(behaviors::villager::VillagerBehavior),
    /// `PlayDead` (M11d AX).
    AxolotlPlayDead(crate::entity::mob::kinds::axolotl::ai::PlayDead),
    /// `SnifferAi.Searching` (M11d SN).
    SnifferSearching(behaviors::sniffer::Searching),
    /// `SnifferAi.Digging` (M11d SN).
    SnifferDigging(behaviors::sniffer::Digging),
    /// `SnifferAi.FinishedDigging` (M11d SN).
    SnifferFinishedDigging(behaviors::sniffer::FinishedDigging),
    /// `SnifferAi.FeelingHappy` (M11d SN).
    SnifferFeelingHappy(behaviors::sniffer::FeelingHappy),
    /// `SnifferAi.Scenting` (M11d SN).
    SnifferScenting(behaviors::sniffer::Scenting),
    /// `SnifferAi.Sniffing` (M11d SN).
    SnifferSniffing(behaviors::sniffer::Sniffing),
    /// `PrepareRamNearestTarget` (M11d GT).
    PrepareRamNearestTarget(behaviors::goat::PrepareRamNearestTarget),
    /// `RamTarget` (M11d GT).
    RamTarget(behaviors::goat::RamTarget),
    /// `BreezeAi.SlideToTargetSink` (M11c2 BR).
    BreezeSlideToTargetSink(breeze_ai::SlideToTargetSink),
    /// `Shoot` (M11c2 BR).
    BreezeShoot(breeze_ai::Shoot),
    /// `LongJump` (M11c2 BR).
    BreezeLongJump(breeze_ai::LongJump),
    /// `Slide` (M11c2 BR).
    BreezeSlide(breeze_ai::Slide),
    /// A warden behavior (M11c2 WD).
    Warden(warden_ai::WardenBehavior),
    /// `GoAndGiveItemsToTarget` (M11d AL).
    GoAndGiveItemsToTarget(behaviors::allay::GoAndGiveItemsToTarget),
    /// `TransportItemsBetweenContainers` (M11d CG).
    CopperGolemTransport(behaviors::copper_golem::TransportItemsBetweenContainers),
}

/// The one-shots (BH's generic ones, then CC's).
#[derive(Debug, Clone, PartialEq)]
pub enum OneShotKind {
    /// Reserved, neutral M11e villager behavior.
    Villager(behaviors::villager::VillagerBehavior),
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
    /// `BehaviorBuilder.triggerIf(predicate, oneShot)` (M11c1 MR): the one-shot runs only when
    /// the predicate holds for the body.
    TriggerIf(behaviors::memory_ops::MobPredicate, Box<OneShotKind>),
    /// `StartAttacking` (M11c1).
    StartAttacking(behaviors::combat::StartAttacking),
    /// `StopAttackingIfTargetInvalid` (M11c1).
    StopAttackingIfTargetInvalid(behaviors::combat::StopAttackingIfTargetInvalid),
    /// `MeleeAttack` (M11c1).
    MeleeAttack(behaviors::combat::MeleeAttack),
    /// `SetWalkTargetFromAttackTargetIfTargetOutOfReach` (M11c1).
    SetWalkTargetFromAttackTargetIfTargetOutOfReach(
        behaviors::combat::SetWalkTargetFromAttackTargetIfTargetOutOfReach,
    ),
    /// `SetWalkTargetAwayFrom` (M11c1).
    SetWalkTargetAwayFrom(behaviors::avoid::SetWalkTargetAwayFrom),
    /// `EraseMemoryIf` (M11c1).
    EraseMemoryIf(behaviors::memory_ops::EraseMemoryIf),
    /// `CopyMemoryWithExpiry` (M11c1).
    CopyMemoryWithExpiry(behaviors::memory_ops::CopyMemoryWithExpiry),
    /// `BecomePassiveIfMemoryPresent` (M11c1).
    BecomePassiveIfMemoryPresent(behaviors::passive::BecomePassiveIfMemoryPresent),
    /// `StopBeingAngryIfTargetDead` (M11c1).
    StopBeingAngryIfTargetDead(behaviors::anger::StopBeingAngryIfTargetDead),
    /// `GoToWantedItem` (M11c1).
    GoToWantedItem(behaviors::items::GoToWantedItem),
    /// `Mount` (M11c1).
    Mount(behaviors::ride::Mount),
    /// `DismountOrSkipMounting` (M11c1).
    DismountOrSkipMounting(behaviors::ride::DismountOrSkipMounting),
    /// `SetEntityLookTarget` (M11c1).
    SetEntityLookTarget(behaviors::interact::SetEntityLookTarget),
    /// `SetLookAndInteract` (M11c1).
    SetLookAndInteract(behaviors::interact::SetLookAndInteract),
    /// `InteractWith` (M11c1).
    InteractWith(behaviors::interact::InteractWith),
    /// `InteractWithDoor` (M11c1).
    InteractWithDoor(behaviors::door::InteractWithDoor),
    /// `BackUpIfTooClose` (M11c1).
    BackUpIfTooClose(behaviors::back_up::BackUpIfTooClose),
    /// `StartAdmiringItemIfSeen` (M11c1).
    StartAdmiringItemIfSeen(crate::entity::mob::kinds::piglin_ai::StartAdmiringItemIfSeen),
    /// `StopAdmiringIfItemTooFarAway` (M11c1).
    StopAdmiringIfItemTooFarAway(
        crate::entity::mob::kinds::piglin_ai::StopAdmiringIfItemTooFarAway,
    ),
    /// `StopAdmiringIfTiredOfTryingToReachItem` (M11c1).
    StopAdmiringIfTiredOfTryingToReachItem(
        crate::entity::mob::kinds::piglin_ai::StopAdmiringIfTiredOfTryingToReachItem,
    ),
    /// `StopHoldingItemIfNoLongerAdmiring` (M11c1).
    StopHoldingItemIfNoLongerAdmiring(
        crate::entity::mob::kinds::piglin_ai::StopHoldingItemIfNoLongerAdmiring,
    ),
    /// `StartCelebratingIfTargetDead` (M11c1).
    StartCelebratingIfTargetDead(
        crate::entity::mob::kinds::piglin_ai::StartCelebratingIfTargetDead,
    ),
    /// `RememberIfHoglinWasKilled` (M11c1).
    RememberIfHoglinWasKilled(crate::entity::mob::kinds::piglin_ai::RememberIfHoglinWasKilled),
    /// `StartHuntingHoglin` (M11c1).
    StartHuntingHoglin(crate::entity::mob::kinds::piglin_ai::StartHuntingHoglin),
    /// `GoToTargetLocation` (M11c1).
    GoToTargetLocation(crate::entity::mob::kinds::piglin_ai::GoToTargetLocation),
    /// `StrollToPoi` (M11c1).
    StrollToPoi(crate::entity::mob::kinds::piglin_brute_ai::StrollToPoi),
    /// `StrollAroundPoi` (M11c1).
    StrollAroundPoi(crate::entity::mob::kinds::piglin_brute_ai::StrollAroundPoi),
    /// `TriggerGate.triggerOneShuffled(weighted)` (M11c1 PG): the one-shots shuffled (`G`), the
    /// first that runs ends it; it always succeeds.
    TriggerOneShuffled(Vec<(OneShotKind, i32)>),
    /// `BehaviorBuilder.triggerIf(body -> true)` (M11c1 PG): always runs.
    Always,
    /// `TryFindLand` (M11d FR).
    TryFindLand(behaviors::frog::TryFindLand),
    /// `TryFindLandNearLiquid` (M11d FR).
    TryFindLandNearLiquid(behaviors::frog::TryFindLandNearLiquid),
    /// `TryLaySpawnOnFluidNearLand` (M11d FR).
    TryLaySpawnOnFluidNearLand(behaviors::frog::TryLaySpawnOnFluidNearLand),
    /// `ValidatePlayDead` (M11d AX).
    AxolotlValidatePlayDead(crate::entity::mob::kinds::axolotl::ai::ValidatePlayDead),
    /// `TryFindWater` (M11d AX).
    AxolotlTryFindWater(crate::entity::mob::kinds::axolotl::ai::TryFindWater),
    /// `ShootWhenStuck` (M11c2 BR).
    BreezeShootWhenStuck(breeze_ai::ShootWhenStuck),
    /// A warden one-shot (M11c2 WD).
    Warden(warden_ai::WardenOneShot),
    /// `StayCloseToTarget` (M11d AL).
    StayCloseToTarget(behaviors::allay::StayCloseToTarget),
}

impl BehaviorKind {
    /// The vanilla class name (trace lines and tests).
    pub fn java_name(&self) -> &'static str {
        match self {
            Self::Swim(_) => "Swim",
            Self::AnimalPanic(_) => "AnimalPanic",
            Self::LookAtTargetSink(_) => "LookAtTargetSink",
            Self::MoveToTargetSink(_) => "MoveToTargetSink",
            Self::CountDownCooldownTicks(_) => "CountDownCooldownTicks",
            Self::AnimalMakeLove(_) => "AnimalMakeLove",
            Self::FollowTemptation(_) => "FollowTemptation",
            Self::RandomLookAround(_) => "RandomLookAround",
            Self::DoNothing(_) => "DoNothing",
            Self::ArmadilloBallUp(_) => "ArmadilloBallUp",
            Self::CamelPanic(_) => "CamelPanic",
            Self::CamelRandomSitting(_) => "RandomSitting",
            Self::Croak(_) => "Croak",
            Self::LongJumpMidJump(_) => "LongJumpMidJump",
            Self::LongJumpToPreferredBlock(_) => "LongJumpToPreferredBlock",
            Self::ShootTongue(_) => "ShootTongue",
            Self::Villager(kind) => kind.name(),
            Self::AxolotlPlayDead(_) => "PlayDead",
            Self::SnifferSearching(_) => "Searching",
            Self::SnifferDigging(_) => "Digging",
            Self::SnifferFinishedDigging(_) => "FinishedDigging",
            Self::SnifferFeelingHappy(_) => "FeelingHappy",
            Self::SnifferScenting(_) => "Scenting",
            Self::SnifferSniffing(_) => "Sniffing",
            Self::PrepareRamNearestTarget(_) => "PrepareRamNearestTarget",
            Self::RamTarget(_) => "RamTarget",
            Self::GoAndGiveItemsToTarget(_) => "GoAndGiveItemsToTarget",
            Self::CopperGolemTransport(_) => "TransportItemsBetweenContainers",
            Self::CrossbowAttack(_) => "CrossbowAttack",
            Self::SpearApproach(_) => "SpearApproach",
            Self::SpearAttack(_) => "SpearAttack",
            Self::SpearRetreat(_) => "SpearRetreat",
            Self::ChargeAttack(_) => "ChargeAttack",
            Self::BreezeSlideToTargetSink(_) => "SlideToTargetSink",
            Self::BreezeShoot(_) => "Shoot",
            Self::BreezeLongJump(_) => "LongJump",
            Self::BreezeSlide(_) => "Slide",
            Self::Warden(b) => b.java_name(),
        }
    }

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
            Self::CamelPanic(b) => b.entry_condition(),
            Self::CamelRandomSitting(b) => b.entry_condition(),
            Self::Croak(b) => b.entry_condition(),
            Self::LongJumpMidJump(b) => b.entry_condition(),
            Self::LongJumpToPreferredBlock(b) => b.entry_condition(),
            Self::ShootTongue(b) => b.entry_condition(),
            Self::Villager(kind) => kind.entry_condition(),
            Self::AxolotlPlayDead(b) => b.entry_condition(),
            Self::SnifferSearching(b) => b.entry_condition(),
            Self::SnifferDigging(b) => b.entry_condition(),
            Self::SnifferFinishedDigging(b) => b.entry_condition(),
            Self::SnifferFeelingHappy(b) => b.entry_condition(),
            Self::SnifferScenting(b) => b.entry_condition(),
            Self::SnifferSniffing(b) => b.entry_condition(),
            Self::PrepareRamNearestTarget(b) => b.entry_condition(),
            Self::RamTarget(b) => b.entry_condition(),
            Self::GoAndGiveItemsToTarget(b) => b.entry_condition(),
            Self::CopperGolemTransport(b) => b.entry_condition(),
            Self::CrossbowAttack(b) => b.entry_condition(),
            Self::SpearApproach(b) => b.entry_condition(),
            Self::SpearAttack(b) => b.entry_condition(),
            Self::SpearRetreat(b) => b.entry_condition(),
            Self::ChargeAttack(b) => b.entry_condition(),
            Self::BreezeSlideToTargetSink(b) => b.entry_condition(),
            Self::BreezeShoot(b) => b.entry_condition(),
            Self::BreezeLongJump(b) => b.entry_condition(),
            Self::BreezeSlide(b) => b.entry_condition(),
            Self::Warden(b) => b.entry_condition(),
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
            Self::CamelPanic(b) => b.check_extra_start_conditions(cx, memories),
            Self::CamelRandomSitting(b) => b.check_extra_start_conditions(cx, memories),
            Self::Croak(b) => b.check_extra_start_conditions(cx, memories),
            Self::LongJumpMidJump(b) => b.check_extra_start_conditions(cx, memories),
            Self::LongJumpToPreferredBlock(b) => b.check_extra_start_conditions(cx, memories),
            Self::ShootTongue(b) => b.check_extra_start_conditions(cx, memories),
            Self::Villager(kind) => kind.check_extra(cx, memories),
            Self::AxolotlPlayDead(b) => b.check_extra_start_conditions(cx, memories),
            Self::SnifferSearching(b) => b.check_extra_start_conditions(cx, memories),
            Self::SnifferDigging(b) => b.check_extra_start_conditions(cx, memories),
            Self::SnifferFinishedDigging(b) => b.check_extra_start_conditions(cx, memories),
            Self::SnifferFeelingHappy(b) => b.check_extra_start_conditions(cx, memories),
            Self::SnifferScenting(b) => b.check_extra_start_conditions(cx, memories),
            Self::SnifferSniffing(b) => b.check_extra_start_conditions(cx, memories),
            Self::PrepareRamNearestTarget(b) => b.check_extra_start_conditions(cx, memories),
            Self::RamTarget(b) => b.check_extra_start_conditions(cx, memories),
            Self::GoAndGiveItemsToTarget(b) => b.check_extra_start_conditions(cx, memories),
            Self::CopperGolemTransport(b) => b.check_extra_start_conditions(cx, memories),
            Self::CrossbowAttack(b) => b.check_extra_start_conditions(cx, memories),
            Self::SpearApproach(b) => b.check_extra_start_conditions(cx, memories),
            Self::SpearAttack(b) => b.check_extra_start_conditions(cx, memories),
            Self::SpearRetreat(b) => b.check_extra_start_conditions(cx, memories),
            Self::ChargeAttack(b) => b.check_extra_start_conditions(cx, memories),
            Self::BreezeSlideToTargetSink(b) => b.check_extra_start_conditions(cx, memories),
            Self::BreezeShoot(b) => b.check_extra_start_conditions(cx, memories),
            Self::BreezeLongJump(b) => b.check_extra_start_conditions(cx, memories),
            Self::BreezeSlide(b) => b.check_extra_start_conditions(cx, memories),
            Self::Warden(b) => b.check_extra_start_conditions(cx, memories),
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
            Self::CamelPanic(b) => b.start(cx, memories, time),
            Self::CamelRandomSitting(b) => b.start(cx, memories, time),
            Self::Croak(b) => b.start(cx, memories, time),
            Self::LongJumpMidJump(b) => b.start(cx, memories, time),
            Self::LongJumpToPreferredBlock(b) => b.start(cx, memories, time),
            Self::ShootTongue(b) => b.start(cx, memories, time),
            Self::Villager(kind) => kind.start(cx, memories, time),
            Self::AxolotlPlayDead(b) => b.start(cx, memories, time),
            Self::SnifferSearching(b) => b.start(cx, memories, time),
            Self::SnifferDigging(b) => b.start(cx, memories, time),
            Self::SnifferFinishedDigging(b) => b.start(cx, memories, time),
            Self::SnifferFeelingHappy(b) => b.start(cx, memories, time),
            Self::SnifferScenting(b) => b.start(cx, memories, time),
            Self::SnifferSniffing(b) => b.start(cx, memories, time),
            Self::PrepareRamNearestTarget(b) => b.start(cx, memories, time),
            Self::RamTarget(b) => b.start(cx, memories, time),
            Self::GoAndGiveItemsToTarget(b) => b.start(cx, memories, time),
            Self::CopperGolemTransport(b) => b.start(cx, memories, time),
            Self::CrossbowAttack(b) => b.start(cx, memories, time),
            Self::SpearApproach(b) => b.start(cx, memories, time),
            Self::SpearAttack(b) => b.start(cx, memories, time),
            Self::SpearRetreat(b) => b.start(cx, memories, time),
            Self::ChargeAttack(b) => b.start(cx, memories, time),
            Self::BreezeSlideToTargetSink(b) => b.start(cx, memories, time),
            Self::BreezeShoot(b) => b.start(cx, memories, time),
            Self::BreezeLongJump(b) => b.start(cx, memories, time),
            Self::BreezeSlide(b) => b.start(cx, memories, time),
            Self::Warden(b) => b.start(cx, memories, time),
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
            Self::CamelPanic(b) => b.can_still_use(cx, memories, time),
            Self::CamelRandomSitting(b) => b.can_still_use(cx, memories, time),
            Self::Croak(b) => b.can_still_use(cx, memories, time),
            Self::LongJumpMidJump(b) => b.can_still_use(cx, memories, time),
            Self::LongJumpToPreferredBlock(b) => b.can_still_use(cx, memories, time),
            Self::ShootTongue(b) => b.can_still_use(cx, memories, time),
            Self::Villager(kind) => kind.can_still_use(cx, memories, time),
            Self::AxolotlPlayDead(b) => b.can_still_use(cx, memories, time),
            Self::SnifferSearching(b) => b.can_still_use(cx, memories, time),
            Self::SnifferDigging(b) => b.can_still_use(cx, memories, time),
            Self::SnifferFinishedDigging(b) => b.can_still_use(cx, memories, time),
            Self::SnifferFeelingHappy(b) => b.can_still_use(cx, memories, time),
            Self::SnifferScenting(b) => b.can_still_use(cx, memories, time),
            Self::SnifferSniffing(b) => b.can_still_use(cx, memories, time),
            Self::PrepareRamNearestTarget(b) => b.can_still_use(cx, memories, time),
            Self::RamTarget(b) => b.can_still_use(cx, memories, time),
            Self::GoAndGiveItemsToTarget(b) => b.can_still_use(cx, memories, time),
            Self::CopperGolemTransport(b) => b.can_still_use(cx, memories, time),
            Self::CrossbowAttack(b) => b.can_still_use(cx, memories, time),
            Self::SpearApproach(b) => b.can_still_use(cx, memories, time),
            Self::SpearAttack(b) => b.can_still_use(cx, memories, time),
            Self::SpearRetreat(b) => b.can_still_use(cx, memories, time),
            Self::ChargeAttack(b) => b.can_still_use(cx, memories, time),
            Self::BreezeSlideToTargetSink(b) => b.can_still_use(cx, memories, time),
            Self::BreezeShoot(b) => b.can_still_use(cx, memories, time),
            Self::BreezeLongJump(b) => b.can_still_use(cx, memories, time),
            Self::BreezeSlide(b) => b.can_still_use(cx, memories, time),
            Self::Warden(b) => b.can_still_use(cx, memories, time),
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
            Self::CamelPanic(b) => b.tick(cx, memories, time),
            Self::CamelRandomSitting(b) => b.tick(cx, memories, time),
            Self::Croak(b) => b.tick(cx, memories, time),
            Self::LongJumpMidJump(b) => b.tick(cx, memories, time),
            Self::LongJumpToPreferredBlock(b) => b.tick(cx, memories, time),
            Self::ShootTongue(b) => b.tick(cx, memories, time),
            Self::Villager(kind) => kind.tick(cx, memories, time),
            Self::AxolotlPlayDead(b) => b.tick(cx, memories, time),
            Self::SnifferSearching(b) => b.tick(cx, memories, time),
            Self::SnifferDigging(b) => b.tick(cx, memories, time),
            Self::SnifferFinishedDigging(b) => b.tick(cx, memories, time),
            Self::SnifferFeelingHappy(b) => b.tick(cx, memories, time),
            Self::SnifferScenting(b) => b.tick(cx, memories, time),
            Self::SnifferSniffing(b) => b.tick(cx, memories, time),
            Self::PrepareRamNearestTarget(b) => b.tick(cx, memories, time),
            Self::RamTarget(b) => b.tick(cx, memories, time),
            Self::GoAndGiveItemsToTarget(b) => b.tick(cx, memories, time),
            Self::CopperGolemTransport(b) => b.tick(cx, memories, time),
            Self::CrossbowAttack(b) => b.tick(cx, memories, time),
            Self::SpearApproach(b) => b.tick(cx, memories, time),
            Self::SpearAttack(b) => b.tick(cx, memories, time),
            Self::SpearRetreat(b) => b.tick(cx, memories, time),
            Self::ChargeAttack(b) => b.tick(cx, memories, time),
            Self::BreezeSlideToTargetSink(b) => b.tick(cx, memories, time),
            Self::BreezeShoot(b) => b.tick(cx, memories, time),
            Self::BreezeLongJump(b) => b.tick(cx, memories, time),
            Self::BreezeSlide(b) => b.tick(cx, memories, time),
            Self::Warden(b) => b.tick(cx, memories, time),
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
            Self::CamelPanic(b) => b.stop(cx, memories, time),
            Self::CamelRandomSitting(b) => b.stop(cx, memories, time),
            Self::Croak(b) => b.stop(cx, memories, time),
            Self::LongJumpMidJump(b) => b.stop(cx, memories, time),
            Self::LongJumpToPreferredBlock(b) => b.stop(cx, memories, time),
            Self::ShootTongue(b) => b.stop(cx, memories, time),
            Self::Villager(kind) => kind.stop(cx, memories, time),
            Self::AxolotlPlayDead(b) => b.stop(cx, memories, time),
            Self::SnifferSearching(b) => b.stop(cx, memories, time),
            Self::SnifferDigging(b) => b.stop(cx, memories, time),
            Self::SnifferFinishedDigging(b) => b.stop(cx, memories, time),
            Self::SnifferFeelingHappy(b) => b.stop(cx, memories, time),
            Self::SnifferScenting(b) => b.stop(cx, memories, time),
            Self::SnifferSniffing(b) => b.stop(cx, memories, time),
            Self::PrepareRamNearestTarget(b) => b.stop(cx, memories, time),
            Self::RamTarget(b) => b.stop(cx, memories, time),
            Self::GoAndGiveItemsToTarget(b) => b.stop(cx, memories, time),
            Self::CopperGolemTransport(b) => b.stop(cx, memories, time),
            Self::CrossbowAttack(b) => b.stop(cx, memories, time),
            Self::SpearApproach(b) => b.stop(cx, memories, time),
            Self::SpearAttack(b) => b.stop(cx, memories, time),
            Self::SpearRetreat(b) => b.stop(cx, memories, time),
            Self::ChargeAttack(b) => b.stop(cx, memories, time),
            Self::BreezeSlideToTargetSink(b) => b.stop(cx, memories, time),
            Self::BreezeShoot(b) => b.stop(cx, memories, time),
            Self::BreezeLongJump(b) => b.stop(cx, memories, time),
            Self::BreezeSlide(b) => b.stop(cx, memories, time),
            Self::Warden(b) => b.stop(cx, memories, time),
        }
    }
}

impl OneShotKind {
    /// The vanilla class name (trace lines and tests).
    pub fn java_name(&self) -> &'static str {
        match self {
            Self::Villager(kind) => kind.name(),
            Self::SetEntityLookTargetSometimes(_) => "SetEntityLookTargetSometimes",
            Self::BabyFollowAdult(_) => "BabyFollowAdult",
            Self::RandomStroll(_) => "RandomStroll",
            Self::SetWalkTargetFromLookTarget(_) => "SetWalkTargetFromLookTarget",
            Self::ArmadilloRollingOut => "ArmadilloRollingOut",
            Self::TriggerIf(_, inner) => inner.java_name(),
            Self::StartAttacking(_) => "StartAttacking",
            Self::StopAttackingIfTargetInvalid(_) => "StopAttackingIfTargetInvalid",
            Self::MeleeAttack(_) => "MeleeAttack",
            Self::SetWalkTargetFromAttackTargetIfTargetOutOfReach(_) => {
                "SetWalkTargetFromAttackTargetIfTargetOutOfReach"
            }
            Self::SetWalkTargetAwayFrom(_) => "SetWalkTargetAwayFrom",
            Self::EraseMemoryIf(_) => "EraseMemoryIf",
            Self::CopyMemoryWithExpiry(_) => "CopyMemoryWithExpiry",
            Self::BecomePassiveIfMemoryPresent(_) => "BecomePassiveIfMemoryPresent",
            Self::StopBeingAngryIfTargetDead(_) => "StopBeingAngryIfTargetDead",
            Self::GoToWantedItem(_) => "GoToWantedItem",
            Self::Mount(_) => "Mount",
            Self::DismountOrSkipMounting(_) => "DismountOrSkipMounting",
            Self::SetEntityLookTarget(_) => "SetEntityLookTarget",
            Self::SetLookAndInteract(_) => "SetLookAndInteract",
            Self::InteractWith(_) => "InteractWith",
            Self::InteractWithDoor(_) => "InteractWithDoor",
            Self::BackUpIfTooClose(_) => "BackUpIfTooClose",
            Self::StartAdmiringItemIfSeen(_) => "StartAdmiringItemIfSeen",
            Self::StopAdmiringIfItemTooFarAway(_) => "StopAdmiringIfItemTooFarAway",
            Self::StopAdmiringIfTiredOfTryingToReachItem(_) => {
                "StopAdmiringIfTiredOfTryingToReachItem"
            }
            Self::StopHoldingItemIfNoLongerAdmiring(_) => "StopHoldingItemIfNoLongerAdmiring",
            Self::StartCelebratingIfTargetDead(_) => "StartCelebratingIfTargetDead",
            Self::RememberIfHoglinWasKilled(_) => "RememberIfHoglinWasKilled",
            Self::StartHuntingHoglin(_) => "StartHuntingHoglin",
            Self::GoToTargetLocation(_) => "GoToTargetLocation",
            Self::StrollToPoi(_) => "StrollToPoi",
            Self::StrollAroundPoi(_) => "StrollAroundPoi",
            Self::TriggerOneShuffled(_) => "TriggerGate",
            Self::Always => "BehaviorBuilder",
            Self::TryFindLand(_) => "TryFindLand",
            Self::TryFindLandNearLiquid(_) => "TryFindLandNearLiquid",
            Self::TryLaySpawnOnFluidNearLand(_) => "TryLaySpawnOnFluidNearLand",
            Self::AxolotlValidatePlayDead(_) => "ValidatePlayDead",
            Self::AxolotlTryFindWater(_) => "TryFindWater",
            Self::BreezeShootWhenStuck(_) => "ShootWhenStuck",
            Self::Warden(b) => b.java_name(),
            Self::StayCloseToTarget(_) => "StayCloseToTarget",
        }
    }

    /// `trigger`: whether the one-shot ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) -> bool {
        match self {
            Self::Villager(kind) => kind.trigger(cx, memories, time),
            Self::SetEntityLookTargetSometimes(b) => b.trigger(cx, memories, time),
            Self::BabyFollowAdult(b) => b.trigger(cx, memories, time),
            Self::RandomStroll(b) => b.trigger(cx, memories, time),
            Self::SetWalkTargetFromLookTarget(b) => b.trigger(cx, memories, time),
            Self::ArmadilloRollingOut => armadillo::rolling_out_trigger(cx, memories, time),
            Self::TriggerIf(predicate, inner) => {
                predicate.test(cx, memories) && inner.trigger(cx, memories, time)
            }
            Self::StartAttacking(b) => b.trigger(cx, memories, time),
            Self::StopAttackingIfTargetInvalid(b) => b.trigger(cx, memories, time),
            Self::MeleeAttack(b) => b.trigger(cx, memories, time),
            Self::SetWalkTargetFromAttackTargetIfTargetOutOfReach(b) => {
                b.trigger(cx, memories, time)
            }
            Self::SetWalkTargetAwayFrom(b) => b.trigger(cx, memories, time),
            Self::EraseMemoryIf(b) => b.trigger(cx, memories, time),
            Self::CopyMemoryWithExpiry(b) => b.trigger(cx, memories, time),
            Self::BecomePassiveIfMemoryPresent(b) => b.trigger(cx, memories, time),
            Self::StopBeingAngryIfTargetDead(b) => b.trigger(cx, memories, time),
            Self::GoToWantedItem(b) => b.trigger(cx, memories, time),
            Self::Mount(b) => b.trigger(cx, memories, time),
            Self::DismountOrSkipMounting(b) => b.trigger(cx, memories, time),
            Self::SetEntityLookTarget(b) => b.trigger(cx, memories, time),
            Self::SetLookAndInteract(b) => b.trigger(cx, memories, time),
            Self::InteractWith(b) => b.trigger(cx, memories, time),
            Self::InteractWithDoor(b) => b.trigger(cx, memories, time),
            Self::BackUpIfTooClose(b) => b.trigger(cx, memories, time),
            Self::StartAdmiringItemIfSeen(b) => b.trigger(cx, memories, time),
            Self::StopAdmiringIfItemTooFarAway(b) => b.trigger(cx, memories, time),
            Self::StopAdmiringIfTiredOfTryingToReachItem(b) => b.trigger(cx, memories, time),
            Self::StopHoldingItemIfNoLongerAdmiring(b) => b.trigger(cx, memories, time),
            Self::StartCelebratingIfTargetDead(b) => b.trigger(cx, memories, time),
            Self::RememberIfHoglinWasKilled(b) => b.trigger(cx, memories, time),
            Self::StartHuntingHoglin(b) => b.trigger(cx, memories, time),
            Self::GoToTargetLocation(b) => b.trigger(cx, memories, time),
            Self::StrollToPoi(b) => b.trigger(cx, memories, time),
            Self::StrollAroundPoi(b) => b.trigger(cx, memories, time),
            Self::TriggerOneShuffled(entries) => {
                shuffle(entries, cx.mob.g());
                for (entry, _) in entries.iter_mut() {
                    if entry.trigger(cx, memories, time) {
                        break;
                    }
                }
                true
            }
            Self::Always => true,
            Self::TryFindLand(b) => b.trigger(cx, memories, time),
            Self::TryFindLandNearLiquid(b) => b.trigger(cx, memories, time),
            Self::TryLaySpawnOnFluidNearLand(b) => b.trigger(cx, memories, time),
            Self::AxolotlValidatePlayDead(b) => b.trigger(cx, memories, time),
            Self::AxolotlTryFindWater(b) => b.trigger(cx, memories, time),
            Self::BreezeShootWhenStuck(b) => b.trigger(cx, memories, time),
            Self::Warden(b) => b.trigger(cx, memories, time),
            Self::StayCloseToTarget(b) => b.trigger(cx, memories, time),
        }
    }
}

impl OneShotKind {
    /// The memories the one-shot's `BehaviorBuilder` accessors read (`getRequiredMemories`:
    /// they are registered when the brain is built), given to `register`. M11c1 HG: the
    /// behaviors whose memories are parameters register their own.
    pub fn required_memories(&self, register: &mut dyn FnMut(MemoryId)) {
        match self {
            Self::Villager(kind) => kind.required_memories(register),
            Self::InteractWith(b) => b.register(register),
            Self::StrollToPoi(b) => b.register(register),
            Self::StrollAroundPoi(b) => b.register(register),
            Self::SetWalkTargetAwayFrom(b) => b.register(register),
            Self::EraseMemoryIf(b) => b.register(register),
            Self::CopyMemoryWithExpiry(b) => b.register(register),
            Self::BecomePassiveIfMemoryPresent(b) => b.register(register),
            Self::TriggerIf(_, inner) => inner.required_memories(register),
            Self::TriggerOneShuffled(entries) => {
                for (entry, _) in entries {
                    entry.required_memories(register);
                }
            }
            Self::TryFindLand(_) => {
                for &memory in behaviors::frog::TryFindLand::REQUIRED {
                    register(memory);
                }
            }
            Self::TryFindLandNearLiquid(_) => {
                for &memory in behaviors::frog::TryFindLandNearLiquid::REQUIRED {
                    register(memory);
                }
            }
            Self::TryLaySpawnOnFluidNearLand(_) => {
                for &memory in behaviors::frog::TryLaySpawnOnFluidNearLand::REQUIRED {
                    register(memory);
                }
            }
            Self::Warden(b) => b.required_memories(register),
            _ => {
                for &memory in self.static_required() {
                    register(memory);
                }
            }
        }
    }

    /// The fixed memories of the one-shots whose accessors name no parameter.
    fn static_required(&self) -> &'static [MemoryId] {
        match self {
            Self::SetEntityLookTargetSometimes(_) => {
                &[MemoryId::LookTarget, MemoryId::NearestVisibleLivingEntities]
            }
            Self::BabyFollowAdult(_) => &[
                MemoryId::NearestVisibleAdult,
                MemoryId::LookTarget,
                MemoryId::WalkTarget,
            ],
            Self::RandomStroll(_) => &[MemoryId::WalkTarget],
            Self::SetWalkTargetFromLookTarget(_) => &[MemoryId::WalkTarget, MemoryId::LookTarget],
            Self::ArmadilloRollingOut => &[MemoryId::DangerDetectedRecently],
            Self::StartAttacking(_) => behaviors::combat::StartAttacking::REQUIRED,
            Self::StopAttackingIfTargetInvalid(_) => behaviors::combat::StopAttackingIfTargetInvalid::REQUIRED,
            Self::MeleeAttack(_) => behaviors::combat::MeleeAttack::REQUIRED,
            Self::SetWalkTargetFromAttackTargetIfTargetOutOfReach(_) => behaviors::combat::SetWalkTargetFromAttackTargetIfTargetOutOfReach::REQUIRED,
            Self::Villager(_)
            | Self::SetWalkTargetAwayFrom(_)
            | Self::EraseMemoryIf(_)
            | Self::CopyMemoryWithExpiry(_)
            | Self::BecomePassiveIfMemoryPresent(_)
            | Self::TriggerIf(..)
            | Self::TriggerOneShuffled(_)
            | Self::InteractWith(_)
            | Self::Warden(_)
            | Self::Always => &[],
            Self::StopBeingAngryIfTargetDead(_) => behaviors::anger::StopBeingAngryIfTargetDead::REQUIRED,
            Self::GoToWantedItem(_) => behaviors::items::GoToWantedItem::REQUIRED,
            Self::Mount(_) => behaviors::ride::Mount::REQUIRED,
            Self::DismountOrSkipMounting(_) => behaviors::ride::DismountOrSkipMounting::REQUIRED,
            Self::SetEntityLookTarget(_) => behaviors::interact::SetEntityLookTarget::REQUIRED,
            Self::SetLookAndInteract(_) => behaviors::interact::SetLookAndInteract::REQUIRED,
            Self::InteractWithDoor(_) => behaviors::door::InteractWithDoor::REQUIRED,
            Self::BackUpIfTooClose(_) => behaviors::back_up::BackUpIfTooClose::REQUIRED,
            Self::StartAdmiringItemIfSeen(_) => crate::entity::mob::kinds::piglin_ai::StartAdmiringItemIfSeen::REQUIRED,
            Self::StopAdmiringIfItemTooFarAway(_) => crate::entity::mob::kinds::piglin_ai::StopAdmiringIfItemTooFarAway::REQUIRED,
            Self::StopAdmiringIfTiredOfTryingToReachItem(_) => crate::entity::mob::kinds::piglin_ai::StopAdmiringIfTiredOfTryingToReachItem::REQUIRED,
            Self::StopHoldingItemIfNoLongerAdmiring(_) => crate::entity::mob::kinds::piglin_ai::StopHoldingItemIfNoLongerAdmiring::REQUIRED,
            Self::StartCelebratingIfTargetDead(_) => crate::entity::mob::kinds::piglin_ai::StartCelebratingIfTargetDead::REQUIRED,
            Self::RememberIfHoglinWasKilled(_) => crate::entity::mob::kinds::piglin_ai::RememberIfHoglinWasKilled::REQUIRED,
            Self::StartHuntingHoglin(_) => crate::entity::mob::kinds::piglin_ai::StartHuntingHoglin::REQUIRED,
            Self::GoToTargetLocation(_) => crate::entity::mob::kinds::piglin_ai::GoToTargetLocation::REQUIRED,
            Self::StrollToPoi(_) => crate::entity::mob::kinds::piglin_brute_ai::StrollToPoi::REQUIRED,
            Self::StrollAroundPoi(_) => crate::entity::mob::kinds::piglin_brute_ai::StrollAroundPoi::REQUIRED,
            Self::TryFindLand(_) => behaviors::frog::TryFindLand::REQUIRED,
            Self::TryFindLandNearLiquid(_) => behaviors::frog::TryFindLandNearLiquid::REQUIRED,
            Self::TryLaySpawnOnFluidNearLand(_) => behaviors::frog::TryLaySpawnOnFluidNearLand::REQUIRED,
            Self::AxolotlValidatePlayDead(_) => crate::entity::mob::kinds::axolotl::ai::ValidatePlayDead::REQUIRED,
            Self::AxolotlTryFindWater(_) => crate::entity::mob::kinds::axolotl::ai::TryFindWater::REQUIRED,
            Self::BreezeShootWhenStuck(_) => breeze_ai::ShootWhenStuck::REQUIRED,
            Self::StayCloseToTarget(_) => &[MemoryId::LookTarget, MemoryId::WalkTarget],
        }
    }
}

/// The six methods of a timed leaf (`Behavior`'s overridable part), as [`Timed`] drives
/// them. [`BehaviorKind`] implements it through its dispatch.
pub trait LeafBehavior {
    /// `entryCondition`.
    fn leaf_entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)];
    /// `checkExtraStartConditions`.
    fn leaf_check_extra(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories) -> bool;
    /// `start`.
    fn leaf_start(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64);
    /// `canStillUse`.
    fn leaf_can_still_use(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
        time: i64,
    ) -> bool;
    /// `tick`.
    fn leaf_tick(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64);
    /// `stop`.
    fn leaf_stop(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64);
    /// `stop` with whether the duration ran out (`Behavior.timedOut`), for the leaves whose
    /// stop depends on it (M11d SN). Defaults to [`Self::leaf_stop`].
    fn leaf_stop_timed(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
        time: i64,
        timed_out: bool,
    ) {
        let _ = timed_out;
        self.leaf_stop(cx, memories, time);
    }
}

impl LeafBehavior for BehaviorKind {
    fn leaf_entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        self.entry_condition()
    }

    fn leaf_check_extra(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories) -> bool {
        self.check_extra_start_conditions(cx, memories)
    }

    fn leaf_start(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        self.start(cx, memories, time);
    }

    fn leaf_can_still_use(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
        time: i64,
    ) -> bool {
        self.can_still_use(cx, memories, time)
    }

    fn leaf_tick(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        self.tick(cx, memories, time);
    }

    fn leaf_stop(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        self.stop(cx, memories, time);
    }

    fn leaf_stop_timed(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
        time: i64,
        timed_out: bool,
    ) {
        match self {
            Self::SnifferDigging(b) => return b.stop_with(cx, memories, timed_out),
            Self::SnifferFinishedDigging(b) => return b.stop_with(cx, memories, timed_out),
            Self::SnifferSniffing(b) => return b.stop_with(cx, memories, timed_out),
            _ => {}
        }
        self.stop(cx, memories, time);
    }
}

/// `Behavior.DEFAULT_DURATION`.
pub const DEFAULT_DURATION: i32 = 60;

impl<T> Timed<T> {
    /// A stopped leaf lasting between `min_duration` and `max_duration` ticks
    /// (`Behavior(entry, min, max)`; the one-argument form is `min == max`, the default 60).
    pub const fn new(behavior: T, min_duration: i32, max_duration: i32) -> Self {
        Self {
            behavior,
            min_duration,
            max_duration,
            status: BehaviorStatus::Stopped,
            end_timestamp: 0,
        }
    }
}

impl<T: LeafBehavior> Timed<T> {
    /// `tryStart`: entry conditions in order, the extra conditions, then the `L` duration
    /// draw and `start`.
    pub fn try_start(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) -> bool {
        if !memories.check_all(self.behavior.leaf_entry_condition())
            || !self.behavior.leaf_check_extra(cx, memories)
        {
            return false;
        }
        self.status = BehaviorStatus::Running;
        let draw = cx
            .mob
            .l()
            .next_int_bounded(self.max_duration + 1 - self.min_duration);
        self.end_timestamp = time + i64::from(self.min_duration + draw);
        self.behavior.leaf_start(cx, memories, time);
        true
    }

    /// `tickOrStop`: ticks while not timed out (`time > end`) and `canStillUse`, else stops.
    pub fn tick_or_stop(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        if time <= self.end_timestamp && self.behavior.leaf_can_still_use(cx, memories, time) {
            self.behavior.leaf_tick(cx, memories, time);
        } else {
            self.do_stop(cx, memories, time);
        }
    }

    /// `doStop`: STOPPED, then `stop`.
    pub fn do_stop(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        self.status = BehaviorStatus::Stopped;
        let timed_out = time > self.end_timestamp;
        self.behavior.leaf_stop_timed(cx, memories, time, timed_out);
    }
}

impl GateBehavior {
    /// A stopped gate (`GateBehavior(entry, exitErased, order, running, children)`).
    pub fn new(
        entry_condition: Vec<(MemoryId, MemoryStatus)>,
        exit_erased: Vec<MemoryId>,
        order: OrderPolicy,
        running: RunningPolicy,
        children: Vec<(BehaviorNode, i32)>,
    ) -> Self {
        Self {
            entry_condition,
            exit_erased,
            order,
            running,
            children,
            status: BehaviorStatus::Stopped,
        }
    }

    /// `RunOne(entry, children)`: SHUFFLED and `RUN_ONE`, nothing erased.
    pub fn run_one(
        entry_condition: Vec<(MemoryId, MemoryStatus)>,
        children: Vec<(BehaviorNode, i32)>,
    ) -> Self {
        Self::new(
            entry_condition,
            Vec::new(),
            OrderPolicy::Shuffled,
            RunningPolicy::RunOne,
            children,
        )
    }

    /// `tryStart`.
    pub fn try_start(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) -> bool {
        if !memories.check_all(&self.entry_condition) {
            return false;
        }
        self.status = BehaviorStatus::Running;
        if self.order == OrderPolicy::Shuffled {
            shuffle(&mut self.children, cx.mob.g());
        }
        for (child, _) in &mut self.children {
            if child.status() == BehaviorStatus::Stopped
                && child.try_start(cx, memories, time)
                && self.running == RunningPolicy::RunOne
            {
                break;
            }
        }
        true
    }

    /// `tickOrStop`.
    pub fn tick_or_stop(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        for (child, _) in &mut self.children {
            if child.status() == BehaviorStatus::Running {
                child.tick_or_stop(cx, memories, time);
            }
        }
        if self
            .children
            .iter()
            .all(|(child, _)| child.status() != BehaviorStatus::Running)
        {
            self.do_stop(cx, memories, time);
        }
    }

    /// `doStop`.
    pub fn do_stop(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        self.status = BehaviorStatus::Stopped;
        for (child, _) in &mut self.children {
            if child.status() == BehaviorStatus::Running {
                child.do_stop(cx, memories, time);
            }
        }
        for &memory in &self.exit_erased {
            memories.erase(memory);
        }
    }
}

/// `ShufflingList.shuffle`: one `G.nextFloat()` per entry in list order, the key
/// `-(r ^ (1 / weight))` (the exponent a float division), then a stable ascending sort.
pub fn shuffle<T>(entries: &mut Vec<(T, i32)>, g: &mut crate::util::java_random::JavaRandom) {
    let mut keyed: Vec<(f64, (T, i32))> = entries
        .drain(..)
        .map(|entry| {
            let r = f64::from(g.next_float());
            #[allow(clippy::cast_precision_loss, reason = "Java's int to float promotion")]
            let exponent = 1.0_f32 / entry.1 as f32;
            (-r.powf(f64::from(exponent)), entry)
        })
        .collect();
    keyed.sort_by(|a, b| a.0.total_cmp(&b.0));
    entries.extend(keyed.into_iter().map(|(_, entry)| entry));
}

impl BehaviorNode {
    /// A timed leaf of `kind` lasting `min_duration..=max_duration` ticks.
    pub const fn leaf(kind: BehaviorKind, min_duration: i32, max_duration: i32) -> Self {
        Self::Leaf(Timed::new(kind, min_duration, max_duration))
    }

    /// `DoNothing(min, max)`.
    pub fn do_nothing(min_duration: i32, max_duration: i32) -> Self {
        Self::leaf(
            BehaviorKind::DoNothing(behaviors::idle::DoNothing::default()),
            min_duration,
            max_duration,
        )
    }

    /// The node's status (a one-shot always reads `Stopped`, see the module docs).
    pub fn status(&self) -> BehaviorStatus {
        match self {
            Self::Leaf(leaf) => leaf.status,
            Self::OneShot(_) => BehaviorStatus::Stopped,
            Self::Gate(gate) => gate.status,
            #[cfg(test)]
            Self::Test(leaf) => leaf.status,
            #[cfg(test)]
            Self::TestOneShot(_) => BehaviorStatus::Stopped,
        }
    }

    /// `tryStart`: whether it started.
    pub fn try_start(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) -> bool {
        match self {
            Self::Leaf(leaf) => leaf.try_start(cx, memories, time),
            Self::OneShot(one_shot) => one_shot.trigger(cx, memories, time),
            Self::Gate(gate) => gate.try_start(cx, memories, time),
            #[cfg(test)]
            Self::Test(leaf) => leaf.try_start(cx, memories, time),
            #[cfg(test)]
            Self::TestOneShot(one_shot) => one_shot.trigger(memories),
        }
    }

    /// `tickOrStop` (nothing for a one-shot).
    pub fn tick_or_stop(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        match self {
            Self::Leaf(leaf) => leaf.tick_or_stop(cx, memories, time),
            Self::OneShot(_) => {}
            Self::Gate(gate) => gate.tick_or_stop(cx, memories, time),
            #[cfg(test)]
            Self::Test(leaf) => leaf.tick_or_stop(cx, memories, time),
            #[cfg(test)]
            Self::TestOneShot(_) => {}
        }
    }

    /// `doStop` (nothing for a one-shot).
    pub fn do_stop(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        match self {
            Self::Leaf(leaf) => leaf.do_stop(cx, memories, time),
            Self::OneShot(_) => {}
            Self::Gate(gate) => gate.do_stop(cx, memories, time),
            #[cfg(test)]
            Self::Test(leaf) => leaf.do_stop(cx, memories, time),
            #[cfg(test)]
            Self::TestOneShot(_) => {}
        }
    }

    /// Calls `register` for every memory the node needs (`getRequiredMemories`: a leaf's
    /// entry conditions, a one-shot's accessors, a gate's own conditions and its children's).
    pub fn required_memories(&self, register: &mut dyn FnMut(MemoryId)) {
        match self {
            Self::Leaf(leaf) => {
                for &(memory, _) in leaf.behavior.entry_condition() {
                    register(memory);
                }
            }
            Self::OneShot(one_shot) => one_shot.required_memories(register),
            Self::Gate(gate) => {
                for &(memory, _) in &gate.entry_condition {
                    register(memory);
                }
                for (child, _) in &gate.children {
                    child.required_memories(register);
                }
            }
            #[cfg(test)]
            Self::Test(leaf) => {
                for &(memory, _) in leaf.behavior.leaf_entry_condition() {
                    register(memory);
                }
            }
            #[cfg(test)]
            Self::TestOneShot(one_shot) => {
                for access in one_shot.accessors {
                    register(access.memory());
                }
            }
        }
    }
}

/// Scripted behaviors for the combinator and brain tests.
#[cfg(test)]
pub mod scripted {
    use std::sync::{Arc, Mutex};

    use super::{AiCx, LeafBehavior, Memories, MemoryId, MemoryStatus};
    use crate::entity::ai::brain::memory::Access;

    /// A shared event log: `"<name> <event>@<time>"` lines.
    pub type Log = Arc<Mutex<Vec<String>>>;

    /// A leaf whose answers are set by the test; it logs every call.
    #[derive(Debug, Clone)]
    pub struct ScriptedLeaf {
        /// The name in log lines.
        pub name: &'static str,
        /// The entry conditions.
        pub entry: &'static [(MemoryId, MemoryStatus)],
        /// What `checkExtraStartConditions` answers.
        pub can_start: bool,
        /// `canStillUse` answers this.
        pub keep: bool,
        /// The shared log.
        pub log: Log,
    }

    impl PartialEq for ScriptedLeaf {
        fn eq(&self, other: &Self) -> bool {
            self.name == other.name
        }
    }

    impl ScriptedLeaf {
        fn note(&self, event: &str, time: i64) {
            self.log
                .lock()
                .unwrap()
                .push(format!("{} {event}@{time}", self.name));
        }
    }

    impl LeafBehavior for ScriptedLeaf {
        fn leaf_entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
            self.entry
        }

        fn leaf_check_extra(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories) -> bool {
            self.can_start
        }

        fn leaf_start(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, time: i64) {
            self.note("start", time);
        }

        fn leaf_can_still_use(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) -> bool {
            self.keep
        }

        fn leaf_tick(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, time: i64) {
            self.note("tick", time);
        }

        fn leaf_stop(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, time: i64) {
            self.note("stop", time);
        }
    }

    /// A one-shot that runs when its accessors hold and then sets `sets` to `true`.
    #[derive(Debug, Clone, PartialEq)]
    pub struct ScriptedOneShot {
        /// The accessors that must hold.
        pub accessors: &'static [Access],
        /// The memory set to `true` when it runs.
        pub sets: MemoryId,
    }

    impl ScriptedOneShot {
        /// The trigger: whether it ran.
        pub fn trigger(&mut self, memories: &mut Memories) -> bool {
            if !memories.accessors(self.accessors) {
                return false;
            }
            memories.set(
                self.sets,
                crate::entity::ai::brain::memory::MemoryValue::Bool(true),
            );
            true
        }
    }
}
