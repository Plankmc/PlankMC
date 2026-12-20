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

use plank_types::{BlockPos, Vec3};

use crate::blocks::families::state;
use crate::entity::ai::AiCx;
use crate::entity::ai::brain::memory::{Memories, MemoryId, MemoryValue};
use crate::entity::mob::placement;
use crate::entity::mob::spawn;
use crate::hooks::SpawnReason;
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;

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

/// `SpawnUtil.trySpawnMob(IRON_GOLEM, MOB_SUMMONED, level, pos, 10, 8, 6, LEGACY_IRON_GOLEM,
/// false)`: up to ten positions around the villager, the first one whose column has a valid
/// standing spot and whose golem passes its spawn rule and obstruction check. The level
/// random draws two ints per attempt; the golem's constructor draws from the entity random
/// even when its spawn is then refused.
fn try_spawn_iron_golem(cx: &mut AiCx<'_, '_>) -> Option<i32> {
    let type_id = crate::entity::types::type_id("minecraft:iron_golem")?;
    let start = cx.mob.base().block_pos();
    for _ in 0..SPAWN_ATTEMPTS {
        let (dx, dz) = {
            let random = &mut cx.mob.world.context().random;
            (
                random.next_int_between_inclusive(-SPAWN_RANGE_XZ, SPAWN_RANGE_XZ),
                random.next_int_between_inclusive(-SPAWN_RANGE_XZ, SPAWN_RANGE_XZ),
            )
        };
        let search = BlockPos::new(
            start.x.wrapping_add(dx),
            start.y + SPAWN_RANGE_Y,
            start.z.wrapping_add(dz),
        );
        // `getWorldBorder().isWithinBounds(searchPos)` (the build height is checked too).
        if !cx.mob.world.in_bounds(search) {
            continue;
        }
        let Some(pos) = move_to_possible_spawn_position(cx.mob.world, search, SPAWN_RANGE_Y) else {
            continue;
        };
        let center = Vec3::new(
            f64::from(pos.x) + 0.5,
            f64::from(pos.y),
            f64::from(pos.z) + 0.5,
        );
        // `entityType.create(...)`: the constructor, then a yaw from the level random (head and
        // body follow) and `finalizeSpawn`. Their draws stay made even when the checks below
        // refuse the golem.
        let mut entity = spawn::create(cx.mob.world, type_id, center);
        let yaw = cx.mob.world.context().random.next_float() * 360.0;
        crate::block_entity::spawner::set_spawn_yaw(&mut entity, yaw);
        spawn::finalize_spawn(
            cx.mob.world,
            &mut entity,
            SpawnReason::MobSummoned,
            &mut spawn::SpawnGroupData::default(),
        );
        // `Mob.checkSpawnRules` is true for the golem; `IronGolem.checkSpawnObstruction`
        // decides (a standable floor, three empty blocks, an unobstructed box).
        if !placement::check_obstruction(cx.mob.world, &entity) {
            continue;
        }
        // Nothing of the summon is player-created (the flag stays false).
        let id = spawn::add_mob(cx.mob.world, entity, SpawnReason::MobSummoned)?;
        spawn::play_ambient_sound(cx.mob.world, id);
        return Some(id);
    }
    None
}

/// `SpawnUtil.moveToPossibleSpawnPosition`: from `search` (already `spawnRangeY` above the
/// start), tests the column downwards for a block `LEGACY_IRON_GOLEM` accepts and answers the
/// block above it.
fn move_to_possible_spawn_position(
    world: &dyn BlockWorld,
    search: BlockPos,
    spawn_range_y: i32,
) -> Option<BlockPos> {
    let mut pos = search;
    let mut above_state = world.state(search);
    for _ in -spawn_range_y..=spawn_range_y {
        pos = BlockPos::new(pos.x, pos.y - 1, pos.z);
        let above = BlockPos::new(pos.x, pos.y + 1, pos.z);
        let current = world.state(pos);
        if legacy_iron_golem_can_spawn_on(current, above_state) {
            return Some(above);
        }
        above_state = current;
    }
    None
}

/// `SpawnUtil.Strategy.LEGACY_IRON_GOLEM.canSpawnOn`: the block below is not one of the
/// forbidden ones (leaves, glass and its panes, and a list of odd blocks), the space above is
/// air or a liquid block, and the block below is solid (or powder snow).
fn legacy_iron_golem_can_spawn_on(below: u16, above: u16) -> bool {
    let name = state::name(below);
    let ice = plank_data::physics::block_of_state(below)
        .is_some_and(|b| crate::blocks::classes::is_ice_block(b.class));
    let forbidden =
        ice || matches!(
            name,
            "minecraft:cobweb"
                | "minecraft:cactus"
                | "minecraft:glass_pane"
                | "minecraft:conduit"
                | "minecraft:tnt"
                | "minecraft:glowstone"
                | "minecraft:beacon"
                | "minecraft:sea_lantern"
                | "minecraft:tinted_glass"
                | "minecraft:glass"
        ) || name.ends_with("_stained_glass")
            || name.ends_with("_stained_glass_pane")
            || name.ends_with("_leaves");
    if forbidden {
        return false;
    }
    let above_open = state::is_air(above) || liquid_block(above);
    let below_solid = state::is_solid(below) || name == "minecraft:powder_snow";
    above_open && below_solid
}

/// `BlockState.liquid()`: the block is a liquid block (the property is set for water and
/// lava, not for a waterlogged solid block).
fn liquid_block(block_state: u16) -> bool {
    matches!(
        state::name(block_state),
        "minecraft:water" | "minecraft:lava"
    )
}

#[cfg(test)]
#[path = "golem_tests.rs"]
mod tests;
