//! `WardenEntitySensor` (M11c2 WD): the warden's nearest attackable.
//!
//! It extends the nearest living entity sensor (it runs it first, as vanilla's
//! `super.doTick`), then picks the closest targetable player, else the closest targetable
//! non-player, from the nearest living entities, and writes `nearest_attackable`.
//!
//! The memories here include the four vanilla's brain constructor registers for the warden
//! (`nearest_visible_nemesis`, `recent_projectile`, `touch_cooldown`, `vibration_cooldown`):
//! Plank's [`BrainSpec`](crate::entity::ai::brain::BrainSpec) has no memory list of its own,
//! so the sensor that needs them registers them.

use crate::entity::EntityRef;
use crate::entity::ai::AiCx;
use crate::entity::ai::brain::memory::Memories;
use crate::entity::ai::brain::memory::MemoryId;
use crate::entity::ai::brain::sensor::nearest_living;

/// The memories the sensor (and the warden's memory init list) needs.
pub const REQUIRES: &[MemoryId] = &[
    MemoryId::NearestLivingEntities,
    MemoryId::NearestVisibleLivingEntities,
    MemoryId::NearestAttackable,
    MemoryId::NearestVisibleNemesis,
    MemoryId::RecentProjectile,
    MemoryId::TouchCooldown,
    MemoryId::VibrationCooldown,
];

/// `WardenEntitySensor.doTick`: the nearest living entities, then the closest targetable.
pub fn scan(cx: &mut AiCx<'_, '_>, memories: &mut Memories) {
    nearest_living(cx, memories);
    let nearby: Vec<EntityRef> = memories.entities(MemoryId::NearestLivingEntities).to_vec();
    let mut target: Option<EntityRef> = None;
    for players_only in [true, false] {
        target = nearby.iter().copied().find(|&entity| {
            let is_player = matches!(entity, EntityRef::Player(_));
            is_player == players_only
                && super::warden::can_target_entity(&mut *cx.mob.world, cx.mob.id, entity)
        });
        if target.is_some() {
            break;
        }
    }
    memories.set_optional(
        MemoryId::NearestAttackable,
        target.map(crate::entity::ai::brain::memory::MemoryValue::Entity),
    );
}
