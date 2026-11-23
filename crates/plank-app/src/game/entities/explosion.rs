//! Primed TNT and explosions in the game loop (M10 design D18–D20): the TNT's tracker view
//! (fuse and block state) and the `explode` packet to every player within 64 blocks after the
//! explosion's work.
//!
//! * The TNT's view is the generic one, whose pairing data carries the synched fuse (index 8)
//!   only when it is not 80 (a chained TNT, S2) and the block state (index 9) only when it is
//!   not plain TNT; a record that has not ticked yet (summoned, loaded) gets them from its
//!   fields.
//! * `explode` ([`ServerState::send_explosion`], drained from the entity outbox in order, so
//!   after the explosion's removals and spawns and before the TNT's own removal): to every
//!   player of the level whose position is within 64 blocks of the centre (distance² < 4096),
//!   with the centre, the radius, the block count, the player's own recorded knockback
//!   (present even when zero, absent when not recorded), the `explosion` particle for a small
//!   explosion (radius below 2 or no block interaction) else `explosion_emitter`, the sound
//!   `entity.generic.explode`, the default block particles (`poof` × 0.5, `smoke`) and the
//!   sound played unless the source is silent.

use plank_game::entity::data::DataValue;
use plank_game::entity::tnt::{DATA_BLOCK_STATE, DATA_FUSE, DEFAULT_FUSE, tnt_block};
use plank_game::entity::{Entity, EntityKind};
use plank_game::world::explosion::{ExplosionOutcome, PACKET_RANGE_SQ};
use plank_protocol::packets::play::{Explode, ParticleOptions};
use plank_types::Vec3;

use super::super::ServerState;
use super::super::tracking::EntityView;
use super::{encode, generic_view, tracking_range, type_info, wire_values};

/// The tracker view of a primed TNT (see the module documentation).
pub(super) fn tnt_view(entity: &Entity) -> Option<EntityView> {
    let EntityKind::PrimedTnt(tnt) = &entity.kind else {
        return None;
    };
    let range = tracking_range(type_info(entity.base.type_id)?.tracking)?;
    let mut view = generic_view(entity, range);
    let data = &entity.base.data;
    let mut extra = Vec::new();
    if data.get(DATA_FUSE).is_none() && tnt.fuse != DEFAULT_FUSE {
        extra.push((DATA_FUSE, DataValue::Int(tnt.fuse)));
    }
    if data.get(DATA_BLOCK_STATE).is_none() && tnt.block_state != tnt_block() {
        extra.push((DATA_BLOCK_STATE, DataValue::Int(i32::from(tnt.block_state))));
    }
    if !extra.is_empty() {
        let mut values: Vec<(u8, DataValue)> = data.values().to_vec();
        values.extend(extra);
        values.sort_by_key(|(index, _)| *index);
        view.data = wire_values(entity.base.type_id, &values);
    }
    Some(view)
}

impl ServerState {
    /// The packet work of an explosion (D20): `explode` per player within 64 blocks.
    pub(super) fn send_explosion(&mut self, outcome: &ExplosionOutcome) {
        let particle = if outcome.is_small() {
            ParticleOptions::EXPLOSION
        } else {
            ParticleOptions::EXPLOSION_EMITTER
        };
        let mut ids: Vec<plank_ports::ConnectionId> = self
            .players
            .iter()
            .filter(|(_, p)| p.pos().distance_squared(outcome.center) < PACKET_RANGE_SQ)
            .map(|(id, _)| *id)
            .collect();
        ids.sort_unstable();
        for id in ids {
            let Some(player) = self.players.get_mut(&id) else {
                continue;
            };
            let entity_id = player.entity_id();
            let knockback = outcome
                .knockback
                .iter()
                .find(|(entity, _)| *entity == entity_id)
                .map(|(_, motion)| {
                    // Paper's knockback event: `(v + k) − v` with the velocity before the push.
                    let v = self
                        .entities
                        .motion_before_push
                        .get(&entity_id)
                        .copied()
                        .unwrap_or(Vec3::ZERO);
                    Vec3::new(
                        (v.x + motion.x) - v.x,
                        (v.y + motion.y) - v.y,
                        (v.z + motion.z) - v.z,
                    )
                });
            let mut packet = Explode::new(
                outcome.center,
                outcome.radius,
                outcome.block_count(),
                knockback,
                particle,
            );
            packet.play_sound = !outcome.silent;
            if let Some(bytes) = encode(&packet) {
                player.send_bytes(&bytes);
            }
        }
        self.entities.motion_before_push.clear();
    }
}

#[cfg(test)]
mod tests;
