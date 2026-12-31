//! `GoToWantedItem` (M11c1 PG). It draws nothing.
//!
//! The item is tracked by its position when the behavior runs (Plank's trackers follow living
//! entities only): the piglin's admiring activity runs it every tick, so the walk and look
//! targets follow a moving item one tick late at most.

use plank_types::Vec3;

use super::distance_sqr;
use super::memory_ops::MobPredicate;
use crate::entity::ai::AiCx;
use crate::entity::ai::brain::behavior::{BehaviorNode, OneShotKind};
use crate::entity::ai::brain::memory::{
    Access, Memories, MemoryId, MemoryValue, PositionTracker, WalkTarget,
};
use crate::entity::mob::species::Species;
use crate::entity::{EntityKind, EntityRef};

/// `ItemEntity`'s eye height (`0.25 × 0.85`).
const ITEM_EYE_HEIGHT: f64 = 0.2125;

/// `GoToWantedItem.create(predicate, speed, interruptOngoingWalk, maxDistToWalk)` (a
/// one-shot): with a wanted item seen and no pickup cooldown, a body the predicate accepts that
/// can pick up loot walks to an item closer than `max_dist` (close enough 0) and looks at it.
/// Without `interrupt` it needs no walk target.
#[derive(Debug, Clone, PartialEq)]
pub struct GoToWantedItem {
    /// `predicate` (`None`: always).
    pub predicate: Option<MobPredicate>,
    /// `speedModifier`.
    pub speed: f32,
    /// `interruptOngoingWalk`.
    pub interrupt: bool,
    /// `maxDistToWalk`.
    pub max_dist: i32,
}

impl Default for GoToWantedItem {
    fn default() -> Self {
        Self {
            predicate: None,
            speed: 1.0,
            interrupt: false,
            max_dist: 9,
        }
    }
}

impl GoToWantedItem {
    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] = &[
        MemoryId::LookTarget,
        MemoryId::WalkTarget,
        MemoryId::NearestVisibleWantedItem,
        MemoryId::ItemPickupCooldownTicks,
    ];

    /// The node.
    pub const fn node(
        predicate: Option<MobPredicate>,
        speed: f32,
        interrupt: bool,
        max_dist: i32,
    ) -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::GoToWantedItem(Self {
            predicate,
            speed,
            interrupt,
            max_dist,
        }))
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) -> bool {
        let walk = if self.interrupt {
            Access::Registered(MemoryId::WalkTarget)
        } else {
            Access::Absent(MemoryId::WalkTarget)
        };
        if !memories.accessors(&[
            Access::Registered(MemoryId::LookTarget),
            walk,
            Access::Present(MemoryId::NearestVisibleWantedItem),
            Access::Registered(MemoryId::ItemPickupCooldownTicks),
        ]) {
            return false;
        }
        let Some(EntityRef::Stored(item)) = memories.entity(MemoryId::NearestVisibleWantedItem)
        else {
            return false;
        };
        let Some(at) = item_position(cx, item) else {
            return false;
        };
        if memories.has(MemoryId::ItemPickupCooldownTicks) {
            return false;
        }
        if let Some(predicate) = self.predicate
            && !predicate.test(cx, memories)
        {
            return false;
        }
        let max = f64::from(self.max_dist);
        if distance_sqr(at, cx.mob.base().pos) >= max * max || !can_pick_up_loot(cx) {
            return false;
        }
        memories.set(
            MemoryId::LookTarget,
            MemoryValue::Look(PositionTracker::Point(Vec3::new(
                at.x,
                at.y + ITEM_EYE_HEIGHT,
                at.z,
            ))),
        );
        memories.set(
            MemoryId::WalkTarget,
            MemoryValue::WalkTarget(WalkTarget {
                target: PositionTracker::Point(at),
                speed: self.speed,
                close_enough: 0,
            }),
        );
        true
    }
}

/// `Mob.canPickUpLoot`: the stored flag, but an allay's follows the item in its hand (the
/// pickup cooldown is asked above).
fn can_pick_up_loot(cx: &AiCx<'_, '_>) -> bool {
    let mob = cx.mob.mob();
    match mob.species {
        Species::Allay(_) => crate::entity::mob::kinds::allay::can_pick_up_loot(cx.mob, false),
        _ => mob.mob.can_pick_up_loot,
    }
}

/// The position of the item entity `id`, while it is in the level.
pub fn item_position(cx: &AiCx<'_, '_>, id: i32) -> Option<Vec3> {
    let entity = cx.mob.world.context_ref().entities.get(id)?;
    (matches!(entity.kind, EntityKind::Item(_)) && entity.base.is_alive())
        .then_some(entity.base.pos)
}
