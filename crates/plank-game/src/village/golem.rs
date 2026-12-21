//! Golem summoning (M11e, package BR): the villagers' agreement and the iron golem spawn.
//!
//! `Villager.spawnGolemIfNeeded` runs from two call sites: the panic trigger (`VillagerPanicTrigger`
//! ticks it every 100 ticks with three agreeing villagers) and the gossip exchange
//! (`Villager.gossip`, five). A villager wants a golem when it slept in the last 24000 ticks
//! (`LAST_SLEPT`) and has not detected one recently (`GOLEM_DETECTED_RECENTLY`, a 599-tick
//! memory set by [`golem_detected`]). When enough nearby villagers (the 10-block box, at most
//! five counted) agree, the level tries to place an iron golem ten times around the villager
//! with the level random, and every nearby villager then remembers the golem.
//!
//! The iron golem itself is M11d IG; its summon here goes through the shared spawn path with
//! `SpawnReason::MOB_SUMMONED` and the golem's own spawn rule. See `M11E-PLAN.md` and design
//! §4 (BR).

use crate::entity::ai::AiCx;
use crate::entity::ai::brain::memory::{Memories, MemoryId, MemoryValue};
use crate::hooks::SpawnReason;

/// `Villager.HOW_FAR_AWAY_TO_TALK_TO_OTHER_VILLAGERS_ABOUT_GOLEMS`: the villagers that
/// agree are searched in the box inflated by this much.
pub const TALK_RADIUS: f64 = 10.0;
/// `Villager.HOW_MANY_VILLAGERS_NEED_TO_AGREE_TO_SPAWN_A_GOLEM`: the gossip call site.
pub const GOLEM_AGREEMENT: i32 = 5;
/// The panic trigger's agreement (`spawnGolemIfNeeded(level, timestamp, 3)`).
pub const PANIC_AGREEMENT: i32 = 3;
/// `GolemSensor.MEMORY_TIME_TO_LIVE`: the detection memory's expiry, in brain ticks.
pub const GOLEM_DETECTED_TTL: i64 = 599;
/// `Villager.TIME_SINCE_SLEEPING_FOR_GOLEM_SPAWNING`: the sleep window.
pub const TIME_SINCE_SLEEPING: i64 =
    crate::entity::mob::kinds::villager::VillagerState::TIME_SINCE_SLEEPING_FOR_GOLEM_SPAWNING;
/// `SpawnUtil.trySpawnMob`'s attempts for a summoned golem.
pub const SPAWN_ATTEMPTS: i32 = 10;
/// `SpawnUtil.trySpawnMob`'s horizontal range.
pub const SPAWN_RANGE_XZ: i32 = 8;
/// `SpawnUtil.trySpawnMob`'s vertical range.
pub const SPAWN_RANGE_Y: i32 = 6;

/// `GolemSensor.golemDetected`: `GOLEM_DETECTED_RECENTLY` true for 599 ticks.
pub fn golem_detected(memories: &mut Memories) {
    memories.set_with_expiry(
        MemoryId::GolemDetectedRecently,
        MemoryValue::Bool(true),
        GOLEM_DETECTED_TTL,
    );
}

/// `Villager.wantsToSpawnGolem`: the villager slept recently and has not detected a golem.
pub fn wants_to_spawn_golem(cx: &AiCx<'_, '_>, memories: &Memories) -> bool {
    golem_spawn_conditions_met(cx, memories) && !memories.has(MemoryId::GolemDetectedRecently)
}

/// `Villager.golemSpawnConditionsMet`: a `LAST_SLEPT` within the last 24000 ticks.
fn golem_spawn_conditions_met(cx: &AiCx<'_, '_>, memories: &Memories) -> bool {
    let game_time = cx.mob.game_time();
    memories
        .long(MemoryId::LastSlept)
        .is_some_and(|last_slept| game_time - last_slept < TIME_SINCE_SLEEPING)
}

/// `VillagerPanicTrigger.tick`'s golem part: every 100 ticks, three agreeing villagers.
pub fn panic_tick(cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
    if time % 100 == 0 {
        let _ = spawn_golem_if_needed(cx, memories, PANIC_AGREEMENT);
    }
}

/// `Villager.gossip`'s golem part: five agreeing villagers after a gossip exchange.
pub fn gossip_tick(cx: &mut AiCx<'_, '_>, memories: &mut Memories) {
    let _ = spawn_golem_if_needed(cx, memories, GOLEM_AGREEMENT);
}

/// `Villager.spawnGolemIfNeeded`: this villager wants a golem and enough nearby villagers
/// agree, so the level tries to summon one; on success every nearby villager remembers it.
/// Returns the golem's id.
pub fn spawn_golem_if_needed(
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    villagers_needed_to_agree: i32,
) -> Option<i32> {
    if !wants_to_spawn_golem(cx, memories) {
        return None;
    }
    // `getEntitiesOfClass(Villager.class, box)`: every villager in the inflated box (the
    // caller included), in index order.
    let box_ = inflate(cx.mob.base().bounding_box(), TALK_RADIUS);
    let type_id = villager_type();
    let mut nearby: Vec<i32> = Vec::new();
    cx.mob.living_in_of(
        &box_,
        &|candidate, is_player| !is_player && candidate == type_id,
        &mut |facts| {
            if let crate::entity::EntityRef::Stored(id) = facts.entity {
                nearby.push(id);
            }
            true
        },
    );
    // `.filter(wantsToSpawnGolem).limit(5)`: at most five are counted.
    let mut agreeing = 0;
    for &id in &nearby {
        if agreeing >= GOLEM_AGREEMENT {
            break;
        }
        if id == cx.mob.id || other_wants_golem(cx, id) {
            agreeing += 1;
        }
    }
    if agreeing < villagers_needed_to_agree {
        return None;
    }
    let golem = try_spawn_iron_golem(cx)?;
    // `nearbyVillagers.forEach(GolemSensor::golemDetected)`: all of them, not only the five.
    for id in nearby {
        if id == cx.mob.id {
            golem_detected(memories);
        } else {
            other_golem_detected(cx, id);
        }
    }
    Some(golem)
}

/// Another villager's `wantsToSpawnGolem`.
pub(crate) fn other_wants_golem(cx: &mut AiCx<'_, '_>, id: i32) -> bool {
    let game_time = cx.mob.game_time();
    cx.mob.with_other_ai(id, |ai, _| {
        ai.brain.as_deref().is_some_and(|brain| {
            brain
                .memories
                .long(MemoryId::LastSlept)
                .is_some_and(|last_slept| game_time - last_slept < TIME_SINCE_SLEEPING)
                && !brain.memories.has(MemoryId::GolemDetectedRecently)
        })
    }) == Some(true)
}

/// Another villager's `GolemSensor.golemDetected`.
fn other_golem_detected(cx: &mut AiCx<'_, '_>, id: i32) {
    let _ = cx.mob.with_other_ai(id, |ai, _| {
        if let Some(brain) = ai.brain.as_deref_mut() {
            golem_detected(&mut brain.memories);
        }
    });
}

/// The villager entity type id.
fn villager_type() -> i32 {
    crate::entity::types::type_id("minecraft:villager").unwrap_or(-1)
}

/// A box inflated by `amount` on every axis (`AABB.inflate`).
fn inflate(aabb: [f64; 6], amount: f64) -> [f64; 6] {
    [
        aabb[0] - amount,
        aabb[1] - amount,
        aabb[2] - amount,
        aabb[3] + amount,
        aabb[4] + amount,
        aabb[5] + amount,
    ]
}

/// `SpawnUtil.trySpawnMob(IRON_GOLEM, MOB_SUMMONED, level, pos, 10, 8, 6,
/// LEGACY_IRON_GOLEM, false)` through the shared spawn search: up to ten positions
/// around the villager, the first whose golem passes its obstruction check. The
/// level random draws two ints per attempt; the golem's constructor draws from the
/// entity random even when its spawn is then refused.
fn try_spawn_iron_golem(cx: &mut AiCx<'_, '_>) -> Option<i32> {
    let type_id = crate::entity::types::type_id("minecraft:iron_golem")?;
    let start = cx.mob.base().block_pos();
    crate::entity::spawn_util::try_spawn_mob(
        cx.mob.world,
        type_id,
        SpawnReason::MobSummoned,
        start,
        SPAWN_ATTEMPTS,
        SPAWN_RANGE_XZ,
        SPAWN_RANGE_Y,
        crate::entity::spawn_util::Strategy::LegacyIronGolem,
        true,
        false,
    )
}

#[cfg(test)]
#[path = "golem_tests.rs"]
mod tests;
