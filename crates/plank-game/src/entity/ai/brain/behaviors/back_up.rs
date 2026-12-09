//! `BackUpIfTooClose` (M11c1 PG). It draws nothing.

use super::distance_sqr;
use crate::entity::ai::AiCx;
use crate::entity::ai::brain::behavior::{BehaviorNode, OneShotKind};
use crate::entity::ai::brain::memory::{Access, Memories, MemoryId, MemoryValue, PositionTracker};

/// `BackUpIfTooClose.create(tooCloseDistance, strafeSpeed)` (a one-shot): with an attack
/// target and no walk target, a visible target closer than the distance is looked at while the
/// body strafes backwards and turns its body to its head.
#[derive(Debug, Clone, PartialEq)]
pub struct BackUpIfTooClose {
    /// `tooCloseDistance`.
    pub too_close: i32,
    /// `strafeSpeed`.
    pub strafe_speed: f32,
}

impl Default for BackUpIfTooClose {
    fn default() -> Self {
        Self {
            too_close: 5,
            strafe_speed: 0.75,
        }
    }
}

const BACK_UP: &[Access] = &[
    Access::Absent(MemoryId::WalkTarget),
    Access::Registered(MemoryId::LookTarget),
    Access::Present(MemoryId::AttackTarget),
    Access::Present(MemoryId::NearestVisibleLivingEntities),
];

impl BackUpIfTooClose {
    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] = &[
        MemoryId::WalkTarget,
        MemoryId::LookTarget,
        MemoryId::AttackTarget,
        MemoryId::NearestVisibleLivingEntities,
    ];

    /// The one-shot.
    pub const fn kind(too_close: i32, strafe_speed: f32) -> OneShotKind {
        OneShotKind::BackUpIfTooClose(Self {
            too_close,
            strafe_speed,
        })
    }

    /// The node.
    pub const fn node(too_close: i32, strafe_speed: f32) -> BehaviorNode {
        BehaviorNode::OneShot(Self::kind(too_close, strafe_speed))
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) -> bool {
        if !memories.accessors(BACK_UP) {
            return false;
        }
        let Some(target) = memories.entity(MemoryId::AttackTarget) else {
            return false;
        };
        let Some(facts) = cx.mob.living(target) else {
            return false;
        };
        let close = f64::from(self.too_close);
        if distance_sqr(facts.pos, cx.mob.base().pos) >= close * close
            || !memories.contains_visible(cx, target)
        {
            return false;
        }
        memories.set(
            MemoryId::LookTarget,
            MemoryValue::Look(PositionTracker::Entity(target, true)),
        );
        cx.moves.strafe(-self.strafe_speed, 0.0);
        let head = cx.mob.mob().mob.body.head_yaw;
        let base = cx.mob.base_mut();
        base.yaw = crate::entity::ai::control::rotate_if_necessary(base.yaw, head, 0.0);
        true
    }
}
