//! `PlayerSensor` (`nearest_players`, M11c1 HG) and `Sensor.isEntityAttackable`
//! ([`is_entity_attackable`]).
//!
//! The non-spectator players of the level closer than the mob's follow range, nearest first
//! (a stable sort by squared distance): `nearest_players`; the first of them that passes
//! `isEntityTargetable`: `nearest_visible_player`; those visible players that pass
//! `isEntityAttackable`: `nearest_visible_targetable_players` and its first,
//! `nearest_visible_targetable_player`. It draws nothing.

use crate::entity::EntityRef;
use crate::entity::ai::brain::memory::{
    FOLLOW_RANGE, Memories, MemoryId, MemoryValue, is_entity_targetable,
};
use crate::entity::ai::sensing::Sensing;
use crate::entity::ai::targeting::TargetingConditions;
use crate::entity::ai::{AiCx, LivingFacts};
use crate::entity::mob::{MobCtx, player_facts};

/// `requires()`: the memories the sensor registers.
pub const REQUIRES: &[MemoryId] = &[
    MemoryId::NearestPlayers,
    MemoryId::NearestVisiblePlayer,
    MemoryId::NearestVisibleAttackablePlayer,
    MemoryId::NearestVisibleAttackablePlayers,
];

/// `doTick`.
pub fn scan(cx: &mut AiCx<'_, '_>, memories: &mut Memories) {
    let range = cx.mob.attribute(FOLLOW_RANGE);
    let pos = cx.mob.base().pos;
    let mut players: Vec<LivingFacts> = cx
        .mob
        .world
        .players()
        .iter()
        .map(player_facts)
        .filter(|facts| !facts.spectator)
        .filter(|facts| super::super::behaviors::distance_sqr(pos, facts.pos) < range * range)
        .collect();
    players.sort_by(|a, b| {
        super::super::behaviors::distance_sqr(pos, a.pos)
            .total_cmp(&super::super::behaviors::distance_sqr(pos, b.pos))
    });
    memories.set(
        MemoryId::NearestPlayers,
        MemoryValue::Entities(players.iter().map(|facts| facts.entity).collect()),
    );
    let attack_target = memories.entity(MemoryId::AttackTarget);
    let visible: Vec<LivingFacts> = players
        .into_iter()
        .filter(|facts| is_entity_targetable(cx, attack_target, facts))
        .collect();
    memories.set_optional(
        MemoryId::NearestVisiblePlayer,
        visible
            .first()
            .map(|facts| MemoryValue::Entity(facts.entity)),
    );
    let attackable: Vec<EntityRef> = visible
        .iter()
        .filter(|facts| is_entity_attackable(cx.mob, cx.sensing, attack_target, facts))
        .map(|facts| facts.entity)
        .collect();
    memories.set_optional(
        MemoryId::NearestVisibleAttackablePlayer,
        attackable
            .first()
            .map(|&entity| MemoryValue::Entity(entity)),
    );
    memories.set(
        MemoryId::NearestVisibleAttackablePlayers,
        MemoryValue::Entities(attackable),
    );
}

/// `Sensor.isEntityAttackable(level, body, target)`: the combat conditions over the mob's
/// follow range (with invisibility testing off for its attack target `attack_target`) and
/// line of sight through `sensing` (outside the AI tick a fresh [`Sensing`] computes it).
pub fn is_entity_attackable(
    mob: &mut MobCtx<'_>,
    sensing: &mut Sensing,
    attack_target: Option<EntityRef>,
    target: &LivingFacts,
) -> bool {
    let range = mob.attribute(FOLLOW_RANGE);
    let mut conditions = TargetingConditions::combat().range(range);
    if attack_target == Some(target.entity) {
        conditions = conditions.ignore_invisibility_testing();
    }
    conditions.test(mob, Some(sensing), target)
}
