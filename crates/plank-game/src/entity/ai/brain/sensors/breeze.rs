//! `BreezeAttackEntitySensor` (M11c2 BR): the nearest living entities (as its parent sensor
//! does), then the first of them that is attackable as `nearest_attackable`.

use crate::entity::ai::AiCx;
use crate::entity::ai::brain::memory::{Memories, MemoryId, MemoryValue};
use crate::entity::ai::brain::sensors::players::is_entity_attackable;

/// `requires()`: the parent's memories and `NEAREST_ATTACKABLE`.
pub const REQUIRES: &[MemoryId] = &[
    MemoryId::NearestLivingEntities,
    MemoryId::NearestVisibleLivingEntities,
    MemoryId::NearestAttackable,
];

/// `doTick`.
pub fn scan(cx: &mut AiCx<'_, '_>, memories: &mut Memories) {
    super::super::sensor::nearest_living(cx, memories);
    let Some(MemoryValue::Entities(nearby)) = memories.get(MemoryId::NearestLivingEntities) else {
        return;
    };
    let nearby = nearby.clone();
    let attack_target = memories.entity(MemoryId::AttackTarget);
    let mut found = None;
    for entity in nearby {
        let Some(facts) = cx.mob.living(entity) else {
            continue;
        };
        if facts.creative || facts.spectator {
            continue;
        }
        if is_entity_attackable(cx.mob, cx.sensing, attack_target, &facts) {
            found = Some(entity);
            break;
        }
    }
    memories.set_optional(MemoryId::NearestAttackable, found.map(MemoryValue::Entity));
}
