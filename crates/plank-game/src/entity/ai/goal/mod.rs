//! Goals (M11a design §3.3 GS, D13): the flags, the goal kinds with their dispatch (SK) and
//! the tick delays. The goal structs live in the goal library's files (GL): [`movement`],
//! [`look`], [`animal`], [`combat`], [`target`], [`door`], [`block`]; the selector in
//! [`selector`] (GS).

pub mod animal;
pub mod block;
pub mod combat;
pub mod crossbow;
pub mod door;
pub mod eat_block;
pub mod feline;
pub mod flying;
pub mod look;
pub mod movement;
pub mod patrol;
pub mod raider;
pub mod ranged;
pub mod selector;
pub mod tame;
pub mod target;

use super::{AiCx, LivingFacts};
use crate::entity::EntityRef;
use crate::entity::mob::MobCtx;
use crate::hooks::{Decision, EntityTarget, Observed, TargetReason};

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
    /// ES: the enderman's own goals.
    Enderman(crate::entity::mob::kinds::enderman::EndermanGoal),
    /// ES: `AbstractCubeMob`'s goals (the slime).
    Cube(crate::entity::mob::kinds::slime::CubeGoal),
    /// `LeapAtTargetGoal` (M11b CS).
    LeapAtTarget(combat::LeapAtTargetGoal),
    /// `SwellGoal` (M11b CS, the creeper's).
    Swell(crate::entity::mob::kinds::creeper::SwellGoal),
    /// The fish goals (M11b FI): the swim, the flock follow, the pufferfish's puff.
    Fish(crate::entity::mob::kinds::fish::FishGoal),
    /// The squid's `SquidRandomMovementGoal` and `SquidFleeGoal` (M11b AQ).
    Squid(crate::entity::mob::kinds::squid::SquidGoal),
    /// `RangedAttackGoal`.
    RangedAttack(ranged::RangedAttackGoal),
    /// `EatBlockGoal`.
    EatBlock(eat_block::EatBlockGoal),
    /// `NearestHealableRaiderTargetGoal`.
    HealableRaiderTarget(raider::NearestHealableRaiderTargetGoal),
    /// `NearestAttackableWitchTargetGoal`.
    WitchAttackTarget(raider::NearestAttackableWitchTargetGoal),
    /// M11c1: The drowned's goals (ZF).
    Drowned(crate::entity::mob::kinds::drowned::DrownedGoal),
    /// M11c1: The zombified piglin's goals (ZF).
    ZombifiedPiglin(crate::entity::mob::kinds::zombified_piglin::ZombifiedPiglinGoal),
    /// M11c1: The silverfish's goals (SP).
    Silverfish(crate::entity::mob::kinds::silverfish::SilverfishGoal),
    /// M11c1: The guardians' goals (GS).
    Guardian(crate::entity::mob::kinds::guardian::GuardianGoal),
    /// M11c1: The shulker's goals (GS).
    Shulker(crate::entity::mob::kinds::shulker::ShulkerGoal),
    /// M11c1: The blaze's goals (NF).
    Blaze(crate::entity::mob::kinds::blaze::BlazeGoal),
    /// M11c1: The ghast's goals (NF).
    Ghast(crate::entity::mob::kinds::ghast::GhastGoal),
    /// M11d HG: the happy ghast's own goals (`HappyGhastFloatGoal`, `ForNonPathfinders`).
    HappyGhast(crate::entity::mob::kinds::happy_ghast::goals::HappyGhastGoal),
    /// M11c1: The strider's goals (NF).
    Strider(crate::entity::mob::kinds::strider::StriderGoal),
    /// M11c1: The phantom's goals (PH).
    Phantom(crate::entity::mob::kinds::phantom::PhantomGoal),
    /// M11c2: The wither's goals (WS).
    Wither(crate::entity::mob::kinds::wither::WitherGoal),
    /// M11c1: The vex's goals (IS).
    Vex(crate::entity::mob::kinds::vex::VexGoal),
    /// M11c1: The spellcasters' goals (IS).
    Spellcaster(crate::entity::mob::kinds::spellcaster::SpellcasterGoal),
    /// M11c1: The vindicator's goals (IP).
    Vindicator(crate::entity::mob::kinds::vindicator::VindicatorGoal),
    /// M11c1: `Raider`'s and `AbstractIllager`'s goals (IP).
    Raider(raider::RaiderGoal),
    /// M11c1: `PatrollingMonster.LongDistancePatrolGoal` (IP).
    Patrol(patrol::PatrolGoal),
    /// M11c1: `RangedCrossbowAttackGoal` (IP).
    CrossbowAttack(crossbow::CrossbowAttackGoal),
    /// M11d CT: the cat's and ocelot's own goals.
    Feline(feline::FelineGoal),
    /// M11d PR: the flying goals (`ParrotWanderGoal`, `LandOnOwnersShoulderGoal`,
    /// `FollowMobGoal`, the tamable panic).
    Flying(flying::FlyingGoal),
    /// M11d HA: the horse's own goals (`RunAroundLikeCrazy`, `RandomStand`, `MountPanic`).
    Horse(crate::entity::mob::kinds::horse::goals::HorseGoal),
    /// M11d LL: the llama's own goals (`LlamaFollowCaravan`).
    Llama(crate::entity::mob::kinds::llama::caravan::LlamaGoal),
    /// M11d FO: the fox's own goals.
    Fox(crate::entity::mob::kinds::fox::goals::FoxGoal),
    /// M11d IG: the iron golem's own goals.
    Golem(crate::entity::mob::kinds::iron_golem::GolemGoal),
    /// M11d GT: the polar bear's own goals.
    PolarBear(crate::entity::mob::kinds::polar_bear::PolarBearGoal),
    /// M11d WF: `FollowOwnerGoal`.
    FollowOwner(tame::FollowOwnerGoal),
    /// M11d WF: `SitWhenOrderedToGoal`.
    SitWhenOrderedTo(tame::SitWhenOrderedToGoal),
    /// M11d WF: `BegGoal`.
    Beg(tame::BegGoal),
    /// M11d WF: `OwnerHurtByTargetGoal`.
    OwnerHurtBy(tame::OwnerHurtByTargetGoal),
    /// M11d WF: `OwnerHurtTargetGoal`.
    OwnerHurt(tame::OwnerHurtTargetGoal),
    /// M11d WF: `NonTameRandomTargetGoal`.
    NonTameRandomTarget(tame::NonTameRandomTargetGoal),
    /// M11d WF: `ResetUniversalAngerTargetGoal`.
    ResetUniversalAnger(crate::entity::mob::anger::ResetUniversalAngerGoal),
    /// M11d TT: the turtle's own goals.
    Turtle(crate::entity::mob::kinds::turtle::goals::TurtleGoal),
    /// M11e WT: the wandering trader's own goals.
    Trader(crate::entity::mob::kinds::wandering_trader::TraderGoal),
    /// M11d RB: the rabbit's own goals.
    Rabbit(crate::entity::mob::kinds::rabbit::goals::RabbitGoal),
    /// M11d PN: the panda's own goals.
    Panda(crate::entity::mob::kinds::panda::goals::PandaGoal),
    /// M11d BE: the bee's own goals.
    Bee(crate::entity::mob::kinds::bee::goals::BeeGoal),
    /// M11d DM: the dolphin's own goals.
    Dolphin(crate::entity::mob::kinds::dolphin::DolphinGoal),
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
            Self::Enderman(goal) => goal.flags(),
            Self::Cube(goal) => goal.flags(),
            Self::LeapAtTarget(goal) => goal.flags(),
            Self::Swell(goal) => goal.flags(),
            Self::Fish(goal) => goal.flags(),
            Self::Squid(goal) => goal.flags(),
            Self::Dolphin(goal) => goal.flags(),
            Self::RangedAttack(goal) => goal.flags(),
            Self::EatBlock(goal) => goal.flags(),
            Self::HealableRaiderTarget(goal) => goal.flags(),
            Self::WitchAttackTarget(goal) => goal.flags(),
            Self::Drowned(goal) => goal.flags(),
            Self::ZombifiedPiglin(goal) => goal.flags(),
            Self::Silverfish(goal) => goal.flags(),
            Self::Guardian(goal) => goal.flags(),
            Self::Shulker(goal) => goal.flags(),
            Self::Blaze(goal) => goal.flags(),
            Self::Ghast(goal) => goal.flags(),
            Self::HappyGhast(goal) => goal.flags(),
            Self::Strider(goal) => goal.flags(),
            Self::Phantom(goal) => goal.flags(),
            Self::Wither(goal) => goal.flags(),
            Self::Vex(goal) => goal.flags(),
            Self::Spellcaster(goal) => goal.flags(),
            Self::Vindicator(goal) => goal.flags(),
            Self::Raider(goal) => goal.flags(),
            Self::Patrol(goal) => goal.flags(),
            Self::CrossbowAttack(goal) => goal.flags(),
            Self::Fox(goal) => goal.flags(),
            Self::Feline(goal) => goal.flags(),
            Self::Flying(goal) => goal.flags(),
            Self::Horse(goal) => goal.flags(),
            Self::Llama(goal) => goal.flags(),
            Self::Golem(goal) => goal.flags(),
            Self::PolarBear(goal) => goal.flags(),
            Self::FollowOwner(goal) => goal.flags(),
            Self::SitWhenOrderedTo(goal) => goal.flags(),
            Self::Beg(goal) => goal.flags(),
            Self::OwnerHurtBy(goal) => goal.flags(),
            Self::OwnerHurt(goal) => goal.flags(),
            Self::NonTameRandomTarget(goal) => goal.flags(),
            Self::ResetUniversalAnger(goal) => goal.flags(),
            Self::Turtle(goal) => goal.flags(),
            Self::Trader(goal) => goal.flags(),
            Self::Rabbit(goal) => goal.flags(),
            Self::Panda(goal) => goal.flags(),
            Self::Bee(goal) => goal.flags(),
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
            Self::Enderman(goal) => goal.java_name(),
            Self::Cube(goal) => goal.java_name(),
            Self::LeapAtTarget(goal) => goal.java_name(),
            Self::Swell(goal) => goal.java_name(),
            Self::Fish(goal) => goal.java_name(),
            Self::Squid(goal) => goal.java_name(),
            Self::Dolphin(goal) => goal.java_name(),
            Self::RangedAttack(goal) => goal.java_name(),
            Self::EatBlock(goal) => goal.java_name(),
            Self::HealableRaiderTarget(goal) => goal.java_name(),
            Self::WitchAttackTarget(goal) => goal.java_name(),
            Self::Drowned(goal) => goal.java_name(),
            Self::ZombifiedPiglin(goal) => goal.java_name(),
            Self::Silverfish(goal) => goal.java_name(),
            Self::Guardian(goal) => goal.java_name(),
            Self::Shulker(goal) => goal.java_name(),
            Self::Blaze(goal) => goal.java_name(),
            Self::Ghast(goal) => goal.java_name(),
            Self::HappyGhast(goal) => goal.java_name(),
            Self::Strider(goal) => goal.java_name(),
            Self::Phantom(goal) => goal.java_name(),
            Self::Wither(goal) => goal.java_name(),
            Self::Vex(goal) => goal.java_name(),
            Self::Spellcaster(goal) => goal.java_name(),
            Self::Vindicator(goal) => goal.java_name(),
            Self::Raider(goal) => goal.java_name(),
            Self::Patrol(goal) => goal.java_name(),
            Self::CrossbowAttack(goal) => goal.java_name(),
            Self::Fox(goal) => goal.java_name(),
            Self::Feline(goal) => goal.java_name(),
            Self::Flying(goal) => goal.java_name(),
            Self::Horse(goal) => goal.java_name(),
            Self::Llama(goal) => goal.java_name(),
            Self::Golem(goal) => goal.java_name(),
            Self::PolarBear(goal) => goal.java_name(),
            Self::FollowOwner(goal) => goal.java_name(),
            Self::SitWhenOrderedTo(goal) => goal.java_name(),
            Self::Beg(goal) => goal.java_name(),
            Self::OwnerHurtBy(goal) => goal.java_name(),
            Self::OwnerHurt(goal) => goal.java_name(),
            Self::NonTameRandomTarget(goal) => goal.java_name(),
            Self::ResetUniversalAnger(goal) => goal.java_name(),
            Self::Turtle(goal) => goal.java_name(),
            Self::Trader(goal) => goal.java_name(),
            Self::Rabbit(goal) => goal.java_name(),
            Self::Panda(goal) => goal.java_name(),
            Self::Bee(goal) => goal.java_name(),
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
            Self::Enderman(goal) => goal.can_use(cx),
            Self::Cube(goal) => goal.can_use(cx),
            Self::LeapAtTarget(goal) => goal.can_use(cx),
            Self::Swell(goal) => goal.can_use(cx),
            Self::Fish(goal) => goal.can_use(cx),
            Self::Squid(goal) => goal.can_use(cx),
            Self::Dolphin(goal) => goal.can_use(cx),
            Self::RangedAttack(goal) => goal.can_use(cx),
            Self::EatBlock(goal) => goal.can_use(cx),
            Self::HealableRaiderTarget(goal) => goal.can_use(cx),
            Self::WitchAttackTarget(goal) => goal.can_use(cx),
            Self::Drowned(goal) => goal.can_use(cx),
            Self::ZombifiedPiglin(goal) => goal.can_use(cx),
            Self::Silverfish(goal) => goal.can_use(cx),
            Self::Guardian(goal) => goal.can_use(cx),
            Self::Shulker(goal) => goal.can_use(cx),
            Self::Blaze(goal) => goal.can_use(cx),
            Self::Ghast(goal) => goal.can_use(cx),
            Self::HappyGhast(goal) => goal.can_use(cx),
            Self::Strider(goal) => goal.can_use(cx),
            Self::Phantom(goal) => goal.can_use(cx),
            Self::Wither(goal) => goal.can_use(cx),
            Self::Vex(goal) => goal.can_use(cx),
            Self::Spellcaster(goal) => goal.can_use(cx),
            Self::Vindicator(goal) => goal.can_use(cx),
            Self::Raider(goal) => goal.can_use(cx),
            Self::Patrol(goal) => goal.can_use(cx),
            Self::CrossbowAttack(goal) => goal.can_use(cx),
            Self::Fox(goal) => goal.can_use(cx),
            Self::Feline(goal) => goal.can_use(cx),
            Self::Flying(goal) => goal.can_use(cx),
            Self::Horse(goal) => goal.can_use(cx),
            Self::Llama(goal) => goal.can_use(cx),
            Self::Golem(goal) => goal.can_use(cx),
            Self::PolarBear(goal) => goal.can_use(cx),
            Self::FollowOwner(goal) => goal.can_use(cx),
            Self::SitWhenOrderedTo(goal) => goal.can_use(cx),
            Self::Beg(goal) => goal.can_use(cx),
            Self::OwnerHurtBy(goal) => goal.can_use(cx),
            Self::OwnerHurt(goal) => goal.can_use(cx),
            Self::NonTameRandomTarget(goal) => goal.can_use(cx),
            Self::ResetUniversalAnger(goal) => goal.can_use(cx),
            Self::Turtle(goal) => goal.can_use(cx),
            Self::Trader(goal) => goal.can_use(cx),
            Self::Rabbit(goal) => goal.can_use(cx),
            Self::Panda(goal) => goal.can_use(cx),
            Self::Bee(goal) => goal.can_use(cx),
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
            Self::Enderman(goal) => goal.can_continue(cx),
            Self::Cube(goal) => goal.can_continue(cx),
            Self::LeapAtTarget(goal) => goal.can_continue(cx),
            Self::Swell(goal) => goal.can_continue(cx),
            Self::Fish(goal) => goal.can_continue(cx),
            Self::Squid(goal) => goal.can_continue(cx),
            Self::Dolphin(goal) => goal.can_continue(cx),
            Self::RangedAttack(goal) => goal.can_continue(cx),
            Self::EatBlock(goal) => goal.can_continue(cx),
            Self::HealableRaiderTarget(goal) => goal.can_continue(cx),
            Self::WitchAttackTarget(goal) => goal.can_continue(cx),
            Self::Drowned(goal) => goal.can_continue(cx),
            Self::ZombifiedPiglin(goal) => goal.can_continue(cx),
            Self::Silverfish(goal) => goal.can_continue(cx),
            Self::Guardian(goal) => goal.can_continue(cx),
            Self::Shulker(goal) => goal.can_continue(cx),
            Self::Blaze(goal) => goal.can_continue(cx),
            Self::Ghast(goal) => goal.can_continue(cx),
            Self::HappyGhast(goal) => goal.can_continue(cx),
            Self::Strider(goal) => goal.can_continue(cx),
            Self::Phantom(goal) => goal.can_continue(cx),
            Self::Wither(goal) => goal.can_continue(cx),
            Self::Vex(goal) => goal.can_continue(cx),
            Self::Spellcaster(goal) => goal.can_continue(cx),
            Self::Vindicator(goal) => goal.can_continue(cx),
            Self::Raider(goal) => goal.can_continue(cx),
            Self::Patrol(goal) => goal.can_continue(cx),
            Self::CrossbowAttack(goal) => goal.can_continue(cx),
            Self::Fox(goal) => goal.can_continue(cx),
            Self::Feline(goal) => goal.can_continue(cx),
            Self::Flying(goal) => goal.can_continue(cx),
            Self::Horse(goal) => goal.can_continue(cx),
            Self::Llama(goal) => goal.can_continue(cx),
            Self::Golem(goal) => goal.can_continue(cx),
            Self::PolarBear(goal) => goal.can_continue(cx),
            Self::FollowOwner(goal) => goal.can_continue(cx),
            Self::SitWhenOrderedTo(goal) => goal.can_continue(cx),
            Self::Beg(goal) => goal.can_continue(cx),
            Self::OwnerHurtBy(goal) => goal.can_continue(cx),
            Self::OwnerHurt(goal) => goal.can_continue(cx),
            Self::NonTameRandomTarget(goal) => goal.can_continue(cx),
            Self::ResetUniversalAnger(goal) => goal.can_continue(cx),
            Self::Turtle(goal) => goal.can_continue(cx),
            Self::Trader(goal) => goal.can_continue(cx),
            Self::Rabbit(goal) => goal.can_continue(cx),
            Self::Panda(goal) => goal.can_continue(cx),
            Self::Bee(goal) => goal.can_continue(cx),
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
            Self::Enderman(goal) => goal.is_interruptable(),
            Self::Cube(goal) => goal.is_interruptable(),
            Self::LeapAtTarget(goal) => goal.is_interruptable(),
            Self::Swell(goal) => goal.is_interruptable(),
            Self::Fish(goal) => goal.is_interruptable(),
            Self::Squid(goal) => goal.is_interruptable(),
            Self::Dolphin(goal) => goal.is_interruptable(),
            Self::RangedAttack(goal) => goal.is_interruptable(),
            Self::EatBlock(goal) => goal.is_interruptable(),
            Self::HealableRaiderTarget(goal) => goal.is_interruptable(),
            Self::WitchAttackTarget(goal) => goal.is_interruptable(),
            Self::Drowned(goal) => goal.is_interruptable(),
            Self::ZombifiedPiglin(goal) => goal.is_interruptable(),
            Self::Silverfish(goal) => goal.is_interruptable(),
            Self::Guardian(goal) => goal.is_interruptable(),
            Self::Shulker(goal) => goal.is_interruptable(),
            Self::Blaze(goal) => goal.is_interruptable(),
            Self::Ghast(goal) => goal.is_interruptable(),
            Self::HappyGhast(goal) => goal.is_interruptable(),
            Self::Strider(goal) => goal.is_interruptable(),
            Self::Phantom(goal) => goal.is_interruptable(),
            Self::Wither(goal) => goal.is_interruptable(),
            Self::Vex(goal) => goal.is_interruptable(),
            Self::Spellcaster(goal) => goal.is_interruptable(),
            Self::Vindicator(goal) => goal.is_interruptable(),
            Self::Raider(goal) => goal.is_interruptable(),
            Self::Patrol(goal) => goal.is_interruptable(),
            Self::CrossbowAttack(goal) => goal.is_interruptable(),
            Self::Fox(goal) => goal.is_interruptable(),
            Self::Feline(goal) => goal.is_interruptable(),
            Self::Flying(goal) => goal.is_interruptable(),
            Self::Horse(goal) => goal.is_interruptable(),
            Self::Llama(goal) => goal.is_interruptable(),
            Self::Golem(goal) => goal.is_interruptable(),
            Self::PolarBear(goal) => goal.is_interruptable(),
            Self::FollowOwner(goal) => goal.is_interruptable(),
            Self::SitWhenOrderedTo(goal) => goal.is_interruptable(),
            Self::Beg(goal) => goal.is_interruptable(),
            Self::OwnerHurtBy(goal) => goal.is_interruptable(),
            Self::OwnerHurt(goal) => goal.is_interruptable(),
            Self::NonTameRandomTarget(goal) => goal.is_interruptable(),
            Self::ResetUniversalAnger(goal) => goal.is_interruptable(),
            Self::Turtle(goal) => goal.is_interruptable(),
            Self::Trader(goal) => goal.is_interruptable(),
            Self::Rabbit(goal) => goal.is_interruptable(),
            Self::Panda(goal) => goal.is_interruptable(),
            Self::Bee(goal) => goal.is_interruptable(),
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
            Self::Enderman(goal) => goal.start(cx),
            Self::Cube(goal) => goal.start(cx),
            Self::LeapAtTarget(goal) => goal.start(cx),
            Self::Swell(goal) => goal.start(cx),
            Self::Fish(goal) => goal.start(cx),
            Self::Squid(goal) => goal.start(cx),
            Self::Dolphin(goal) => goal.start(cx),
            Self::RangedAttack(goal) => goal.start(cx),
            Self::EatBlock(goal) => goal.start(cx),
            Self::HealableRaiderTarget(goal) => goal.start(cx),
            Self::WitchAttackTarget(goal) => goal.start(cx),
            Self::Drowned(goal) => goal.start(cx),
            Self::ZombifiedPiglin(goal) => goal.start(cx),
            Self::Silverfish(goal) => goal.start(cx),
            Self::Guardian(goal) => goal.start(cx),
            Self::Shulker(goal) => goal.start(cx),
            Self::Blaze(goal) => goal.start(cx),
            Self::Ghast(goal) => goal.start(cx),
            Self::HappyGhast(goal) => goal.start(cx),
            Self::Strider(goal) => goal.start(cx),
            Self::Phantom(goal) => goal.start(cx),
            Self::Wither(goal) => goal.start(cx),
            Self::Vex(goal) => goal.start(cx),
            Self::Spellcaster(goal) => goal.start(cx),
            Self::Vindicator(goal) => goal.start(cx),
            Self::Raider(goal) => goal.start(cx),
            Self::Patrol(goal) => goal.start(cx),
            Self::CrossbowAttack(goal) => goal.start(cx),
            Self::Fox(goal) => goal.start(cx),
            Self::Feline(goal) => goal.start(cx),
            Self::Flying(goal) => goal.start(cx),
            Self::Horse(goal) => goal.start(cx),
            Self::Llama(goal) => goal.start(cx),
            Self::Golem(goal) => goal.start(cx),
            Self::PolarBear(goal) => goal.start(cx),
            Self::FollowOwner(goal) => goal.start(cx),
            Self::SitWhenOrderedTo(goal) => goal.start(cx),
            Self::Beg(goal) => goal.start(cx),
            Self::OwnerHurtBy(goal) => goal.start(cx),
            Self::OwnerHurt(goal) => goal.start(cx),
            Self::NonTameRandomTarget(goal) => goal.start(cx),
            Self::ResetUniversalAnger(goal) => goal.start(cx),
            Self::Turtle(goal) => goal.start(cx),
            Self::Trader(goal) => goal.start(cx),
            Self::Rabbit(goal) => goal.start(cx),
            Self::Panda(goal) => goal.start(cx),
            Self::Bee(goal) => goal.start(cx),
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
            Self::Enderman(goal) => goal.stop(cx),
            Self::Cube(goal) => goal.stop(cx),
            Self::LeapAtTarget(goal) => goal.stop(cx),
            Self::Swell(goal) => goal.stop(cx),
            Self::Fish(goal) => goal.stop(cx),
            Self::Squid(goal) => goal.stop(cx),
            Self::Dolphin(goal) => goal.stop(cx),
            Self::RangedAttack(goal) => goal.stop(cx),
            Self::EatBlock(goal) => goal.stop(cx),
            Self::HealableRaiderTarget(goal) => goal.stop(cx),
            Self::WitchAttackTarget(goal) => goal.stop(cx),
            Self::Drowned(goal) => goal.stop(cx),
            Self::ZombifiedPiglin(goal) => goal.stop(cx),
            Self::Silverfish(goal) => goal.stop(cx),
            Self::Guardian(goal) => goal.stop(cx),
            Self::Shulker(goal) => goal.stop(cx),
            Self::Blaze(goal) => goal.stop(cx),
            Self::Ghast(goal) => goal.stop(cx),
            Self::HappyGhast(goal) => goal.stop(cx),
            Self::Strider(goal) => goal.stop(cx),
            Self::Phantom(goal) => goal.stop(cx),
            Self::Wither(goal) => goal.stop(cx),
            Self::Vex(goal) => goal.stop(cx),
            Self::Spellcaster(goal) => goal.stop(cx),
            Self::Vindicator(goal) => goal.stop(cx),
            Self::Raider(goal) => goal.stop(cx),
            Self::Patrol(goal) => goal.stop(cx),
            Self::CrossbowAttack(goal) => goal.stop(cx),
            Self::Fox(goal) => goal.stop(cx),
            Self::Feline(goal) => goal.stop(cx),
            Self::Flying(goal) => goal.stop(cx),
            Self::Horse(goal) => goal.stop(cx),
            Self::Llama(goal) => goal.stop(cx),
            Self::Golem(goal) => goal.stop(cx),
            Self::PolarBear(goal) => goal.stop(cx),
            Self::FollowOwner(goal) => goal.stop(cx),
            Self::SitWhenOrderedTo(goal) => goal.stop(cx),
            Self::Beg(goal) => goal.stop(cx),
            Self::OwnerHurtBy(goal) => goal.stop(cx),
            Self::OwnerHurt(goal) => goal.stop(cx),
            Self::NonTameRandomTarget(goal) => goal.stop(cx),
            Self::ResetUniversalAnger(goal) => goal.stop(cx),
            Self::Turtle(goal) => goal.stop(cx),
            Self::Trader(goal) => goal.stop(cx),
            Self::Rabbit(goal) => goal.stop(cx),
            Self::Panda(goal) => goal.stop(cx),
            Self::Bee(goal) => goal.stop(cx),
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
            Self::Enderman(goal) => goal.tick(cx),
            Self::Cube(goal) => goal.tick(cx),
            Self::LeapAtTarget(goal) => goal.tick(cx),
            Self::Swell(goal) => goal.tick(cx),
            Self::Fish(goal) => goal.tick(cx),
            Self::Squid(goal) => goal.tick(cx),
            Self::Dolphin(goal) => goal.tick(cx),
            Self::RangedAttack(goal) => goal.tick(cx),
            Self::EatBlock(goal) => goal.tick(cx),
            Self::HealableRaiderTarget(goal) => goal.tick(cx),
            Self::WitchAttackTarget(goal) => goal.tick(cx),
            Self::Drowned(goal) => goal.tick(cx),
            Self::ZombifiedPiglin(goal) => goal.tick(cx),
            Self::Silverfish(goal) => goal.tick(cx),
            Self::Guardian(goal) => goal.tick(cx),
            Self::Shulker(goal) => goal.tick(cx),
            Self::Blaze(goal) => goal.tick(cx),
            Self::Ghast(goal) => goal.tick(cx),
            Self::HappyGhast(goal) => goal.tick(cx),
            Self::Strider(goal) => goal.tick(cx),
            Self::Phantom(goal) => goal.tick(cx),
            Self::Wither(goal) => goal.tick(cx),
            Self::Vex(goal) => goal.tick(cx),
            Self::Spellcaster(goal) => goal.tick(cx),
            Self::Vindicator(goal) => goal.tick(cx),
            Self::Raider(goal) => goal.tick(cx),
            Self::Patrol(goal) => goal.tick(cx),
            Self::CrossbowAttack(goal) => goal.tick(cx),
            Self::Fox(goal) => goal.tick(cx),
            Self::Feline(goal) => goal.tick(cx),
            Self::Flying(goal) => goal.tick(cx),
            Self::Horse(goal) => goal.tick(cx),
            Self::Llama(goal) => goal.tick(cx),
            Self::Golem(goal) => goal.tick(cx),
            Self::PolarBear(goal) => goal.tick(cx),
            Self::FollowOwner(goal) => goal.tick(cx),
            Self::SitWhenOrderedTo(goal) => goal.tick(cx),
            Self::Beg(goal) => goal.tick(cx),
            Self::OwnerHurtBy(goal) => goal.tick(cx),
            Self::OwnerHurt(goal) => goal.tick(cx),
            Self::NonTameRandomTarget(goal) => goal.tick(cx),
            Self::ResetUniversalAnger(goal) => goal.tick(cx),
            Self::Turtle(goal) => goal.tick(cx),
            Self::Trader(goal) => goal.tick(cx),
            Self::Rabbit(goal) => goal.tick(cx),
            Self::Panda(goal) => goal.tick(cx),
            Self::Bee(goal) => goal.tick(cx),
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
            Self::Enderman(goal) => goal.requires_update_every_tick(),
            Self::Cube(goal) => goal.requires_update_every_tick(),
            Self::LeapAtTarget(goal) => goal.requires_update_every_tick(),
            Self::Swell(goal) => goal.requires_update_every_tick(),
            Self::Fish(goal) => goal.requires_update_every_tick(),
            Self::Squid(goal) => goal.requires_update_every_tick(),
            Self::Dolphin(goal) => goal.requires_update_every_tick(),
            Self::RangedAttack(goal) => goal.requires_update_every_tick(),
            Self::EatBlock(goal) => goal.requires_update_every_tick(),
            Self::HealableRaiderTarget(goal) => goal.requires_update_every_tick(),
            Self::WitchAttackTarget(goal) => goal.requires_update_every_tick(),
            Self::Drowned(goal) => goal.requires_update_every_tick(),
            Self::ZombifiedPiglin(goal) => goal.requires_update_every_tick(),
            Self::Silverfish(goal) => goal.requires_update_every_tick(),
            Self::Guardian(goal) => goal.requires_update_every_tick(),
            Self::Shulker(goal) => goal.requires_update_every_tick(),
            Self::Blaze(goal) => goal.requires_update_every_tick(),
            Self::Ghast(goal) => goal.requires_update_every_tick(),
            Self::HappyGhast(goal) => goal.requires_update_every_tick(),
            Self::Strider(goal) => goal.requires_update_every_tick(),
            Self::Phantom(goal) => goal.requires_update_every_tick(),
            Self::Wither(goal) => goal.requires_update_every_tick(),
            Self::Vex(goal) => goal.requires_update_every_tick(),
            Self::Spellcaster(goal) => goal.requires_update_every_tick(),
            Self::Vindicator(goal) => goal.requires_update_every_tick(),
            Self::Raider(goal) => goal.requires_update_every_tick(),
            Self::Patrol(goal) => goal.requires_update_every_tick(),
            Self::CrossbowAttack(goal) => goal.requires_update_every_tick(),
            Self::Fox(goal) => goal.requires_update_every_tick(),
            Self::Feline(goal) => goal.requires_update_every_tick(),
            Self::Flying(goal) => goal.requires_update_every_tick(),
            Self::Horse(goal) => goal.requires_update_every_tick(),
            Self::Llama(goal) => goal.requires_update_every_tick(),
            Self::Golem(goal) => goal.requires_update_every_tick(),
            Self::PolarBear(goal) => goal.requires_update_every_tick(),
            Self::FollowOwner(goal) => goal.requires_update_every_tick(),
            Self::SitWhenOrderedTo(goal) => goal.requires_update_every_tick(),
            Self::Beg(goal) => goal.requires_update_every_tick(),
            Self::OwnerHurtBy(goal) => goal.requires_update_every_tick(),
            Self::OwnerHurt(goal) => goal.requires_update_every_tick(),
            Self::NonTameRandomTarget(goal) => goal.requires_update_every_tick(),
            Self::ResetUniversalAnger(goal) => goal.requires_update_every_tick(),
            Self::Turtle(goal) => goal.requires_update_every_tick(),
            Self::Trader(goal) => goal.requires_update_every_tick(),
            Self::Rabbit(goal) => goal.requires_update_every_tick(),
            Self::Panda(goal) => goal.requires_update_every_tick(),
            Self::Bee(goal) => goal.requires_update_every_tick(),
            #[cfg(test)]
            Self::Scripted(goal) => goal.requires_update_every_tick(),
        }
    }
}

/// `Goal.adjustedTickDelay(t)`: `t` when the goal updates every tick, else
/// [`reduced_tick_delay`].
pub fn adjusted_tick_delay(every_tick: bool, t: i32) -> i32 {
    if every_tick { t } else { reduced_tick_delay(t) }
}

/// `Goal.reducedTickDelay(t)`: half of `t`, rounded up (`Mth.positiveCeilDiv(t, 2)`).
pub fn reduced_tick_delay(t: i32) -> i32 {
    -(-t).div_euclid(2)
}

/// The flags of `flags`, lowest bit first (enum order: MOVE, LOOK, JUMP, TARGET), as lock
/// indices.
pub fn flag_indices(flags: Flags) -> impl Iterator<Item = usize> {
    (0..4).filter(move |bit| flags & (1 << bit) != 0)
}

/// How the target rules find a living entity's facts (`MobCtx::living`; tests script it).
type Living = dyn Fn(&MobCtx<'_>, EntityRef) -> Option<LivingFacts>;

/// `Mob.asValidTarget(target)`: a creative or spectator player, or a target the mob cannot
/// attack ([`crate::entity::mob::kinds::can_attack`]), becomes `None`; so does an entity
/// the level no longer knows. `MobCtx::target` (`getTarget`) is this over the raw target.
pub fn as_valid_target(mob: &MobCtx<'_>, target: Option<EntityRef>) -> Option<EntityRef> {
    valid_target(mob, target, &|mob, entity| mob.living(entity))
}

/// [`as_valid_target`] with the facts lookup given.
fn valid_target(mob: &MobCtx<'_>, target: Option<EntityRef>, living: &Living) -> Option<EntityRef> {
    let entity = target?;
    let facts = living(mob, entity)?;
    if facts.is_player && (facts.creative || facts.spectator) {
        return None;
    }
    crate::entity::mob::kinds::can_attack(mob, &facts).then_some(entity)
}

/// `Mob.setTarget(target, reason)` as Paper has it, with the `entity.target` hook (GS;
/// `MobCtx::set_target` delegates here): whether the target changed.
///
/// Nothing happens (false, no event) when `target` is the raw current target. The target goes
/// through [`as_valid_target`]; a pruned target turns the reason into `TargetDied` or
/// `TargetInvalid`, and a `None` target with `ForgotTarget` or `Unknown` into the most
/// fitting of `TargetDied`, `TargetInvalid` and `ForgotTarget` (Paper's
/// `getForgotTargetReason`, from the previous target). The hook may cancel (false, target
/// unchanged) or substitute a target, which is validated again when it differs from the
/// validated one. The `TargetChanged` post-event follows the assignment.
pub fn set_target(cx: &mut MobCtx<'_>, target: Option<EntityRef>, reason: TargetReason) -> bool {
    set_target_with(cx, target, reason, &|mob, entity| mob.living(entity))
}

/// [`set_target`] with the facts lookup given.
fn set_target_with(
    cx: &mut MobCtx<'_>,
    target: Option<EntityRef>,
    reason: TargetReason,
    living: &Living,
) -> bool {
    // Creeper.setTarget ignores a goat, whatever sets the target.
    if matches!(
        cx.mob().species,
        crate::entity::mob::species::Species::Creeper(_)
    ) && crate::entity::mob::kinds::creeper::refuses_target(cx, target)
    {
        return false;
    }
    let current = cx.mob().mob.target;
    if current == target {
        return false;
    }
    // ZF: `ZombifiedPiglin.setTarget`'s draws before the change (and its hook).
    crate::entity::mob::kinds::zombified_piglin::before_target_set(cx, target);
    let validated = valid_target(cx, target, living);
    let current_facts = current.and_then(|entity| living(cx, entity));
    let reason = if validated != target {
        forgot_reason(cx, current, current_facts.as_ref(), true)
    } else if reason == TargetReason::ForgotTarget
        || (reason == TargetReason::Unknown && validated.is_none())
    {
        forgot_reason(cx, current, current_facts.as_ref(), false)
    } else {
        reason
    };
    let entity = cx.id;
    let hooks = cx.hooks();
    let scope = cx.world.context_ref().hook_scope();
    let decision = hooks.ask(|hooks| {
        hooks.entity_target(
            scope,
            &EntityTarget {
                entity,
                target: validated,
                reason,
            },
        )
    });
    let target = match decision {
        Decision::Allow => validated,
        Decision::Cancel => return false,
        Decision::Modify(Some(other)) if Some(other) != validated => {
            valid_target(cx, Some(other), living)
        }
        Decision::Modify(other) => other,
    };
    cx.mob_mut().mob.target = target;
    cx.world.context().observe(|| Observed::TargetChanged {
        entity,
        target,
        reason,
    });
    // ES: the species' part of `setTarget` (the enderman's creepy flag and speed).
    crate::entity::mob::kinds::on_target_set(cx);
    true
}

/// Paper's `getForgotTargetReason(mob, previous, wasInvalid)`.
fn forgot_reason(
    cx: &MobCtx<'_>,
    previous: Option<EntityRef>,
    facts: Option<&LivingFacts>,
    was_invalid: bool,
) -> TargetReason {
    match (previous, facts) {
        // A previous target the level no longer knows is not alive.
        (Some(_), None) => TargetReason::TargetDied,
        (Some(_), Some(facts)) if !facts.alive => TargetReason::TargetDied,
        _ if was_invalid => TargetReason::TargetInvalid,
        (Some(_), Some(facts)) if !crate::entity::mob::kinds::can_attack(cx, facts) => {
            TargetReason::TargetInvalid
        }
        _ => TargetReason::ForgotTarget,
    }
}

/// What a [`ScriptedGoal`] logged: `(goal id, call)`.
#[cfg(test)]
pub type ScriptLog = std::sync::Arc<std::sync::Mutex<Vec<(u8, &'static str)>>>;

/// A goal whose answers a test scripts (the selector's tests).
#[cfg(test)]
#[derive(Debug, Clone, Default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent scripted answers"
)]
pub struct ScriptedGoal {
    /// The id in the log.
    pub id: u8,
    /// The flags.
    pub flags: Flags,
    /// What `canUse` answers.
    pub can_use: bool,
    /// What `canContinueToUse` answers.
    pub can_continue: bool,
    /// `isInterruptable` answers false.
    pub uninterruptable: bool,
    /// `requiresUpdateEveryTick`.
    pub every_tick: bool,
    /// Removes its own mob from the store during `tick` (a parrot landing on a shoulder).
    pub removes_mob: bool,
    /// Removes its own mob from the store during `start` (a bee entering its hive).
    pub removes_mob_on_start: bool,
    /// Reads the mob (`cx.mob()`) during `tick`: after a removal this panics without the
    /// selector's guard.
    pub reads_mob: bool,
    /// Where the calls go.
    pub log: Option<ScriptLog>,
}

#[cfg(test)]
impl PartialEq for ScriptedGoal {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id && self.flags == other.flags
    }
}

#[cfg(test)]
impl ScriptedGoal {
    fn note(&self, call: &'static str) {
        if let Some(log) = &self.log {
            log.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push((self.id, call));
        }
    }

    fn flags(&self) -> Flags {
        self.flags
    }

    #[allow(clippy::unused_self, reason = "the goal method shape")]
    fn java_name(&self) -> &'static str {
        "ScriptedGoal"
    }

    fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.note("can_use");
        if self.reads_mob {
            let _ = cx.mob.mob().mob.body;
        }
        self.can_use
    }

    fn can_continue(&mut self, _cx: &mut AiCx<'_, '_>) -> bool {
        self.note("can_continue");
        self.can_continue
    }

    fn is_interruptable(&self) -> bool {
        !self.uninterruptable
    }

    fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        self.note("start");
        if self.removes_mob_on_start {
            crate::entity::mob::remove_mob(
                cx.mob.world,
                cx.mob.id,
                crate::entity::RemovalReason::Discarded,
            );
        }
    }

    fn stop(&mut self, _cx: &mut AiCx<'_, '_>) {
        self.note("stop");
    }

    fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        self.note("tick");
        if self.removes_mob {
            crate::entity::mob::remove_mob(
                cx.mob.world,
                cx.mob.id,
                crate::entity::RemovalReason::Discarded,
            );
        }
        if self.reads_mob {
            let _ = cx.mob.mob().mob.body;
        }
    }

    fn requires_update_every_tick(&self) -> bool {
        self.every_tick
    }
}

#[cfg(test)]
mod tests;
