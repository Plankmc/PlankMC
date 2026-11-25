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
//!   player's living state at once, with a [`LivingCtx`] over the given world (the one the
//!   living tick builds, over the port's parts), the hit's knockback direction replacing the
//!   direct entity's, and sends the hurt's packets at once (Paper's lone `max_health`
//!   snapshot, `damage_event`, `hurt_animation`, the hurt sound, effects, combat). A player's
//!   **death** needs the whole game state (drops, the death message, the orbs), which the
//!   entity phase has lent out: the port puts a death marker in the entity outbox at the
//!   hurt's place ([`DEFERRED_DEATH_EVENT`], a `game_event` to the dying player that is never
//!   sent), and the drain after the phase runs `ServerState::player_died_from` there, so the
//!   death's packets still precede what the projectile did after the hurt.
//! * [`PlayerPort::apply`] applies a change at once (fire, stuck arrows, an effect, a push, a
//!   knockback, a teleport, the impulse context).
//! * The drain before each hurt and change sends what the outbox holds, in order, as
//!   `ServerState::drain_entity_events` would, while the events need only the port's parts;
//!   it stops at the first that needs the whole game state (a falling block's landing, an
//!   explosion, a player moved by a piston, a pearl ticket, a death marker, the pairing of an
//!   entity in a chunk the store has no level for yet), leaving it and what follows for the
//!   drain after the phase (those packets then follow the hurt's: never seen in the suites).
//!
//! Sound seeds come from the port's own sequence (the level's is lent to the world; seeds are
//! stripped by every comparison).

use plank_game::combat::shield;
use plank_game::entity::events::EntityEvent;
use plank_game::entity::players::{
    HitKnockback, PlayerChange, PlayerHit, PlayerLiving, PlayerPort,
};
use plank_game::entity::store::Visibility;
use plank_game::entity::{EntityRef, projectile};
use plank_game::living::damage::{DamageSource, HurtOutcome};
use plank_game::living::{
    Abilities, LivingCtx, LivingEvent, LivingEvents, LivingState, SourceEntity, tick,
};
use plank_game::world::BlockWorld;
use plank_game::world::events::SoundSource;
use plank_items::ItemStack;
use plank_items::components::equippable::EquipmentSlot;
use plank_ports::ConnectionId;
use plank_protocol::packets::play::block::sound_coord;
use plank_protocol::packets::play::command::EntityEvent as EntityEventPacket;
use plank_protocol::packets::play::entity::SetEntityMotion;
use plank_protocol::packets::play::recipe::OptionalVarInt;
use plank_protocol::packets::play::{
    AttributeSnapshot, Cooldown, DamageEvent, EntityDataItem, EntityDataValue, HurtAnimation,
    LevelEvent, PlayerCombatEnd, PlayerCombatEnter, RemoveMobEffect, SetHealth, Sound,
    SoundEventRef, TakeItemEntity, UpdateAttributes, UpdateMobEffect, relative,
};
use plank_protocol::types::{LpVec3, VarInt};
use plank_types::{GameMode, Identifier, TextComponent, Vec3};
use rustc_hash::FxHashMap;

use super::super::ServerState;
use super::super::block_world::LevelBlocks;
use super::super::player::Player;
use super::super::tracking::Tracking;
use super::{Entities, LEVEL_EVENT_RANGE, encode, projectile_view, tracked};

/// The `game_event` id of the port's death marker (see the module documentation): no game
/// event has it, and the drain never sends it. Interim until the outbox has a variant of its
/// own for a player's death (the lead's `entity/events.rs`).
pub(super) const DEFERRED_DEATH_EVENT: u8 = u8::MAX;

/// Half the width of a player's box.
const PLAYER_HALF_WIDTH: f64 = 0.3;
/// A standing player's height and eye height.
const STANDING: (f64, f64) = (1.8, 1.62);
/// A crouching player's height and eye height.
const CROUCHING: (f64, f64) = (1.5, 1.27);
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
            // B31's gliding flag is PH's (W2): no player glides before it.
            fall_flying: false,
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
        })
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

    fn apply(&mut self, world: &mut dyn BlockWorld, player: i32, change: PlayerChange) {
        self.drain(world);
        let Some(connection) = self.connection_of(player) else {
            return;
        };
        match change {
            PlayerChange::AddEffect { effect, source } => {
                // `addEffect(effect, source)`: the source is Paper's event cause only.
                let _ = source;
                self.run_living(world, connection, Knockback::Default, |state, ctx| {
                    plank_game::living::effects::add_effect(state, ctx, effect);
                });
            }
            PlayerChange::InstantEffect {
                effect,
                amplifier,
                scale,
                source,
            } => {
                // Vanilla's instant harm names the potion or cloud as the direct entity;
                // Plank's is plain `magic`.
                let _ = source;
                self.run_living(world, connection, Knockback::Default, |state, ctx| {
                    plank_game::living::effects::behaviour::apply_instant(
                        state, ctx, effect, amplifier, scale,
                    );
                });
            }
            PlayerChange::Knockback { strength, x, z } => {
                self.knockback(world, connection, strength, x, z);
            }
            PlayerChange::Teleport { pos, keep_rotation } => {
                self.teleport(world, connection, pos, keep_rotation);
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
        PlayerChange::SetFireTicks(ticks) => p.living_mut().fire_ticks = ticks,
        PlayerChange::Ignite { seconds } => {
            #[allow(
                clippy::cast_possible_truncation,
                reason = "`Mth.floor(seconds × 20)` of a few seconds"
            )]
            let ticks = (f64::from(seconds) * 20.0).floor() as i32;
            tick::ignite_for_ticks(p.living_mut(), ticks);
        }
        PlayerChange::AddArrow => p.living_mut().arrow_count += 1,
        PlayerChange::Push(motion) => {
            let body = &mut p.vitals_mut().body;
            body.motion = Vec3::new(
                body.motion.x + motion.x,
                body.motion.y + motion.y,
                body.motion.z + motion.z,
            );
            body.hurt_marked = true;
        }
        PlayerChange::Extinguish => p.living_mut().fire_ticks = 0,
        PlayerChange::SetImpulse { impact } => {
            p.living_mut()
                .impulse
                .set(impact, plank_game::living::impulse::IMPACT_GRACE);
        }
        PlayerChange::AddEffect { .. }
        | PlayerChange::InstantEffect { .. }
        | PlayerChange::Knockback { .. }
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
        let (motion, on_ground) = (p.vitals().body.motion, p.on_ground());
        let random = &mut world.context().entity_random;
        let pushed = plank_game::living::knockback::knockback(
            motion, on_ground, strength, x, z, resistance, random,
        );
        let body = &mut p.vitals_mut().body;
        if pushed != motion {
            body.sync_motion = true;
        }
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
        let mut sources: Vec<(i32, SourceEntity)> = self
            .players
            .values()
            .map(|p| (p.entity_id(), source_of(p)))
            .collect();
        sources.sort_unstable_by_key(|(id, _)| *id);
        let crouching = self.tracking.is_crouching(connection);
        let mut player = self.players.remove(&connection)?;
        let position = player.pos();
        let eye = if crouching { CROUCHING.1 } else { STANDING.1 };
        let game_mode = player.game_mode();
        let creative = game_mode == GameMode::Creative;
        let spectator = game_mode == GameMode::Spectator;
        let mut ctx = PortCtx {
            world,
            entity_id: player.entity_id(),
            equipment: crate::game::inventory::equipment::current_equipment(&player),
            changed: Vec::new(),
            // `GameType.updatePlayerAbilities`: the abilities follow the game mode.
            abilities: Abilities {
                invulnerable: creative || spectator,
                flying: player.is_flying(),
                may_fly: creative || spectator,
                instabuild: creative,
            },
            position,
            yaw: player.yaw(),
            pitch: player.pitch(),
            on_ground: player.on_ground(),
            in_water: player.vitals().body.was_touching_water,
            client_loaded: player.client_loaded(),
            motion: player.vitals().body.motion,
            motion_set: false,
            sources,
            knockback,
            events: LivingEvents::new(),
            uuid: player.uuid().as_u128(),
            eyes: Vec3::new(position.x, position.y + eye, position.z),
            known_movement: player.vitals().known_movement,
        };
        let result = body(player.living_mut(), &mut ctx);
        let PortCtx {
            world,
            changed,
            motion_set,
            motion,
            mut events,
            ..
        } = ctx;
        // `HitKnockback::None` drops the pipeline's push (the hurt still marks the motion, as
        // vanilla's `markHurt` does).
        if motion_set && knockback != Knockback::None {
            let body = &mut player.vitals_mut().body;
            if body.motion != motion {
                body.sync_motion = true;
            }
            body.motion = motion;
        }
        for (slot, stack) in changed {
            write_equipment(&mut player, slot, stack);
        }
        self.players.insert(connection, player);
        self.send_living_events(world, connection, events.take());
        Some(result)
    }

    /// The packets of the living events of a port hurt or change, in order (the port's form
    /// of `ServerState::apply_living_events`; a death becomes the outbox's death marker).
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
        for event in events {
            let seed = self.next_seed();
            let Some(player) = self.players.get_mut(&connection) else {
                return;
            };
            let entity_id = player.entity_id();
            let at = player.pos();
            let sound = |sound, source, pos, volume, pitch| SoundAt {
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
                    let sound = sound(id, SoundSource::Players, at, volume, pitch);
                    send_sound(self.players, except, &sound);
                }
                LivingEvent::SourcedSound {
                    sound: id,
                    source,
                    volume,
                    pitch,
                } => send_sound(self.players, None, &sound(id, source, at, volume, pitch)),
                LivingEvent::OthersSound {
                    sound: id,
                    source,
                    pos,
                    volume,
                    pitch,
                    except_self,
                } => {
                    let except = except_self.then_some(entity_id);
                    send_sound(self.players, except, &sound(id, source, pos, volume, pitch));
                }
                LivingEvent::CombatEnter => player.send(&PlayerCombatEnter),
                LivingEvent::CombatEnd { duration } => player.send(&PlayerCombatEnd {
                    duration: VarInt(duration),
                }),
                LivingEvent::Died { silent, .. } => {
                    world
                        .context()
                        .events
                        .entities
                        .push(EntityEvent::GameEventTo {
                            player: entity_id,
                            event: DEFERRED_DEATH_EVENT,
                            value: if silent { 1.0 } else { 0.0 },
                        });
                }
                LivingEvent::EffectUpdated { effect } => {
                    if let Some(wire) = player.living_mut().effects.take_wire(effect) {
                        player.send(&UpdateMobEffect {
                            entity_id: VarInt(entity_id),
                            effect: VarInt(i32::try_from(wire.effect).unwrap_or(i32::MAX)),
                            amplifier: VarInt(wire.amplifier),
                            duration: VarInt(wire.duration),
                            flags: wire.flags(),
                        });
                    }
                }
                LivingEvent::EffectRemoved { effect } => player.send(&RemoveMobEffect {
                    entity_id: VarInt(entity_id),
                    effect: VarInt(i32::try_from(effect).unwrap_or(i32::MAX)),
                }),
                LivingEvent::MotionChanged => player.vitals_mut().body.hurt_marked = true,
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
            }
        }
    }

    /// An ender pearl's teleport (B21): `player_position` keeping the rotation and the motion
    /// (vanilla's `ROTATION` and `DELTA` relatives) or with the current angles, the player's
    /// proxy moved, the fall distance and the impulse context reset (`ThrownEnderpearl`'s
    /// follow-ups).
    fn teleport(
        &mut self,
        world: &mut dyn BlockWorld,
        connection: ConnectionId,
        pos: Vec3,
        keep_rotation: bool,
    ) {
        let crouching = self.tracking.is_crouching(connection);
        let Some(p) = self.players.get_mut(&connection) else {
            return;
        };
        if keep_rotation {
            let relatives = relative::Y_ROT
                | relative::X_ROT
                | relative::DELTA_X
                | relative::DELTA_Y
                | relative::DELTA_Z;
            p.command_teleport(pos, 0.0, 0.0, relatives);
        } else {
            let (yaw, pitch) = (p.yaw(), p.pitch());
            p.command_teleport(pos, yaw, pitch, 0);
        }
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
                let Some((view, extras)) = world.context_ref().entities.get(id).and_then(tracked)
                else {
                    return;
                };
                if self.entities.store_tracked.insert(id) {
                    self.tracking.add_entity_with(&view, &extras, self.players);
                }
            }
            EntityEvent::Removed { id, .. } => {
                self.entities.store_tracked.remove(&id);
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
                let sound = SoundAt {
                    sound,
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
                    body.hurt_marked = true;
                }
            }
            EntityEvent::PlayerIgnite { target, ticks } => {
                if let Some(connection) = self.connection_of(target)
                    && let Some(p) = self.players.get_mut(&connection)
                {
                    tick::ignite_for_ticks(p.living_mut(), ticks);
                }
            }
            EntityEvent::DataDirty { .. }
            | EntityEvent::AddTransientBlock { .. }
            | EntityEvent::Explode(_)
            | EntityEvent::PlayerMove { .. }
            | EntityEvent::PlayerTeleportRelative { .. }
            | EntityEvent::PearlTicket { .. } => {}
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
        EntityEvent::GameEventTo { event, .. } => *event != DEFERRED_DEATH_EVENT,
        EntityEvent::Removed { .. }
        | EntityEvent::DataDirty { .. }
        | EntityEvent::MotionSync { .. }
        | EntityEvent::PositionSync { .. }
        | EntityEvent::TakeItem { .. }
        | EntityEvent::EntityEvent { .. }
        | EntityEvent::Sound { .. }
        | EntityEvent::LevelEvent { .. }
        | EntityEvent::TeleportEntity { .. }
        | EntityEvent::PlayerHurt { .. }
        | EntityEvent::PlayerPush { .. }
        | EntityEvent::PlayerIgnite { .. }
        | EntityEvent::SoundEntity { .. } => true,
        EntityEvent::AddTransientBlock { .. }
        | EntityEvent::Explode(_)
        | EntityEvent::PlayerMove { .. }
        | EntityEvent::PlayerTeleportRelative { .. }
        | EntityEvent::PearlTicket { .. } => false,
    }
}

/// A sound to send ([`send_sound`]).
pub(super) struct SoundAt {
    /// `minecraft:sound_event` registry id.
    pub sound: u32,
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

/// `playSound` to every player but `except` (an entity id) within `16 × max(volume, 1)`
/// blocks, in connection order.
pub(super) fn send_sound(
    players: &mut FxHashMap<ConnectionId, Player>,
    except: Option<i32>,
    sound: &SoundAt,
) {
    let Some(packet) = encode(&Sound {
        sound: SoundEventRef::Registry(i32::try_from(sound.sound).unwrap_or(i32::MAX)),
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
    let range = 16.0 * f64::from(sound.volume.max(1.0));
    projectile_view::broadcast_near(players, except, sound.pos, range, &packet);
}

/// A player as a damage source (the port's form of the living tick's): position, game mode,
/// display name, the main hand's custom name and the weapon.
fn source_of(player: &Player) -> SourceEntity {
    let weapon = player.main_hand_stack();
    let held_item_name = (!weapon.is_empty()
        && weapon.has(plank_items::ComponentType::CUSTOM_NAME))
    .then(|| crate::game::commands::arguments::display_name(&weapon));
    SourceEntity {
        position: player.pos(),
        living: true,
        player: true,
        creative: player.game_mode() == GameMode::Creative,
        name: crate::game::chat::display_name(player.name(), player.uuid()),
        held_item_name,
        weapon,
        hurt_knockback: None,
    }
}

/// Writes a changed equipment slot into the player's inventory.
fn write_equipment(player: &mut Player, slot: EquipmentSlot, stack: ItemStack) {
    let items = &mut player.inventory_mut().items;
    let index = match slot {
        EquipmentSlot::Mainhand => {
            items.set_main_hand(stack);
            return;
        }
        EquipmentSlot::Offhand => 40,
        EquipmentSlot::Feet => 36,
        EquipmentSlot::Legs => 37,
        EquipmentSlot::Chest => 38,
        EquipmentSlot::Head => 39,
        EquipmentSlot::Body => 41,
        EquipmentSlot::Saddle => 42,
    };
    items.set(index, plank_items::ItemSlot::from_stack(stack));
}

/// Paper's lone `max_health` snapshot (M10 D33) of a health change.
fn max_health_snapshot(player: &Player) -> Option<UpdateAttributes> {
    let max = player
        .living()
        .attributes
        .value(plank_game::attribute::definitions::names::MAX_HEALTH);
    let attribute = plank_data::registry::static_registry("minecraft:attribute")
        .and_then(|registry| registry.id_of("minecraft:max_health"))
        .and_then(|id| i32::try_from(id).ok())?;
    Some(UpdateAttributes {
        entity_id: VarInt(player.entity_id()),
        attributes: vec![AttributeSnapshot {
            attribute: VarInt(attribute),
            base: max,
            modifiers: Vec::new(),
        }],
    })
}

/// `damage_event` for `source` hurting `entity_id`.
fn damage_event(entity_id: i32, source: &DamageSource) -> DamageEvent {
    let source_type = plank_items::registry::id_of("minecraft:damage_type", &source.kind)
        .and_then(|id| i32::try_from(id).ok())
        .unwrap_or(0);
    let causing = source.causing.map(EntityRef::id);
    let direct = source.direct.map(EntityRef::id);
    DamageEvent {
        entity_id: VarInt(entity_id),
        source_type: VarInt(source_type),
        source_cause_id: OptionalVarInt(causing),
        source_direct_id: OptionalVarInt(direct),
        source_position: if causing.is_none() && direct.is_none() {
            source.position
        } else {
            None
        },
    }
}

/// The [`LivingCtx`] of a player hurt or changed through the port: the given world, the
/// player's equipment (a snapshot written back afterwards), abilities, position, motion and
/// load state, the players as damage sources and the hit's knockback.
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts of the player"
)]
struct PortCtx<'w> {
    world: &'w mut dyn BlockWorld,
    entity_id: i32,
    equipment: [ItemStack; 8],
    changed: Vec<(EquipmentSlot, ItemStack)>,
    abilities: Abilities,
    position: Vec3,
    yaw: f32,
    pitch: f32,
    on_ground: bool,
    in_water: bool,
    client_loaded: bool,
    motion: Vec3,
    motion_set: bool,
    sources: Vec<(i32, SourceEntity)>,
    knockback: Knockback,
    events: LivingEvents,
    uuid: u128,
    eyes: Vec3,
    known_movement: Vec3,
}

impl LivingCtx for PortCtx<'_> {
    fn entity_id(&self) -> i32 {
        self.entity_id
    }

    fn world(&mut self) -> &mut dyn BlockWorld {
        self.world
    }

    fn equipment(&self, slot: EquipmentSlot) -> &ItemStack {
        let index = plank_game::enchant::EQUIPMENT_ORDER
            .iter()
            .position(|s| *s == slot)
            .unwrap_or(0);
        &self.equipment[index]
    }

    fn abilities(&self) -> Abilities {
        self.abilities
    }

    fn events(&mut self) -> &mut LivingEvents {
        &mut self.events
    }

    fn position(&self) -> Vec3 {
        self.position
    }

    fn yaw(&self) -> f32 {
        self.yaw
    }

    fn motion(&self) -> Vec3 {
        self.motion
    }

    fn set_motion(&mut self, motion: Vec3) {
        self.motion = motion;
        self.motion_set = true;
    }

    fn on_ground(&self) -> bool {
        self.on_ground
    }

    fn in_water(&self) -> bool {
        self.in_water
    }

    fn client_loaded(&self) -> bool {
        self.client_loaded
    }

    fn set_equipment(&mut self, slot: EquipmentSlot, stack: ItemStack) {
        if let Some(index) = plank_game::enchant::EQUIPMENT_ORDER
            .iter()
            .position(|s| *s == slot)
        {
            self.equipment[index] = stack.clone();
        }
        self.changed.push((slot, stack));
    }

    fn source_entity(&mut self, entity: EntityRef) -> Option<SourceEntity> {
        match entity {
            EntityRef::Player(id) => self
                .sources
                .iter()
                .find(|(source, _)| *source == id)
                .map(|(_, source)| source.clone()),
            EntityRef::Stored(id) => {
                let stored = self.world.context_ref().entities.get(id)?;
                let hurt_knockback = match self.knockback {
                    Knockback::Direction(x, z) => Some((x, z)),
                    Knockback::Default | Knockback::None => projectile::hurt_knockback(stored),
                };
                let living = u16::try_from(stored.base.type_id)
                    .ok()
                    .and_then(plank_data::entities::entity_type)
                    .is_some_and(plank_data::entities::EntityType::is_living);
                Some(SourceEntity {
                    position: stored.base.pos,
                    living,
                    player: false,
                    creative: false,
                    name: TextComponent::text(""),
                    held_item_name: None,
                    weapon: ItemStack::EMPTY,
                    hurt_knockback,
                })
            }
        }
    }

    fn uuid(&self) -> u128 {
        self.uuid
    }

    fn pitch(&self) -> f32 {
        self.pitch
    }

    fn eye_position(&self) -> Vec3 {
        self.eyes
    }

    fn known_movement(&self) -> Vec3 {
        self.known_movement
    }
}

impl ServerState {
    /// The level's blocks and the player port side by side for the entity phase (B9): the
    /// same world [`ServerState::level_blocks`] builds (rules, difficulty, viewers and the
    /// players' facts refreshed) and a [`GamePlayers`] over the disjoint fields.
    pub(in crate::game) fn entity_phase_parts(&mut self) -> (LevelBlocks<'_>, GamePlayers<'_>) {
        let inputs = self.level_inputs();
        let seed = inputs.game_time ^ 0x5DEE_CE66_D1CE_4E5B;
        let world = LevelBlocks::new(
            &mut self.world.chunks,
            &mut self.block_changes,
            inputs.game_time,
            inputs.obstacles,
        )
        .with_viewers(inputs.viewers)
        .with_players(inputs.players);
        let players = GamePlayers {
            players: &mut self.players,
            tracking: &mut self.tracking,
            entities: &mut self.entities,
            seed,
        };
        (world, players)
    }

    /// The port's death marker reached the drain (see the module documentation):
    /// `ServerPlayer.die` for the player with entity id `player` (its last damage source; the
    /// death sound left out when `silent`).
    pub(super) fn deferred_death(&mut self, player: i32, silent: bool) {
        let Some(connection) = self.connection_of(player) else {
            return;
        };
        let source = self
            .players
            .get(&connection)
            .and_then(|p| p.living().last_damage.as_ref().map(|(s, _)| s.clone()))
            .unwrap_or_else(|| DamageSource::of("minecraft:generic"));
        self.player_died_from(connection, &source, silent);
    }
}

#[cfg(test)]
mod tests;
