//! The allay's brain behaviors (M11d AL): `StayCloseToTarget` and `GoAndGiveItemsToTarget`.
//!
//! Both follow the allay's deposit position ([`crate::entity::mob::kinds::allay::ai::
//! item_deposit_position`]): the liked note block above it, else the liked player.
//!
//! - [`StayCloseToTarget`] is a one-shot: with a deposit position and the run predicate
//!   (no wanted item), it only runs when the mob is at least `too_far` from it, and then
//!   sets the look and walk targets (speed, close enough `close_enough`).
//! - [`GoAndGiveItemsToTarget`] is a timed leaf (20 ticks): it starts and continues while
//!   the allay holds something to give and the deposit position exists; on start it walks
//!   and looks at it (close enough 3), and every tick within 3 blocks of it throws one item
//!   and sets the pickup cooldown.

use crate::entity::ai::AiCx;
use crate::entity::ai::brain::behavior::{BehaviorNode, OneShotKind};
use crate::entity::ai::brain::behaviors::{set_walk_and_look, tracker_position};
use crate::entity::ai::brain::memory::{Access, Memories, MemoryId, MemoryStatus};
use crate::entity::mob::kinds::allay;

/// `StayCloseToTarget.create(targetPositionGetter, shouldRunPredicate, closeEnough, tooFar,
/// speedModifier)` (a one-shot).
#[derive(Debug, Clone, PartialEq)]
pub struct StayCloseToTarget {
    /// `closeEnough`.
    pub close_enough: i32,
    /// `tooFar`.
    pub too_far: i32,
    /// `speedModifier`.
    pub speed: f32,
}

impl StayCloseToTarget {
    /// The node.
    pub const fn node(close_enough: i32, too_far: i32, speed: f32) -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::StayCloseToTarget(Self {
            close_enough,
            too_far,
            speed,
        }))
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) -> bool {
        if !memories.accessors(&[
            Access::Registered(MemoryId::LookTarget),
            Access::Registered(MemoryId::WalkTarget),
        ]) {
            return false;
        }
        let Some(target) = allay::ai::item_deposit_position(cx, memories) else {
            return false;
        };
        if !allay::ai::has_wanted_item(cx, memories) {
            let Some(at) = tracker_position(cx.mob, &target) else {
                return false;
            };
            let pos = cx.mob.base().pos;
            if super::closer_than(pos, at, f64::from(self.too_far)) {
                return false;
            }
            set_walk_and_look(memories, target, self.speed, self.close_enough);
            return true;
        }
        false
    }
}

/// `GoAndGiveItemsToTarget(targetPositionGetter, speedModifier, timeoutDuration,
/// itemThrower, cooldownMemory, cooldownDuration, hasItemPredicate)` (a timed leaf).
#[derive(Debug, Clone, PartialEq)]
pub struct GoAndGiveItemsToTarget {
    /// `speedModifier`.
    pub speed: f32,
    /// `cooldownDuration`.
    pub cooldown_duration: i32,
}

impl GoAndGiveItemsToTarget {
    /// The node of the allay's deposit behavior: `timeout_duration` ticks, then a
    /// `cooldown_duration` pickup cooldown.
    pub const fn node(speed: f32, timeout_duration: i32, cooldown_duration: i32) -> BehaviorNode {
        BehaviorNode::Leaf(crate::entity::ai::brain::behavior::Timed::new(
            crate::entity::ai::brain::behavior::BehaviorKind::GoAndGiveItemsToTarget(Self {
                speed,
                cooldown_duration,
            }),
            timeout_duration,
            timeout_duration,
        ))
    }

    /// `entryCondition`: the two targets and the cooldown memory registered.
    pub fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        &[
            (MemoryId::LookTarget, MemoryStatus::Registered),
            (MemoryId::WalkTarget, MemoryStatus::Registered),
            (MemoryId::ItemPickupCooldownTicks, MemoryStatus::Registered),
        ]
    }

    /// `checkExtraStartConditions`: something to give and a deposit position.
    pub fn check_extra_start_conditions(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
    ) -> bool {
        Self::can_throw_item(cx, memories)
    }

    /// `canStillUse`.
    pub fn can_still_use(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
        _: i64,
    ) -> bool {
        Self::can_throw_item(cx, memories)
    }

    /// `canThrowItemToTarget`.
    fn can_throw_item(cx: &mut AiCx<'_, '_>, memories: &mut Memories) -> bool {
        allay::ai::has_item_to_throw(cx, memories)
            && allay::ai::item_deposit_position(cx, memories).is_some()
    }

    /// `start`: walk and look at the deposit position (close enough 3).
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        if let Some(target) = allay::ai::item_deposit_position(cx, memories) {
            set_walk_and_look(memories, target, self.speed, 3);
        }
    }

    /// `tick`: within 3 blocks of the target (from the eye), throw one item and set the
    /// cooldown.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        let Some(target) = allay::ai::item_deposit_position(cx, memories) else {
            return;
        };
        let Some(at) = tracker_position(cx.mob, &target) else {
            return;
        };
        let eye = cx.mob.eye_pos();
        let (dx, dy, dz) = (at.x - eye.x, at.y - eye.y, at.z - eye.z);
        if (dx * dx + dy * dy + dz * dz).sqrt() < 3.0 {
            allay::ai::throw_item(cx, memories, at);
            memories.set(
                MemoryId::ItemPickupCooldownTicks,
                crate::entity::ai::brain::memory::MemoryValue::Int(self.cooldown_duration),
            );
        }
    }

    /// `stop`: nothing.
    pub fn stop(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {}
}
