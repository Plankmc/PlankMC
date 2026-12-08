//! The piglin brute's own one-shots (`PiglinBruteAi`'s, M11c1 PG): `StrollToPoi` and
//! `StrollAroundPoi` around its `home`.
//!
//! - **`StrollToPoi(home, speed, closeEnough, maxDistance)`**: with a home in this dimension
//!   closer than `max_distance` to the body (from the block's centre), it walks to the home
//!   (close enough `close_enough`) at most every 80 ticks; it runs (without walking) in
//!   between.
//! - **`StrollAroundPoi(home, speed, maxDistance)`**: within `max_distance` of the home, every
//!   180 ticks at most, a walk target at `LandRandomPos.getPos(body, 8, 6)` (close enough 1,
//!   erased when none is found).

use plank_types::Vec3;

use crate::entity::ai::AiCx;
use crate::entity::ai::brain::behavior::{BehaviorNode, OneShotKind};
use crate::entity::ai::brain::behaviors::walk_to_point;
use crate::entity::ai::brain::memory::{
    Access, Memories, MemoryId, MemoryValue, PositionTracker, WalkTarget,
};

/// `StrollToPoi`'s pause between walks.
const STROLL_TO_POI_INTERVAL: i64 = 80;
/// `StrollAroundPoi.MIN_TIME_BETWEEN_STROLLS`.
const STROLL_AROUND_INTERVAL: i64 = 180;
/// `StrollAroundPoi.STROLL_MAX_XZ_DIST`.
const STROLL_MAX_XZ: i32 = 8;
/// `StrollAroundPoi.STROLL_MAX_Y_DIST`.
const STROLL_MAX_Y: i32 = 6;

/// The home in this level within `max_distance` of the body (`closerToCenterThan`).
fn home_near(
    cx: &AiCx<'_, '_>,
    memories: &Memories,
    max_distance: i32,
) -> Option<plank_types::BlockPos> {
    let Some(MemoryValue::GlobalPos { dimension, pos }) = memories.get(MemoryId::Home) else {
        return None;
    };
    if dimension != cx.mob.environment().dimension {
        return None;
    }
    let body = cx.mob.base().pos;
    let center = Vec3::new(
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + 0.5,
        f64::from(pos.z) + 0.5,
    );
    let max = f64::from(max_distance);
    (crate::entity::ai::brain::behaviors::distance_sqr(center, body) < max * max).then_some(*pos)
}

const STROLL: &[Access] = &[
    Access::Registered(MemoryId::WalkTarget),
    Access::Present(MemoryId::Home),
];

/// `StrollToPoi.create(HOME, speed, closeEnough, maxDistance)` (see the module documentation).
#[derive(Debug, Clone, PartialEq)]
pub struct StrollToPoi {
    /// `speedModifier`.
    pub speed: f32,
    /// `closeEnoughDist`.
    pub close_enough: i32,
    /// `maxDistanceFromPoi`.
    pub max_distance: i32,
    /// `nextOkStartTime`.
    pub next_ok_start: i64,
}

impl Default for StrollToPoi {
    fn default() -> Self {
        Self {
            speed: 0.6,
            close_enough: 2,
            max_distance: 100,
            next_ok_start: 0,
        }
    }
}

impl StrollToPoi {
    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] = &[MemoryId::WalkTarget, MemoryId::Home];

    /// The node.
    pub const fn node(speed: f32, close_enough: i32, max_distance: i32) -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::StrollToPoi(Self {
            speed,
            close_enough,
            max_distance,
            next_ok_start: 0,
        }))
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) -> bool {
        if !memories.accessors(STROLL) {
            return false;
        }
        let Some(home) = home_near(cx, memories, self.max_distance) else {
            return false;
        };
        if time <= self.next_ok_start {
            return true;
        }
        memories.set(
            MemoryId::WalkTarget,
            MemoryValue::WalkTarget(WalkTarget {
                target: PositionTracker::Block(home),
                speed: self.speed,
                close_enough: self.close_enough,
            }),
        );
        self.next_ok_start = time + STROLL_TO_POI_INTERVAL;
        true
    }
}

/// `StrollAroundPoi.create(HOME, speed, maxDistance)` (see the module documentation).
#[derive(Debug, Clone, PartialEq)]
pub struct StrollAroundPoi {
    /// `speedModifier`.
    pub speed: f32,
    /// `maxDistanceFromPoi`.
    pub max_distance: i32,
    /// `nextOkStartTime`.
    pub next_ok_start: i64,
}

impl Default for StrollAroundPoi {
    fn default() -> Self {
        Self {
            speed: 0.6,
            max_distance: 5,
            next_ok_start: 0,
        }
    }
}

impl StrollAroundPoi {
    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] = &[MemoryId::WalkTarget, MemoryId::Home];

    /// The node.
    pub const fn node(speed: f32, max_distance: i32) -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::StrollAroundPoi(Self {
            speed,
            max_distance,
            next_ok_start: 0,
        }))
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) -> bool {
        if !memories.accessors(STROLL) {
            return false;
        }
        if home_near(cx, memories, self.max_distance).is_none() {
            return false;
        }
        if time <= self.next_ok_start {
            return true;
        }
        let pos =
            crate::entity::ai::random_pos::land_pos(cx.mob, &*cx.nav, STROLL_MAX_XZ, STROLL_MAX_Y);
        memories.set_optional(
            MemoryId::WalkTarget,
            pos.map(|pos| walk_to_point(pos, self.speed, 1)),
        );
        self.next_ok_start = time + STROLL_AROUND_INTERVAL;
        true
    }
}
