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
use crate::entity::mob::kinds::armadillo;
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

impl OneShotKind {
    /// The memories the one-shot's `BehaviorBuilder` accessors read (`getRequiredMemories`:
    /// they are registered when the brain is built).
    pub fn required_memories(&self) -> &'static [MemoryId] {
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
        self.behavior.leaf_stop(cx, memories, time);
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
            Self::OneShot(one_shot) => {
                for &memory in one_shot.required_memories() {
                    register(memory);
                }
            }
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
