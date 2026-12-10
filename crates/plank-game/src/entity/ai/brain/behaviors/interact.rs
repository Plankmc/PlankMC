//! `SetEntityLookTarget`, `SetLookAndInteract` and `InteractWith` (M11c1 PG). They draw
//! nothing; the visibility tests are the brain's remembered ones.

use super::distance_sqr;
use crate::entity::EntityRef;
use crate::entity::ai::brain::behavior::{BehaviorNode, OneShotKind};
use crate::entity::ai::brain::memory::{
    Access, Memories, MemoryId, MemoryValue, PositionTracker, WalkTarget,
};
use crate::entity::ai::{AiCx, LivingFacts};

/// Which entities a look or interaction one-shot considers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntityFilter {
    /// Any living entity (`create(maxDist)`).
    Any,
    /// Entities of the named type (`create(type, maxDist)`).
    Type(&'static str),
    /// Entities of a mob category (`create(category, maxDist)`).
    Category(plank_data::entities::MobCategory),
    /// `PiglinAi.isPlayerHoldingLovedItem`.
    PlayerHoldingLovedItem,
}

impl EntityFilter {
    /// Whether `facts` passes.
    pub fn test(self, facts: &LivingFacts) -> bool {
        match self {
            Self::Any => true,
            Self::Type(name) => crate::entity::types::type_name(facts.type_id) == Some(name),
            Self::Category(category) => crate::entity::types::info(facts.type_id)
                .is_some_and(|info| info.category == category),
            Self::PlayerHoldingLovedItem => {
                crate::entity::ai::brain::sensors::piglin::holds_loved_item(facts)
            }
        }
    }
}

// =============================================================================================
// SetEntityLookTarget
// =============================================================================================

/// `SetEntityLookTarget.create(predicate, maxDist)` (a one-shot): with no look target, looks
/// at the nearest visible entity that passes the filter within `max_dist` and is not its
/// passenger.
#[derive(Debug, Clone, PartialEq)]
pub struct SetEntityLookTarget {
    /// The filter.
    pub filter: EntityFilter,
    /// `maxDist`.
    pub max_dist: f32,
}

impl Default for SetEntityLookTarget {
    fn default() -> Self {
        Self {
            filter: EntityFilter::Any,
            max_dist: 8.0,
        }
    }
}

const LOOK: &[Access] = &[
    Access::Absent(MemoryId::LookTarget),
    Access::Present(MemoryId::NearestVisibleLivingEntities),
];

impl SetEntityLookTarget {
    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] =
        &[MemoryId::LookTarget, MemoryId::NearestVisibleLivingEntities];

    /// The one-shot.
    pub const fn kind(filter: EntityFilter, max_dist: f32) -> OneShotKind {
        OneShotKind::SetEntityLookTarget(Self { filter, max_dist })
    }

    /// The node.
    pub const fn node(filter: EntityFilter, max_dist: f32) -> BehaviorNode {
        BehaviorNode::OneShot(Self::kind(filter, max_dist))
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) -> bool {
        if !memories.accessors(LOOK) {
            return false;
        }
        let max = f64::from(self.max_dist * self.max_dist);
        let me = cx.mob.base().pos;
        let filter = self.filter;
        let passengers: Vec<i32> = cx.mob.base().passenger_ids.clone();
        let Some(target) = memories.find_visible(cx, &mut |facts| {
            filter.test(facts)
                && distance_sqr(facts.pos, me) <= max
                && !matches!(facts.entity, EntityRef::Stored(id) if passengers.contains(&id))
        }) else {
            return false;
        };
        memories.set(
            MemoryId::LookTarget,
            MemoryValue::Look(PositionTracker::Entity(target.entity, true)),
        );
        true
    }
}

// =============================================================================================
// SetLookAndInteract
// =============================================================================================

/// `SetLookAndInteract.create(type, interactionRange)` (a one-shot): with no interaction
/// target, the nearest visible entity of the type within the range becomes it and the look
/// target.
#[derive(Debug, Clone, PartialEq)]
pub struct SetLookAndInteract {
    /// The entity type's name.
    pub type_name: &'static str,
    /// `interactionRange`.
    pub range: i32,
}

impl Default for SetLookAndInteract {
    fn default() -> Self {
        Self {
            type_name: "minecraft:player",
            range: 4,
        }
    }
}

const LOOK_AND_INTERACT: &[Access] = &[
    Access::Registered(MemoryId::LookTarget),
    Access::Absent(MemoryId::InteractionTarget),
    Access::Present(MemoryId::NearestVisibleLivingEntities),
];

impl SetLookAndInteract {
    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] = &[
        MemoryId::LookTarget,
        MemoryId::InteractionTarget,
        MemoryId::NearestVisibleLivingEntities,
    ];

    /// The node.
    pub const fn node(type_name: &'static str, range: i32) -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::SetLookAndInteract(Self { type_name, range }))
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) -> bool {
        if !memories.accessors(LOOK_AND_INTERACT) {
            return false;
        }
        let range = f64::from(self.range * self.range);
        let me = cx.mob.base().pos;
        let filter = EntityFilter::Type(self.type_name);
        let Some(target) = memories.find_visible(cx, &mut |facts| {
            distance_sqr(facts.pos, me) <= range && filter.test(facts)
        }) else {
            return false;
        };
        memories.set(
            MemoryId::InteractionTarget,
            MemoryValue::Entity(target.entity),
        );
        memories.set(
            MemoryId::LookTarget,
            MemoryValue::Look(PositionTracker::Entity(target.entity, true)),
        );
        true
    }
}

// =============================================================================================
// InteractWith
// =============================================================================================

/// `InteractWith.of(type, interactionRange, INTERACTION_TARGET, speed, stopDistance)` (a
/// one-shot): with no walk target and a visible entity of the type, the nearest one within the
/// range (if any) becomes the interaction and look target and the body walks to it. It runs
/// whenever one of the type is visible.
#[derive(Debug, Clone, PartialEq)]
pub struct InteractWith {
    /// The entity type's name.
    pub type_name: &'static str,
    /// `interactionRange`.
    pub range: i32,
    /// `speedModifier`.
    pub speed: f32,
    /// `stopDistance`.
    pub stop_distance: i32,
}

impl Default for InteractWith {
    fn default() -> Self {
        Self {
            type_name: "minecraft:piglin",
            range: 8,
            speed: 0.6,
            stop_distance: 2,
        }
    }
}

const INTERACT_WITH: &[Access] = &[
    Access::Registered(MemoryId::InteractionTarget),
    Access::Registered(MemoryId::LookTarget),
    Access::Absent(MemoryId::WalkTarget),
    Access::Present(MemoryId::NearestVisibleLivingEntities),
];

impl InteractWith {
    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] = &[
        MemoryId::InteractionTarget,
        MemoryId::LookTarget,
        MemoryId::WalkTarget,
        MemoryId::NearestVisibleLivingEntities,
    ];

    /// The node.
    pub const fn node(type_name: &'static str, range: i32, speed: f32, stop: i32) -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::InteractWith(Self {
            type_name,
            range,
            speed,
            stop_distance: stop,
        }))
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) -> bool {
        if !memories.accessors(INTERACT_WITH) {
            return false;
        }
        let filter = EntityFilter::Type(self.type_name);
        if memories
            .find_visible(cx, &mut |facts| filter.test(facts))
            .is_none()
        {
            return false;
        }
        let range = f64::from(self.range * self.range);
        let me = cx.mob.base().pos;
        if let Some(target) = memories.find_visible(cx, &mut |facts| {
            distance_sqr(facts.pos, me) <= range && filter.test(facts)
        }) {
            memories.set(
                MemoryId::InteractionTarget,
                MemoryValue::Entity(target.entity),
            );
            memories.set(
                MemoryId::LookTarget,
                MemoryValue::Look(PositionTracker::Entity(target.entity, true)),
            );
            memories.set(
                MemoryId::WalkTarget,
                MemoryValue::WalkTarget(WalkTarget {
                    target: PositionTracker::Entity(target.entity, false),
                    speed: self.speed,
                    close_enough: self.stop_distance,
                }),
            );
        }
        true
    }
}
