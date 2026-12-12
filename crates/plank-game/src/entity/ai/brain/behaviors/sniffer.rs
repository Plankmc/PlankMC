//! The sniffer's own brain behaviors (M11d SN): `Searching`, `Digging`, `FinishedDigging`,
//! `FeelingHappy`, `Scenting` and `Sniffing` of `SnifferAi`.
//!
//! Random sources (design D5): a timed leaf's duration comes from `L` (the framework);
//! `Sniffing`'s stop searches positions with `LandRandomPos` (`E` draws); the idle
//! `RunOne`'s shuffle comes from `G`. Nothing else here draws.

use crate::entity::ai::AiCx;
use crate::entity::ai::brain::behavior::{BehaviorKind, BehaviorNode};
use crate::entity::ai::brain::memory::{
    Memories, MemoryId, MemoryStatus, MemoryValue, PositionTracker, WalkTarget,
};
use crate::entity::mob::kinds::sniffer::{self, SnifferState};

/// `Searching`'s duration.
pub const SEARCHING_DURATION: i32 = 600;
/// `Digging`'s duration bounds.
pub const DIGGING_DURATION: (i32, i32) = (160, 180);
/// `FinishedDigging`'s duration.
pub const FINISHED_DIGGING_DURATION: i32 = 40;
/// `FeelingHappy`'s duration bounds.
pub const FEELING_HAPPY_DURATION: (i32, i32) = (40, 100);
/// `Scenting`'s duration bounds.
pub const SCENTING_DURATION: (i32, i32) = (40, 80);
/// `Sniffing`'s duration bounds.
pub const SNIFFING_DURATION: (i32, i32) = (40, 80);
/// `Sniffing.stop`'s walk speed for the dig position.
pub const DIG_WALK_SPEED: f32 = 1.25;

// =============================================================================================
// Searching
// =============================================================================================

/// `SnifferAi.Searching`: follows the walk target while it is the sniffing target, then
/// starts digging when it can.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Searching;

impl Searching {
    /// The node: a leaf lasting 600 ticks.
    pub const fn node() -> BehaviorNode {
        BehaviorNode::leaf(
            BehaviorKind::SnifferSearching(Self),
            SEARCHING_DURATION,
            SEARCHING_DURATION,
        )
    }

    /// The behavior's memory requirements.
    pub fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        &[
            (MemoryId::WalkTarget, MemoryStatus::ValuePresent),
            (MemoryId::IsPanicking, MemoryStatus::ValueAbsent),
            (MemoryId::SnifferSniffingTarget, MemoryStatus::ValuePresent),
        ]
    }

    /// `checkExtraStartConditions`: the sniffer can sniff.
    pub fn check_extra_start_conditions(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
    ) -> bool {
        sniffer::can_sniff(cx, memories)
    }

    /// `start`: the searching state.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {
        sniffer::transition(cx.mob, SnifferState::Searching);
    }

    /// `canStillUse`: it can sniff, and the walk target is the sniffing target; else idle.
    pub fn can_still_use(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
        _: i64,
    ) -> bool {
        if !sniffer::can_sniff(cx, memories) {
            sniffer::transition(cx.mob, SnifferState::Idling);
            return false;
        }
        let walk_target = match memories.get(MemoryId::WalkTarget) {
            Some(MemoryValue::WalkTarget(walk)) => {
                crate::entity::ai::brain::behaviors::tracker_block_pos(cx.mob, &walk.target)
            }
            _ => None,
        };
        let sniffing_target = memories.pos(MemoryId::SnifferSniffingTarget);
        match (walk_target, sniffing_target) {
            (Some(walk), Some(sniffing)) => walk == sniffing,
            _ => false,
        }
    }

    /// `tick`: nothing.
    pub fn tick(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {}

    /// `stop`: starts digging when it can, and forgets the walk and sniffing targets.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        if sniffer::can_dig(cx, memories) && sniffer::can_sniff(cx, memories) {
            memories.set(MemoryId::SnifferDigging, MemoryValue::Bool(true));
        }
        memories.erase(MemoryId::WalkTarget);
        memories.erase(MemoryId::SnifferSniffingTarget);
    }
}

// =============================================================================================
// Digging
// =============================================================================================

/// `SnifferAi.Digging(160, 180)`: digs for 160 to 180 ticks, then starts the sniff cooldown.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Digging;

impl Digging {
    /// The node.
    pub const fn node() -> BehaviorNode {
        BehaviorNode::leaf(
            BehaviorKind::SnifferDigging(Self),
            DIGGING_DURATION.0,
            DIGGING_DURATION.1,
        )
    }

    /// The behavior's memory requirements.
    pub fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        &[
            (MemoryId::IsPanicking, MemoryStatus::ValueAbsent),
            (MemoryId::WalkTarget, MemoryStatus::ValueAbsent),
            (MemoryId::SnifferDigging, MemoryStatus::ValuePresent),
            (MemoryId::SniffCooldown, MemoryStatus::ValueAbsent),
        ]
    }

    /// `checkExtraStartConditions`: the sniffer can sniff.
    pub fn check_extra_start_conditions(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
    ) -> bool {
        sniffer::can_sniff(cx, memories)
    }

    /// `start`: the digging state (it records the drop tick and sends event 63).
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {
        sniffer::transition(cx.mob, SnifferState::Digging);
    }

    /// `canStillUse`: digging, able to dig and not in love.
    pub fn can_still_use(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
        _: i64,
    ) -> bool {
        memories.has(MemoryId::SnifferDigging)
            && sniffer::can_dig(cx, memories)
            && !crate::entity::mob::breeding::is_in_love(cx.mob.mob())
    }

    /// `tick`: nothing.
    pub fn tick(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {}

    /// `stop`: a timed-out dig starts the sniff cooldown (9600), an interrupted one resets
    /// the sniffing.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        self.stop_with(cx, memories, false);
    }

    /// [`Self::stop`] knowing whether the duration ran out.
    pub fn stop_with(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, timed_out: bool) {
        if timed_out {
            memories.set_with_expiry(
                MemoryId::SniffCooldown,
                MemoryValue::Bool(true),
                sniffer::SNIFFING_COOLDOWN,
            );
        } else {
            sniffer::reset_sniffing(cx, memories);
        }
    }
}

// =============================================================================================
// FinishedDigging
// =============================================================================================

/// `SnifferAi.FinishedDigging(40)`: rises out of the dig, marks the spot explored and feels
/// happy for a while.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FinishedDigging;

impl FinishedDigging {
    /// The node.
    pub const fn node() -> BehaviorNode {
        BehaviorNode::leaf(
            BehaviorKind::SnifferFinishedDigging(Self),
            FINISHED_DIGGING_DURATION,
            FINISHED_DIGGING_DURATION,
        )
    }

    /// The behavior's memory requirements. `SNIFFER_EXPLORED_POSITIONS` is registered here
    /// as vanilla's brain provider registers it up front (the behavior reads it).
    pub fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        &[
            (MemoryId::IsPanicking, MemoryStatus::ValueAbsent),
            (MemoryId::WalkTarget, MemoryStatus::ValueAbsent),
            (MemoryId::SnifferDigging, MemoryStatus::ValuePresent),
            (MemoryId::SniffCooldown, MemoryStatus::ValuePresent),
            (MemoryId::SnifferExploredPositions, MemoryStatus::Registered),
        ]
    }

    /// `checkExtraStartConditions`: always.
    pub fn check_extra_start_conditions(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories) -> bool {
        true
    }

    /// `start`: the rising state.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {
        sniffer::transition(cx.mob, SnifferState::Rising);
    }

    /// `canStillUse`: the digging memory is there.
    pub fn can_still_use(&mut self, _: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) -> bool {
        memories.has(MemoryId::SnifferDigging)
    }

    /// `tick`: nothing.
    pub fn tick(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {}

    /// `stop`: back to idling, the dig's success marked, the digging memory erased and the
    /// happy memory set.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        self.stop_with(cx, memories, false);
    }

    /// [`Self::stop`] knowing whether the duration ran out.
    pub fn stop_with(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, timed_out: bool) {
        sniffer::transition(cx.mob, SnifferState::Idling);
        sniffer::on_digging_complete(cx, memories, timed_out);
        memories.erase(MemoryId::SnifferDigging);
        memories.set(MemoryId::SnifferHappy, MemoryValue::Bool(true));
    }
}

// =============================================================================================
// FeelingHappy
// =============================================================================================

/// `SnifferAi.FeelingHappy(40, 100)`: the happy state while the happy memory is there.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FeelingHappy;

impl FeelingHappy {
    /// The node.
    pub const fn node() -> BehaviorNode {
        BehaviorNode::leaf(
            BehaviorKind::SnifferFeelingHappy(Self),
            FEELING_HAPPY_DURATION.0,
            FEELING_HAPPY_DURATION.1,
        )
    }

    /// The behavior's memory requirements.
    pub fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        &[(MemoryId::SnifferHappy, MemoryStatus::ValuePresent)]
    }

    /// `checkExtraStartConditions`: always.
    pub fn check_extra_start_conditions(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories) -> bool {
        true
    }

    /// `start`: the feeling-happy state.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {
        sniffer::transition(cx.mob, SnifferState::FeelingHappy);
    }

    /// `canStillUse`: always.
    pub fn can_still_use(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) -> bool {
        true
    }

    /// `tick`: nothing.
    pub fn tick(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {}

    /// `stop`: idle again, the happy memory erased.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        sniffer::transition(cx.mob, SnifferState::Idling);
        memories.erase(MemoryId::SnifferHappy);
    }
}

// =============================================================================================
// Scenting
// =============================================================================================

/// `SnifferAi.Scenting(40, 80)`: scents for a while unless tempted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Scenting;

impl Scenting {
    /// The node.
    pub const fn node() -> BehaviorNode {
        BehaviorNode::leaf(
            BehaviorKind::SnifferScenting(Self),
            SCENTING_DURATION.0,
            SCENTING_DURATION.1,
        )
    }

    /// The behavior's memory requirements.
    pub fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        &[
            (MemoryId::IsPanicking, MemoryStatus::ValueAbsent),
            (MemoryId::SnifferDigging, MemoryStatus::ValueAbsent),
            (MemoryId::SnifferSniffingTarget, MemoryStatus::ValueAbsent),
            (MemoryId::SnifferHappy, MemoryStatus::ValueAbsent),
            (MemoryId::BreedTarget, MemoryStatus::ValueAbsent),
        ]
    }

    /// `checkExtraStartConditions`: not tempted.
    pub fn check_extra_start_conditions(
        &mut self,
        _: &mut AiCx<'_, '_>,
        memories: &mut Memories,
    ) -> bool {
        !sniffer::is_tempted(memories)
    }

    /// `start`: the scenting state.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {
        sniffer::transition(cx.mob, SnifferState::Scenting);
    }

    /// `canStillUse`: always.
    pub fn can_still_use(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) -> bool {
        true
    }

    /// `tick`: nothing.
    pub fn tick(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {}

    /// `stop`: idle again.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {
        sniffer::transition(cx.mob, SnifferState::Idling);
    }
}

// =============================================================================================
// Sniffing
// =============================================================================================

/// `SnifferAi.Sniffing(40, 80)`: sniffs, and when the duration ran out looks for a dig spot
/// to walk to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sniffing;

impl Sniffing {
    /// The node.
    pub const fn node() -> BehaviorNode {
        BehaviorNode::leaf(
            BehaviorKind::SnifferSniffing(Self),
            SNIFFING_DURATION.0,
            SNIFFING_DURATION.1,
        )
    }

    /// The behavior's memory requirements.
    pub fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        &[
            (MemoryId::WalkTarget, MemoryStatus::ValueAbsent),
            (MemoryId::SnifferSniffingTarget, MemoryStatus::ValueAbsent),
            (MemoryId::SniffCooldown, MemoryStatus::ValueAbsent),
        ]
    }

    /// `checkExtraStartConditions`: not a baby and can sniff.
    pub fn check_extra_start_conditions(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
    ) -> bool {
        !cx.mob.mob().is_baby() && sniffer::can_sniff(cx, memories)
    }

    /// `start`: the sniffing state.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {
        sniffer::transition(cx.mob, SnifferState::Sniffing);
    }

    /// `canStillUse`: can sniff.
    pub fn can_still_use(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
        _: i64,
    ) -> bool {
        sniffer::can_sniff(cx, memories)
    }

    /// `tick`: nothing.
    pub fn tick(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {}

    /// `stop`: idle again; a timed-out sniff looks for a dig position and walks to it.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        self.stop_with(cx, memories, false);
    }

    /// [`Self::stop`] knowing whether the duration ran out.
    pub fn stop_with(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, timed_out: bool) {
        sniffer::transition(cx.mob, SnifferState::Idling);
        if !timed_out {
            return;
        }
        let Some(position) = sniffer::calculate_dig_position(cx, memories) else {
            return;
        };
        memories.set(MemoryId::SnifferSniffingTarget, MemoryValue::Pos(position));
        memories.set(
            MemoryId::WalkTarget,
            MemoryValue::WalkTarget(WalkTarget {
                target: PositionTracker::Block(position),
                speed: DIG_WALK_SPEED,
                close_enough: 0,
            }),
        );
    }
}
