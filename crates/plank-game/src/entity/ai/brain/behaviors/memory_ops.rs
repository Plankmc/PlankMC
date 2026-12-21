//! `EraseMemoryIf` and `CopyMemoryWithExpiry` (M11c1 HG), the brain predicate they and the
//! other HG one-shots take ([`MobPredicate`], vanilla's `Predicate<E>` on the body, which may
//! read the body's brain), and two `BehaviorUtils` helpers of the fighting brains
//! ([`nearest_target`], [`other_target_much_further_away`]).
//!
//! `CopyMemoryWithExpiry` draws its duration (`UniformInt.sample(level.getRandom())`) from
//! `L`; `EraseMemoryIf` draws nothing.

use plank_types::Vec3;

use super::distance_sqr;
use crate::entity::EntityRef;
use crate::entity::ai::AiCx;
use crate::entity::ai::brain::behavior::{BehaviorNode, OneShotKind};
use crate::entity::ai::brain::memory::{Memories, MemoryId};
use crate::entity::mob::MobCtx;
use crate::loot::random::RandomSource;

/// A predicate on the brain's body (`Predicate<E>`): it gets the body and its brain's
/// memories. A plain function pointer, so the behaviors stay data.
#[derive(Clone, Copy)]
pub struct MobPredicate(pub fn(&mut AiCx<'_, '_>, &mut Memories) -> bool);

impl PartialEq for MobPredicate {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::fn_addr_eq(self.0, other.0)
    }
}

impl std::fmt::Debug for MobPredicate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MobPredicate")
    }
}

impl MobPredicate {
    /// The predicate's answer for the body in `cx`.
    pub fn test(self, cx: &mut AiCx<'_, '_>, memories: &mut Memories) -> bool {
        (self.0)(cx, memories)
    }
}

/// `AgeableMob.isBaby` of the body (a [`MobPredicate`]).
pub fn is_baby(cx: &mut AiCx<'_, '_>, _: &mut Memories) -> bool {
    cx.mob.mob().is_baby()
}

/// `!isBaby` of the body (a [`MobPredicate`]; the hoglin's `isAdult`).
pub fn is_adult(cx: &mut AiCx<'_, '_>, _: &mut Memories) -> bool {
    !cx.mob.mob().is_baby()
}

/// `!isSleeping` of the body (a [`MobPredicate`]; the villager's wanted-item predicate).
pub fn not_sleeping(cx: &mut AiCx<'_, '_>, _: &mut Memories) -> bool {
    !cx.mob.is_sleeping()
}

// =============================================================================================
// EraseMemoryIf
// =============================================================================================

/// `EraseMemoryIf.create(predicate, memory)` (a one-shot): with `memory` present, erases it
/// when the predicate holds; it ran only then.
#[derive(Debug, Clone, PartialEq)]
pub struct EraseMemoryIf {
    /// The predicate.
    pub predicate: MobPredicate,
    /// The memory erased.
    pub memory: MemoryId,
}

impl EraseMemoryIf {
    /// The memories its accessors read: the parameter's only (see [`Self::register`]).
    pub const REQUIRED: &'static [MemoryId] = &[];

    /// `EraseMemoryIf.create(predicate, memory)`.
    pub const fn new(predicate: MobPredicate, memory: MemoryId) -> Self {
        Self { predicate, memory }
    }

    /// The node of `EraseMemoryIf.create(predicate, memory)`.
    pub const fn node(predicate: MobPredicate, memory: MemoryId) -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::EraseMemoryIf(Self::new(predicate, memory)))
    }

    /// Registers the memory its accessor reads.
    pub fn register(&self, register: &mut dyn FnMut(MemoryId)) {
        register(self.memory);
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) -> bool {
        if !memories.has(self.memory) {
            return false;
        }
        if !self.predicate.test(cx, memories) {
            return false;
        }
        memories.erase(self.memory);
        true
    }
}

// =============================================================================================
// CopyMemoryWithExpiry
// =============================================================================================

/// `CopyMemoryWithExpiry.create(predicate, source, target, duration)` (a one-shot): with the
/// source present and the target absent, when the predicate holds, copies the source's value
/// into the target with a time to live drawn from `duration` (inclusive, from `L`).
#[derive(Debug, Clone, PartialEq)]
pub struct CopyMemoryWithExpiry {
    /// `copyIfTrue`.
    pub predicate: MobPredicate,
    /// `sourceMemory`.
    pub source: MemoryId,
    /// `targetMemory`.
    pub target: MemoryId,
    /// `durationOfCopy` (`UniformInt`, inclusive).
    pub duration: (i32, i32),
}

impl CopyMemoryWithExpiry {
    /// The memories its accessors read: the parameters' only (see [`Self::register`]).
    pub const REQUIRED: &'static [MemoryId] = &[];

    /// `CopyMemoryWithExpiry.create(predicate, source, target, duration)`.
    pub const fn new(
        predicate: MobPredicate,
        source: MemoryId,
        target: MemoryId,
        duration: (i32, i32),
    ) -> Self {
        Self {
            predicate,
            source,
            target,
            duration,
        }
    }

    /// The node of [`Self::new`].
    pub const fn node(
        predicate: MobPredicate,
        source: MemoryId,
        target: MemoryId,
        duration: (i32, i32),
    ) -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::CopyMemoryWithExpiry(Self::new(
            predicate, source, target, duration,
        )))
    }

    /// Registers the memories its accessors read.
    pub fn register(&self, register: &mut dyn FnMut(MemoryId)) {
        register(self.source);
        register(self.target);
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) -> bool {
        let Some(value) = memories.get(self.source).cloned() else {
            return false;
        };
        if !memories.is_registered(self.target) || memories.has(self.target) {
            return false;
        }
        if !self.predicate.test(cx, memories) {
            return false;
        }
        let (min, max) = self.duration;
        let ttl = cx.mob.l().next_int_bounded(max - min + 1) + min;
        memories.set_with_expiry(self.target, value, i64::from(ttl));
        true
    }
}

// =============================================================================================
// BehaviorUtils helpers
// =============================================================================================

/// `BehaviorUtils.getNearestTarget(body, current, other)` for a body at `body`: `other`
/// without a current target, else the one nearer the body (`other` on a tie or when either is
/// gone).
pub fn nearest_target(
    mob: &MobCtx<'_>,
    body: Vec3,
    current: Option<EntityRef>,
    other: EntityRef,
) -> EntityRef {
    let Some(current) = current else {
        return other;
    };
    let (Some(a), Some(b)) = (mob.living(current), mob.living(other)) else {
        return other;
    };
    if distance_sqr(body, a.pos) < distance_sqr(body, b.pos) {
        current
    } else {
        other
    }
}

/// `BehaviorUtils.isOtherTargetMuchFurtherAwayThanCurrentAttackTarget(body, other, howMuch)`
/// for a body at `body` whose attack target is `current`: false without one.
pub fn other_target_much_further_away(
    mob: &MobCtx<'_>,
    body: Vec3,
    current: Option<EntityRef>,
    other: EntityRef,
    how_much: f64,
) -> bool {
    let Some(current) = current.and_then(|current| mob.living(current)) else {
        return false;
    };
    let Some(other) = mob.living(other) else {
        return false;
    };
    distance_sqr(body, other.pos) > distance_sqr(body, current.pos) + how_much * how_much
}
