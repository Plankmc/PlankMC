//! `Mount` and `DismountOrSkipMounting` (M11c1 PG). They draw nothing.

use super::distance_sqr;
use crate::entity::EntityRef;
use crate::entity::ai::AiCx;
use crate::entity::ai::brain::behavior::{BehaviorNode, OneShotKind};
use crate::entity::ai::brain::memory::{
    Access, Memories, MemoryId, MemoryValue, PositionTracker, WalkTarget,
};

/// `Mount.CLOSE_ENOUGH_TO_START_RIDING_DIST`.
const CLOSE_ENOUGH_TO_START_RIDING: f64 = 1.0;

/// `Mount.create(speed)` (a one-shot): with a ride target and no walk target, a body that is
/// not riding mounts the target when closer than 1 block, else walks to it (close enough 1)
/// looking at it.
#[derive(Debug, Clone, PartialEq)]
pub struct Mount {
    /// `speedModifier`.
    pub speed: f32,
}

impl Default for Mount {
    fn default() -> Self {
        Self { speed: 0.8 }
    }
}

const MOUNT: &[Access] = &[
    Access::Registered(MemoryId::LookTarget),
    Access::Absent(MemoryId::WalkTarget),
    Access::Present(MemoryId::RideTarget),
];

impl Mount {
    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] = &[
        MemoryId::LookTarget,
        MemoryId::WalkTarget,
        MemoryId::RideTarget,
    ];

    /// The node.
    pub const fn node(speed: f32) -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::Mount(Self { speed }))
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) -> bool {
        if !memories.accessors(MOUNT) || cx.mob.base().vehicle.is_some() {
            return false;
        }
        let Some(target) = memories.entity(MemoryId::RideTarget) else {
            return false;
        };
        let Some(facts) = cx.mob.living(target) else {
            return false;
        };
        let close = CLOSE_ENOUGH_TO_START_RIDING;
        if distance_sqr(facts.pos, cx.mob.base().pos) < close * close {
            if let EntityRef::Stored(vehicle) = target {
                crate::entity::mob::kinds::piglin::start_riding(cx.mob, vehicle);
            }
        } else {
            memories.set(
                MemoryId::LookTarget,
                MemoryValue::Look(PositionTracker::Entity(target, true)),
            );
            memories.set(
                MemoryId::WalkTarget,
                MemoryValue::WalkTarget(WalkTarget {
                    target: PositionTracker::Entity(target, false),
                    speed: self.speed,
                    close_enough: 1,
                }),
            );
        }
        true
    }
}

/// `DismountOrSkipMounting`'s `dontRideIf(body, vehicle)`.
#[derive(Clone, Copy)]
pub struct DontRideIf(pub fn(&mut AiCx<'_, '_>, &mut Memories, i32) -> bool);

impl PartialEq for DontRideIf {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::fn_addr_eq(self.0, other.0)
    }
}

impl std::fmt::Debug for DontRideIf {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DontRideIf")
    }
}

/// `DismountOrSkipMounting.create(maxWalkDist, dontRideIf)` (a one-shot): the body's vehicle
/// (else its ride target) is kept while it is alive, closer than `max_walk_dist` and the
/// predicate does not refuse it; otherwise the body stops riding and forgets its ride target.
#[derive(Debug, Clone, PartialEq)]
pub struct DismountOrSkipMounting {
    /// `maxWalkDistToRideTarget`.
    pub max_walk_dist: i32,
    /// `dontRideIf` (`None`: never).
    pub dont_ride_if: Option<DontRideIf>,
}

impl Default for DismountOrSkipMounting {
    fn default() -> Self {
        Self {
            max_walk_dist: 8,
            dont_ride_if: None,
        }
    }
}

impl DismountOrSkipMounting {
    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] = &[MemoryId::RideTarget];

    /// The node.
    pub const fn node(max_walk_dist: i32, dont_ride_if: Option<DontRideIf>) -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::DismountOrSkipMounting(Self {
            max_walk_dist,
            dont_ride_if,
        }))
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) -> bool {
        if !memories.is_registered(MemoryId::RideTarget) {
            return false;
        }
        let current = cx.mob.base().vehicle;
        let target = match memories.entity(MemoryId::RideTarget) {
            Some(EntityRef::Stored(id)) => Some(id),
            _ => None,
        };
        let Some(vehicle) = current.or(target) else {
            return false;
        };
        let max = f64::from(self.max_walk_dist);
        let valid = cx
            .mob
            .living(EntityRef::Stored(vehicle))
            .is_some_and(|facts| {
                facts.alive && distance_sqr(facts.pos, cx.mob.base().pos) < max * max
            });
        let refused = valid
            && self
                .dont_ride_if
                .is_some_and(|predicate| (predicate.0)(cx, memories, vehicle));
        if valid && !refused {
            return false;
        }
        let id = cx.mob.id;
        crate::entity::mount::dismount(cx.mob.world, id);
        memories.erase(MemoryId::RideTarget);
        true
    }
}
