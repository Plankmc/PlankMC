//! `Mount` and `DismountOrSkipMounting` (M11c1 SK seam: stubs; PG implements them).

use crate::entity::ai::AiCx;
use crate::entity::ai::brain::behavior::{BehaviorNode, OneShotKind};
use crate::entity::ai::brain::memory::{Memories, MemoryId};

/// `Mount` (a one-shot; a stub that never runs).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Mount;

impl Mount {
    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] = &[];

    /// The node.
    pub const fn node() -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::Mount(Self))
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) -> bool {
        let _ = (self, cx, memories, time);
        false
    }
}

/// `DismountOrSkipMounting` (a one-shot; a stub that never runs).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DismountOrSkipMounting;

impl DismountOrSkipMounting {
    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] = &[];

    /// The node.
    pub const fn node() -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::DismountOrSkipMounting(Self))
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) -> bool {
        let _ = (self, cx, memories, time);
        false
    }
}
