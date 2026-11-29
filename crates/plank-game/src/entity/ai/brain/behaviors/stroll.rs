//! `RandomStroll` (M11a design §5 BH).

use super::walk_to_point;
use crate::entity::ai::AiCx;
use crate::entity::ai::brain::behavior::{BehaviorNode, OneShotKind};
use crate::entity::ai::brain::memory::{Access, Memories, MemoryId};
use crate::entity::ai::random_pos;

/// `RandomStroll.stroll(speed[, mayStrollFromWater])` and `stroll(speed, h, v)` on land (a
/// one-shot): with no walk target, sets one (close enough 0) at `LandRandomPos.getPos(mob, h,
/// v)`, or erases it when none is found; it succeeds either way. Without
/// `may_stroll_from_water` it fails while the mob is in water.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RandomStroll {
    /// The speed modifier.
    pub speed: f32,
    /// The horizontal range (10 by default).
    pub horizontal: i32,
    /// The vertical range (7 by default).
    pub vertical: i32,
    /// `mayStrollFromWater` (true by default).
    pub may_stroll_from_water: bool,
}

const STROLL: &[Access] = &[Access::Absent(MemoryId::WalkTarget)];

impl RandomStroll {
    /// `RandomStroll.stroll(speed)`: ranges 10 and 7, may stroll from water.
    pub const fn new(speed: f32) -> Self {
        Self {
            speed,
            horizontal: 10,
            vertical: 7,
            may_stroll_from_water: true,
        }
    }

    /// The node of `RandomStroll.stroll(speed)`.
    pub const fn node(speed: f32) -> BehaviorNode {
        Self::node_with(Self::new(speed))
    }

    /// The node of `behavior`.
    pub const fn node_with(behavior: Self) -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::RandomStroll(behavior))
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) -> bool {
        if !memories.accessors(STROLL) {
            return false;
        }
        if !self.may_stroll_from_water && cx.mob.base().physics.in_water {
            return false;
        }
        let pos = random_pos::land_pos(cx.mob, &*cx.nav, self.horizontal, self.vertical);
        memories.set_optional(
            MemoryId::WalkTarget,
            pos.map(|pos| walk_to_point(pos, self.speed, 0)),
        );
        true
    }
}
