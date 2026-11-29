//! Applying an attack (M10 design D37): the melee resolver's ordered effects
//! ([`plank_game::combat::attack::AttackEffect`]) run through the damage pipeline, the
//! knockback with the victim's single direct `set_entity_motion`, Paper's sound fan-out,
//! `animate`, particles, durability and exhaustion.
//!
//! The effects after the [`AttackEffect::Hurt`] run only when the hurt went through;
//! [`AttackEffect::NoDamage`] only when it did not. The victim's health and motion are
//! remembered before the hurt (the damage indicators count the health it lost; its motion
//! comes back after the direct knockback packet).
//!
//! M10b (design B43–B47): the mace's smash ([`AttackEffect::Smash`] resolved by
//! `plank_game::combat::mace::hurt_enemy`: the attacker's motion and impulse, the smash
//! sound, level event 2013, the area pushes), its fall reset, Wind Burst queued on the
//! attacker from the post-attack effects; the spear's stab hits (`stab.rs`), their sounds,
//! entity event 2 and Lunge's impulse; the jab's swing.
//!
//! D37's 2026-11-23 amendment: a hurt player's motion reaches its trackers twice over, through
//! the hurt mark (to self and trackers) and the knockback's own `hasImpulse` sync (to trackers
//! only, [`PlayerBody::sync_motion`](plank_game::living::tick::PlayerBody::sync_motion)). So
//! after a hit the main victim's trackers get its restored motion at the next tracker pass
//! (the hurt mark is cleared with the direct packet), and a sweep victim's trackers get its
//! motion twice.

use bytes::Bytes;
use plank_game::attribute::definitions::names;
use plank_game::combat::attack::{AttackEffect, SWEEP_KNOCKBACK, float_height, sound_id, sounds};
use plank_game::combat::{mace, sweep};
use plank_game::enchant::condition::EntityFacts;
use plank_game::enchant::effects::{PostAttackEffect, PostAttackTarget};
use plank_game::enchant::value::SourceRandom;
use plank_game::entity::EntityRef;
use plank_game::entity::index::IndexEntry;
use plank_game::living::damage::{self, DamageSource, HurtOutcome};
use plank_game::living::knockback::apply_knockback;
use plank_game::world::events::SoundSource;
use plank_items::components::equippable::EquipmentSlot;
use plank_ports::ConnectionId;
use plank_protocol::packets::play::block::sound_coord;
use plank_protocol::packets::play::particles::{
    LevelParticles, ParticleOptions, particle_randomization,
};
use plank_protocol::packets::play::{
    Animate, LevelEvent, SetEntityMotion, Sound, SoundEventRef, player_command_action,
};
use plank_protocol::types::{LpVec3, VarInt};
use plank_protocol::{Encode, Packet, encode_packet};
use plank_types::{BlockPos, GameMode, Vec3};

use super::super::ServerState;
use super::super::tracking::PacketInput;

/// `ServerLevel.sendParticles` reaches the players within this distance of the particle.
const PARTICLE_RANGE: f64 = 32.0;

/// `levelEvent` reaches the players within this distance of the block.
const LEVEL_EVENT_RANGE: f64 = 64.0;
/// The grace of Lunge's impulse (`applyPostImpulseGraceTime(10)`).
const IMPULSE_GRACE: i32 = plank_game::living::impulse::SHORT_GRACE;

/// What the application remembers of the main target across an attack.
#[derive(Debug, Clone, Copy)]
pub(super) struct Hit {
    /// The victim's connection.
    pub(super) victim: ConnectionId,
    /// Its health before the hurt.
    pub(super) health_before: f32,
    /// Its motion before the hurt.
    pub(super) motion_before: Vec3,
}

/// Where an effect list stands with its main hurt.
#[derive(Debug, Clone, Copy, Default)]
enum Hurt {
    /// No hurt yet (or none in the list: a stab's list).
    #[default]
    Before,
    /// The hurt went through.
    Through(Hit),
    /// The victim refused the hurt.
    Refused,
}

/// The progress of one effect list.
#[derive(Debug, Default)]
struct Run {
    /// The main hurt.
    hit: Hurt,
    /// A stab affected its target (the spear's hit sound and entity event 2).
    stabbed: bool,
}

impl ServerState {
    /// Applies the effects of `connection`'s attack, in order.
    #[allow(dead_code, reason = "M10 W0 seam: CI's attack handler calls it (W4)")]
    pub(in crate::game) fn apply_attack(
        &mut self,
        connection: ConnectionId,
        effects: Vec<AttackEffect>,
    ) {
        let mut run = Run::default();
        for effect in effects {
            self.apply_effect(connection, effect, &mut run);
        }
    }

    /// One effect of `connection`'s attack (see [`ServerState::apply_attack`]).
    #[allow(
        clippy::too_many_lines,
        reason = "one arm per attack effect, each a few lines"
    )]
    fn apply_effect(&mut self, connection: ConnectionId, effect: AttackEffect, run: &mut Run) {
        let hit = run.hit;
        match (&effect, hit) {
            (AttackEffect::Hurt { .. }, _) | (AttackEffect::NoDamage, Hurt::Refused) => {}
            (AttackEffect::NoDamage, _) | (_, Hurt::Refused) => return,
            _ => {}
        }
        match effect {
            AttackEffect::Hurt {
                target,
                source,
                amount,
            } => {
                run.hit = match self.attack_hurt(target, &source, amount) {
                    Some(hit) => Hurt::Through(hit),
                    None => Hurt::Refused,
                };
            }
            AttackEffect::Sound { sound } => self.attack_sound(connection, sound),
            AttackEffect::Animate { target, action } => self.animate(connection, target, action),
            AttackEffect::Knockback {
                target,
                strength,
                x,
                z,
            } => self.knock_back(target, strength, x, z),
            AttackEffect::AttackerSlowdown => self.slow_attacker(connection),
            AttackEffect::SyncVictimMotion { .. } => {
                if let Hurt::Through(hit) = hit {
                    self.sync_victim_motion(hit);
                }
            }
            AttackEffect::Sweep {
                target,
                target_box,
                base,
                strength,
                source,
                x,
                z,
            } => self.sweep(
                connection,
                target,
                &target_box,
                (base, strength),
                &source,
                (x, z),
            ),
            AttackEffect::SweepParticle { dx, dz } => self.sweep_particle(connection, dx, dz),
            AttackEffect::PostAttack { target, source } => {
                self.post_attack(connection, target, &source);
            }
            AttackEffect::WeaponDamage { amount } => {
                self.damage_equipment(connection, EquipmentSlot::Mainhand, amount);
            }
            AttackEffect::DamageIndicators { pos, .. } => {
                if let Hurt::Through(hit) = hit {
                    self.damage_indicators(hit, pos);
                }
            }
            AttackEffect::Exhaustion(amount) => self.attacker_exhaustion(connection, amount),
            AttackEffect::NoDamage => {
                if let Some(sound) = sound_id(sounds::NODAMAGE) {
                    self.attack_sound(connection, sound);
                }
            }
            AttackEffect::Smash(smash) => {
                let on_ground = match smash.target {
                    EntityRef::Player(id) => self
                        .connection_of(id)
                        .and_then(|victim| self.players.get(&victim))
                        .is_some_and(super::super::player::Player::on_ground),
                    EntityRef::Stored(_) => false,
                };
                let facts = self.player_facts();
                let effects = {
                    let world = self.level_blocks().with_players(facts);
                    mace::hurt_enemy(&world, &smash, on_ground)
                };
                for effect in effects {
                    self.apply_effect(connection, effect, run);
                }
            }
            AttackEffect::SmashAttacker => self.smash_attacker(connection),
            AttackEffect::LevelSound {
                sound,
                except_attacker,
                volume,
                pitch,
            } => {
                if let Some(pos) = self
                    .players
                    .get(&connection)
                    .map(super::super::player::Player::pos)
                {
                    let except = except_attacker.then_some(connection);
                    self.send_sound_near(except, sound, pos, volume, pitch);
                }
            }
            AttackEffect::LevelEvent { event, pos, data } => self.level_event(event, pos, data),
            AttackEffect::AreaPush {
                target,
                dx,
                dz,
                power,
            } => self.area_push(target, dx, dz, power),
            AttackEffect::ResetFallDistance => {
                if let Some(player) = self.players.get_mut(&connection) {
                    player.living_mut().fall_distance = 0.0;
                }
            }
            AttackEffect::StabHit(stab) => {
                let affected = self.apply_stab_hit(connection, &stab);
                run.stabbed |= affected;
            }
            AttackEffect::StabHitSound { sound } => {
                if run.stabbed
                    && let Some(pos) = self
                        .players
                        .get(&connection)
                        .map(super::super::player::Player::pos)
                {
                    self.send_sound_near(None, sound, pos, 1.0, 1.0);
                }
            }
            AttackEffect::KineticHitEvent => {
                if run.stabbed {
                    self.kinetic_hit_event(connection);
                }
            }
            AttackEffect::Impulse(impulse) => self.attacker_impulse(connection, impulse),
            AttackEffect::StabSwing => self.tracking.swing_attack(connection, &mut self.players),
        }
    }

    /// `animate` of `target` (1 critical, 2 magic) to the attacker and its trackers.
    pub(super) fn animate(&mut self, connection: ConnectionId, target: EntityRef, action: u8) {
        if let Some(bytes) = encode(&Animate {
            entity_id: VarInt(target.id()),
            action,
        }) {
            self.tracking
                .send_to_player_viewers_and_self(connection, &bytes, &mut self.players);
        }
    }

    /// `causeFoodExhaustion(amount)` of the attacker (creative and spectator players are
    /// spared).
    pub(super) fn attacker_exhaustion(&mut self, connection: ConnectionId, amount: f32) {
        if let Some(player) = self.players.get_mut(&connection) {
            let invulnerable =
                matches!(player.game_mode(), GameMode::Creative | GameMode::Spectator);
            plank_game::living::food::cause_food_exhaustion(
                player.living_mut(),
                invulnerable,
                amount,
            );
        }
    }

    /// The smash on the attacker (B43): vertical motion `0.01f` sent to itself at once, the
    /// impulse context at the lower of its impact and its position, grace 40.
    fn smash_attacker(&mut self, connection: ConnectionId) {
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        let (pos, entity_id) = (player.pos(), player.entity_id());
        player
            .living_mut()
            .impulse
            .set_lowest(pos, mace::SMASH_GRACE);
        let body = &mut player.vitals_mut().body;
        body.motion = Vec3::new(
            body.motion.x,
            f64::from(mace::ATTACKER_MOTION_Y),
            body.motion.z,
        );
        let motion = body.motion;
        player.send(&SetEntityMotion {
            entity_id: VarInt(entity_id),
            velocity: LpVec3(motion),
        });
    }

    /// `level_event` to the players within 64 blocks of the block's corner, in connection
    /// order.
    fn level_event(&mut self, event: i32, pos: BlockPos, data: i32) {
        let Some(bytes) = encode(&LevelEvent {
            event,
            pos,
            data,
            global: false,
        }) else {
            return;
        };
        let at = Vec3::new(f64::from(pos.x), f64::from(pos.y), f64::from(pos.z));
        let range = LEVEL_EVENT_RANGE * LEVEL_EVENT_RANGE;
        // M12: only the players of the level worked on (a movement packet does not set the
        // other levels' players aside).
        let level = self.world.level;
        let mut targets: Vec<ConnectionId> = self
            .players
            .iter()
            .filter(|(_, p)| p.level() == level)
            .filter(|(_, p)| p.pos().distance_squared(at) < range)
            .map(|(id, _)| *id)
            .collect();
        targets.sort_unstable();
        for target in targets {
            if let Some(player) = self.players.get_mut(&target) {
                player.send_bytes(&bytes);
            }
        }
    }

    /// The smash's push of a player (B43): its knockback resistance applies; the pushed
    /// player gets its motion at once, its trackers at the next tracker pass (`needsSync`).
    fn area_push(&mut self, target: EntityRef, dx: f64, dz: f64, power: f64) {
        let EntityRef::Player(id) = target else {
            return;
        };
        let Some(connection) = self.connection_of(id) else {
            return;
        };
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        let resistance = player
            .living()
            .attributes
            .value(names::KNOCKBACK_RESISTANCE);
        let Some(push) = mace::area_push(dx, dz, power, resistance) else {
            return;
        };
        let entity_id = player.entity_id();
        let body = &mut player.vitals_mut().body;
        body.motion = Vec3::new(
            body.motion.x + push.x,
            body.motion.y + push.y,
            body.motion.z + push.z,
        );
        body.sync_motion = true;
        let motion = body.motion;
        player.send(&SetEntityMotion {
            entity_id: VarInt(entity_id),
            velocity: LpVec3(motion),
        });
    }

    /// Lunge's impulse on the attacker (B47, `ApplyEntityImpulse`): added to its motion, sent
    /// to itself at once; the impulse grace becomes at least 10.
    fn attacker_impulse(&mut self, connection: ConnectionId, impulse: Vec3) {
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        let entity_id = player.entity_id();
        let context = &mut player.living_mut().impulse;
        context.grace = context.grace.max(IMPULSE_GRACE);
        let body = &mut player.vitals_mut().body;
        body.motion = Vec3::new(
            body.motion.x + impulse.x,
            body.motion.y + impulse.y,
            body.motion.z + impulse.z,
        );
        let motion = body.motion;
        player.send(&SetEntityMotion {
            entity_id: VarInt(entity_id),
            velocity: LpVec3(motion),
        });
    }

    /// The main hurt: remembers the victim's health and motion, runs the pipeline and sends
    /// its packets. `Some` when the hurt went through.
    pub(super) fn attack_hurt(
        &mut self,
        target: EntityRef,
        source: &DamageSource,
        amount: f32,
    ) -> Option<Hit> {
        let EntityRef::Player(id) = target else {
            return None;
        };
        let victim = self.connection_of(id)?;
        let player = self.players.get_mut(&victim)?;
        let health_before = player.living().health;
        let motion_before = player.vitals_mut().body.motion;
        self.hurt_with_outcome(victim, source, amount)
            .hurt
            .then_some(Hit {
                victim,
                health_before,
                motion_before,
            })
    }

    /// [`damage::hurt`] on the player behind `victim` with its packets, returning the outcome.
    pub(super) fn hurt_with_outcome(
        &mut self,
        victim: ConnectionId,
        source: &DamageSource,
        amount: f32,
    ) -> HurtOutcome {
        let facts = self.player_facts();
        let Some((outcome, events)) = self.with_player_living(victim, &facts, |state, _, ctx| {
            damage::hurt(state, ctx, source, amount)
        }) else {
            return HurtOutcome::default();
        };
        self.apply_living_events(victim, events);
        outcome
    }

    /// An attack sound at the attacker, Paper's fan-out: every player in range but the
    /// attacker (through the level, its seed), then the attacker directly (its own seed).
    pub(in crate::game) fn attack_sound(&mut self, connection: ConnectionId, sound: u32) {
        let Some(pos) = self
            .players
            .get(&connection)
            .map(super::super::player::Player::pos)
        else {
            return;
        };
        self.send_sound_near(Some(connection), sound, pos, 1.0, 1.0);
        let packet = Sound {
            sound: SoundEventRef::Registry(i32::try_from(sound).unwrap_or(i32::MAX)),
            source: VarInt(SoundSource::Players as i32),
            x: sound_coord(pos.x),
            y: sound_coord(pos.y),
            z: sound_coord(pos.z),
            volume: 1.0,
            pitch: 1.0,
            seed: self.block_changes.next_seed(),
        };
        if let Some(player) = self.players.get_mut(&connection) {
            player.send(&packet);
        }
    }

    /// `LivingEntity.knockback` on a player victim (its knockback resistance, the entity
    /// random), marking it hurt when the motion changed.
    pub(super) fn knock_back(&mut self, target: EntityRef, strength: f64, x: f64, z: f64) {
        let EntityRef::Player(id) = target else {
            return;
        };
        let Some(victim) = self.connection_of(id) else {
            return;
        };
        let facts = self.player_facts();
        if let Some((_, events)) = self.with_player_living(victim, &facts, |state, _, ctx| {
            apply_knockback(state, ctx, strength, x, z)
        }) {
            self.apply_living_events(victim, events);
        }
    }

    /// The attacker's motion × (0.6, 1, 0.6) and `setSprinting(false)`: shared flag 0x08
    /// clears and `minecraft:sprinting` leaves `movement_speed` (both reach self and trackers
    /// at the next tracker pass).
    pub(super) fn slow_attacker(&mut self, connection: ConnectionId) {
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        let body = &mut player.vitals_mut().body;
        body.motion = Vec3::new(body.motion.x * 0.6, body.motion.y, body.motion.z * 0.6);
        if self.tracking.is_sprinting(connection) {
            self.tracking.on_packet(
                connection,
                PacketInput::Command(player_command_action::STOP_SPRINTING),
                None,
                &mut self.players,
            );
        }
    }

    /// The victim's direct `set_entity_motion` when it is marked hurt; the mark is cleared and
    /// the motion before the attack comes back.
    pub(super) fn sync_victim_motion(&mut self, hit: Hit) {
        let Some(player) = self.players.get_mut(&hit.victim) else {
            return;
        };
        let entity_id = player.entity_id();
        let body = &mut player.vitals_mut().body;
        if !body.hurt_marked {
            return;
        }
        let motion = body.motion;
        body.hurt_marked = false;
        body.motion = hit.motion_before;
        player.send(&SetEntityMotion {
            entity_id: VarInt(entity_id),
            velocity: LpVec3(motion),
        });
    }

    /// `doSweepAttack`'s victims: each player of [`sweep::victims`] is hurt for the enchanted
    /// `1 + sweeping_damage_ratio × base` times the strength; a victim the hurt reached is
    /// knocked back 0.4 along `direction` and gets the post-attack effects.
    fn sweep(
        &mut self,
        connection: ConnectionId,
        target: EntityRef,
        target_box: &plank_data::shapes::Aabb,
        (base, strength): (f32, f32),
        source: &DamageSource,
        (x, z): (f64, f64),
    ) {
        let Some(attacker) = self.players.get(&connection) else {
            return;
        };
        let attacker_id = attacker.entity_id();
        let weapon = attacker.main_hand_stack();
        #[allow(
            clippy::cast_possible_truncation,
            reason = "vanilla reads the ratio as a float"
        )]
        let ratio = attacker
            .living()
            .attributes
            .value(names::SWEEPING_DAMAGE_RATIO) as f32;
        let damage = 1.0 + ratio * base;
        let facts = self.player_facts();
        let target = match target {
            EntityRef::Player(id) => IndexEntry::Player(id),
            EntityRef::Stored(id) => IndexEntry::Entity(id),
        };
        let victims = {
            let world = self.level_blocks().with_players(facts);
            sweep::victims(&world, attacker_id, target, target_box)
        };
        for victim in victims {
            let IndexEntry::Player(id) = victim else {
                continue;
            };
            let Some(victim_connection) = self.connection_of(id) else {
                continue;
            };
            let victim_ref = EntityRef::Player(id);
            let pos = self.players[&victim_connection].pos();
            let facts = EntityFacts::at(victim_ref, pos);
            let enchanted = {
                let mut random = SourceRandom(self.interaction.level_random());
                plank_game::enchant::modify_damage_filtered(
                    "damage",
                    &weapon,
                    Some(&facts),
                    source,
                    damage,
                    &mut random,
                )
            };
            let outcome = self.hurt_with_outcome(victim_connection, source, enchanted * strength);
            if outcome.hurt {
                self.knock_back(victim_ref, SWEEP_KNOCKBACK, x, z);
                self.post_attack(connection, victim_ref, source);
            }
        }
    }

    /// The sweep's `sweep_attack` particle beside the attacker at half its height.
    fn sweep_particle(&mut self, connection: ConnectionId, dx: f64, dz: f64) {
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        let id = player.entity_id();
        let pos = player.pos();
        let height = self
            .player_facts()
            .iter()
            .find(|f| f.entity_id == id)
            .map_or(f64::from(1.8_f32), |f| float_height(&f.bounding_box));
        #[allow(
            clippy::cast_possible_truncation,
            reason = "the packet's float offsets"
        )]
        let packet = particles(
            ParticleOptions::SWEEP_ATTACK,
            Vec3::new(pos.x + dx, pos.y + height * 0.5, pos.z + dz),
            [dx as f32, 0.0, dz as f32],
            0.0,
            0,
        );
        self.send_particles(&packet);
    }

    /// `doPostAttackEffects` for `target` hurt by `connection`'s attack: the victim's
    /// equipment first (Thorns: damage to the attacker, the armor's durability), then the
    /// attacker's weapon (Fire Aspect: the victim burns).
    pub(super) fn post_attack(
        &mut self,
        connection: ConnectionId,
        target: EntityRef,
        source: &DamageSource,
    ) {
        let EntityRef::Player(victim_id) = target else {
            return;
        };
        let Some(victim) = self.connection_of(victim_id) else {
            return;
        };
        let (Some(attacker), Some(victim_player)) =
            (self.players.get(&connection), self.players.get(&victim))
        else {
            return;
        };
        let attacker_id = attacker.entity_id();
        let weapon = attacker.main_hand_stack();
        let equipment = crate::game::inventory::equipment::current_equipment(victim_player);
        let facts = EntityFacts::at(target, victim_player.pos());
        let victim_pos = victim_player.pos();
        // M10b B44: Wind Burst reads the attacker's fall distance and flight.
        let mut attacker_facts = EntityFacts::at(EntityRef::Player(attacker_id), attacker.pos());
        attacker_facts.fall_distance = attacker.living().fall_distance;
        attacker_facts.on_ground = attacker.on_ground();
        attacker_facts.abilities_flying = attacker.is_flying();
        attacker_facts.player = Some(plank_game::enchant::condition::PlayerFactsPart {
            game_mode: attacker.game_mode(),
            food_level: attacker.living().food.food_level,
            saturation: attacker.living().food.saturation,
            experience_level: 0,
        });
        attacker_facts.fall_flying = self.is_fall_flying(connection);
        let attacker_pos = attacker_facts.pos;
        let effects = {
            let mut random = SourceRandom(self.interaction.level_random());
            plank_game::enchant::post_attack_with(
                &weapon,
                &equipment,
                Some(&facts),
                Some(&attacker_facts),
                source,
                &mut random,
            )
        };
        let entity_of = |who: PostAttackTarget| match who {
            PostAttackTarget::Attacker | PostAttackTarget::DamagingEntity => attacker_id,
            PostAttackTarget::Victim => victim_id,
        };
        for effect in effects {
            match effect {
                PostAttackEffect::Ignite { target, seconds } => {
                    // `igniteForSeconds`: `Mth.floor(seconds × 20)` ticks.
                    #[allow(clippy::cast_possible_truncation, reason = "vanilla's floor")]
                    let ticks = (seconds * 20.0).floor() as i32;
                    self.ignite_player(entity_of(target), ticks);
                }
                PostAttackEffect::DamageEntity {
                    target,
                    kind,
                    amount,
                    owner,
                } => {
                    let owner = EntityRef::Player(entity_of(owner));
                    let source = DamageSource {
                        kind,
                        direct: Some(owner),
                        causing: Some(owner),
                        position: None,
                    };
                    self.hurt_player(entity_of(target), &source, amount);
                }
                PostAttackEffect::ChangeItemDamage {
                    amount,
                    owner,
                    slot,
                } => {
                    if let Some(owner) = self.connection_of(entity_of(owner)) {
                        self.damage_equipment(owner, slot, amount);
                    }
                }
                // B44: Wind Burst's burst, run from the attacker's next living tick.
                PostAttackEffect::Explode {
                    target: affected,
                    effect,
                    level,
                } => {
                    let (entity, pos) = match affected {
                        PostAttackTarget::Victim => (target, victim_pos),
                        _ => (EntityRef::Player(attacker_id), attacker_pos),
                    };
                    let params = effect.params(level, entity, pos);
                    if let Some(player) = self.players.get_mut(&connection) {
                        mace::queue_explosion(player.living_mut(), params);
                    }
                }
            }
        }
    }

    /// `damage_indicator` particles for the health the victim lost: `⌊dealt × 0.5⌋` above 2.
    pub(super) fn damage_indicators(&mut self, hit: Hit, pos: Vec3) {
        let Some(victim) = self.players.get(&hit.victim) else {
            return;
        };
        let dealt = hit.health_before - victim.living().health;
        if dealt <= 2.0 {
            return;
        }
        #[allow(clippy::cast_possible_truncation, reason = "vanilla's `(int)`")]
        let count = (dealt * 0.5) as i32;
        let packet = particles(
            ParticleOptions::DAMAGE_INDICATOR,
            pos,
            [0.1, 0.0, 0.1],
            0.2,
            count,
        );
        self.send_particles(&packet);
    }

    /// `level_particles` to the players strictly within 32 blocks, in connection order.
    fn send_particles(&mut self, packet: &LevelParticles) {
        let Some(bytes) = encode(packet) else {
            return;
        };
        let at = Vec3::new(packet.x, packet.y, packet.z);
        // M12: only the players of the level worked on (a movement packet does not set the
        // other levels' players aside).
        let level = self.world.level;
        let mut targets: Vec<ConnectionId> = self
            .players
            .iter()
            .filter(|(_, p)| p.level() == level)
            .filter(|(_, p)| p.pos().distance_squared(at) < PARTICLE_RANGE * PARTICLE_RANGE)
            .map(|(id, _)| *id)
            .collect();
        targets.sort_unstable();
        for target in targets {
            if let Some(player) = self.players.get_mut(&target) {
                player.send_bytes(&bytes);
            }
        }
    }
}

/// A `level_particles` with the default randomization.
fn particles(
    particle: ParticleOptions,
    pos: Vec3,
    dist: [f32; 3],
    speed: f32,
    count: i32,
) -> LevelParticles {
    LevelParticles {
        particle,
        override_limiter: false,
        always_show: false,
        x: pos.x,
        y: pos.y,
        z: pos.z,
        x_dist: dist[0],
        y_dist: dist[1],
        z_dist: dist[2],
        x_max_speed: speed,
        y_max_speed: speed,
        z_max_speed: speed,
        count: VarInt(count),
        randomization: VarInt(particle_randomization::DEFAULT),
    }
}

fn encode<P: Packet + Encode>(packet: &P) -> Option<Bytes> {
    encode_packet(packet).ok().map(Bytes::from)
}

#[cfg(test)]
mod tests;
