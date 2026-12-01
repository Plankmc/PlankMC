//! `DoNothing` (M11a design §5 BH).

use crate::entity::ai::AiCx;
use crate::entity::ai::brain::behavior::BehaviorNode;
use crate::entity::ai::brain::memory::{Memories, MemoryId, MemoryStatus};

/// `DoNothing(min, max)`: always starts, needs no memory, and runs until its duration (drawn
/// from `L` by the leaf) is over. Build it with [`DoNothing::node`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DoNothing {}

impl DoNothing {
    /// The node: [`BehaviorNode::do_nothing`] lasting `min..=max` ticks.
    pub fn node(min_duration: i32, max_duration: i32) -> BehaviorNode {
        BehaviorNode::do_nothing(min_duration, max_duration)
    }

    /// The behavior's memory requirements: none.
    pub fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        &[]
    }

    /// `checkExtraStartConditions`: always.
    pub fn check_extra_start_conditions(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories) -> bool {
        true
    }

    /// `start`: nothing.
    pub fn start(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {}

    /// `canStillUse`: always (only the duration ends it).
    pub fn can_still_use(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) -> bool {
        true
    }

    /// `tick`: nothing.
    pub fn tick(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {}

    /// `stop`: nothing.
    pub fn stop(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {}
}
