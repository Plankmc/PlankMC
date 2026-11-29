//! `AnimalMakeLove` (M11a design §5 BH): the partner's `BREED_TARGET` (through
//! `with_other_ai`) and the child (`breeding::spawn_child`).

use std::collections::HashSet;

use super::{closer_than, other_is_panicking, set_walk_and_look, with_other_memories};
use crate::entity::EntityRef;
use crate::entity::ai::brain::behavior::{BehaviorKind, BehaviorNode};
use crate::entity::ai::brain::memory::{
    Memories, MemoryId, MemoryStatus, MemoryValue, PositionTracker,
};
use crate::entity::ai::{AiCx, LivingFacts};
use crate::entity::mob::breeding;

/// `AnimalMakeLove`'s duration (`MAX_DURATION`).
pub const LOVE_DURATION: i32 = 110;

/// `BREED_RANGE`: how close the partners must be for the child.
const BREED_RANGE: f64 = 3.0;

/// `AnimalMakeLove(partnerType, speed, closeEnough)`: an animal in love picks the nearest
/// visible partner of `partner_type` it can mate with (and that is not panicking); both get
/// each other as `BREED_TARGET`, look and walk targets. After `60 + E.nextInt(50)` ticks, once
/// within 3 blocks, the child is spawned and both breed targets are forgotten.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AnimalMakeLove {
    /// The partner's entity type.
    pub partner_type: i32,
    /// The walk speed modifier.
    pub speed: f32,
    /// The walk close-enough distance (vanilla's default 2).
    pub close_enough: i32,
    /// `spawnChildAtTime`.
    pub spawn_child_at: i64,
}

const LOVE_ENTRY: &[(MemoryId, MemoryStatus)] = &[
    (
        MemoryId::NearestVisibleLivingEntities,
        MemoryStatus::ValuePresent,
    ),
    (MemoryId::BreedTarget, MemoryStatus::ValueAbsent),
    (MemoryId::WalkTarget, MemoryStatus::Registered),
    (MemoryId::LookTarget, MemoryStatus::Registered),
    (MemoryId::IsPanicking, MemoryStatus::ValueAbsent),
];

impl AnimalMakeLove {
    /// `new AnimalMakeLove(partnerType, speed, closeEnough)`.
    pub const fn new(partner_type: i32, speed: f32, close_enough: i32) -> Self {
        Self {
            partner_type,
            speed,
            close_enough,
            spawn_child_at: 0,
        }
    }

    /// The node: a leaf lasting 110 ticks (the armadillo: its own type, 1.0, 1).
    pub const fn node(partner_type: i32, speed: f32, close_enough: i32) -> BehaviorNode {
        BehaviorNode::leaf(
            BehaviorKind::AnimalMakeLove(Self::new(partner_type, speed, close_enough)),
            LOVE_DURATION,
            LOVE_DURATION,
        )
    }

    /// The behavior's memory requirements.
    pub fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        LOVE_ENTRY
    }

    /// `checkExtraStartConditions`: in love, with a valid partner.
    pub fn check_extra_start_conditions(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
    ) -> bool {
        self_facts(cx).is_some_and(|me| me.in_love) && self.find_partner(cx, memories).is_some()
    }

    /// `start`: both breed targets, both gazes and walks locked on each other, then the
    /// child time `now + 60 + E.nextInt(50)`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        let Some(partner) = self.find_partner(cx, memories) else {
            return;
        };
        let me = EntityRef::Stored(cx.mob.id);
        memories.set(MemoryId::BreedTarget, MemoryValue::Entity(partner.entity));
        with_other_memories(cx, partner.entity, |other| {
            other.set(MemoryId::BreedTarget, MemoryValue::Entity(me));
        });
        self.lock_gaze_and_walk(cx, memories, partner.entity);
        let delay = 60 + cx.mob.e().next_int(50);
        self.spawn_child_at = time + i64::from(delay);
    }

    /// `canStillUse`: a breed target of the partner type that is alive, can mate, is
    /// visible, the child time not passed, and neither of them panicking.
    pub fn can_still_use(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
        time: i64,
    ) -> bool {
        let Some(partner) = memories.entity(MemoryId::BreedTarget) else {
            return false;
        };
        let Some(facts) = cx.mob.living(partner) else {
            return false;
        };
        if facts.type_id != self.partner_type {
            return false;
        }
        let Some(me) = self_facts(cx) else {
            return false;
        };
        facts.alive
            && can_mate(&me, &facts)
            && memories.contains_visible(cx, partner)
            && time <= self.spawn_child_at
            && !memories.has(MemoryId::IsPanicking)
            && !other_is_panicking(cx, partner)
    }

    /// `tick`: keeps both gazes and walks locked; within 3 blocks at the child time, spawns
    /// the child and forgets both breed targets.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        let Some(partner) = memories.entity(MemoryId::BreedTarget) else {
            return;
        };
        self.lock_gaze_and_walk(cx, memories, partner);
        let Some(facts) = cx.mob.living(partner) else {
            return;
        };
        if closer_than(cx.mob.base().pos, facts.pos, BREED_RANGE) && time >= self.spawn_child_at {
            if let EntityRef::Stored(id) = partner {
                breeding::spawn_child(cx.mob, id);
            }
            memories.erase(MemoryId::BreedTarget);
            with_other_memories(cx, partner, |other| other.erase(MemoryId::BreedTarget));
        }
    }

    /// `stop`: forgets the breed, walk and look targets; the child time is reset.
    pub fn stop(&mut self, _: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        memories.erase(MemoryId::BreedTarget);
        memories.erase(MemoryId::WalkTarget);
        memories.erase(MemoryId::LookTarget);
        self.spawn_child_at = 0;
    }

    /// `BehaviorUtils.lockGazeAndWalkToEachOther(body, partner, speed, closeEnough)`: both
    /// look at each other's eyes and walk to each other.
    fn lock_gaze_and_walk(
        &self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
        partner: EntityRef,
    ) {
        let me = EntityRef::Stored(cx.mob.id);
        let (speed, close) = (self.speed, self.close_enough);
        set_walk_and_look(
            memories,
            PositionTracker::Entity(partner, true),
            speed,
            close,
        );
        with_other_memories(cx, partner, |other| {
            set_walk_and_look(other, PositionTracker::Entity(me, true), speed, close);
        });
    }

    /// `findValidBreedPartner`: the nearest visible entity of the partner type the mob can
    /// mate with and that is not panicking.
    fn find_partner(&self, cx: &mut AiCx<'_, '_>, memories: &mut Memories) -> Option<LivingFacts> {
        let me = self_facts(cx)?;
        // The panic state of every candidate, read before the walk (the filter cannot reach
        // the other mobs' AI while it holds the context); reading it has no side effects.
        let candidates = match memories.get(MemoryId::NearestVisibleLivingEntities) {
            Some(MemoryValue::Visible(visible)) => visible.entities.clone(),
            _ => Vec::new(),
        };
        let panicking: HashSet<EntityRef> = candidates
            .into_iter()
            .filter(|&entity| other_is_panicking(cx, entity))
            .collect();
        let partner_type = self.partner_type;
        memories.find_visible(cx, &mut |facts| {
            facts.type_id == partner_type
                && !facts.is_player
                && can_mate(&me, facts)
                && !panicking.contains(&facts.entity)
        })
    }
}

/// The mob's own snapshot.
fn self_facts(cx: &AiCx<'_, '_>) -> Option<LivingFacts> {
    cx.mob.living(EntityRef::Stored(cx.mob.id))
}

/// `Animal.canMate(partner)`: another animal of the same type, both in love.
pub fn can_mate(me: &LivingFacts, partner: &LivingFacts) -> bool {
    partner.entity != me.entity && partner.type_id == me.type_id && me.in_love && partner.in_love
}
