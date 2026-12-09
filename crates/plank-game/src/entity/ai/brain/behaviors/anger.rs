//! `StopBeingAngryIfTargetDead` (M11c1 HG) and the `angry_at` UUID lookup
//! ([`entity_by_uuid`]). It draws nothing.

use crate::entity::ai::AiCx;
use crate::entity::ai::brain::behavior::{BehaviorNode, OneShotKind};
use crate::entity::ai::brain::memory::{Memories, MemoryId, MemoryValue};
use crate::entity::mob::MobCtx;
use crate::entity::{EntityKind, EntityRef};

/// `StopBeingAngryIfTargetDead.create()` (a one-shot): with `angry_at` present, forgets it
/// when the entity it names is a living entity that is dead or dying, unless it is a player
/// and `forgive_dead_players` is off. It runs whenever the memory is present.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StopBeingAngryIfTargetDead;

impl StopBeingAngryIfTargetDead {
    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] = &[MemoryId::AngryAt];

    /// The node.
    pub const fn node() -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::StopBeingAngryIfTargetDead(Self))
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) -> bool {
        let Some(MemoryValue::Uuid(uuid)) = memories.get(MemoryId::AngryAt) else {
            return false;
        };
        let uuid = *uuid;
        let dead = entity_by_uuid(cx.mob, uuid)
            .and_then(|entity| cx.mob.living(entity))
            .filter(|facts| !facts.alive)
            .is_some_and(|facts| !facts.is_player || cx.mob.rules().forgive_dead_players);
        if dead {
            memories.erase(MemoryId::AngryAt);
        }
        true
    }
}

/// `ServerLevel.getEntity(uuid)` among the living entities: a player of the level (its
/// facts' UUID), else a stored mob.
pub fn entity_by_uuid(mob: &MobCtx<'_>, uuid: u128) -> Option<EntityRef> {
    if let Some(player) = mob
        .world
        .players()
        .iter()
        .find(|player| player.uuid == uuid)
    {
        return Some(EntityRef::Player(player.entity_id));
    }
    mob.world
        .context_ref()
        .entities
        .iter()
        .find(|entity| entity.base.uuid == uuid && matches!(entity.kind, EntityKind::Mob(_)))
        .map(|entity| EntityRef::Stored(entity.base.id))
}

/// The UUID of the living entity `entity` (`EntityReference` of an anger target).
pub fn uuid_of(mob: &MobCtx<'_>, entity: EntityRef) -> Option<u128> {
    match entity {
        EntityRef::Player(id) => mob
            .world
            .players()
            .iter()
            .find(|player| player.entity_id == id)
            .map(|player| player.uuid),
        EntityRef::Stored(id) => mob
            .world
            .context_ref()
            .entities
            .get(id)
            .map(|entity| entity.base.uuid),
    }
}
