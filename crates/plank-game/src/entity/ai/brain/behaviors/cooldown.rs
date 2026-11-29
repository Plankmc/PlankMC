//! `CountDownCooldownTicks` (M11a design §5 BH).

use super::NO_TIMEOUT;
use crate::entity::ai::AiCx;
use crate::entity::ai::brain::behavior::{BehaviorKind, BehaviorNode};
use crate::entity::ai::brain::memory::{Memories, MemoryId, MemoryStatus, MemoryValue};

/// `CountDownCooldownTicks(memory)`: while the integer memory is positive, counts it down by
/// one per brain tick (stored without expiry); then erases it. It never times out.
#[derive(Debug, Clone, PartialEq)]
pub struct CountDownCooldownTicks {
    /// The integer memory counted down.
    pub memory: MemoryId,
}

impl Default for CountDownCooldownTicks {
    fn default() -> Self {
        Self::new(MemoryId::TemptationCooldownTicks)
    }
}

/// One `[(memory, VALUE_PRESENT)]` entry condition per memory id.
static ENTRY: [[(MemoryId, MemoryStatus); 1]; MemoryId::COUNT] = entry_table();

const fn entry_table() -> [[(MemoryId, MemoryStatus); 1]; MemoryId::COUNT] {
    let mut table = [[(MemoryId::Dummy, MemoryStatus::ValuePresent)]; MemoryId::COUNT];
    let mut i = 0;
    while i < MemoryId::COUNT {
        table[i] = [(MemoryId::ALL[i], MemoryStatus::ValuePresent)];
        i += 1;
    }
    table
}

impl CountDownCooldownTicks {
    /// `new CountDownCooldownTicks(memory)`.
    pub const fn new(memory: MemoryId) -> Self {
        Self { memory }
    }

    /// The node: a leaf that never times out.
    pub const fn node(memory: MemoryId) -> BehaviorNode {
        BehaviorNode::leaf(
            BehaviorKind::CountDownCooldownTicks(Self::new(memory)),
            NO_TIMEOUT,
            NO_TIMEOUT,
        )
    }

    /// The behavior's memory requirements: the memory has a value.
    pub fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        &ENTRY[self.memory.index()]
    }

    /// `checkExtraStartConditions`: always.
    pub fn check_extra_start_conditions(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories) -> bool {
        true
    }

    /// `start`: nothing.
    pub fn start(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {}

    /// `canStillUse`: the memory holds a positive value.
    pub fn can_still_use(&mut self, _: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) -> bool {
        memories.int(self.memory).is_some_and(|ticks| ticks > 0)
    }

    /// `tick`: the memory minus one, without expiry.
    pub fn tick(&mut self, _: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        if let Some(ticks) = memories.int(self.memory) {
            memories.set(self.memory, MemoryValue::Int(ticks - 1));
        }
    }

    /// `stop`: erases the memory.
    pub fn stop(&mut self, _: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        memories.erase(self.memory);
    }
}
