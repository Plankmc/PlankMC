//! `FrogAttackablesSensor` (M11d FR): the nearest visible living entity the frog may attack
//! and eat.
//!
//! It extends `NearestVisibleLivingEntitySensor`: the candidates are the visible living
//! entities within 10 blocks, `Sensor.isEntityAttackable` must hold, the entity must be
//! `Frog.canEat` and it must not be in the `unreachable_tongue_targets` memory. The nearest
//! one becomes `nearest_attackable`; with none the memory is erased.

use crate::entity::EntityRef;
use crate::entity::ai::AiCx;
use crate::entity::ai::brain::memory::{Memories, MemoryId, MemoryValue};
use crate::entity::ai::targeting::TargetingConditions;
use crate::entity::mob::kinds::frog;

/// `requires()`: the parent sensor's memories plus `unreachable_tongue_targets`; the
/// `nearest_attackable` it sets is listed so the write has a slot (the parent sensor lists
/// its own outputs too).
pub const ATTACKABLES_REQUIRES: &[MemoryId] = &[
    MemoryId::NearestLivingEntities,
    MemoryId::NearestVisibleLivingEntities,
    MemoryId::UnreachableTongueTargets,
    MemoryId::NearestAttackable,
];

/// `TARGET_DETECTION_DISTANCE`.
const TARGET_DETECTION_DISTANCE: f64 = 10.0;

/// `FrogAttackablesSensor.doTick`: the nearest matching visible entity into
/// `nearest_attackable`.
pub fn scan_attackables(cx: &mut AiCx<'_, '_>, memories: &mut Memories) {
    let candidates: Vec<EntityRef> = memories
        .get(MemoryId::NearestVisibleLivingEntities)
        .and_then(|value| match value {
            MemoryValue::Visible(visible) => Some(visible.entities.clone()),
            _ => None,
        })
        .unwrap_or_default();
    let unreachable: Vec<EntityRef> = memories
        .entities(MemoryId::UnreachableTongueTargets)
        .to_vec();
    let mut allowed = Vec::new();
    for entity in candidates {
        if unreachable.contains(&entity) {
            continue;
        }
        let Some(facts) = cx.mob.living(entity) else {
            continue;
        };
        if !attackable(cx, &facts) || !frog::can_eat(cx.mob, &facts) {
            continue;
        }
        let pos = cx.mob.base().pos;
        let (dx, dy, dz) = (
            facts.pos.x - pos.x,
            facts.pos.y - pos.y,
            facts.pos.z - pos.z,
        );
        if dx * dx + dy * dy + dz * dz >= TARGET_DETECTION_DISTANCE * TARGET_DETECTION_DISTANCE {
            continue;
        }
        allowed.push(entity);
    }
    let nearest = memories.find_visible(cx, &mut |facts| allowed.contains(&facts.entity));
    memories.set_optional(
        MemoryId::NearestAttackable,
        nearest.map(|facts| MemoryValue::Entity(facts.entity)),
    );
}

/// `Sensor.isEntityAttackable`: `canAttack(target)` and the combat targeting test without a
/// line of sight.
fn attackable(cx: &mut AiCx<'_, '_>, target: &crate::entity::ai::LivingFacts) -> bool {
    if !crate::entity::ai::targeting::can_attack(cx.mob, target) {
        return false;
    }
    TargetingConditions::combat()
        .ignore_line_of_sight()
        .test(cx.mob, None, target)
}
