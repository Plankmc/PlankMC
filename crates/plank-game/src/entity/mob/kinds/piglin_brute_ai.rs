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

/// The POI in `memory` (this level) within `max_distance` of the body
/// (`closerToCenterThan`).
fn poi_near(
    cx: &AiCx<'_, '_>,
    memories: &Memories,
    memory: MemoryId,
    max_distance: i32,
) -> Option<plank_types::BlockPos> {
    let Some(MemoryValue::GlobalPos { dimension, pos }) = memories.get(memory) else {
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

/// The accessors of both strolls: a walk target may exist, the POI must.
const fn accessors(memory: MemoryId) -> [Access; 2] {
    [
        Access::Registered(MemoryId::WalkTarget),
        Access::Present(memory),
    ]
}

/// `StrollToPoi.create(HOME, speed, closeEnough, maxDistance)` (see the module documentation).
#[derive(Debug, Clone, PartialEq)]
pub struct StrollToPoi {
    /// The POI memory strolled to.
    pub memory: MemoryId,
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
            memory: MemoryId::Home,
            speed: 0.6,
            close_enough: 2,
            max_distance: 100,
            next_ok_start: 0,
        }
    }
}

impl StrollToPoi {
    /// The memories every instance's accessors read (`register` adds the POI).
    pub const REQUIRED: &'static [MemoryId] = &[MemoryId::WalkTarget];

    /// Registers the memories its accessors read.
    pub fn register(&self, register: &mut dyn FnMut(MemoryId)) {
        register(MemoryId::WalkTarget);
        register(self.memory);
    }

    /// The one-shot for `memory` (`StrollToPoi.create(memory, speed, closeEnough,
    /// maxDistance)`).
    pub const fn kind_at(
        memory: MemoryId,
        speed: f32,
        close_enough: i32,
        max_distance: i32,
    ) -> OneShotKind {
        OneShotKind::StrollToPoi(Self {
            memory,
            speed,
            close_enough,
            max_distance,
            next_ok_start: 0,
        })
    }

    /// The node for `memory`.
    pub const fn node_at(
        memory: MemoryId,
        speed: f32,
        close_enough: i32,
        max_distance: i32,
    ) -> BehaviorNode {
        BehaviorNode::OneShot(Self::kind_at(memory, speed, close_enough, max_distance))
    }

    /// The node around the home (the piglin brute's call).
    pub const fn node(speed: f32, close_enough: i32, max_distance: i32) -> BehaviorNode {
        Self::node_at(MemoryId::Home, speed, close_enough, max_distance)
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) -> bool {
        if !memories.accessors(&accessors(self.memory)) {
            return false;
        }
        let Some(home) = poi_near(cx, memories, self.memory, self.max_distance) else {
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
    /// The POI memory strolled around.
    pub memory: MemoryId,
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
            memory: MemoryId::Home,
            speed: 0.6,
            max_distance: 5,
            next_ok_start: 0,
        }
    }
}

impl StrollAroundPoi {
    /// The memories every instance's accessors read (`register` adds the POI).
    pub const REQUIRED: &'static [MemoryId] = &[MemoryId::WalkTarget];

    /// Registers the memories its accessors read.
    pub fn register(&self, register: &mut dyn FnMut(MemoryId)) {
        register(MemoryId::WalkTarget);
        register(self.memory);
    }

    /// The one-shot for `memory` (`StrollAroundPoi.create(memory, speed, maxDistance)`).
    pub const fn kind_at(memory: MemoryId, speed: f32, max_distance: i32) -> OneShotKind {
        OneShotKind::StrollAroundPoi(Self {
            memory,
            speed,
            max_distance,
            next_ok_start: 0,
        })
    }

    /// The node for `memory`.
    pub const fn node_at(memory: MemoryId, speed: f32, max_distance: i32) -> BehaviorNode {
        BehaviorNode::OneShot(Self::kind_at(memory, speed, max_distance))
    }

    /// The node around the home (the piglin brute's call).
    pub const fn node(speed: f32, max_distance: i32) -> BehaviorNode {
        Self::node_at(MemoryId::Home, speed, max_distance)
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) -> bool {
        if !memories.accessors(&accessors(self.memory)) {
            return false;
        }
        if poi_near(cx, memories, self.memory, self.max_distance).is_none() {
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
