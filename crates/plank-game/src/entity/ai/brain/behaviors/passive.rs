//! `BecomePassiveIfMemoryPresent` (M11c1 HG). It draws nothing.

use crate::entity::ai::AiCx;
use crate::entity::ai::brain::behavior::{BehaviorNode, OneShotKind};
use crate::entity::ai::brain::memory::{Memories, MemoryId, MemoryStatus, MemoryValue};

/// `BecomePassiveIfMemoryPresent.create(pacifyingMemory, pacifyDuration)` (a one-shot): with
/// no `pacified` memory and the pacifying memory present, sets `pacified` for the duration and
/// erases the attack target.
#[derive(Debug, Clone, PartialEq)]
pub struct BecomePassiveIfMemoryPresent {
    /// `pacifyingMemory`.
    pub memory: MemoryId,
    /// `pacifyDuration` in ticks.
    pub duration: i32,
}

impl BecomePassiveIfMemoryPresent {
    /// The fixed memories its accessors read (the pacifying memory is registered too, see
    /// [`Self::register`]).
    pub const REQUIRED: &'static [MemoryId] = &[MemoryId::AttackTarget, MemoryId::Pacified];

    /// `BecomePassiveIfMemoryPresent.create(memory, duration)`.
    pub const fn new(memory: MemoryId, duration: i32) -> Self {
        Self { memory, duration }
    }

    /// The node of [`Self::new`].
    pub const fn node(memory: MemoryId, duration: i32) -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::BecomePassiveIfMemoryPresent(Self::new(
            memory, duration,
        )))
    }

    /// Registers the memories its accessors read.
    pub fn register(&self, register: &mut dyn FnMut(MemoryId)) {
        for &memory in Self::REQUIRED {
            register(memory);
        }
        register(self.memory);
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) -> bool {
        let _ = (cx, time);
        // The three gates are read in this order: a registered attack target,
        // no pacified value yet, and the pacifying memory present.
        if !memories.check(MemoryId::AttackTarget, MemoryStatus::Registered) {
            return false;
        }
        if !memories.check(MemoryId::Pacified, MemoryStatus::ValueAbsent) {
            return false;
        }
        if !memories.check(self.memory, MemoryStatus::ValuePresent) {
            return false;
        }
        // Write order stays: pacified is set before the attack target is erased.
        memories.set_with_expiry(
            MemoryId::Pacified,
            MemoryValue::Bool(true),
            i64::from(self.duration),
        );
        memories.erase(MemoryId::AttackTarget);
        true
    }
}
