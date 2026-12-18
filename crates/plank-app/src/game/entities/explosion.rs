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
//!   (present even when zero, absent when not recorded), the outcome's visuals (M10b B28): the
//!   small particle for a small explosion (radius below 2 or no block interaction) else the
//!   large one, the sound and the default block particles (`poof` × 0.5, `smoke`) or none;
//!   M10's explosions keep `explosion` / `explosion_emitter`, `entity.generic.explode` and the
//!   default list, wind charges `gust_emitter_small` / `gust_emitter_large`,
//!   `entity.wind_charge.wind_burst` and an empty list (X1 S7). The sound is played unless the
//!   source is silent.
//! * Before the packets (M10b B29, `ServerPlayer.onExplosionHit`): every player the explosion
//!   reached gets its impulse context: a wind charge's explosion sets the impact to the
//!   player's position then and the grace to at least 40, any other explosion zeroes the
//!   grace (the impact stays). Redirectable projectiles whose new owner is a player get that
//!   player's UUID as their owner.

use plank_game::entity::data::DataValue;
use plank_game::entity::tnt::{DATA_BLOCK_STATE, DATA_FUSE, DEFAULT_FUSE, tnt_block};
use plank_game::entity::{Entity, EntityKind};
use plank_game::living::impulse::IMPACT_GRACE;
use plank_game::world::explosion::{ExplosionOutcome, ExplosionVisuals, PACKET_RANGE_SQ};
use plank_protocol::packets::play::{AddEntityMotion, Explode, ParticleOptions, SoundEventRef};
use plank_protocol::types::{LpVec3, VarInt};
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
        self.explosion_hits(outcome);
        // 26.4 sends the impulse of every pushed entity to its controlling player
        // (`add_entity_motion`), whatever the explode packet's range; 26.3 keeps it in
        // explode.
        if plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4) {
            for &(victim, controller, push) in &outcome.motions {
                let Some(connection) = self.player_by_entity_id(controller) else {
                    continue;
                };
                let Some(pushed_to) = self.players.get_mut(&connection) else {
                    continue;
                };
                if let Some(bytes) = encode(&AddEntityMotion {
                    entity_id: VarInt(victim),
                    impulse: LpVec3(push),
                }) {
                    pushed_to.send_bytes(&bytes);
                }
            }
        }
        let particle = particle(&outcome.visuals, outcome.is_small());
        let sound = sound(&outcome.visuals);
        // M12: only the players of the level worked on (a movement packet does not set the
        // other levels' players aside).
        let level = self.world.level;
        let mut ids: Vec<plank_ports::ConnectionId> = self
            .players
            .iter()
            .filter(|(_, p)| p.level() == level)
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
                particle.clone(),
            );
            packet.play_sound = !outcome.silent;
            if let Some(sound) = &sound {
                packet.explosion_sound = Some(sound.clone());
            }
            if !outcome.visuals.block_particles {
                packet.block_particles.clear();
            }
            if let Some(bytes) = encode(&packet) {
                player.send_bytes(&bytes);
            }
        }
        self.entities.motion_before_push.clear();
    }

    /// `onExplosionHit` of the players `outcome` reached (B29) and the owners of the
    /// projectiles it redirected to players (see the module documentation).
    fn explosion_hits(&mut self, outcome: &ExplosionOutcome) {
        for &(entity_id, pos) in &outcome.hit_players {
            let Some(connection) = self.player_by_entity_id(entity_id) else {
                continue;
            };
            let Some(player) = self.players.get_mut(&connection) else {
                continue;
            };
            // `ServerPlayer.onExplosionHit`: the impact position (and a wind charge
            // as the cause) for the fall-after-explosion trigger.
            {
                let living = player.living_mut();
                living.current_explosion_impact_pos = Some(pos);
                living.current_explosion_cause =
                    outcome.sets_impulse.then(|| plank_game::award::EntityFact {
                        entity_type: "minecraft:wind_charge".to_owned(),
                        position: Some(outcome.center),
                        ..plank_game::award::EntityFact::default()
                    });
            }
            let impulse = &mut player.living_mut().impulse;
            if outcome.sets_impulse {
                let grace = impulse.grace.max(IMPACT_GRACE);
                impulse.set(pos, grace);
            } else {
                impulse.grace = 0;
            }
        }
        for &(projectile, owner) in &outcome.redirected_to_players {
            let Some(uuid) = self
                .player_by_entity_id(owner)
                .and_then(|connection| self.players.get(&connection))
                .map(|player| player.uuid().as_u128())
            else {
                continue;
            };
            if let Some(EntityKind::Projectile(record)) = self
                .block_changes
                .context
                .entities
                .get_mut(projectile)
                .map(|entity| &mut entity.kind)
            {
                record.common.owner = Some(uuid);
            }
        }
    }
}

/// The `minecraft:particle_type` option of `visuals`' small or large particle (M10's
/// `explosion` / `explosion_emitter` when the key is unknown).
fn particle(visuals: &ExplosionVisuals, small: bool) -> ParticleOptions {
    let key = if small { visuals.small } else { visuals.large };
    plank_items::registry::id_of("minecraft:particle_type", key)
        .and_then(|id| i32::try_from(id).ok())
        .map_or(
            if small {
                ParticleOptions::EXPLOSION
            } else {
                ParticleOptions::EXPLOSION_EMITTER
            },
            ParticleOptions::Simple,
        )
}

/// The sound holder of `visuals` (`None`: keep the packet's `entity.generic.explode`).
fn sound(visuals: &ExplosionVisuals) -> Option<SoundEventRef> {
    plank_items::registry::id_of("minecraft:sound_event", visuals.sound)
        .and_then(|id| i32::try_from(id).ok())
        .map(SoundEventRef::Registry)
}

#[cfg(test)]
mod tests;
