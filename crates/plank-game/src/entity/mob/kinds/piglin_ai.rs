//! The piglin's own behaviors (`PiglinAi`'s) (M11c1 SK seam: stubs; PG implements them).

use crate::entity::ai::AiCx;
use crate::entity::ai::brain::behavior::{BehaviorNode, OneShotKind};
use crate::entity::ai::brain::memory::{Memories, MemoryId};

/// `StartAdmiringItemIfSeen` (a one-shot; a stub that never runs).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StartAdmiringItemIfSeen;

impl StartAdmiringItemIfSeen {
    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] = &[];

    /// The node.
    pub const fn node() -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::StartAdmiringItemIfSeen(Self))
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) -> bool {
        let _ = (self, cx, memories, time);
        false
    }
}

/// `StopAdmiringIfItemTooFarAway` (a one-shot; a stub that never runs).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StopAdmiringIfItemTooFarAway;

impl StopAdmiringIfItemTooFarAway {
    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] = &[];

    /// The node.
    pub const fn node() -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::StopAdmiringIfItemTooFarAway(Self))
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) -> bool {
        let _ = (self, cx, memories, time);
        false
    }
}

/// `StopAdmiringIfTiredOfTryingToReachItem` (a one-shot; a stub that never runs).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StopAdmiringIfTiredOfTryingToReachItem;

impl StopAdmiringIfTiredOfTryingToReachItem {
    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] = &[];

    /// The node.
    pub const fn node() -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::StopAdmiringIfTiredOfTryingToReachItem(Self))
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) -> bool {
        let _ = (self, cx, memories, time);
        false
    }
}

/// `StopHoldingItemIfNoLongerAdmiring` (a one-shot; a stub that never runs).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StopHoldingItemIfNoLongerAdmiring;

impl StopHoldingItemIfNoLongerAdmiring {
    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] = &[];

    /// The node.
    pub const fn node() -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::StopHoldingItemIfNoLongerAdmiring(Self))
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) -> bool {
        let _ = (self, cx, memories, time);
        false
    }
}

/// `StartCelebratingIfTargetDead` (a one-shot; a stub that never runs).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StartCelebratingIfTargetDead;

impl StartCelebratingIfTargetDead {
    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] = &[];

    /// The node.
    pub const fn node() -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::StartCelebratingIfTargetDead(Self))
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) -> bool {
        let _ = (self, cx, memories, time);
        false
    }
}

/// `RememberIfHoglinWasKilled` (a one-shot; a stub that never runs).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RememberIfHoglinWasKilled;

impl RememberIfHoglinWasKilled {
    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] = &[];

    /// The node.
    pub const fn node() -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::RememberIfHoglinWasKilled(Self))
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) -> bool {
        let _ = (self, cx, memories, time);
        false
    }
}

/// `StartHuntingHoglin` (a one-shot; a stub that never runs).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StartHuntingHoglin;

impl StartHuntingHoglin {
    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] = &[];

    /// The node.
    pub const fn node() -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::StartHuntingHoglin(Self))
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) -> bool {
        let _ = (self, cx, memories, time);
        false
    }
}

/// `GoToTargetLocation` (a one-shot; a stub that never runs).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GoToTargetLocation;

impl GoToTargetLocation {
    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] = &[];

    /// The node.
    pub const fn node() -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::GoToTargetLocation(Self))
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) -> bool {
        let _ = (self, cx, memories, time);
        false
    }
}
