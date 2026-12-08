//! `InteractWithDoor` (M11c1 SK seam: stubs; PG implements them).

use crate::entity::ai::AiCx;
use crate::entity::ai::brain::behavior::{BehaviorNode, OneShotKind};
use crate::entity::ai::brain::memory::{Memories, MemoryId};

/// `InteractWithDoor` (a one-shot; a stub that never runs).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InteractWithDoor;

impl InteractWithDoor {
    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] = &[];

    /// The node.
    pub const fn node() -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::InteractWithDoor(Self))
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) -> bool {
        let _ = (self, cx, memories, time);
        false
    }
}
