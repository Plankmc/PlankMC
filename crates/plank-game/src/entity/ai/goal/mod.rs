//! Goals (M11a design §3.3 GS, D13): the flags, the goal kinds with their dispatch (SK) and
//! the tick delays. The goal structs live in the goal library's files (GL): [`movement`],
//! [`look`], [`animal`], [`combat`], [`target`], [`door`], [`block`]; the selector in
//! [`selector`] (GS).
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
    reason = "SK stub: GS fills the bodies and drops this allow"
)]

pub mod animal;
pub mod block;
pub mod combat;
pub mod door;
pub mod look;
pub mod movement;
pub mod selector;
pub mod target;

use super::AiCx;
use crate::entity::EntityRef;
use crate::entity::mob::MobCtx;
use crate::hooks::TargetReason;

/// A goal's flag set.
pub type Flags = u8;
/// `Goal.Flag.MOVE`.
pub const MOVE: Flags = 1;
/// `Goal.Flag.LOOK`.
pub const LOOK: Flags = 2;
/// `Goal.Flag.JUMP`.
pub const JUMP: Flags = 4;
/// `Goal.Flag.TARGET`.
pub const TARGET: Flags = 8;

/// One goal: a variant per goal struct (design §3.3).
#[derive(Debug, Clone, PartialEq)]
pub enum GoalKind {
    /// `FloatGoal`.
    Float(movement::FloatGoal),
    /// `PanicGoal`.
    Panic(animal::PanicGoal),
    /// `BreedGoal`.
    Breed(animal::BreedGoal),
    /// `TemptGoal`.
    Tempt(animal::TemptGoal),
    /// `FollowParentGoal`.
    FollowParent(animal::FollowParentGoal),
    /// `RandomStrollGoal`.
    RandomStroll(movement::RandomStrollGoal),
    /// `LookAtPlayerGoal`.
    LookAtPlayer(look::LookAtPlayerGoal),
    /// `RandomLookAroundGoal`.
    RandomLookAround(look::RandomLookAroundGoal),
    /// `RestrictSunGoal`.
    RestrictSun(movement::RestrictSunGoal),
    /// `FleeSunGoal`.
    FleeSun(movement::FleeSunGoal),
    /// `AvoidEntityGoal`.
    AvoidEntity(movement::AvoidEntityGoal),
    /// `MeleeAttackGoal`.
    MeleeAttack(combat::MeleeAttackGoal),
    /// `RangedBowAttackGoal`.
    RangedBowAttack(combat::RangedBowAttackGoal),
    /// `SpearUseGoal`.
    SpearUse(combat::SpearUseGoal),
    /// `MoveThroughVillageGoal`.
    MoveThroughVillage(movement::MoveThroughVillageGoal),
    /// `BreakDoorGoal`.
    BreakDoor(door::BreakDoorGoal),
    /// `RemoveBlockGoal`.
    RemoveBlock(block::RemoveBlockGoal),
    /// `HurtByTargetGoal`.
    HurtByTarget(target::HurtByTargetGoal),
    /// `NearestAttackableTargetGoal`.
    NearestAttackableTarget(target::NearestAttackableTargetGoal),
    /// A scripted goal for the selector's tests.
    #[cfg(test)]
    Scripted(ScriptedGoal),
}

impl GoalKind {
    /// The goal's flags (iterated lowest bit first).
    pub fn flags(&self) -> Flags {
        match self {
            Self::Float(goal) => goal.flags(),
            Self::Panic(goal) => goal.flags(),
            Self::Breed(goal) => goal.flags(),
            Self::Tempt(goal) => goal.flags(),
            Self::FollowParent(goal) => goal.flags(),
            Self::RandomStroll(goal) => goal.flags(),
            Self::LookAtPlayer(goal) => goal.flags(),
            Self::RandomLookAround(goal) => goal.flags(),
            Self::RestrictSun(goal) => goal.flags(),
            Self::FleeSun(goal) => goal.flags(),
            Self::AvoidEntity(goal) => goal.flags(),
            Self::MeleeAttack(goal) => goal.flags(),
            Self::RangedBowAttack(goal) => goal.flags(),
            Self::SpearUse(goal) => goal.flags(),
            Self::MoveThroughVillage(goal) => goal.flags(),
            Self::BreakDoor(goal) => goal.flags(),
            Self::RemoveBlock(goal) => goal.flags(),
            Self::HurtByTarget(goal) => goal.flags(),
            Self::NearestAttackableTarget(goal) => goal.flags(),
            #[cfg(test)]
            Self::Scripted(goal) => goal.flags(),
        }
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        match self {
            Self::Float(goal) => goal.java_name(),
            Self::Panic(goal) => goal.java_name(),
            Self::Breed(goal) => goal.java_name(),
            Self::Tempt(goal) => goal.java_name(),
            Self::FollowParent(goal) => goal.java_name(),
            Self::RandomStroll(goal) => goal.java_name(),
            Self::LookAtPlayer(goal) => goal.java_name(),
            Self::RandomLookAround(goal) => goal.java_name(),
            Self::RestrictSun(goal) => goal.java_name(),
            Self::FleeSun(goal) => goal.java_name(),
            Self::AvoidEntity(goal) => goal.java_name(),
            Self::MeleeAttack(goal) => goal.java_name(),
            Self::RangedBowAttack(goal) => goal.java_name(),
            Self::SpearUse(goal) => goal.java_name(),
            Self::MoveThroughVillage(goal) => goal.java_name(),
            Self::BreakDoor(goal) => goal.java_name(),
            Self::RemoveBlock(goal) => goal.java_name(),
            Self::HurtByTarget(goal) => goal.java_name(),
            Self::NearestAttackableTarget(goal) => goal.java_name(),
            #[cfg(test)]
            Self::Scripted(goal) => goal.java_name(),
        }
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::Float(goal) => goal.can_use(cx),
            Self::Panic(goal) => goal.can_use(cx),
            Self::Breed(goal) => goal.can_use(cx),
            Self::Tempt(goal) => goal.can_use(cx),
            Self::FollowParent(goal) => goal.can_use(cx),
            Self::RandomStroll(goal) => goal.can_use(cx),
            Self::LookAtPlayer(goal) => goal.can_use(cx),
            Self::RandomLookAround(goal) => goal.can_use(cx),
            Self::RestrictSun(goal) => goal.can_use(cx),
            Self::FleeSun(goal) => goal.can_use(cx),
            Self::AvoidEntity(goal) => goal.can_use(cx),
            Self::MeleeAttack(goal) => goal.can_use(cx),
            Self::RangedBowAttack(goal) => goal.can_use(cx),
            Self::SpearUse(goal) => goal.can_use(cx),
            Self::MoveThroughVillage(goal) => goal.can_use(cx),
            Self::BreakDoor(goal) => goal.can_use(cx),
            Self::RemoveBlock(goal) => goal.can_use(cx),
            Self::HurtByTarget(goal) => goal.can_use(cx),
            Self::NearestAttackableTarget(goal) => goal.can_use(cx),
            #[cfg(test)]
            Self::Scripted(goal) => goal.can_use(cx),
        }
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::Float(goal) => goal.can_continue(cx),
            Self::Panic(goal) => goal.can_continue(cx),
            Self::Breed(goal) => goal.can_continue(cx),
            Self::Tempt(goal) => goal.can_continue(cx),
            Self::FollowParent(goal) => goal.can_continue(cx),
            Self::RandomStroll(goal) => goal.can_continue(cx),
            Self::LookAtPlayer(goal) => goal.can_continue(cx),
            Self::RandomLookAround(goal) => goal.can_continue(cx),
            Self::RestrictSun(goal) => goal.can_continue(cx),
            Self::FleeSun(goal) => goal.can_continue(cx),
            Self::AvoidEntity(goal) => goal.can_continue(cx),
            Self::MeleeAttack(goal) => goal.can_continue(cx),
            Self::RangedBowAttack(goal) => goal.can_continue(cx),
            Self::SpearUse(goal) => goal.can_continue(cx),
            Self::MoveThroughVillage(goal) => goal.can_continue(cx),
            Self::BreakDoor(goal) => goal.can_continue(cx),
            Self::RemoveBlock(goal) => goal.can_continue(cx),
            Self::HurtByTarget(goal) => goal.can_continue(cx),
            Self::NearestAttackableTarget(goal) => goal.can_continue(cx),
            #[cfg(test)]
            Self::Scripted(goal) => goal.can_continue(cx),
        }
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        match self {
            Self::Float(goal) => goal.is_interruptable(),
            Self::Panic(goal) => goal.is_interruptable(),
            Self::Breed(goal) => goal.is_interruptable(),
            Self::Tempt(goal) => goal.is_interruptable(),
            Self::FollowParent(goal) => goal.is_interruptable(),
            Self::RandomStroll(goal) => goal.is_interruptable(),
            Self::LookAtPlayer(goal) => goal.is_interruptable(),
            Self::RandomLookAround(goal) => goal.is_interruptable(),
            Self::RestrictSun(goal) => goal.is_interruptable(),
            Self::FleeSun(goal) => goal.is_interruptable(),
            Self::AvoidEntity(goal) => goal.is_interruptable(),
            Self::MeleeAttack(goal) => goal.is_interruptable(),
            Self::RangedBowAttack(goal) => goal.is_interruptable(),
            Self::SpearUse(goal) => goal.is_interruptable(),
            Self::MoveThroughVillage(goal) => goal.is_interruptable(),
            Self::BreakDoor(goal) => goal.is_interruptable(),
            Self::RemoveBlock(goal) => goal.is_interruptable(),
            Self::HurtByTarget(goal) => goal.is_interruptable(),
            Self::NearestAttackableTarget(goal) => goal.is_interruptable(),
            #[cfg(test)]
            Self::Scripted(goal) => goal.is_interruptable(),
        }
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::Float(goal) => goal.start(cx),
            Self::Panic(goal) => goal.start(cx),
            Self::Breed(goal) => goal.start(cx),
            Self::Tempt(goal) => goal.start(cx),
            Self::FollowParent(goal) => goal.start(cx),
            Self::RandomStroll(goal) => goal.start(cx),
            Self::LookAtPlayer(goal) => goal.start(cx),
            Self::RandomLookAround(goal) => goal.start(cx),
            Self::RestrictSun(goal) => goal.start(cx),
            Self::FleeSun(goal) => goal.start(cx),
            Self::AvoidEntity(goal) => goal.start(cx),
            Self::MeleeAttack(goal) => goal.start(cx),
            Self::RangedBowAttack(goal) => goal.start(cx),
            Self::SpearUse(goal) => goal.start(cx),
            Self::MoveThroughVillage(goal) => goal.start(cx),
            Self::BreakDoor(goal) => goal.start(cx),
            Self::RemoveBlock(goal) => goal.start(cx),
            Self::HurtByTarget(goal) => goal.start(cx),
            Self::NearestAttackableTarget(goal) => goal.start(cx),
            #[cfg(test)]
            Self::Scripted(goal) => goal.start(cx),
        }
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::Float(goal) => goal.stop(cx),
            Self::Panic(goal) => goal.stop(cx),
            Self::Breed(goal) => goal.stop(cx),
            Self::Tempt(goal) => goal.stop(cx),
            Self::FollowParent(goal) => goal.stop(cx),
            Self::RandomStroll(goal) => goal.stop(cx),
            Self::LookAtPlayer(goal) => goal.stop(cx),
            Self::RandomLookAround(goal) => goal.stop(cx),
            Self::RestrictSun(goal) => goal.stop(cx),
            Self::FleeSun(goal) => goal.stop(cx),
            Self::AvoidEntity(goal) => goal.stop(cx),
            Self::MeleeAttack(goal) => goal.stop(cx),
            Self::RangedBowAttack(goal) => goal.stop(cx),
            Self::SpearUse(goal) => goal.stop(cx),
            Self::MoveThroughVillage(goal) => goal.stop(cx),
            Self::BreakDoor(goal) => goal.stop(cx),
            Self::RemoveBlock(goal) => goal.stop(cx),
            Self::HurtByTarget(goal) => goal.stop(cx),
            Self::NearestAttackableTarget(goal) => goal.stop(cx),
            #[cfg(test)]
            Self::Scripted(goal) => goal.stop(cx),
        }
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::Float(goal) => goal.tick(cx),
            Self::Panic(goal) => goal.tick(cx),
            Self::Breed(goal) => goal.tick(cx),
            Self::Tempt(goal) => goal.tick(cx),
            Self::FollowParent(goal) => goal.tick(cx),
            Self::RandomStroll(goal) => goal.tick(cx),
            Self::LookAtPlayer(goal) => goal.tick(cx),
            Self::RandomLookAround(goal) => goal.tick(cx),
            Self::RestrictSun(goal) => goal.tick(cx),
            Self::FleeSun(goal) => goal.tick(cx),
            Self::AvoidEntity(goal) => goal.tick(cx),
            Self::MeleeAttack(goal) => goal.tick(cx),
            Self::RangedBowAttack(goal) => goal.tick(cx),
            Self::SpearUse(goal) => goal.tick(cx),
            Self::MoveThroughVillage(goal) => goal.tick(cx),
            Self::BreakDoor(goal) => goal.tick(cx),
            Self::RemoveBlock(goal) => goal.tick(cx),
            Self::HurtByTarget(goal) => goal.tick(cx),
            Self::NearestAttackableTarget(goal) => goal.tick(cx),
            #[cfg(test)]
            Self::Scripted(goal) => goal.tick(cx),
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        match self {
            Self::Float(goal) => goal.requires_update_every_tick(),
            Self::Panic(goal) => goal.requires_update_every_tick(),
            Self::Breed(goal) => goal.requires_update_every_tick(),
            Self::Tempt(goal) => goal.requires_update_every_tick(),
            Self::FollowParent(goal) => goal.requires_update_every_tick(),
            Self::RandomStroll(goal) => goal.requires_update_every_tick(),
            Self::LookAtPlayer(goal) => goal.requires_update_every_tick(),
            Self::RandomLookAround(goal) => goal.requires_update_every_tick(),
            Self::RestrictSun(goal) => goal.requires_update_every_tick(),
            Self::FleeSun(goal) => goal.requires_update_every_tick(),
            Self::AvoidEntity(goal) => goal.requires_update_every_tick(),
            Self::MeleeAttack(goal) => goal.requires_update_every_tick(),
            Self::RangedBowAttack(goal) => goal.requires_update_every_tick(),
            Self::SpearUse(goal) => goal.requires_update_every_tick(),
            Self::MoveThroughVillage(goal) => goal.requires_update_every_tick(),
            Self::BreakDoor(goal) => goal.requires_update_every_tick(),
            Self::RemoveBlock(goal) => goal.requires_update_every_tick(),
            Self::HurtByTarget(goal) => goal.requires_update_every_tick(),
            Self::NearestAttackableTarget(goal) => goal.requires_update_every_tick(),
            #[cfg(test)]
            Self::Scripted(goal) => goal.requires_update_every_tick(),
        }
    }
}

/// `Goal.adjustedTickDelay(t)`: `t` when the goal updates every tick, else
/// [`reduced_tick_delay`].
pub fn adjusted_tick_delay(every_tick: bool, t: i32) -> i32 {
    t
}

/// `Goal.reducedTickDelay(t)`: half of `t`, rounded up.
pub fn reduced_tick_delay(t: i32) -> i32 {
    t
}

/// `Mob.setTarget` with the `asValidTarget` rule, the reason fix-ups and the `entity.target`
/// hook (GS; `MobCtx::set_target` delegates here): whether the target changed.
pub fn set_target(cx: &mut MobCtx<'_>, target: Option<EntityRef>, reason: TargetReason) -> bool {
    false
}

/// A goal whose answers a test scripts (the selector's tests).
#[cfg(test)]
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ScriptedGoal {
    /// The flags.
    pub flags: Flags,
    /// What `canUse` answers.
    pub can_use: bool,
    /// What `canContinueToUse` answers.
    pub can_continue: bool,
}

#[cfg(test)]
#[allow(clippy::unused_self, reason = "SK stub: GS fills the bodies")]
impl ScriptedGoal {
    fn flags(&self) -> Flags {
        self.flags
    }

    fn java_name(&self) -> &'static str {
        "ScriptedGoal"
    }

    fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.can_use
    }

    fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.can_continue
    }

    fn is_interruptable(&self) -> bool {
        true
    }

    fn start(&mut self, cx: &mut AiCx<'_, '_>) {}

    fn stop(&mut self, cx: &mut AiCx<'_, '_>) {}

    fn tick(&mut self, cx: &mut AiCx<'_, '_>) {}

    fn requires_update_every_tick(&self) -> bool {
        false
    }
}
