//! BR: the villager breeding behavior (`VillagerMakeLove`).
//!
//! The IDLE activity runs it for a pair that the idle social behaviors set: both partners
//! hold each other in `BREED_TARGET`. While the behavior runs, both partners look and walk
//! at each other; once the birth time (275..325 ticks, drawn from the entity random at the
//! start) is reached, both eat and a bed is claimed for the child. The bed comes from the
//! level's point-of-interest index ([`BlockWorld::poi_manager`]): a free `minecraft:home`
//! record within 48 blocks that the villager can path to. When a reachable bed exists the
//! child is created through the villager's `getBreedOffspring` (the breeding seam) and takes
//! the bed as its `HOME` memory; when the child cannot be created the ticket is released
//! exactly once.
//!
//! Willingness is the record's: `canBreed` needs 12 food points between `foodLevel` and the
//! inventory, an awake adult. The pair consumes 12 points each at the birth.
//!
//! The dispatch follows the other village packages: [`VillagerBehavior::check_extra`] and
//! its siblings take the stored behavior by `&mut`, so the birth time of the state-carrying
//! variant lives in the brain record across ticks.

use super::super::memory::{Memories, MemoryId, MemoryValue, PositionTracker};
use super::villager::VillagerBehavior;
use super::{distance_sqr, set_walk_and_look, with_other_memories};
use crate::entity::EntityRef;
use crate::entity::ai::AiCx;
use crate::entity::events::EntityEvent;
use crate::entity::mob::breeding::{self, BreedOffspring};
use crate::entity::mob::kinds::villager;
use crate::entity::mob::spawn;
use crate::hooks::SpawnReason;
use crate::village::poi::{Occupancy, PoiKind};
use crate::world::BlockWorld;

/// The speed modifier the pair walks with (`BehaviorUtils.lockGazeAndWalkToEachOther(..., 0.5F, 2)`).
const BREED_SPEED: f32 = 0.5;
/// The close-enough distance of the pair's walk target.
const CLOSE_ENOUGH: i32 = 2;
/// `VillagerMakeLove`'s squared distance for the birth (`body.distanceToSqr(target) > 5.0`).
const BIRTH_DISTANCE_SQR: f64 = 5.0;
/// `VillagerMakeLove.start`'s birth delay: `275 + E.nextInt(50)`.
pub const BIRTH_DELAY_MIN: i32 = 275;
/// The bound of the birth delay's draw.
pub const BIRTH_DELAY_BOUND: i32 = 50;
/// `EntityEvent.IN_LOVE_HEARTS`.
const IN_LOVE_HEARTS: i8 = 18;
/// `EntityEvent.LOVE_HEARTS`.
const LOVE_HEARTS: i8 = 12;
/// `EntityEvent.VILLAGER_ANGRY`.
const VILLAGER_ANGRY: i8 = 13;

/// The running state of `VillagerMakeLove` (vanilla's per-instance `birthTimestamp`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VillagerMakeLoveState {
    /// `birthTimestamp`: the game time the pair gives birth, `275..325` after the start.
    pub birth_timestamp: i64,
}

impl VillagerMakeLoveState {
    /// A stopped behavior's state.
    pub const NEW: Self = Self { birth_timestamp: 0 };
}

/// Neutral one-shot dispatch: `VillagerMakeLove` is timed, so nothing triggers here.
pub fn trigger(
    kind: &mut VillagerBehavior,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    time: i64,
) -> bool {
    let _ = (kind, cx, memories, time);
    false
}

/// The timed `checkExtraStartConditions` of the breed behavior.
pub fn check_extra(
    kind: &mut VillagerBehavior,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
) -> bool {
    match kind {
        VillagerBehavior::VillagerMakeLove(state) => love_check_extra(state, cx, memories),
        _ => false,
    }
}

/// The timed `start` of the breed behavior.
pub fn start(
    kind: &mut VillagerBehavior,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    time: i64,
) {
    if let VillagerBehavior::VillagerMakeLove(state) = kind {
        love_start(state, cx, memories, time);
    }
}

/// The timed `canStillUse` of the breed behavior.
pub fn can_still_use(
    kind: &mut VillagerBehavior,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    time: i64,
) -> bool {
    match kind {
        VillagerBehavior::VillagerMakeLove(state) => love_can_still_use(state, cx, memories, time),
        _ => false,
    }
}

/// The timed `tick` of the breed behavior.
pub fn tick(
    kind: &mut VillagerBehavior,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    time: i64,
) {
    if let VillagerBehavior::VillagerMakeLove(state) = kind {
        love_tick(state, cx, memories, time);
    }
}

/// The timed `stop` of the breed behavior.
pub fn stop(
    kind: &mut VillagerBehavior,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    time: i64,
) {
    if let VillagerBehavior::VillagerMakeLove(state) = kind {
        love_stop(state, cx, memories, time);
    }
}

/// `VillagerMakeLove.checkExtraStartConditions`: both partners are willing and the target is
/// a visible, living villager.
pub fn love_check_extra(
    state: &mut VillagerMakeLoveState,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
) -> bool {
    let _ = state;
    is_breeding_possible(cx, memories)
}

/// `VillagerMakeLove.start`: both partners look and walk at each other, both show the love
/// hearts and the birth time is drawn from the entity random.
pub fn love_start(
    state: &mut VillagerMakeLoveState,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    time: i64,
) {
    let Some(partner) = memories.entity(MemoryId::BreedTarget) else {
        return;
    };
    lock_gaze_and_walk_to_each_other(cx, memories, partner);
    broadcast_couple(cx, partner, IN_LOVE_HEARTS);
    let delay = BIRTH_DELAY_MIN + cx.mob.e().next_int(BIRTH_DELAY_BOUND);
    state.birth_timestamp = time + i64::from(delay);
}

/// `VillagerMakeLove.canStillUse`: before the birth time and still breeding.
pub fn love_can_still_use(
    state: &mut VillagerMakeLoveState,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    time: i64,
) -> bool {
    time <= state.birth_timestamp && is_breeding_possible(cx, memories)
}

/// `VillagerMakeLove.tick`: keeps the pair locked on each other; at the birth time both eat
/// and give birth, before it an occasional unhappy event (`E.nextInt(35) == 0`).
pub fn love_tick(
    state: &mut VillagerMakeLoveState,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    time: i64,
) {
    let Some(partner) = memories.entity(MemoryId::BreedTarget) else {
        return;
    };
    let Some(facts) = cx.mob.living(partner) else {
        return;
    };
    if distance_sqr(cx.mob.base().pos, facts.pos) > BIRTH_DISTANCE_SQR {
        return;
    }
    lock_gaze_and_walk_to_each_other(cx, memories, partner);
    if time >= state.birth_timestamp {
        eat_and_digest(cx);
        eat_and_digest_partner(cx, partner);
        try_to_give_birth(cx, partner);
    } else if cx.mob.e().next_int(35) == 0 {
        broadcast_couple(cx, partner, LOVE_HEARTS);
    }
}

/// `VillagerMakeLove.stop`: the body forgets its breed target (the partner's stays).
pub fn love_stop(
    state: &mut VillagerMakeLoveState,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    time: i64,
) {
    let _ = (state, cx, time);
    memories.erase(MemoryId::BreedTarget);
}

/// `VillagerMakeLove.isBreedingPossible`: the breed target is a valid visible villager and
/// both partners can breed.
fn is_breeding_possible(cx: &mut AiCx<'_, '_>, memories: &mut Memories) -> bool {
    let Some(partner) = memories.entity(MemoryId::BreedTarget) else {
        return false;
    };
    target_is_valid(cx, memories, partner) && can_breed(cx) && partner_can_breed(cx, partner)
}

/// `BehaviorUtils.targetIsValid(brain, BREED_TARGET, VILLAGER)`: the remembered entity is a
/// living villager in `NEAREST_VISIBLE_LIVING_ENTITIES`.
fn target_is_valid(cx: &mut AiCx<'_, '_>, memories: &mut Memories, partner: EntityRef) -> bool {
    let Some(facts) = cx.mob.living(partner) else {
        return false;
    };
    if facts.type_id != villager_type() || !facts.alive {
        return false;
    }
    memories.contains_visible(cx, partner)
}

/// The villager entity type id.
fn villager_type() -> i32 {
    crate::entity::types::type_id("minecraft:villager").unwrap_or(-1)
}

/// `Villager.canBreed`: enough food, awake, adult.
fn can_breed(cx: &AiCx<'_, '_>) -> bool {
    let mob = cx.mob.mob();
    let Some(state) = villager::state(mob) else {
        return false;
    };
    state.can_breed(cx.mob.is_sleeping(), breeding::age(mob))
}

/// The partner's `canBreed`.
fn partner_can_breed(cx: &mut AiCx<'_, '_>, partner: EntityRef) -> bool {
    let EntityRef::Stored(id) = partner else {
        return false;
    };
    cx.mob.with_other_ai(id, |_, mob| {
        villager::state(mob).is_some_and(|state| {
            state.can_breed(mob.mob.sleeping_pos.is_some(), breeding::age(mob))
        })
    }) == Some(true)
}

/// `BehaviorUtils.lockGazeAndWalkToEachOther(body, target, 0.5F, 2)`: both look at each
/// other's eyes and walk to each other.
fn lock_gaze_and_walk_to_each_other(
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    partner: EntityRef,
) {
    let me = EntityRef::Stored(cx.mob.id);
    set_walk_and_look(
        memories,
        PositionTracker::Entity(partner, true),
        BREED_SPEED,
        CLOSE_ENOUGH,
    );
    with_other_memories(cx, partner, |other| {
        set_walk_and_look(
            other,
            PositionTracker::Entity(me, true),
            BREED_SPEED,
            CLOSE_ENOUGH,
        );
    });
}

/// `body.eatAndDigestFood()`.
fn eat_and_digest(cx: &mut AiCx<'_, '_>) {
    if let Some(state) = villager::state_mut(cx.mob.mob_mut()) {
        state.eat_and_digest_food();
    }
}

/// `target.eatAndDigestFood()`.
fn eat_and_digest_partner(cx: &mut AiCx<'_, '_>, partner: EntityRef) {
    let EntityRef::Stored(id) = partner else {
        return;
    };
    let _ = cx.mob.with_other_ai(id, |_, mob| {
        if let Some(state) = villager::state_mut(mob) {
            state.eat_and_digest_food();
        }
    });
}

/// `VillagerMakeLove.tryToGiveBirth`: claims a bed for the child; without one the pair is
/// angry, otherwise the child is bred and takes the bed (or the bed is released again).
fn try_to_give_birth(cx: &mut AiCx<'_, '_>, partner: EntityRef) {
    match take_vacant_bed(cx) {
        // The bed is claimed before the child exists, and given back when none does.
        Some(bed) => match breed(cx, partner) {
            Some(child) => give_bed_to_child(cx, child, bed),
            None => release_bed(cx, bed),
        },
        None => broadcast_couple(cx, partner, VILLAGER_ANGRY),
    }
}

/// `VillagerMakeLove.takeVacantBed`: the first free `HOME` record within 48 blocks that the
/// villager can path to, with its ticket taken.
fn take_vacant_bed(cx: &mut AiCx<'_, '_>) -> Option<plank_types::BlockPos> {
    const RADIUS: i32 = 48;
    let center = cx.mob.base().block_pos();
    let candidates: Vec<plank_types::BlockPos> = {
        let manager = cx.mob.world.poi_manager()?;
        manager
            .find_all_with_type(
                |kind| kind == PoiKind::Home,
                |_| true,
                center,
                RADIUS,
                Occupancy::HasSpace,
            )
            .into_iter()
            .map(|(_, pos)| pos)
            .collect()
    };
    for pos in candidates {
        if !can_reach(cx, pos) {
            continue;
        }
        let entity = cx.mob.id;
        if let Some(manager) = cx.mob.world.poi_manager()
            && manager
                .take(
                    |kind| kind == PoiKind::Home,
                    |_, candidate| candidate == pos,
                    center,
                    RADIUS,
                    entity,
                )
                .is_some()
        {
            return Some(pos);
        }
    }
    None
}

/// `VillagerMakeLove.canReach`: a path to the bed (with the type's valid range) that reaches.
fn can_reach(cx: &mut AiCx<'_, '_>, pos: plank_types::BlockPos) -> bool {
    cx.nav
        .create_path_to_pos(cx.mob, pos, PoiKind::Home.valid_range())
        .is_some_and(|path| path.reached)
}

/// `VillagerMakeLove.breed`: the child through the villager's offspring seam, the parents'
/// age and love reset by the caller's ages, the child placed at the source. Returns the
/// added child's id, `None` when no child was made or its spawn was cancelled.
fn breed(cx: &mut AiCx<'_, '_>, partner: EntityRef) -> Option<i32> {
    let EntityRef::Stored(partner_id) = partner else {
        return None;
    };
    let BreedOffspring::Child(child) = villager::get_breed_offspring(cx.mob, partner_id) else {
        return None;
    };
    let at = cx.mob.base().pos;
    let me = cx.mob.id;
    for id in [me, partner_id] {
        set_age(cx.mob.world, id, breeding::PARENT_AGE);
    }
    let mut child = *child;
    breeding::set_age_of(&mut child, breeding::BABY_START_AGE);
    child.base.pos = at;
    child.base.old_pos = at;
    child.base.yaw = 0.0;
    child.base.pitch = 0.0;
    child.base.old_yaw = 0.0;
    child.base.old_pitch = 0.0;
    let id = spawn::add_mob(cx.mob.world, child, SpawnReason::Breeding)?;
    broadcast(cx, EntityRef::Stored(id), LOVE_HEARTS);
    Some(id)
}

/// `setAge(age)` of the stored mob `id`.
fn set_age(world: &mut dyn BlockWorld, id: i32, age: i32) {
    if let Some(entity) = world.context().entities.get_mut(id) {
        breeding::set_age_of(entity, age);
    }
}

/// `VillagerMakeLove.giveBedToChild`: the child's `HOME` memory is the claimed bed.
fn give_bed_to_child(cx: &mut AiCx<'_, '_>, child: i32, bed: plank_types::BlockPos) {
    let dimension = cx.mob.world.context_ref().environment.dimension.to_owned();
    let _ = cx.mob.with_other_ai(child, |ai, _| {
        if let Some(brain) = ai.brain.as_deref_mut() {
            brain.memories.register(MemoryId::Home);
            brain.memories.set(
                MemoryId::Home,
                MemoryValue::GlobalPos {
                    dimension,
                    pos: bed,
                },
            );
        }
    });
}

/// `level.getPoiManager().release(pos)`: the claimed bed is free again.
fn release_bed(cx: &mut AiCx<'_, '_>, bed: plank_types::BlockPos) {
    let entity = cx.mob.id;
    if let Some(manager) = cx.mob.world.poi_manager() {
        let _ = manager.release(bed, entity);
    }
}

/// `level.broadcastEntityEvent(entity, event)` of another entity.
fn broadcast(cx: &mut AiCx<'_, '_>, entity: EntityRef, event: i8) {
    cx.mob
        .world
        .context()
        .events
        .entities
        .push(EntityEvent::EntityEvent {
            id: entity.id(),
            event,
        });
}

/// `level.broadcastEntityEvent(body, event)`.
fn broadcast_self(cx: &mut AiCx<'_, '_>, event: i8) {
    cx.mob.entity_event(event);
}

/// Shows the same entity event on the partner, then on this villager.
fn broadcast_couple(cx: &mut AiCx<'_, '_>, partner: EntityRef, event: i8) {
    broadcast(cx, partner, event);
    broadcast_self(cx, event);
}

#[cfg(test)]
#[path = "villager_breed_tests.rs"]
mod tests;
