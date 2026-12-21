//! Bell resonance (M11e BL): `BellBlockEntity`'s state, timings and reveal rules.
//!
//! Ringing a bell starts a 50-tick shake; from tick 5 on it resonates for 40 ticks, searching
//! for entities in 48 blocks: villagers in 32 blocks hear it (their heard-bell memory), and
//! raiders in 48 blocks glow for 60 ticks. Paper fires `BellRingEvent` (at
//! [`crate::redstone::bell::attempt_to_ring`]) and `BellResonateEvent` with the list of
//! entities to reveal (at the end of the resonance).
//!
//! The bell's state is the live block entity's ([`crate::block_entity::LiveState::Bell`]),
//! ticked by [`ticker`] through the block-entity tickers. The source owns no saved keys: the
//! shake, the resonance and the cached nearby list are transient.

use plank_data::shapes::Aabb;
use plank_types::{BlockPos, Vec3};

use crate::block_entity::{LiveState, with_live_ticking};
use crate::entity::EntityKind;
use crate::entity::mob::tick::type_tagged;
use crate::hooks::BellResonate;
use crate::living::effects::{MobEffectInstance, add_effect, effect_id};
use crate::redstone::interact::play_sound;
use crate::world::events::SoundSource;
use crate::world::{BlockWorld, Direction};

/// `BellBlockEntity.DURATION`: the shake lasts this many ticks.
pub const DURATION: i32 = 50;
/// `BellBlockEntity.GLOW_DURATION`: how long a revealed raider glows.
pub const GLOW_DURATION: i32 = 60;
/// `BellBlockEntity.MIN_TICKS_BETWEEN_SEARCHES`.
pub const MIN_TICKS_BETWEEN_SEARCHES: i32 = 60;
/// `BellBlockEntity.MAX_RESONATION_TICKS`.
pub const MAX_RESONATION_TICKS: i32 = 40;
/// `BellBlockEntity.TICKS_BEFORE_RESONATION`.
pub const TICKS_BEFORE_RESONATION: i32 = 5;
/// `BellBlockEntity.SEARCH_RADIUS`.
pub const SEARCH_RADIUS: i32 = 48;
/// `BellBlockEntity.HEAR_BELL_RADIUS`: villagers this close get the heard-bell memory.
pub const HEAR_BELL_RADIUS: i32 = 32;
/// `BellBlockEntity.HIGHLIGHT_RAIDERS_RADIUS`.
pub const HIGHLIGHT_RAIDERS_RADIUS: i32 = 48;

/// One bell's ringing state (the block entity's own fields).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BellResonance {
    /// Ticks since the ring.
    pub ticks: i32,
    /// Whether the bell is shaking.
    pub shaking: bool,
    /// Whether it is resonating.
    pub resonating: bool,
    /// Ticks of resonance so far.
    pub resonation_ticks: i32,
    /// The nearby entities found by the last search (entity ids); `None` until the first one.
    pub nearby: Option<Vec<i32>>,
    /// The direction of the last hit (the shake's direction for the client).
    pub click_direction: Option<Direction>,
    /// `lastRingTimestamp`: the game time of the last search.
    pub last_ring_timestamp: i64,
}

impl BellResonance {
    /// The cached nearby entities, empty before the first search.
    fn nearby(&self) -> &[i32] {
        self.nearby.as_deref().unwrap_or_default()
    }

    /// The cached nearby entities, for change.
    fn nearby_mut(&mut self) -> &mut Vec<i32> {
        self.nearby.get_or_insert_with(Vec::new)
    }
}

/// `BellBlockEntity.onHit(direction)` (from `BellBlock.attemptToRing`): the bell starts
/// shaking (or restarts its shake).
pub fn on_hit(world: &mut dyn BlockWorld, pos: BlockPos, direction: Direction) {
    with_live_ticking(world, pos, |_, live| {
        if let LiveState::Bell(bell) = &mut live.state {
            bell.click_direction = Some(direction);
            if bell.shaking {
                bell.ticks = 0;
            } else {
                bell.shaking = true;
            }
        }
    });
}

/// `BellBlockEntity.triggerEvent` for the ring block event: refreshes the nearby entities
/// (setting the heard-bell memory) and restarts the shake and the resonance.
pub fn trigger(world: &mut dyn BlockWorld, pos: BlockPos, direction: Direction) {
    with_live_ticking(world, pos, |world, live| {
        if let LiveState::Bell(bell) = &mut live.state {
            update_entities(world, pos, bell);
            bell.resonation_ticks = 0;
            bell.click_direction = Some(direction);
            bell.ticks = 0;
            bell.shaking = true;
        }
    });
}

/// `BellBlockEntity.tick`: advances `bell` and reports whether a resonance just ended.
///
/// The order is the source's: the shake counter, its end (clearing the cached list when no
/// resonance is running, Paper's memory-leak fix), the raider test that starts the resonance
/// with its sound, and the resonance's own countdown to the reveal.
pub fn tick(world: &mut dyn BlockWorld, bell_pos: BlockPos, state: &mut BellResonance) -> bool {
    if state.shaking {
        state.ticks += 1;
    }
    if state.ticks >= DURATION {
        state.shaking = false;
        if !state.resonating {
            state.nearby_mut().clear();
        }
        state.ticks = 0;
    }
    // The raider test (and its sound) runs only once the shake is old enough and no
    // resonance has counted yet.
    if state.ticks >= TICKS_BEFORE_RESONATION && state.resonation_ticks == 0 {
        let cached = state.nearby();
        if are_raiders_nearby(world.as_dyn(), bell_pos, cached) {
            state.resonating = true;
            play_sound(
                world,
                bell_pos,
                "minecraft:block.bell.resonate",
                SoundSource::Blocks,
                1.0,
                1.0,
                None,
            );
        }
    }
    let mut just_finished = false;
    if state.resonating && state.resonation_ticks >= MAX_RESONATION_TICKS {
        make_nearby_raiders_glow(world, bell_pos, state.nearby());
        // Paper: fix bell block entity memory leak.
        state.nearby_mut().clear();
        state.resonating = false;
        just_finished = true;
    } else if state.resonating {
        state.resonation_ticks += 1;
    }
    just_finished
}

/// The bell's block-entity ticker: one [`tick`] of the live bell at `pos`.
pub fn ticker(world: &mut dyn BlockWorld, pos: BlockPos) {
    with_live_ticking(world, pos, |world, live| {
        if let LiveState::Bell(bell) = &mut live.state {
            tick(world, pos, bell);
        }
    });
}

/// `BellBlockEntity.updateEntities`: at most every [`MIN_TICKS_BETWEEN_SEARCHES`] ticks (or
/// when nothing was searched yet), caches the mobs in the 48-block box, then gives every one
/// within [`HEAR_BELL_RADIUS`] the heard-bell memory (registered brains only, villagers), and
/// drops the cached ones that died (Paper's memory-leak fix).
fn update_entities(world: &mut dyn BlockWorld, pos: BlockPos, bell: &mut BellResonance) {
    let time = world.game_time();
    if bell.nearby.is_none()
        || time > bell.last_ring_timestamp + i64::from(MIN_TICKS_BETWEEN_SEARCHES)
    {
        bell.last_ring_timestamp = time;
        let box48 = search_box(pos);
        let nearby = world
            .context_ref()
            .entities
            .entities_in(&box48, |entity| matches!(&entity.kind, EntityKind::Mob(_)));
        bell.nearby = Some(nearby);
    }
    let heard: Vec<i32> = bell
        .nearby()
        .iter()
        .copied()
        .filter(|&id| {
            world.context_ref().entities.get(id).is_some_and(|entity| {
                is_alive_mob(entity)
                    && closer_to_center_than(pos, entity.base.pos, f64::from(HEAR_BELL_RADIUS))
            })
        })
        .collect();
    for id in heard {
        set_heard_bell_memory(world, id, time);
    }
    bell.nearby_mut().retain(|&id| {
        world
            .context_ref()
            .entities
            .get(id)
            .is_some_and(is_alive_mob)
    });
}

/// `BellBlockEntity.areRaidersNearby`: an alive raider within [`HEAR_BELL_RADIUS`].
fn are_raiders_nearby(world: &dyn BlockWorld, pos: BlockPos, nearby: &[i32]) -> bool {
    nearby.iter().copied().any(|id| {
        world.context_ref().entities.get(id).is_some_and(|entity| {
            is_alive_mob(entity)
                && closer_to_center_than(pos, entity.base.pos, f64::from(HEAR_BELL_RADIUS))
                && type_tagged(entity.base.type_id, "minecraft:raiders")
        })
    })
}

/// `BellBlockEntity.makeRaidersGlow`: Paper's `BellResonateEvent` over the alive raiders
/// within [`HIGHLIGHT_RAIDERS_RADIUS`], then every entity of the (possibly changed) list gets
/// glowing for [`GLOW_DURATION`] ticks.
fn make_nearby_raiders_glow(world: &mut dyn BlockWorld, pos: BlockPos, nearby: &[i32]) {
    let in_range: Vec<i32> = nearby
        .iter()
        .copied()
        .filter(|&id| {
            world.context_ref().entities.get(id).is_some_and(|entity| {
                is_alive_mob(entity)
                    && closer_to_center_than(
                        pos,
                        entity.base.pos,
                        f64::from(HIGHLIGHT_RAIDERS_RADIUS),
                    )
                    && type_tagged(entity.base.type_id, "minecraft:raiders")
            })
        })
        .collect();
    let scope = world.context_ref().hook_scope();
    let event = BellResonate {
        pos,
        entities: in_range,
    };
    let decision = world
        .context()
        .hooks
        .ask(|hooks| hooks.bell_resonate(scope, &event));
    let revealed = decision.modification().unwrap_or(event.entities);
    for id in revealed {
        glow(world, id);
    }
}

/// `LivingEntity.addEffect(new MobEffectInstance(MobEffects.GLOWING, 60))`.
fn glow(world: &mut dyn BlockWorld, id: i32) {
    let effect = MobEffectInstance::new(effect_id("minecraft:glowing"), GLOW_DURATION, 0);
    let _ = crate::entity::mob::living::with_living(world, id, |state, ctx| {
        add_effect(state, ctx, effect);
    });
}

/// `brain.setMemory(HEARD_BELL_TIME, gameTime)` of a stored mob, when its brain registered
/// the memory (villagers do; every other mob ignores it, as vanilla's unregistered set does).
fn set_heard_bell_memory(world: &mut dyn BlockWorld, id: i32, time: i64) {
    use crate::entity::ai::brain::memory::{MemoryId, MemoryStatus, MemoryValue};
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    let EntityKind::Mob(mob) = &mut entity.kind else {
        return;
    };
    let Some(brain) = mob.ai.as_deref_mut().and_then(|ai| ai.brain.as_deref_mut()) else {
        return;
    };
    if brain
        .memories
        .check(MemoryId::HeardBellTime, MemoryStatus::Registered)
    {
        brain
            .memories
            .set(MemoryId::HeardBellTime, MemoryValue::Long(time));
    }
}

/// Whether a record is a living entity that is alive (`isAlive`: not removed and, for a mob,
/// with health left).
fn is_alive_mob(entity: &crate::entity::Entity) -> bool {
    entity.base.is_alive()
        && matches!(&entity.kind, EntityKind::Mob(mob) if mob.living.health > 0.0)
}

/// The search box: `new AABB(pos).inflate(48)` (the unit cube around the bell, expanded).
fn search_box(pos: BlockPos) -> Aabb {
    let radius = f64::from(SEARCH_RADIUS);
    let (x, y, z) = (f64::from(pos.x), f64::from(pos.y), f64::from(pos.z));
    [
        x - radius,
        y - radius,
        z - radius,
        x + 1.0 + radius,
        y + 1.0 + radius,
        z + 1.0 + radius,
    ]
}

/// `Vec3i.closerToCenterThan(pos, distance)`: the squared distance from the block's centre,
/// strictly below `distance` squared.
fn closer_to_center_than(block: BlockPos, point: Vec3, distance: f64) -> bool {
    let dx = point.x - (f64::from(block.x) + 0.5);
    let dy = point.y - (f64::from(block.y) + 0.5);
    let dz = point.z - (f64::from(block.z) + 0.5);
    dx * dx + dy * dy + dz * dz < distance * distance
}

#[cfg(test)]
mod tests;
