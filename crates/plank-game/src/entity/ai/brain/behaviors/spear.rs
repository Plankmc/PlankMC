//! `SpearApproach`, `SpearAttack` and `SpearRetreat` (M11c1 SK seam: stubs; PG implements them).

use crate::entity::ai::AiCx;
use crate::entity::ai::brain::behavior::{BehaviorKind, BehaviorNode, Timed};
use crate::entity::ai::brain::memory::{Memories, MemoryId, MemoryStatus};

/// `SpearApproach` (a timed behavior; a stub that never starts).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpearApproach;

impl SpearApproach {
    /// The node (the durations are the package's).
    pub const fn node() -> BehaviorNode {
        BehaviorNode::Leaf(Timed::new(BehaviorKind::SpearApproach(Self), 1, 1))
    }

    /// `entryCondition`.
    pub fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        let _ = self;
        &[]
    }

    /// `checkExtraStartConditions`.
    pub fn check_extra_start_conditions(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
    ) -> bool {
        let _ = (self, cx, memories);
        false
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        let _ = (self, cx, memories, time);
    }

    /// `canStillUse`.
    pub fn can_still_use(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
        time: i64,
    ) -> bool {
        let _ = (self, cx, memories, time);
        false
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        let _ = (self, cx, memories, time);
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        let _ = (self, cx, memories, time);
    }
}

/// `SpearAttack` (a timed behavior; a stub that never starts).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpearAttack;

impl SpearAttack {
    /// The node (the durations are the package's).
    pub const fn node() -> BehaviorNode {
        BehaviorNode::Leaf(Timed::new(BehaviorKind::SpearAttack(Self), 1, 1))
    }

    /// `entryCondition`.
    pub fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        let _ = self;
        &[]
    }

    /// `checkExtraStartConditions`.
    pub fn check_extra_start_conditions(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
    ) -> bool {
        let _ = (self, cx, memories);
        false
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        let _ = (self, cx, memories, time);
    }

    /// `canStillUse`.
    pub fn can_still_use(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
        time: i64,
    ) -> bool {
        let _ = (self, cx, memories, time);
        false
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        let _ = (self, cx, memories, time);
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        let _ = (self, cx, memories, time);
    }
}

/// `SpearRetreat` (a timed behavior; a stub that never starts).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpearRetreat;

impl SpearRetreat {
    /// The node (the durations are the package's).
    pub const fn node() -> BehaviorNode {
        BehaviorNode::Leaf(Timed::new(BehaviorKind::SpearRetreat(Self), 1, 1))
    }

    /// `entryCondition`.
    pub fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        let _ = self;
        &[]
    }

    /// `checkExtraStartConditions`.
    pub fn check_extra_start_conditions(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
    ) -> bool {
        let _ = (self, cx, memories);
        false
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        let _ = (self, cx, memories, time);
    }

    /// `canStillUse`.
    pub fn can_still_use(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
        time: i64,
    ) -> bool {
        let _ = (self, cx, memories, time);
        false
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        let _ = (self, cx, memories, time);
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        let _ = (self, cx, memories, time);
    }
}
