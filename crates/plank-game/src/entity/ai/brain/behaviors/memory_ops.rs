//! `EraseMemoryIf` and `CopyMemoryWithExpiry` (M11c1 SK seam: stubs; HG implements them).

use crate::entity::ai::AiCx;
use crate::entity::ai::brain::behavior::{BehaviorNode, OneShotKind};
use crate::entity::ai::brain::memory::{Memories, MemoryId};

/// `EraseMemoryIf` (a one-shot; a stub that never runs).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EraseMemoryIf;

impl EraseMemoryIf {
    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] = &[];

    /// The node.
    pub const fn node() -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::EraseMemoryIf(Self))
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) -> bool {
        let _ = (self, cx, memories, time);
        false
    }
}

/// `CopyMemoryWithExpiry` (a one-shot; a stub that never runs).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CopyMemoryWithExpiry;

impl CopyMemoryWithExpiry {
    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] = &[];

    /// The node.
    pub const fn node() -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::CopyMemoryWithExpiry(Self))
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) -> bool {
        let _ = (self, cx, memories, time);
        false
    }
}
