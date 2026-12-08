//! The piglin brute's own behaviors (`PiglinBruteAi`'s) (M11c1 SK seam: stubs; PG implements them).

use crate::entity::ai::AiCx;
use crate::entity::ai::brain::behavior::{BehaviorNode, OneShotKind};
use crate::entity::ai::brain::memory::{Memories, MemoryId};

/// `StrollToPoi` (a one-shot; a stub that never runs).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StrollToPoi;

impl StrollToPoi {
    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] = &[];

    /// The node.
    pub const fn node() -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::StrollToPoi(Self))
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) -> bool {
        let _ = (self, cx, memories, time);
        false
    }
}

/// `StrollAroundPoi` (a one-shot; a stub that never runs).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StrollAroundPoi;

impl StrollAroundPoi {
    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] = &[];

    /// The node.
    pub const fn node() -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::StrollAroundPoi(Self))
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) -> bool {
        let _ = (self, cx, memories, time);
        false
    }
}
