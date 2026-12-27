//! The application's player port (M10b design B9): what the domain entity phase's projectile
//! ticks read about the players and ask of them at once
//! ([`plank_game::entity::players::PlayerPort`]).
//!
//! The entity phase lends the level's blocks and this port side by side
//! ([`ServerState::entity_phase_parts`]): the port borrows the players, the trackers and the
//! entity state, the world borrows the chunks and the block changes. The port's rule (B9):
//! before a hurt or a change it **drains the entity outbox** of the world it is given, so the
//! packets interleave in vanilla's order (X1 S4: `damage_event`, the hurt sound,
//! `game_event 6`, `entity.arrow.hit`, `remove_entities`).
//!
//! # What the port does with the borrowed parts
//!
//! * [`PlayerPort::living`] reads a player's facts (alive, game mode, fire, stuck arrows,
//!   blocking, box, eyes, motion, rotation).
//! * [`PlayerPort::hurt`] runs the damage pipeline (`plank_game::living::damage::hurt`) on the
//!   player's living state at once, with the living tick's own context
//!   ([`PlayerCtx`] over the given world), the hit's knockback direction replacing the direct
//!   entity's, and sends the hurt's packets at once (Paper's lone `max_health` snapshot,
//!   `damage_event`, `hurt_animation`, the hurt sound, effects, combat). A player's **death**
//!   needs the whole game state (drops, the death message, the orbs), which the entity phase
//!   has lent out: the port queues [`EntityEvent::PlayerDied`] in the entity outbox at the
//!   hurt's place, and the drain after the phase runs `ServerState::player_died_from` there,
//!   so the death's packets still precede what the projectile did after the hurt.
//! * [`PlayerPort::apply`] applies a change at once (fire, stuck arrows, an effect, a push, a
//!   knockback, a teleport, the impulse context).
//! * The drain before each hurt and change sends what the outbox holds, in order, as
//!   `ServerState::drain_entity_events` would, while the events need only the port's parts;
//!   it stops at the first that needs the whole game state (a falling block's landing, an
//!   explosion, a player moved by a piston, a pearl ticket, a player's death, the pairing of an
//!   entity in a chunk the store has no level for yet), leaving it and what follows for the
//!   drain after the phase (those packets then follow the hurt's: never seen in the suites).
//!
//! Sound seeds come from the port's own sequence (the level's is lent to the world; seeds are
//! stripped by every comparison).

use std::sync::Arc;

use crate::game::levels::holding_player;
use plank_game::blocks::sculk::warden::WardenTracker;
use plank_game::combat::shield;
use plank_game::entity::events::EntityEvent;
use plank_game::entity::players::{
    HitKnockback, PlayerChange, PlayerElsewhere, PlayerHit, PlayerLiving, PlayerPort,
};
use plank_game::entity::store::Visibility;
use plank_game::living::damage::{DamageSource, HurtOutcome};
use plank_game::living::effects::EffectWire;
use plank_game::living::{LivingCtx, LivingEvent, LivingState, tick};
use plank_game::world::BlockWorld;
use plank_game::world::events::SoundSource;
use plank_items::ItemStack;
use plank_ports::ConnectionId;
use plank_protocol::packets::play::block::sound_coord;
use plank_protocol::packets::play::command::EntityEvent as EntityEventPacket;
use plank_protocol::packets::play::entity::SetEntityMotion;
use plank_protocol::packets::play::{
    Cooldown, EntityDataItem, EntityDataValue, HurtAnimation, LevelEvent, PlayerCombatEnd,
    PlayerCombatEnter, RemoveMobEffect, SetEntityLink, SetHealth, SetPassengers, Sound,
    SoundEventRef, TakeItemEntity, UpdateMobEffect, relative,
};
use plank_protocol::types::{LpVec3, VarInt};
use plank_types::{GameMode, Identifier, Vec3};
use rustc_hash::FxHashMap;

use super::super::ServerState;
use super::super::block_world::LevelBlocks;
use super::super::commands::builtin::effect::update_packet;
#[cfg(test)]
use super::super::player::living::damage_sources;
use super::super::player::living::{
    PlayerCtx, PlayerSources, damage_event, max_health_snapshot, source_of,
};
use super::super::player::{Player, StandUp, finish_wake};
use super::super::tracking::Tracking;
use super::{Entities, LEVEL_EVENT_RANGE, encode, projectile_view, tracked};

/// Half the width of a player's box.
const PLAYER_HALF_WIDTH: f64 = 0.3;
/// A standing player's height and eye height.
const STANDING: (f64, f64) = (1.8, 1.62_f32 as f64);
/// A crouching player's height and eye height.
const CROUCHING: (f64, f64) = (1.5, 1.27_f32 as f64);
/// The living flags' index (`LivingEntity.DATA_LIVING_ENTITY_FLAGS`).
const LIVING_FLAGS: u8 = 8;

/// The players as the entity phase's port (B9); see the module documentation.
pub(crate) struct GamePlayers<'a> {
    /// The players.
    pub(crate) players: &'a mut FxHashMap<ConnectionId, Player>,
    /// The trackers (the packets of a hurt).
    pub(crate) tracking: &'a mut Tracking,
    /// The application's entity state (the trackers' entities, the explosion knockback
    /// memory).
    pub(crate) entities: &'a mut Entities,
    /// The port's sound seed sequence.
    pub(crate) seed: i64,
    /// The level's sleep counts and its `players_sleeping_percentage` rule, for the wake
    /// of a hurt sleeper.
    pub(crate) sleep_status: &'a mut (i32, i32),
    /// See [`Self::sleep_status`].
    pub(crate) sleep_percentage: i32,
    /// The players of the other levels, set aside while the level ticks (M12 Q3).
    pub(crate) away: &'a FxHashMap<ConnectionId, Player>,
    /// The living events held behind a `FlushAwards` marker until the entity phase ends
    /// and the server (whole again) flushes the awards at that point, then sends them
    /// (the port alone cannot flush: the advancement machinery sits on the server).
    pub(crate) held: Vec<(ConnectionId, Vec<LivingEvent>)>,
}

impl PlayerPort for GamePlayers<'_> {
    fn living(&self, player: i32) -> Option<PlayerLiving> {
        let (connection, p) = self.players.iter().find(|(_, p)| p.entity_id() == player)?;
        if p.is_disconnected() || p.body_removed() {
            return None;
        }
        let feet = p.pos();
        let (height, eye) = if self.tracking.is_crouching(*connection) {
            CROUCHING
        } else {
            STANDING
        };
        let living = p.living();
        Some(PlayerLiving {
            entity_id: player,
            uuid: p.uuid().as_u128(),
            alive: !p.is_dead(),
            spectator: p.is_spectator(),
            creative: p.game_mode() == GameMode::Creative,
            fire_ticks: living.fire_ticks,
            arrow_count: living.arrow_count,
            blocking: shield::is_blocking(living),
            // B31: the gliding flag (`isFallFlying`).
            fall_flying: p.is_fall_flying(),
            on_ground: p.on_ground(),
            feet,
            bounding_box: [
                feet.x - PLAYER_HALF_WIDTH,
                feet.y,
                feet.z - PLAYER_HALF_WIDTH,
                feet.x + PLAYER_HALF_WIDTH,
                feet.y + height,
                feet.z + PLAYER_HALF_WIDTH,
            ],
            eyes: Vec3::new(feet.x, feet.y + eye, feet.z),
            motion: p.vitals().body.motion,
            yaw: p.yaw(),
            pitch: p.pitch(),
            health: living.health,
            effects: living.effects.active.keys().copied().collect(),
            effect_levels: living
                .effects
                .active
                .values()
                .map(|e| (e.effect, e.amplifier, e.duration))
                .collect(),
            // M11d WF: `lastHurtByMob` and its stamp (`resolveMobResponsibleForDamage`,
            // remembered even for a blocked hit).
            last_hurt_by: living
                .last_hurt_by_mob
                .map(|(target, stamp)| (target, i32::try_from(stamp).unwrap_or(i32::MAX))),
            // `lastHurtMob` and its stamp (`setLastHurtMob`).
            last_hurt: living
                .last_hurt_mob
                .map(|(target, stamp)| (target, i32::try_from(stamp).unwrap_or(i32::MAX))),
            knockback_resistance: living.attributes.value("minecraft:knockback_resistance"),
            #[allow(
                clippy::cast_possible_truncation,
                reason = "vanilla narrows the attribute value to a float"
            )]
            scale: living.attributes.value("minecraft:scale") as f32,
        })
    }

    fn equipment(&self, player: i32) -> Vec<ItemStack> {
        self.players
            .values()
            .find(|p| p.entity_id() == player && !p.is_disconnected())
            .map_or_else(Vec::new, |p| {
                super::super::inventory::equipment::current_equipment(p).to_vec()
            })
    }

    fn vehicle(&self, player: i32) -> Option<i32> {
        self.players
            .values()
            .find(|p| p.entity_id() == player && !p.is_disconnected())
            .and_then(super::super::player::Player::vehicle)
    }

    fn set_vehicle(&mut self, player: i32, vehicle: Option<i32>) {
        if let Some(p) = self
            .players
            .values_mut()
            .find(|p| p.entity_id() == player && !p.is_disconnected())
        {
            p.set_vehicle(vehicle);
        }
    }

    fn left_handed(&self, player: i32) -> bool {
        self.players
            .values()
            .find(|p| p.entity_id() == player && !p.is_disconnected())
            .is_some_and(|p| p.main_hand() == 0)
    }

    fn ride_input(&self, player: i32) -> plank_game::entity::riding::RideInput {
        self.players
            .values()
            .find(|p| p.entity_id() == player && !p.is_disconnected())
            .map_or_else(plank_game::entity::riding::RideInput::default, |p| {
                p.ride_input()
            })
    }

    fn set_ride_input(&mut self, player: i32, input: plank_game::entity::riding::RideInput) {
        if let Some(p) = self
            .players
            .values_mut()
            .find(|p| p.entity_id() == player && !p.is_disconnected())
        {
            p.set_ride_input(input);
        }
    }

    fn shift_key_down(&self, player: i32) -> bool {
        self.players
            .iter()
            .find(|(_, p)| p.entity_id() == player && !p.is_disconnected())
            .is_some_and(|(connection, _)| self.tracking.is_holding_shift(*connection))
    }

    fn release_sneak(&mut self, player: i32) {
        if let Some((connection, _)) = self
            .players
            .iter()
            .find(|(_, p)| p.entity_id() == player && !p.is_disconnected())
        {
            self.tracking.set_shift_key(*connection, false);
        }
    }

    fn boarding_cooldown(&self, player: i32) -> i32 {
        self.players
            .values()
            .find(|p| p.entity_id() == player && !p.is_disconnected())
            .map_or(0, super::super::player::Player::boarding_cooldown)
    }

    fn set_boarding_cooldown(&mut self, player: i32, ticks: i32) {
        if let Some(p) = self
            .players
            .values_mut()
            .find(|p| p.entity_id() == player && !p.is_disconnected())
        {
            p.set_boarding_cooldown(ticks);
        }
    }

    fn jump_power(&self, player: i32) -> f32 {
        self.players
            .values()
            .find(|p| p.entity_id() == player && !p.is_disconnected())
            .map_or(0.0, super::super::player::Player::jump_power)
    }

    fn set_jump_power(&mut self, player: i32, power: f32) {
        if let Some(p) = self
            .players
            .values_mut()
            .find(|p| p.entity_id() == player && !p.is_disconnected())
        {
            p.set_jump_power(power);
        }
    }

    fn ride_tick(&mut self, player: i32) {
        if let Some(p) = self
            .players
            .values_mut()
            .find(|p| p.entity_id() == player && !p.is_disconnected())
        {
            p.ride_tick();
        }
    }

    fn move_rider(&mut self, player: i32, pos: Vec3) {
        if let Some(p) = self
            .players
            .values_mut()
            .find(|p| p.entity_id() == player && !p.is_disconnected())
        {
            p.set_rider_pos(pos);
        }
    }

    fn position(&self, player: i32) -> Option<Vec3> {
        self.players
            .values()
            .find(|p| p.entity_id() == player && !p.is_disconnected())
            .map(Player::pos)
    }

    fn teleport_rider(&mut self, player: i32) {
        use plank_protocol::packets::play::relative;
        let found = self
            .players
            .iter_mut()
            .find(|(_, p)| p.entity_id() == player && !p.is_disconnected())
            .map(|(&connection, p)| {
                let pos = p.pos();
                p.teleport_to_destination(
                    pos,
                    Vec3::new(0.0, 0.0, 0.0),
                    0.0,
                    0.0,
                    relative::Y_ROT | relative::X_ROT,
                );
                connection
            });
        if let Some(connection) = found {
            // The seat teleport: the rider's packets first, then its waypoint relay
            // (`setPosRaw` of the rider placement).
            self.tracking.relay_player_now(connection, self.players);
        }
    }

    fn send_passengers(&mut self, player: i32, vehicle: i32, passengers: &[i32]) {
        if let Some(p) = self
            .players
            .values_mut()
            .find(|p| p.entity_id() == player && !p.is_disconnected())
        {
            p.send(&SetPassengers {
                vehicle: VarInt(vehicle),
                passengers: passengers.iter().copied().map(VarInt).collect(),
            });
        }
    }

    fn ride_effects(&mut self, player: i32, vehicle: i32, effects: &[EffectWire]) {
        if let Some(p) = self
            .players
            .values_mut()
            .find(|p| p.entity_id() == player && !p.is_disconnected())
        {
            for wire in effects {
                p.send(&update_packet(VarInt(vehicle), wire));
            }
        }
    }

    fn left_vehicle(
        &mut self,
        world: &mut dyn BlockWorld,
        player: i32,
        vehicle: i32,
        passengers: &[i32],
        effects: &[u32],
    ) {
        self.drain(world);
        let Some(p) = self
            .players
            .values_mut()
            .find(|p| p.entity_id() == player && !p.is_disconnected())
        else {
            return;
        };
        for &effect in effects {
            p.send(&RemoveMobEffect {
                entity_id: VarInt(vehicle),
                effect: VarInt(i32::try_from(effect).unwrap_or(i32::MAX)),
            });
        }
        p.send(&SetPassengers {
            vehicle: VarInt(vehicle),
            passengers: passengers.iter().copied().map(VarInt).collect(),
        });
    }

    fn turn_rider(&mut self, player: i32, delta_rotation: f32, body_yaw: f32) -> f32 {
        let Some(p) = self
            .players
            .values_mut()
            .find(|p| p.entity_id() == player && !p.is_disconnected())
        else {
            return 0.0;
        };
        let (yaw, correction) =
            plank_game::entity::vehicle::boat::turn_rider_yaw(p.yaw(), delta_rotation, body_yaw);
        let pitch = p.pitch();
        p.snap_rotation(yaw, pitch);
        correction
    }

    fn sleeping(&self, player: i32) -> Option<plank_game::entity::players::SleepInfo> {
        self.players
            .values()
            .find(|p| p.entity_id() == player && !p.is_disconnected())
            .and_then(Player::sleeping)
    }

    fn shoulders(&self, player: i32) -> plank_game::entity::mob::shoulder::ShoulderData {
        self.players
            .values()
            .find(|p| p.entity_id() == player && !p.is_disconnected())
            .map_or_else(
                plank_game::entity::mob::shoulder::ShoulderData::default,
                |p| p.shoulders().clone(),
            )
    }

    fn set_shoulders(
        &mut self,
        player: i32,
        shoulders: plank_game::entity::mob::shoulder::ShoulderData,
    ) {
        let Some((&connection, p)) = self
            .players
            .iter_mut()
            .find(|(_, p)| p.entity_id() == player && !p.is_disconnected())
        else {
            return;
        };
        p.set_shoulders(shoulders.clone());
        self.tracking.sync_shoulder_parrots(connection, &shoulders);
    }

    fn extinguish_cooldown(&self, player: i32) -> i32 {
        self.players
            .values()
            .find(|p| p.entity_id() == player && !p.is_disconnected())
            .map_or(0, |p| p.vitals().body.extinguish_sound_cooldown)
    }

    fn shoulder_time(&self, player: i32) -> i64 {
        self.players
            .values()
            .find(|p| p.entity_id() == player && !p.is_disconnected())
            .map_or(0, Player::shoulder_time)
    }

    fn set_shoulder_time(&mut self, player: i32, time: i64) {
        if let Some(p) = self
            .players
            .values_mut()
            .find(|p| p.entity_id() == player && !p.is_disconnected())
        {
            p.set_shoulder_time(time);
        }
    }

    fn take_wake_up(&mut self, player: i32) -> Option<plank_game::entity::players::SleepInfo> {
        self.players
            .values_mut()
            .find(|p| p.entity_id() == player && !p.is_disconnected())
            .and_then(Player::take_wake_up)
    }

    fn player_elsewhere(&self, uuid: u128) -> Option<PlayerElsewhere> {
        let p = self
            .players
            .values()
            .chain(self.away.values())
            .find(|p| p.uuid().as_u128() == uuid && !p.is_disconnected())?;
        Some(PlayerElsewhere {
            // A player waiting for its exit from the end lives and is changing level.
            alive: !p.is_dead() && (!p.body_removed() || p.awaiting_exit()),
            changing_level: p.awaiting_exit(),
            won_game: p.won_game(),
            seen_credits: p.seen_credits(),
        })
    }

    fn warden_tracker(&self, player: i32) -> Option<WardenTracker> {
        self.players
            .values()
            .find(|p| p.entity_id() == player)
            .map(Player::warden_tracker)
    }

    fn set_warden_tracker(
        &mut self,
        _world: &mut dyn BlockWorld,
        player: i32,
        tracker: WardenTracker,
    ) {
        if let Some(p) = self.players.values_mut().find(|p| p.entity_id() == player) {
            p.set_warden_tracker(tracker);
        }
    }

    fn set_last_hurt_mob(
        &mut self,
        world: &mut dyn BlockWorld,
        player: i32,
        target: plank_game::entity::EntityRef,
    ) {
        use plank_game::entity::EntityRef;
        let living = match target {
            EntityRef::Player(id) => self
                .players
                .values()
                .any(|p| p.entity_id() == id && !p.is_disconnected()),
            EntityRef::Stored(id) => world
                .context_ref()
                .entities
                .get(id)
                .is_some_and(|e| matches!(e.kind, plank_game::entity::EntityKind::Mob(_))),
        };
        let stamp = world.game_time();
        if let Some(p) = self
            .players
            .values_mut()
            .find(|p| p.entity_id() == player && !p.is_disconnected())
        {
            p.living_mut()
                .set_last_hurt_mob(living.then_some(target), stamp);
        }
    }

    fn hurt(&mut self, world: &mut dyn BlockWorld, player: i32, hit: &PlayerHit) -> HurtOutcome {
        self.drain(world);
        let knockback = match hit.knockback {
            HitKnockback::FromSource => Knockback::Default,
            HitKnockback::Direction { x, z } => Knockback::Direction(x, z),
            HitKnockback::None => Knockback::None,
        };
        self.hurt_now(world, player, &hit.source, hit.amount, knockback)
            .unwrap_or_default()
    }

    fn apply_item_blocking(
        &mut self,
        world: &mut dyn BlockWorld,
        player: i32,
        source: &DamageSource,
        amount: f32,
    ) -> f32 {
        self.drain(world);
        let Some(connection) = self.connection_of(player) else {
            return 0.0;
        };
        self.run_living(world, connection, Knockback::Default, |state, ctx| {
            plank_game::combat::shield::apply_item_blocking(state, ctx, source, amount)
        })
        .flatten()
        .unwrap_or(0.0)
    }

    fn apply(&mut self, world: &mut dyn BlockWorld, player: i32, change: PlayerChange) {
        self.drain(world);
        let Some(connection) = self.connection_of(player) else {
            return;
        };
        match change {
            PlayerChange::AddEffect { effect, source } => {
                // `addEffect(effect, source)`: the source rides the effect event to the
                // effects-changed trigger.
                self.run_living(world, connection, Knockback::Default, |state, ctx| {
                    plank_game::living::effects::add_effect_with_source(state, ctx, effect, source);
                });
            }
            PlayerChange::RemoveEffect { effect } => {
                self.run_living(world, connection, Knockback::Default, |state, ctx| {
                    plank_game::living::effects::remove_effect(state, ctx, effect);
                });
            }
            PlayerChange::InstantEffect {
                effect,
                amplifier,
                scale,
                source,
                owner,
            } => {
                // Vanilla's instant harm is `indirectMagic(potion or cloud, owner)`.
                let damage = source.map(|direct| {
                    plank_game::entity::potion_targets::indirect_magic(direct, owner)
                });
                self.run_living(world, connection, Knockback::Default, |state, ctx| {
                    plank_game::living::effects::behaviour::apply_instant_from(
                        state,
                        ctx,
                        effect,
                        amplifier,
                        scale,
                        damage.as_ref(),
                    );
                });
            }
            PlayerChange::Knockback { strength, x, z } => {
                self.knockback(world, connection, strength, x, z);
            }
            PlayerChange::Teleport {
                pos,
                keep_rotation,
                keep_delta,
            } => {
                // Paper: a teleporting player is dismounted first, with the exit events
                // forced (a cancel is ignored).
                let id = self
                    .players
                    .get(&connection)
                    .map_or(0, super::super::player::Player::entity_id);
                if id != 0 && self.vehicle(id).is_some() {
                    plank_game::entity::mount::force_dismount_player(world, &mut *self, id);
                }
                self.teleport(world, connection, pos, keep_rotation, keep_delta);
            }
            PlayerChange::AddArrow => {
                // `setArrowCount`: synched data at once, so the count goes out in the same
                // `set_entity_data` as the hurt's health (M10b FX2).
                if let Some(p) = self.players.get_mut(&connection) {
                    let living = p.living_mut();
                    living.arrow_count += 1;
                    let count = living.arrow_count;
                    self.tracking.sync_arrow_count(connection, count);
                }
            }
            PlayerChange::AddStinger => {
                if let Some(p) = self.players.get_mut(&connection) {
                    let living = p.living_mut();
                    living.stinger_count += 1;
                    let count = living.stinger_count;
                    self.tracking.sync_stinger_count(connection, count);
                }
            }
            PlayerChange::DamageEquipment { slot, amount } => {
                self.damage_equipment(world, connection, slot, amount);
            }
            change => {
                if let Some(p) = self.players.get_mut(&connection) {
                    apply_simple(p, &change);
                }
            }
        }
    }
}

/// The changes that touch only the player's own state.
fn apply_simple(p: &mut Player, change: &PlayerChange) {
    match *change {
        PlayerChange::SetFireTicks(ticks) => {
            let invulnerable = p.is_invulnerable();
            tick::set_fire_ticks(p.living_mut(), ticks, invulnerable);
        }
        PlayerChange::Ignite { seconds } => {
            #[allow(
                clippy::cast_possible_truncation,
                reason = "`Mth.floor(seconds × 20)` of a few seconds"
            )]
            let ticks = (f64::from(seconds) * 20.0).floor() as i32;
            let invulnerable = p.is_invulnerable();
            tick::ignite_for_ticks(p.living_mut(), ticks, invulnerable);
        }
        PlayerChange::Push(motion) => {
            let body = &mut p.vitals_mut().body;
            body.motion = Vec3::new(
                body.motion.x + motion.x,
                body.motion.y + motion.y,
                body.motion.z + motion.z,
            );
            // `Entity.push`: `needsSync`, the viewers get the motion (M10b FX2).
            body.sync_motion = true;
            body.needs_sync = true;
        }
        // No `hurtMarked`, no `sync_motion`: the server-side motion only.
        PlayerChange::SetMotion(motion) => p.vitals_mut().body.motion = motion,
        PlayerChange::Extinguish => {
            p.living_mut().fire_ticks = 0;
            // `Entity.extinguishFire` (26.4): the sound's cooldown restarts when it may play.
            if plank_data::game_data::current() == plank_data::GameVersion::V26_4
                && p.vitals().body.extinguish_sound_cooldown <= 0
            {
                p.vitals_mut().body.extinguish_sound_cooldown = 20;
            }
        }
        PlayerChange::SetPortalCooldown => {
            *p.portal_state().0 = plank_game::fire::portal::process::PLAYER_DELAY;
        }
        PlayerChange::SetImpulse { impact } => {
            p.living_mut()
                .impulse
                .set(impact, plank_game::living::impulse::IMPACT_GRACE);
        }
        PlayerChange::AddArrow
        | PlayerChange::AddStinger
        | PlayerChange::AddEffect { .. }
        | PlayerChange::RemoveEffect { .. }
        | PlayerChange::InstantEffect { .. }
        | PlayerChange::Knockback { .. }
        | PlayerChange::DamageEquipment { .. }
        | PlayerChange::Teleport { .. } => {}
    }
}

/// How a hurt through the port pushes the player.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Knockback {
    /// The pipeline's own rule (the direct entity's direction from the store, else the
    /// source's position): M10's `PlayerHurt` and [`HitKnockback::FromSource`].
    Default,
    /// The direct entity's direction replaced by `(x, z)` ([`HitKnockback::Direction`]).
    Direction(f64, f64),
    /// No push: the motion the pipeline sets is dropped ([`HitKnockback::None`]).
    None,
}

impl GamePlayers<'_> {
    /// The connection of the player with entity id `id` (in the level: connected).
    /// `change_item_damage` (Thorns): `hurtAndBreak` on the slot through the level
    /// random, the break event to the player and its viewers.
    fn damage_equipment(
        &mut self,
        world: &mut dyn BlockWorld,
        connection: plank_ports::ConnectionId,
        slot: plank_items::components::equippable::EquipmentSlot,
        amount: i32,
    ) {
        if amount != 0
            && let Some(p) = self.players.get_mut(&connection)
        {
            let infinite = p.game_mode() == GameMode::Creative;
            let Some(mut stack) = p.inventory().items.equipment_slot(slot).stack().cloned() else {
                return;
            };
            let before = stack.clone();
            let entity_id = p.entity_id();
            let result = plank_game::inventory::durability::hurt_and_break(
                &mut stack,
                amount,
                infinite,
                &mut world.context().random,
            );
            if result != plank_game::inventory::durability::Durability::Unchanged {
                super::super::player::living::write_equipment(p, slot, stack);
                if result == plank_game::inventory::durability::Durability::Broke {
                    if let Some(bytes) = encode(&EntityEventPacket {
                        entity_id,
                        event: super::super::player::living::break_event(slot),
                    }) {
                        self.tracking.send_to_player_viewers_and_self(
                            connection,
                            &bytes,
                            self.players,
                        );
                    }
                    // `ServerPlayer.onEquippedItemBroken`: the broken item's statistic
                    // after the entity event.
                    world.context().award.award(
                        entity_id,
                        plank_game::stat::StatKind::Broken,
                        before.item().name(),
                        1,
                    );
                }
            }
        }
    }

    fn connection_of(&self, id: i32) -> Option<ConnectionId> {
        self.players
            .iter()
            .find(|(_, p)| p.entity_id() == id && !p.is_disconnected())
            .map(|(connection, _)| *connection)
    }

    /// The next sound seed (`SplitMix64` over the port's sequence).
    fn next_seed(&mut self) -> i64 {
        self.seed = self
            .seed
            .wrapping_add(0x9E37_79B9_7F4A_7C15_u64.cast_signed());
        let mut z = self.seed.cast_unsigned();
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        (z ^ (z >> 31)).cast_signed()
    }

    /// `hurtServer` of player `target` now: the pipeline, then its packets (see the module
    /// documentation). `None` when the player is not in the level.
    fn hurt_now(
        &mut self,
        world: &mut dyn BlockWorld,
        target: i32,
        source: &DamageSource,
        amount: f32,
        knockback: Knockback,
    ) -> Option<HurtOutcome> {
        let connection = self.connection_of(target)?;
        if self.players.get(&connection)?.body_removed() {
            return None;
        }
        self.run_living(world, connection, knockback, |state, ctx| {
            plank_game::living::damage::hurt(state, ctx, source, amount)
        })
    }

    /// `LivingEntity.knockback(strength, x, z)` of the player now (the knockback resistance
    /// and the entity random as the pipeline's); the motion goes out at the next tracker pass.
    fn knockback(
        &mut self,
        world: &mut dyn BlockWorld,
        connection: ConnectionId,
        strength: f64,
        x: f64,
        z: f64,
    ) {
        let Some(p) = self.players.get_mut(&connection) else {
            return;
        };
        let resistance = p
            .living()
            .attributes
            .value(plank_game::attribute::definitions::names::KNOCKBACK_RESISTANCE);
        let (motion, on_ground) = (p.vitals().body.motion, p.facts_on_ground());
        let random = &mut world.context().entity_random;
        let pushed = plank_game::living::knockback::knockback(
            motion, on_ground, strength, x, z, resistance, random,
        );
        let body = &mut p.vitals_mut().body;
        // Paper syncs even at zero scaled strength (its guard is always entered).
        body.sync_motion = true;
        // `LivingEntity.knockback`: `needsSync`.
        body.needs_sync = true;
        body.motion = pushed;
    }

    /// Runs `body` with `connection`'s living state and a [`LivingCtx`] over `world` (the
    /// player is out of the map meanwhile), writes the motion and equipment back, then sends
    /// the living events' packets. `None` when the player is not there.
    fn run_living<R>(
        &mut self,
        world: &mut dyn BlockWorld,
        connection: ConnectionId,
        knockback: Knockback,
        body: impl FnOnce(&mut LivingState, &mut dyn LivingCtx) -> R,
    ) -> Option<R> {
        // The list the old code built here, with the hurt player still in the map: the
        // oracle the lazy sources are compared with in tests.
        #[cfg(test)]
        let oracle = damage_sources(self.players.values());
        let crouching = self.tracking.is_crouching(connection);
        let player = self.players.remove(&connection)?;
        // The hurt player is out of the map and the body changes it: its source is the state
        // before the body ran, as the old list had it.
        let own = (player.entity_id(), source_of(&player));
        let position = player.pos();
        let eye = if crouching { CROUCHING.1 } else { STANDING.1 };
        let eyes = Vec3::new(position.x, position.y + eye, position.z);
        let direct_knockback = match knockback {
            Knockback::Direction(x, z) => Some((x, z)),
            Knockback::Default | Knockback::None => None,
        };
        let (result, events) = holding_player(
            self,
            |s| &mut *s.players,
            connection,
            player,
            |s, player| {
                let sources = PlayerSources {
                    own,
                    players: &*s.players,
                    #[cfg(test)]
                    oracle: &oracle,
                };
                let mut ctx = PlayerCtx::new(world, player, eyes, sources)
                    .with_direct_knockback(direct_knockback);
                let result = body(player.living_mut(), &mut ctx);
                // `HitKnockback::None` drops the pipeline's push (the hurt still marks the
                // motion, as vanilla's `markHurt` does).
                let events = ctx.finish(player, knockback == Knockback::None);
                (result, events)
            },
        );
        self.send_living_events(world, connection, events);
        Some(result)
    }

    /// The packets of the living events of a port hurt or change, in order (the port's form
    /// of `ServerState::apply_living_events`, over the port's parts; a death goes to the outbox
    /// as [`EntityEvent::PlayerDied`]).
    #[allow(
        clippy::too_many_lines,
        reason = "one arm per living event, each a few lines"
    )]
    fn send_living_events(
        &mut self,
        world: &mut dyn BlockWorld,
        connection: ConnectionId,
        events: Vec<LivingEvent>,
    ) {
        let mut events = events.into_iter();
        while let Some(event) = events.next() {
            let seed = self.next_seed();
            let Some(player) = self.players.get_mut(&connection) else {
                return;
            };
            let entity_id = player.entity_id();
            let at = player.pos();
            let sound = |sound: SoundEventRef, source, pos, volume, pitch| SoundAt {
                sound,
                source,
                pos,
                volume,
                pitch,
                seed,
            };
            match event {
                LivingEvent::HealthChanged => {
                    if let Some(packet) = max_health_snapshot(player) {
                        player.send(&packet);
                    }
                    let health = player.living().health;
                    self.tracking.sync_health(connection, health);
                }
                LivingEvent::DamageEvent { source } => {
                    if let Some(bytes) = encode(&damage_event(entity_id, &source)) {
                        self.tracking.send_to_player_viewers_and_self(
                            connection,
                            &bytes,
                            self.players,
                        );
                    }
                }
                LivingEvent::HurtAnimation { yaw } => player.send(&HurtAnimation {
                    entity_id: VarInt(entity_id),
                    yaw,
                }),
                LivingEvent::EntityEvent(event) => {
                    if let Some(bytes) = encode(&EntityEventPacket { entity_id, event }) {
                        self.tracking.send_to_player_viewers_and_self(
                            connection,
                            &bytes,
                            self.players,
                        );
                    }
                }
                LivingEvent::OwnEntityEvent(event) => {
                    player.send(&EntityEventPacket { entity_id, event });
                }
                LivingEvent::Sound {
                    sound: id,
                    volume,
                    pitch,
                    exclude_self,
                } => {
                    let except = exclude_self.then_some(entity_id);
                    if let Some(holder) = SoundEventRef::registry(id) {
                        let sound = sound(holder, SoundSource::Players, at, volume, pitch);
                        send_sound(self.players, except, &sound);
                    }
                }
                LivingEvent::SourcedSound {
                    sound: id,
                    source,
                    volume,
                    pitch,
                    exclude_self,
                } => {
                    let except = exclude_self.then_some(entity_id);
                    if let Some(holder) = SoundEventRef::registry(id) {
                        send_sound(
                            self.players,
                            except,
                            &sound(holder, source, at, volume, pitch),
                        );
                    }
                }
                LivingEvent::OthersSound {
                    sound: id,
                    source,
                    pos,
                    volume,
                    pitch,
                    except_self,
                } => {
                    let except = except_self.then_some(entity_id);
                    if let Some(holder) = SoundEventRef::registry(id) {
                        send_sound(
                            self.players,
                            except,
                            &sound(holder, source, pos, volume, pitch),
                        );
                    }
                }
                LivingEvent::LevelSound {
                    sound: id,
                    source,
                    pos,
                    volume,
                    pitch,
                } => {
                    if let Some(holder) = SoundEventRef::registry(id) {
                        send_sound(
                            self.players,
                            None,
                            &sound(holder, source, pos, volume, pitch),
                        );
                    }
                }
                LivingEvent::DirectSound {
                    sound: direct,
                    source,
                    pos,
                    volume,
                    pitch,
                    except_self,
                    ..
                } => {
                    let except = except_self.then_some(entity_id);
                    let holder = SoundEventRef::Direct {
                        location: direct.location,
                        fixed_range: direct.fixed_range,
                    };
                    let sound = sound(holder, source, pos, volume, pitch);
                    send_sound(self.players, except, &sound);
                }
                // The use tick's bundle drops are the game loop's
                // (`ServerState::apply_living_events`); this port runs hurt and change
                // events only.
                LivingEvent::DropItem { .. } => {}
                // M11d PR: the level tick respawns what came off.
                LivingEvent::ReleaseShoulders => {
                    if let Some(shoulders) =
                        plank_game::entity::mob::shoulder::remove_entities_on_shoulder(
                            self, world, entity_id,
                        )
                        && let Some(player) = self.players.get_mut(&connection)
                    {
                        player.push_pending_shoulder(shoulders.left);
                        player.push_pending_shoulder(shoulders.right);
                    }
                }
                LivingEvent::CombatEnter => player.send(&PlayerCombatEnter),
                LivingEvent::CombatEnd { duration } => player.send(&PlayerCombatEnd {
                    duration: VarInt(duration),
                }),
                LivingEvent::Died { source, silent } => {
                    world
                        .context()
                        .events
                        .entities
                        .push(EntityEvent::PlayerDied {
                            target: entity_id,
                            source,
                            silent,
                        });
                }
                LivingEvent::EffectUpdated { effect, source } => {
                    if let Some(wire) = player.living_mut().effects.take_wire(effect) {
                        player.send(&UpdateMobEffect {
                            entity_id: VarInt(entity_id),
                            effect: VarInt(i32::try_from(wire.effect).unwrap_or(i32::MAX)),
                            amplifier: VarInt(wire.amplifier),
                            duration: VarInt(wire.duration),
                            flags: wire.flags(),
                        });
                    }
                    // `ServerPlayer.onEffectAdded/onEffectUpdated`: levitation's start
                    // is recorded (a refresh keeps it), then the effects trigger.
                    let levitation = plank_items::registry::id_of(
                        "minecraft:mob_effect",
                        "minecraft:levitation",
                    );
                    if Some(effect) == levitation && player.living().levitation_start.is_none() {
                        let at = player.pos();
                        let time = world.game_time();
                        player.living_mut().levitation_start = Some((at, time));
                    }
                    let effects = super::super::advancements::effect_facts_of(player);
                    // `EffectsChangedTrigger.trigger(player, source)`: the applying
                    // entity as the source fact (the axolotl's regeneration names it).
                    let source_entity = source.and_then(|reference| match reference {
                        plank_game::entity::EntityRef::Stored(id) => world
                            .context_ref()
                            .entities
                            .get(id)
                            .map(plank_game::entity::mob::tame::fact_of),
                        plank_game::entity::EntityRef::Player(id) => world
                            .players()
                            .iter()
                            .find(|facts| facts.entity_id == id)
                            .map(|facts| plank_game::award::EntityFact {
                                entity_type: "minecraft:player".to_owned(),
                                position: Some(facts.feet),
                                ..plank_game::award::EntityFact::default()
                            }),
                    });
                    world.context().award.trigger_facts(
                        entity_id,
                        plank_game::award::trigger::EFFECTS_CHANGED,
                        plank_game::award::TriggerFacts {
                            effects,
                            source_entity,
                            ..plank_game::award::TriggerFacts::default()
                        },
                    );
                }
                LivingEvent::EffectRemoved { effect } => {
                    player.send(&RemoveMobEffect {
                        entity_id: VarInt(entity_id),
                        effect: VarInt(i32::try_from(effect).unwrap_or(i32::MAX)),
                    });
                    let levitation = plank_items::registry::id_of(
                        "minecraft:mob_effect",
                        "minecraft:levitation",
                    );
                    if Some(effect) == levitation {
                        player.living_mut().levitation_start = None;
                    }
                    let effects = super::super::advancements::effect_facts_of(player);
                    world.context().award.trigger_facts(
                        entity_id,
                        plank_game::award::trigger::EFFECTS_CHANGED,
                        plank_game::award::TriggerFacts {
                            effects,
                            ..plank_game::award::TriggerFacts::default()
                        },
                    );
                }
                LivingEvent::MotionChanged => player.vitals_mut().body.hurt_marked = true,
                LivingEvent::StoppedSleeping { pos, yaw, pitch } => {
                    let announce = Some((&mut *self.sleep_status, self.sleep_percentage));
                    let stand = StandUp { pos, yaw, pitch };
                    finish_wake(
                        self.players,
                        self.tracking,
                        connection,
                        stand,
                        true,
                        announce,
                    );
                }
                LivingEvent::HealthSync => {
                    let living = player.living();
                    let packet = SetHealth {
                        health: living.health,
                        food: VarInt(living.food.food_level),
                        saturation: living.food.saturation,
                    };
                    player.send(&packet);
                }
                LivingEvent::ItemCooldown { group, ticks } => {
                    player.living_mut().cooldowns.add(&group, ticks);
                    if let Ok(group) = Identifier::parse(&group) {
                        player.send(&Cooldown {
                            group,
                            duration: VarInt(ticks),
                        });
                    }
                }
                LivingEvent::StopUsingItem => {
                    let use_state = &mut player.living_mut().use_state;
                    use_state.stop();
                    if let Some(flags) = use_state.take_flags_change() {
                        self.tracking.sync_effect_data(
                            connection,
                            vec![EntityDataItem {
                                index: LIVING_FLAGS,
                                value: EntityDataValue::Byte(flags),
                            }],
                        );
                    }
                }
                LivingEvent::MotionToTrackers(motion) => {
                    if let Some(bytes) = encode(&SetEntityMotion {
                        entity_id: VarInt(entity_id),
                        velocity: LpVec3(motion),
                    }) {
                        self.tracking
                            .send_to_player_viewers(connection, &bytes, self.players);
                    }
                }
                // A shield-blocked hurt's triggers fired inside the hurt: hold the rest
                // of this hurt's events behind the marker. The server flushes the awards
                // at the marker's point when the entity phase ends, then sends them
                // (`ServerState::tick_entity_phase`).
                LivingEvent::FlushAwards => {
                    self.held.push((connection, events.by_ref().collect()));
                    return;
                }
            }
        }
    }

    /// An ender pearl's teleport (B21): `player_position` keeping the rotation (vanilla's
    /// `TeleportTransition` with the `ROTATION` relatives only) or with the current angles,
    /// and a zero velocity either way (the transition's `Vec3.ZERO` with no `DELTA` relative:
    /// the owner's motion becomes zero); the player's proxy moved, the fall distance and the
    /// impulse context reset (`ThrownEnderpearl`'s follow-ups).
    fn teleport(
        &mut self,
        world: &mut dyn BlockWorld,
        connection: ConnectionId,
        pos: Vec3,
        keep_rotation: bool,
        keep_delta: bool,
    ) {
        let crouching = self.tracking.is_crouching(connection);
        let Some(p) = self.players.get_mut(&connection) else {
            return;
        };
        let mut relatives = if keep_rotation {
            relative::Y_ROT | relative::X_ROT
        } else {
            0
        };
        if keep_delta {
            // `Relative.DELTA`: the motion and rotation deltas are kept; they are zero here.
            relatives |=
                relative::DELTA_X | relative::DELTA_Y | relative::DELTA_Z | relative::ROTATE_DELTA;
        }
        if keep_rotation {
            p.command_teleport(pos, 0.0, 0.0, relatives);
        } else {
            let (yaw, pitch) = (p.yaw(), p.pitch());
            p.command_teleport(pos, yaw, pitch, relatives);
        }
        p.vitals_mut().body.motion = Vec3::ZERO;
        let living = p.living_mut();
        living.fall_distance = 0.0;
        living.impulse.reset();
        let height = if crouching { CROUCHING.0 } else { STANDING.0 };
        let feet = p.pos();
        let id = p.entity_id();
        world.context().entities.move_player(
            id,
            [
                feet.x - PLAYER_HALF_WIDTH,
                feet.y,
                feet.z - PLAYER_HALF_WIDTH,
                feet.x + PLAYER_HALF_WIDTH,
                feet.y + height,
                feet.z + PLAYER_HALF_WIDTH,
            ],
        );
        // `setPosRaw` of the teleport: the waypoint updates reach their receivers now.
        self.tracking
            .player_position_changed(connection, self.players);
    }

    /// Sends the entity outbox's events in order while they need only the port's parts (see
    /// the module documentation); the rest stays queued, in order, for the drain after the
    /// phase.
    fn drain(&mut self, world: &mut dyn BlockWorld) {
        loop {
            let mut pending = world.context().events.entities.take().into_iter();
            let mut stopped = None;
            let mut progressed = false;
            for event in pending.by_ref() {
                if !can_send(world, &event) {
                    stopped = Some(event);
                    break;
                }
                self.send_event(world, event);
                progressed = true;
                // What the event queued comes before the rest.
                if !world.context_ref().events.entities.is_empty() {
                    break;
                }
            }
            let outbox = &mut world.context().events.entities;
            let queued_by_events = !outbox.is_empty();
            for event in stopped.into_iter().chain(pending) {
                outbox.push(event);
            }
            if !(progressed && queued_by_events) {
                return;
            }
        }
    }

    /// The port's form of `ServerState::apply_entity_event` for one event [`can_send`]
    /// accepted.
    #[allow(
        clippy::too_many_lines,
        reason = "one arm per entity event, each a few lines"
    )]
    fn send_event(&mut self, world: &mut dyn BlockWorld, event: EntityEvent) {
        match event {
            EntityEvent::Spawned { id } => {
                let Some((mut view, extras)) =
                    world.context_ref().entities.get(id).and_then(tracked)
                else {
                    return;
                };
                let range = super::effective_range(id, &world.context_ref().entities, self.players);
                if range > view.range {
                    view.range = range;
                }
                // The `add_entity` data of a projectile: its owner's id, any stored entity.
                let owner_of = |uuid: u128| {
                    world
                        .context_ref()
                        .entities
                        .iter()
                        .find(|e| e.base.uuid == uuid && e.base.is_alive())
                        .map(plank_game::entity::Entity::id)
                };
                let knot_of = |pos: plank_types::BlockPos| {
                    super::leash_knot_id(&world.context_ref().entities, pos)
                };
                if self.entities.store_tracked.insert(id) {
                    self.tracking.add_entity_with(
                        &view,
                        &extras,
                        self.players,
                        &owner_of,
                        &knot_of,
                    );
                }
            }
            EntityEvent::RiderEffect {
                vehicle,
                riders,
                change,
            } => send_rider_effect(self.players, vehicle, &riders, change),
            EntityEvent::Removed { id, .. } => {
                self.entities.store_tracked.swap_remove(&id);
                self.tracking.remove_entity(id, self.players);
            }
            EntityEvent::MotionSync { id } => {
                if let Some(entity) = world.context().entities.get_mut(id) {
                    entity.base.sync_velocity = true;
                }
            }
            EntityEvent::PositionSync { id } => {
                if let Some(entity) = world.context().entities.get_mut(id) {
                    entity.base.sync_position = true;
                }
            }
            EntityEvent::TakeItem {
                item,
                collector,
                amount,
            } => {
                if let Some(packet) = encode(&TakeItemEntity {
                    item_id: VarInt(item),
                    player_id: VarInt(collector),
                    amount: VarInt(amount),
                }) {
                    self.tracking
                        .send_to_entity_viewers(item, &packet, self.players);
                }
            }
            // M11a: a stored living entity's `damage_event` (a mob hit by a projectile).
            EntityEvent::DamageEvent { id, source } => {
                if let Some(packet) = encode(&damage_event(id, &source)) {
                    self.tracking
                        .send_to_entity_viewers(id, &packet, self.players);
                }
            }
            EntityEvent::SwingAnimation {
                id,
                hand,
                kind,
                duration,
            } => {
                let packet = plank_protocol::packets::play::SwingAnimation {
                    entity_id: plank_protocol::types::VarInt(id),
                    hand: plank_protocol::types::VarInt(hand),
                    kind: plank_protocol::types::VarInt(kind),
                    duration: plank_protocol::types::VarInt(duration),
                };
                if let Some(packet) = encode(&packet) {
                    self.tracking
                        .send_to_entity_viewers(id, &packet, self.players);
                }
            }
            EntityEvent::EntityEvent { id, event } => {
                let packet = plank_protocol::packets::play::EntityEvent::new(id, event);
                if let Some(packet) = encode(&packet) {
                    match self.connection_of(id) {
                        Some(connection) => self.tracking.send_to_player_viewers_and_self(
                            connection,
                            &packet,
                            self.players,
                        ),
                        None => self
                            .tracking
                            .send_to_entity_viewers(id, &packet, self.players),
                    }
                }
            }
            EntityEvent::Sound {
                sound,
                source,
                pos,
                volume,
                pitch,
                except,
            } => {
                if let Some(holder) = SoundEventRef::registry(sound) {
                    let sound = SoundAt {
                        sound: holder,
                        source,
                        pos,
                        volume,
                        pitch,
                        seed: self.next_seed(),
                    };
                    send_sound(self.players, except, &sound);
                }
            }
            EntityEvent::DirectSound {
                sound,
                source,
                pos,
                volume,
                pitch,
                except,
            } => {
                let sound = SoundAt {
                    sound: SoundEventRef::Direct {
                        location: sound.location.clone(),
                        fixed_range: sound.fixed_range,
                    },
                    source,
                    pos,
                    volume,
                    pitch,
                    seed: self.next_seed(),
                };
                send_sound(self.players, except, &sound);
            }
            EntityEvent::LevelEvent { event, pos, data } => {
                if let Some(packet) = encode(&LevelEvent {
                    event,
                    pos,
                    data,
                    global: false,
                }) {
                    let at = Vec3::new(f64::from(pos.x), f64::from(pos.y), f64::from(pos.z));
                    projectile_view::broadcast_near(
                        self.players,
                        None,
                        at,
                        LEVEL_EVENT_RANGE,
                        &packet,
                    );
                }
            }
            EntityEvent::TeleportEntity { id } => {
                if let Some((view, _)) = world.context_ref().entities.get(id).and_then(tracked) {
                    self.tracking.send_teleport(&view, self.players);
                }
            }
            EntityEvent::SoundEntity { .. } | EntityEvent::GameEventTo { .. } => {
                let seed = self.next_seed();
                projectile_view::send_event(
                    self.players,
                    &world.context_ref().entities,
                    &event,
                    seed,
                );
            }
            EntityEvent::PlayerHurt {
                target,
                source,
                amount,
            } => {
                let _ = self.hurt_now(world, target, &source, amount, Knockback::Default);
            }
            EntityEvent::PlayerPush { target, motion } => {
                if let Some(connection) = self.connection_of(target)
                    && let Some(p) = self.players.get_mut(&connection)
                {
                    let body = &mut p.vitals_mut().body;
                    self.entities.motion_before_push.insert(target, body.motion);
                    body.motion = Vec3::new(
                        body.motion.x + motion.x,
                        body.motion.y + motion.y,
                        body.motion.z + motion.z,
                    );
                    // `Entity.push`: `needsSync` (M10b FX2).
                    body.sync_motion = true;
                }
            }
            EntityEvent::PlayerIgnite { target, ticks } => {
                if let Some(connection) = self.connection_of(target)
                    && let Some(p) = self.players.get_mut(&connection)
                {
                    let invulnerable = p.is_invulnerable();
                    tick::ignite_for_ticks(p.living_mut(), ticks, invulnerable);
                }
            }
            EntityEvent::PlayerEffect { target, effect } => {
                if let Some(connection) = self.connection_of(target) {
                    self.run_living(world, connection, Knockback::Default, |state, ctx| {
                        plank_game::living::effects::add_effect(state, ctx, effect);
                    });
                }
            }
            // M11d LD: the leash link to the viewers of the leashed entity.
            EntityEvent::LeashLink { id, holder } => {
                if let Some(packet) = encode(&SetEntityLink {
                    source: id,
                    dest: holder,
                }) {
                    match self.connection_of(id) {
                        Some(connection) => self.tracking.send_to_player_viewers_and_self(
                            connection,
                            &packet,
                            self.players,
                        ),
                        None => self
                            .tracking
                            .send_to_entity_viewers(id, &packet, self.players),
                    }
                }
            }
            EntityEvent::DataDirty { .. }
            | EntityEvent::AddTransientBlock { .. }
            | EntityEvent::Explode(_)
            | EntityEvent::PlayerMove { .. }
            | EntityEvent::PlayerTeleportRelative { .. }
            | EntityEvent::ReleasePoi { .. }
            | EntityEvent::PearlTicket { .. }
            | EntityEvent::PearlOwnerTravel { .. }
            | EntityEvent::Portal { .. }
            | EntityEvent::PlayerInsideBlock { .. }
            | EntityEvent::FramedMapRemoved { .. }
            | EntityEvent::BossBar(_)
            | EntityEvent::PlayerDied { .. }
            | EntityEvent::PlayerKilledEntity { .. }
            | EntityEvent::PetDied { .. }
            | EntityEvent::MobDied { .. }
            | EntityEvent::VillagerStruck { .. }
            | EntityEvent::PlayerFall { .. }
            | EntityEvent::PlayerGeyser { .. }
            | EntityEvent::CommandBlock { .. }
            | EntityEvent::CommandBlockRun { .. }
            | EntityEvent::StructureBlockTrigger { .. }
            | EntityEvent::MerchantPrices { .. }
            | EntityEvent::RiderRelease(_) => {}
        }
    }
}

/// A living vehicle's effect change to its player passengers.
pub(super) fn send_rider_effect(
    players: &mut FxHashMap<ConnectionId, Player>,
    vehicle: i32,
    riders: &[i32],
    change: Result<EffectWire, u32>,
) {
    for p in players
        .values_mut()
        .filter(|p| riders.contains(&p.entity_id()) && !p.is_disconnected())
    {
        match change {
            Ok(wire) => p.send(&update_packet(VarInt(vehicle), &wire)),
            Err(effect) => p.send(&RemoveMobEffect {
                entity_id: VarInt(vehicle),
                effect: VarInt(i32::try_from(effect).unwrap_or(i32::MAX)),
            }),
        }
    }
}

/// Whether the port can send `event` with its parts.
fn can_send(world: &dyn BlockWorld, event: &EntityEvent) -> bool {
    match event {
        EntityEvent::Spawned { id } => world
            .context_ref()
            .entities
            .visibility(*id)
            .is_some_and(Visibility::is_loaded),
        EntityEvent::Removed { .. }
        | EntityEvent::GameEventTo { .. }
        | EntityEvent::LeashLink { .. }
        | EntityEvent::DataDirty { .. }
        | EntityEvent::MotionSync { .. }
        | EntityEvent::PositionSync { .. }
        | EntityEvent::TakeItem { .. }
        | EntityEvent::EntityEvent { .. }
        | EntityEvent::SwingAnimation { .. }
        | EntityEvent::DamageEvent { .. }
        | EntityEvent::Sound { .. }
        | EntityEvent::DirectSound { .. }
        | EntityEvent::LevelEvent { .. }
        | EntityEvent::TeleportEntity { .. }
        | EntityEvent::PlayerHurt { .. }
        | EntityEvent::PlayerPush { .. }
        | EntityEvent::PlayerIgnite { .. }
        | EntityEvent::PlayerEffect { .. }
        | EntityEvent::RiderEffect { .. }
        | EntityEvent::SoundEntity { .. } => true,
        EntityEvent::AddTransientBlock { .. }
        | EntityEvent::Explode(_)
        | EntityEvent::PlayerGeyser { .. }
        | EntityEvent::PlayerMove { .. }
        | EntityEvent::PlayerTeleportRelative { .. }
        | EntityEvent::ReleasePoi { .. }
        | EntityEvent::PearlTicket { .. }
        | EntityEvent::PearlOwnerTravel { .. }
        | EntityEvent::Portal { .. }
        // The main drain runs the advancement trigger (it needs the game state).
        | EntityEvent::PlayerInsideBlock { .. }
        // The main drain drops the marker (it needs the maps).
        | EntityEvent::FramedMapRemoved { .. }
        | EntityEvent::BossBar(_)
        | EntityEvent::PlayerDied { .. }
        // The main drain finds the owner, whatever its level.
        | EntityEvent::PetDied { .. }
        | EntityEvent::MobDied { .. }
        | EntityEvent::VillagerStruck { .. }
        | EntityEvent::PlayerKilledEntity { .. }
        | EntityEvent::PlayerFall { .. }
        // The main drain runs the command (it needs the dispatcher) and refreshes the
        // merchant's prices (it needs the game state).
        | EntityEvent::CommandBlock { .. }
        | EntityEvent::CommandBlockRun { .. }
                | EntityEvent::StructureBlockTrigger { .. }
        | EntityEvent::MerchantPrices { .. }
        // The main drain dismounts the rider (it needs the game state).
        | EntityEvent::RiderRelease(_) => false,
    }
}

/// A sound to send ([`send_sound`]).
pub(super) struct SoundAt {
    /// The sound event: a registry holder or an inline event.
    pub sound: SoundEventRef,
    /// Category.
    pub source: SoundSource,
    /// Where.
    pub pos: Vec3,
    /// Volume.
    pub volume: f32,
    /// Pitch.
    pub pitch: f32,
    /// The variant seed.
    pub seed: i64,
}

/// `playSound` to every player but `except` (an entity id) within the event's range
/// (`SoundEvent.getRange`), in connection order.
pub(super) fn send_sound(
    players: &mut FxHashMap<ConnectionId, Player>,
    except: Option<i32>,
    sound: &SoundAt,
) {
    let range = crate::game::broadcast::sound_range(&sound.sound, sound.volume);
    let Some(packet) = encode(&Sound {
        sound: sound.sound.clone(),
        source: VarInt(sound.source as i32),
        x: sound_coord(sound.pos.x),
        y: sound_coord(sound.pos.y),
        z: sound_coord(sound.pos.z),
        volume: sound.volume,
        pitch: sound.pitch,
        seed: sound.seed,
    }) else {
        return;
    };
    projectile_view::broadcast_near(players, except, sound.pos, range, &packet);
}

impl ServerState {
    /// The level's blocks and the player port side by side for the entity phase (B9): the
    /// same world [`ServerState::level_blocks`] builds (rules, difficulty, viewers and the
    /// players' facts refreshed) and a [`GamePlayers`] over the disjoint fields.
    pub(in crate::game) fn entity_phase_parts(&mut self) -> (LevelBlocks<'_>, GamePlayers<'_>) {
        let inputs = self.level_inputs();
        let seed = inputs.game_time ^ 0x5DEE_CE66_D1CE_4E5B;
        let sleep_percentage = self
            .world
            .level_state
            .rules()
            .get_int("players_sleeping_percentage")
            .unwrap_or(100);
        // The mobs' view searches structures and draws maps (a dolphin's treasure, a map
        // trade, an exploded loot chest): a search runs only when such a rule asks.
        let generator = Arc::clone(&self.world.generator);
        let dimension = crate::game::map::dimension_name(self.world.level);
        let maps = crate::game::map::MapSeam::new(
            Arc::clone(&generator),
            &mut self.maps,
            &mut self.map_index,
            dimension,
        );
        let world = LevelBlocks::new(
            &mut self.world.chunks,
            &mut self.block_changes,
            inputs.game_time,
            inputs.obstacles,
        )
        .with_building_entities()
        .with_viewers(inputs.viewers)
        .with_players(inputs.players)
        .with_raids(&mut self.world.raids)
        .with_maps(maps)
        .with_generator(generator);
        let players = GamePlayers {
            players: &mut self.players,
            tracking: &mut self.tracking,
            entities: &mut self.entities,
            seed,
            sleep_status: &mut self.sleep_status,
            sleep_percentage,
            away: &self.levels.away,
            held: Vec::new(),
        };
        (world, players)
    }

    /// A death the port queued reached the drain ([`EntityEvent::PlayerDied`], see the module
    /// documentation): `ServerPlayer.die` for the player with entity id `player` from `source`
    /// (the death sound left out when `silent`).
    pub(super) fn port_death(&mut self, player: i32, source: &DamageSource, silent: bool) {
        let Some(connection) = self.connection_of(player) else {
            return;
        };
        self.player_died_from(connection, source, silent);
    }
}

#[cfg(test)]
mod tests;
