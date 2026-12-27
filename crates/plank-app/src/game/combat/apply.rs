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
//! sound, level event 2013, the area pushes), its fall reset, Wind Burst's explosion from the
//! post-attack effects; the spear's stab hits (`stab.rs`), their sounds,
//! entity event 2 and Lunge's impulse; the jab's swing.
//!
//! D37's 2026-11-23 amendment: a hurt player's motion reaches its trackers twice over, through
//! the hurt mark (to self and trackers) and the knockback's own `hasImpulse` sync (to trackers
//! only, [`PlayerBody::sync_motion`](plank_game::living::tick::PlayerBody::sync_motion)). So
//! after a hit the main victim's trackers get its restored motion at the next tracker pass
//! (the hurt mark is cleared with the direct packet), and a sweep victim's trackers get its
//! motion twice.
//!
//! M11a (design §5 TK): mobs are victims too. Their hurt runs `hurtServer` of the stored mob
//! (`plank_game::entity::mob::living::hurt_stored`) and its entity events go out at once
//! (`damage_event`, the hurt sound, ...), before the attack's knockback and sounds. A mob's
//! knockback marks it for its tracker (`hurtMarked` reaches only a player's own client
//! directly); the damage indicators read its health; the post-attack effects use its
//! equipment, and Fire Aspect sets its fire ticks.

use std::cell::RefCell;

use bytes::Bytes;
use plank_data::shapes::Aabb;
use plank_game::attribute::definitions::names;
use plank_game::combat::attack::{
    self, AttackEffect, SWEEP_KNOCKBACK, Smash, TargetSnapshot, float_height, sound_id, sounds,
};
use plank_game::combat::strength::StrengthEvent;
use plank_game::combat::{mace, sweep};
use plank_game::enchant::condition::EntityFacts;
use plank_game::enchant::effects::{PostAttackEffect, PostAttackTarget};
use plank_game::enchant::value::{SharedRandom, SourceRandom};
use plank_game::entity::events::EntityEvent;
use plank_game::entity::index::IndexEntry;
use plank_game::entity::mob::living::{hurt_stored, with_living};
use plank_game::entity::projectile::ProjectileKind;
use plank_game::entity::static_entity::{StaticKind, armor_stand};
use plank_game::entity::{EntityKind, EntityRef};
use plank_game::living::damage::{self, DamageSource, HurtOutcome};
use plank_game::living::knockback::apply_knockback;
use plank_game::world::BlockWorld;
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
use super::super::player::living::break_event;
use super::super::tracking::PacketInput;

/// The equipment slots in `EquipmentSlot` order.
const EQUIPMENT_SLOTS: [EquipmentSlot; 8] = [
    EquipmentSlot::Mainhand,
    EquipmentSlot::Offhand,
    EquipmentSlot::Feet,
    EquipmentSlot::Legs,
    EquipmentSlot::Chest,
    EquipmentSlot::Head,
    EquipmentSlot::Body,
    EquipmentSlot::Saddle,
];

/// What an attack remembers of a stored target that is no mob.
#[derive(Debug, Clone)]
pub(super) struct RecordVictim {
    /// Its enchantment facts.
    pub(super) facts: EntityFacts,
    /// An armor stand.
    pub(super) living: bool,
    /// On the ground (the smash's sound).
    pub(super) on_ground: bool,
}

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

/// What the application remembers of a mob target across an attack (M11a).
#[derive(Debug, Clone, Copy)]
pub(super) struct MobHit {
    /// The mob's entity id.
    pub(super) id: i32,
    /// Its health before the hurt.
    pub(super) health_before: f32,
    /// Its motion before the hurt (`oldMovement` of `causeExtraKnockback`).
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
    /// M11a: the hurt of a mob went through.
    ThroughMob(MobHit),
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
    /// `MaceItem.hurtEnemy` of a smash on a victim that was on the ground or not.
    fn smash(&mut self, connection: ConnectionId, smash: &Smash, on_ground: bool, run: &mut Run) {
        let facts = self.player_facts();
        let effects = {
            let world = self.level_blocks().with_players(facts);
            mace::hurt_enemy(&world, smash, on_ground)
        };
        for effect in effects {
            self.apply_effect(connection, effect, run);
        }
    }

    /// `itemAttackInteraction` hands `hurtEnemy` a part's parent: the smash's event, area and
    /// ground are the multipart mob's, and it leaves itself out.
    fn smash_of_the_parent(&self, smash: Smash) -> Smash {
        let store = &self.block_changes.context.entities;
        let parent = match smash.target {
            EntityRef::Stored(id) => store.part(id).map(|part| part.parent),
            EntityRef::Player(_) => None,
        };
        match parent.and_then(|id| Some((id, store.get(id)?.bounding_box()))) {
            Some((id, target_box)) => Smash {
                target: EntityRef::Stored(id),
                target_box,
                ..smash
            },
            None => smash,
        }
    }

    /// `Player.attack` of the stored entity `id` that is no mob (an armor stand, a boat, a
    /// minecart, an end crystal, a shulker bullet): the resolver's effects, with the hurt by
    /// the record's kind. A hurt that returns false leaves only the `nodamage` sound. The
    /// victim is read before the hurt, which may break it.
    pub(super) fn attack_record(
        &mut self,
        connection: ConnectionId,
        id: i32,
        bounding_box: Aabb,
        strength: f32,
    ) {
        let Some(attacker) = self.attacker_snapshot(connection, strength) else {
            return;
        };
        let Some(victim) = self.record_victim(id) else {
            return;
        };
        let target = EntityRef::Stored(id);
        let snapshot = TargetSnapshot {
            target,
            bounding_box,
            living: victim.living,
            part: false,
            attackable: true,
            facts: Some(victim.facts.clone()),
        };
        let effects = attack::attack(
            &attacker,
            &snapshot,
            &mut self.block_changes.context.entity_random,
        );
        self.tracking
            .strength_event(connection, StrengthEvent::Attack);
        let mut run = Run::default();
        for effect in effects {
            match effect {
                AttackEffect::Hurt { source, amount, .. } => {
                    if !self.hurt_record(connection, id, &source, amount) {
                        if let Some(sound) = sound_id(sounds::NODAMAGE) {
                            self.attack_sound(connection, sound);
                        }
                        return;
                    }
                    // `setLastHurtMob`: a target that is not living clears the memory.
                    if !victim.living {
                        self.remember_last_hurt(connection, target);
                    }
                }
                AttackEffect::Knockback { strength, x, z, .. } => {
                    self.push_record(id, victim.living, strength, x, z);
                }
                AttackEffect::Smash(smash) => {
                    self.smash(connection, &smash, victim.on_ground, &mut run);
                }
                AttackEffect::PostAttack { source, .. } => {
                    let weapon = self
                        .players
                        .get(&connection)
                        .map(super::super::player::Player::weapon_stack);
                    if let Some(weapon) = weapon {
                        self.post_attack_record(connection, id, &victim, &source, &weapon);
                    }
                }
                effect => self.apply_effect(connection, effect, &mut run),
            }
        }
    }

    /// What an attack reads of the stored entity `id` that is no mob.
    pub(super) fn record_victim(&self, id: i32) -> Option<RecordVictim> {
        let entity = self.block_changes.context.entities.get(id)?;
        let mut facts = EntityFacts::at(EntityRef::Stored(id), entity.base.pos);
        facts.type_id = u32::try_from(entity.base.type_id).ok();
        facts.on_ground = entity.base.on_ground;
        Some(RecordVictim {
            facts,
            living: matches!(&entity.kind, EntityKind::Static(stored)
                if stored.kind() == Some(StaticKind::ArmorStand)),
            on_ground: entity.base.on_ground,
        })
    }

    /// `hurtOrSimulate` of the stored entity `id` by `connection`'s player: whether the hurt
    /// returned true. Frames, paintings, knots and cushions are not here: their attack ends
    /// in `skipAttackInteraction`.
    pub(super) fn hurt_record(
        &mut self,
        connection: ConnectionId,
        id: i32,
        source: &DamageSource,
        amount: f32,
    ) -> bool {
        let Some(player) = self.players.get(&connection) else {
            return false;
        };
        let attacker = player.entity_id();
        let creative = player.game_mode() == GameMode::Creative;
        let Some(entity) = self.block_changes.context.entities.get(id) else {
            return false;
        };
        let hurt = match &entity.kind {
            EntityKind::Static(stored) if stored.kind() == Some(StaticKind::ArmorStand) => {
                return self.hurt_static_with(id, source);
            }
            EntityKind::Static(stored) if stored.kind() == Some(StaticKind::EndCrystal) => {
                return self.hurt_end_crystal(id, Some(attacker));
            }
            EntityKind::Vehicle(_) => {
                let mut world = self.level_blocks();
                plank_game::entity::vehicle::tick::hurt(&mut world, id, source, amount, creative)
            }
            // M11c1 GS: the hurt destroys the bullet (`ShulkerBullet.hurtServer`).
            EntityKind::Projectile(projectile)
                if matches!(projectile.kind, ProjectileKind::ShulkerBullet(_)) =>
            {
                let facts = self.player_facts();
                let mut world = self.level_blocks().with_players(facts);
                plank_game::entity::projectile::shulker_bullet::hurt_server(&mut world, id)
            }
            _ => return false,
        };
        self.drain_entity_events();
        hurt
    }

    /// `causeExtraKnockback` on a stored entity that is no mob: an armor stand is knocked
    /// back as a living entity, anything else is pushed.
    pub(super) fn push_record(&mut self, id: i32, living: bool, strength: f64, x: f64, z: f64) {
        let context = &mut self.block_changes.context;
        let Some(entity) = context.entities.get_mut(id) else {
            return;
        };
        let motion = entity.base.motion;
        if living {
            let resistance = armor_stand::resistance(
                entity,
                plank_game::attribute::definitions::names::KNOCKBACK_RESISTANCE,
            );
            let pushed = plank_game::living::knockback::knockback(
                motion,
                entity.base.on_ground,
                strength,
                x,
                z,
                resistance,
                &mut context.entity_random,
            );
            if pushed != motion {
                entity.base.motion = pushed;
                entity.base.sync_velocity = true;
            }
        } else {
            entity.base.motion = Vec3::new(
                motion.x - x * strength,
                motion.y + 0.1,
                motion.z - z * strength,
            );
            entity.base.needs_sync = true;
        }
    }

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
                run.hit = match target {
                    EntityRef::Stored(id) => self.attack_hurt_mob(id, &source, amount),
                    EntityRef::Player(_) => match self.attack_hurt(target, &source, amount) {
                        Some(hit) => Hurt::Through(hit),
                        None => Hurt::Refused,
                    },
                };
                // `Player.attack`: a hurt that went through sets the attacker's
                // `lastHurtMob` (sweep victims do not).
                if matches!(run.hit, Hurt::Through(_) | Hurt::ThroughMob(_)) {
                    self.remember_last_hurt(connection, target);
                }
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
            AttackEffect::SyncVictimMotion { .. } => match hit {
                Hurt::Through(hit) => self.sync_victim_motion(hit),
                // 26.4 `Player.causeExtraKnockback`: a mount its rider controls syncs
                // its knocked motion to the rider instead (see `sync_ridden_mount_motion`).
                Hurt::ThroughMob(mhit) => {
                    self.sync_ridden_mount_motion(mhit.id, mhit.motion_before);
                }
                Hurt::Before | Hurt::Refused => {}
            },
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
                let player = self.players.get(&connection);
                if let Some(weapon) = player.map(super::super::player::Player::weapon_stack) {
                    self.post_attack(connection, target, &source, &weapon);
                }
            }
            AttackEffect::WeaponDamage { amount } => {
                // `ItemStack.hurtEnemy`: the weapon's use, then its durability.
                let used = self
                    .players
                    .get(&connection)
                    .map(|player| player.weapon_stack().item().name().to_owned());
                if let Some(item) = used {
                    self.award_stat(
                        connection,
                        plank_game::stat::StatKey::new(plank_game::stat::StatKind::Used, item),
                        1,
                    );
                }
                self.wear_weapon(connection, amount);
            }
            AttackEffect::DamageIndicators { pos, .. } => match hit {
                Hurt::Through(hit) => self.damage_indicators(connection, hit, pos),
                Hurt::ThroughMob(hit) => {
                    let health = self.mob_health(hit.id).unwrap_or(hit.health_before);
                    let dealt = hit.health_before - health;
                    self.damage_dealt_stat(connection, dealt);
                    self.indicators_for(dealt, pos);
                }
                Hurt::Before | Hurt::Refused => {}
            },
            AttackEffect::Exhaustion(amount) => self.attacker_exhaustion(connection, amount),
            AttackEffect::NoDamage => {
                if let Some(sound) = sound_id(sounds::NODAMAGE) {
                    self.attack_sound(connection, sound);
                }
            }
            AttackEffect::Smash(smash) => {
                let smash = self.smash_of_the_parent(smash);
                let on_ground = match smash.target {
                    EntityRef::Player(id) => self
                        .connection_of(id)
                        .and_then(|victim| self.players.get(&victim))
                        .is_some_and(super::super::player::Player::facts_on_ground),
                    // `MaceItem.hurtEnemy`: the sound reads the victim's own `onGround`,
                    // a mob's as a player's.
                    EntityRef::Stored(id) => self
                        .block_changes
                        .context
                        .entities
                        .get(id)
                        .is_some_and(|entity| entity.base.on_ground),
                };
                self.smash(connection, &smash, on_ground, run);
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
                // `Player.stabAttack`: an affected target becomes the attacker's
                // `lastHurtMob` (a non-living target clears it).
                if affected {
                    self.remember_last_hurt(connection, stab.target);
                }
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

    /// `itemAttackInteraction`'s wear of the attack's weapon: the main hand, or a Riptide
    /// spin's trident wherever it is now. The spin keeps the worn trident as its weapon.
    fn wear_weapon(&mut self, connection: ConnectionId, amount: i32) {
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        if !player.is_auto_spin_attack() {
            self.damage_equipment(connection, EquipmentSlot::Mainhand, amount);
            return;
        }
        let weapon = player.weapon_stack();
        let hand = if weapon == player.main_hand_stack() {
            Some(EquipmentSlot::Mainhand)
        } else if weapon == player.off_hand_stack() {
            Some(EquipmentSlot::Offhand)
        } else {
            None
        };
        if let Some(slot) = hand {
            self.damage_equipment(connection, slot, amount);
            if let Some(player) = self.players.get_mut(&connection) {
                let worn = if slot == EquipmentSlot::Offhand {
                    player.off_hand_stack()
                } else {
                    player.main_hand_stack()
                };
                player.living_mut().spin_attack_item = worn;
            }
            return;
        }
        // The trident left both hands during the spin.
        let infinite = player.game_mode() == GameMode::Creative;
        let random = self.interaction.level_random();
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        let items = &mut player.inventory_mut().items;
        let Some(index) = (0..36).find(|&i| items.stack(i).is_some_and(|stack| stack == weapon))
        else {
            return;
        };
        let mut worn = weapon;
        plank_game::inventory::durability::hurt_and_break(&mut worn, amount, infinite, random);
        items.set_stack(index, worn.clone());
        player.living_mut().spin_attack_item = worn;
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
    pub(in crate::game) fn level_event(&mut self, event: i32, pos: BlockPos, data: i32) {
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
            // A stored living entity is pushed by its own knockback resistance: a mob's
            // living attribute, an armor stand's static attribute map (a stand is a
            // LivingEntity). The tracker sends the motion.
            let EntityRef::Stored(id) = target else {
                return;
            };
            let mut world = self.level_blocks();
            let resistance = world
                .context_ref()
                .entities
                .get(id)
                .and_then(|entity| match &entity.kind {
                    EntityKind::Mob(mob) => {
                        Some(mob.living.attributes.value(names::KNOCKBACK_RESISTANCE))
                    }
                    EntityKind::Static(stored)
                        if plank_game::entity::static_entity::armor_stand::is_armor_stand(
                            entity,
                        ) =>
                    {
                        stored
                            .attributes(entity.base.type_id)
                            .map(|map| map.value(names::KNOCKBACK_RESISTANCE))
                    }
                    _ => None,
                });
            let Some(resistance) = resistance else {
                return;
            };
            let Some(push) = mace::area_push(dx, dz, power, resistance) else {
                return;
            };
            if let Some(entity) = world.context().entities.get_mut(id) {
                let motion = entity.base.motion;
                entity.base.motion =
                    Vec3::new(motion.x + push.x, motion.y + push.y, motion.z + push.z);
                entity.base.needs_sync = true;
            }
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

    /// M11a: the main hurt of the mob `id` ([`ServerState::hurt_mob`]), remembering its health.
    fn attack_hurt_mob(&mut self, id: i32, source: &DamageSource, amount: f32) -> Hurt {
        // A part has no health of its own: what it takes is measured on nothing
        // (`damageStatsAndHearts` asks a living entity).
        let health = self.mob_health(id).or_else(|| {
            let parent = self.block_changes.context.entities.part(id)?.parent;
            self.mob_health(parent)
        });
        let Some(health_before) = health else {
            return Hurt::Refused;
        };
        let motion_before = self
            .block_changes
            .context
            .entities
            .get(id)
            .map_or(Vec3::ZERO, |entity| entity.base.motion);
        if self.hurt_or_part(id, source, amount) {
            Hurt::ThroughMob(MobHit {
                id,
                health_before,
                motion_before,
            })
        } else {
            Hurt::Refused
        }
    }

    /// `hurtOrSimulate` of the mob or mob part `id`: whether it returned true. A multipart
    /// mob and its parts answer true for every hit that leaves 0.01 damage after the part's
    /// rule unless the mob is dying, inside its hurt cooldown too (`EnderDragon.hurt`).
    pub(super) fn hurt_or_part(&mut self, id: i32, source: &DamageSource, amount: f32) -> bool {
        let route = self.block_changes.context.entities.part_route(id, amount);
        let hurt = self.hurt_mob(id, source, amount).hurt;
        hurt || route.is_some_and(|(parent, damage)| {
            let world = self.level_blocks();
            damage >= 0.01
                && !plank_game::entity::mob::kinds::ender_dragon::is_dying(&world, parent)
        })
    }

    /// The health of the mob `id`, if it is one.
    pub(super) fn mob_health(&self, id: i32) -> Option<f32> {
        match &self.block_changes.context.entities.get(id)?.kind {
            EntityKind::Mob(mob) => Some(mob.living.health),
            _ => None,
        }
    }

    /// M11a: `hurtServer` of the stored mob `id` (`hurt_stored`), its entity events sent at
    /// once; the outcome.
    pub(in crate::game) fn hurt_mob(
        &mut self,
        id: i32,
        source: &DamageSource,
        amount: f32,
    ) -> HurtOutcome {
        // The causing player's main hand is the killer's weapon of a death in this hurt,
        // whatever the direct entity: vanilla's loot reads the attacking entity's
        // equipment (a melee hit, the player's projectile and a thorns kill alike).
        let weapon = match source.causing {
            Some(EntityRef::Player(causing)) => self
                .players
                .values()
                .find(|player| player.entity_id() == causing)
                .map(|player| (causing, player.main_hand_stack())),
            _ => None,
        };
        self.block_changes.context.mob_tick.killer_weapon = weapon;
        let outcome = hurt_stored(&mut self.level_blocks(), id, source, amount);
        self.block_changes.context.mob_tick.killer_weapon = None;
        self.drain_entity_events();
        outcome
    }

    /// [`damage::hurt`] on the player behind `victim` with its packets, returning the outcome.
    pub(in crate::game) fn hurt_with_outcome(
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
        let Some(holder) = SoundEventRef::registry(sound) else {
            return;
        };
        self.send_sound_near(Some(connection), sound, pos, 1.0, 1.0);
        let packet = Sound {
            sound: holder,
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
        let id = match target {
            EntityRef::Player(id) => id,
            // M11a: a mob's knockback (its resistance, the entity random); its motion reaches
            // its trackers with the next update.
            EntityRef::Stored(id) => {
                let _ = with_living(&mut self.level_blocks(), id, |state, ctx| {
                    apply_knockback(state, ctx, strength, x, z);
                });
                self.drain_entity_events();
                return;
            }
        };
        let Some(victim) = self.connection_of(id) else {
            return;
        };
        let facts = self.player_facts();
        if let Some(((), events)) = self.with_player_living(victim, &facts, |state, _, ctx| {
            apply_knockback(state, ctx, strength, x, z);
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

    /// `setLastHurtMob(target)` on the attacker: a living target is remembered, anything
    /// else clears the memory.
    pub(super) fn remember_last_hurt(&mut self, connection: ConnectionId, target: EntityRef) {
        let living = match target {
            EntityRef::Player(id) => self.connection_of(id).is_some(),
            EntityRef::Stored(id) => self.mob_health(id).is_some(),
        };
        let stamp = self.game_time();
        if let Some(player) = self.players.get_mut(&connection) {
            player
                .living_mut()
                .set_last_hurt_mob(living.then_some(target), stamp);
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

    /// 26.4 `Player.causeExtraKnockback`'s tail for a stored victim: when the victim's
    /// controlling passenger is a player and the victim is marked hurt, that player gets
    /// the victim's (the mount's) current motion at once, the mark clears and the motion
    /// from before the attack is restored on the mount. Does nothing on 26.3 (only a
    /// player victim syncs there) or without a controlling rider.
    pub(super) fn sync_ridden_mount_motion(&mut self, horse: i32, motion_before: Vec3) {
        if plank_data::game_data::current() != plank_data::GameVersion::V26_4 {
            return;
        }
        let facts = self.player_facts();
        let (rider, motion) = {
            let world = self.level_blocks().with_players(facts);
            let rider =
                plank_game::entity::riding::controlling_player_of_level(world.as_dyn(), horse);
            let motion = world
                .context_ref()
                .entities
                .get(horse)
                .filter(|entity| entity.base.sync_velocity)
                .map(|entity| entity.base.motion);
            (rider, motion)
        };
        let (Some(rider), Some(motion)) = (rider, motion) else {
            return;
        };
        if let Some(entity) = self.block_changes.context.entities.get_mut(horse) {
            entity.base.sync_velocity = false;
            entity.base.motion = motion_before;
        }
        if let Some(connection) = self.connection_of(rider)
            && let Some(player) = self.players.get_mut(&connection)
        {
            player.send(&SetEntityMotion {
                entity_id: VarInt(horse),
                velocity: LpVec3(motion),
            });
        }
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
        let weapon = attacker.weapon_stack();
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
            let id = match victim {
                IndexEntry::Player(id) => id,
                // M11a: a mob in the sweep.
                IndexEntry::Entity(id) => {
                    let Some((facts, _)) = self.mob_facts(id) else {
                        // A normal armor stand: a static record, hurt through the stored
                        // hurt path, then pushed like the source's living victim.
                        self.sweep_static(
                            connection,
                            id,
                            &weapon,
                            source,
                            damage,
                            strength,
                            (x, z),
                        );
                        continue;
                    };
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
                    let victim_ref = EntityRef::Stored(id);
                    if self.hurt_mob(id, source, enchanted * strength).hurt {
                        self.knock_back(victim_ref, SWEEP_KNOCKBACK, x, z);
                        self.post_attack(connection, victim_ref, source, &weapon);
                    }
                    continue;
                }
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
                self.post_attack(connection, victim_ref, source, &weapon);
            }
        }
    }

    /// A static sweep victim (a normal armor stand): `getEnchantedDamage` with its facts,
    /// then its `hurtServer` through the stored hurt path, its entity events sent at once.
    #[allow(clippy::too_many_arguments, reason = "one sweep's shared values")]
    fn sweep_static(
        &mut self,
        connection: ConnectionId,
        id: i32,
        weapon: &plank_items::ItemStack,
        source: &DamageSource,
        damage: f32,
        strength: f32,
        (x, z): (f64, f64),
    ) {
        let Some(pos) = self
            .block_changes
            .context
            .entities
            .get(id)
            .map(|entity| entity.base.pos)
        else {
            return;
        };
        let facts = EntityFacts::at(EntityRef::Stored(id), pos);
        let enchanted = {
            let mut random = SourceRandom(self.interaction.level_random());
            plank_game::enchant::modify_damage_filtered(
                "damage",
                weapon,
                Some(&facts),
                source,
                damage,
                &mut random,
            )
        };
        let facts = self.player_facts();
        let mut world = self.level_blocks().with_players(facts);
        let hurt = plank_game::entity::physics::inside::hurt_stored(
            &mut world,
            id,
            source,
            enchanted * strength,
        );
        if !hurt {
            drop(world);
            self.drain_entity_events();
            return;
        }
        drop(world);
        // `nearby.knockback(0.4F, sin(yaw), -cos(yaw), ...)` after the hurt, then the
        // post-attack effects.
        self.push_record(id, true, SWEEP_KNOCKBACK, x, z);
        self.drain_entity_events();
        if let Some(victim) = self.record_victim(id) {
            self.post_attack_record(connection, id, &victim, source, weapon);
        }
    }

    /// `change_item_damage` on a stored mob's equipment: `ItemStack.hurtAndBreak` with the
    /// level random (a mob has no infinite materials; Unbreaking applies), the changed stack
    /// written back to its slot (the equipment update follows in the entity phase). A stack
    /// that breaks runs `onEquippedItemBroken` (`LivingEntity` 3898-3911): the slot's break
    /// entity event goes out and the item's effects leave (its attribute modifiers and its
    /// active location-based effects at once).
    fn damage_mob_equipment(&mut self, id: i32, slot: EquipmentSlot, amount: i32) {
        if amount == 0 {
            return;
        }
        let Some(entity) = self.block_changes.context.entities.get(id) else {
            return;
        };
        let EntityKind::Mob(mob) = &entity.kind else {
            return;
        };
        let mut stack = mob.mob.equipment.get(slot).clone();
        let random = self.interaction.level_random();
        let result =
            plank_game::inventory::durability::hurt_and_break(&mut stack, amount, false, random);
        if result == plank_game::inventory::durability::Durability::Unchanged {
            return;
        }
        let broke = result == plank_game::inventory::durability::Durability::Broke;
        let Some(entity) = self.block_changes.context.entities.get_mut(id) else {
            return;
        };
        let EntityKind::Mob(mob) = &mut entity.kind else {
            return;
        };
        mob.mob.equipment.set(slot, stack);
        if !broke {
            return;
        }
        // The item's attribute modifiers leave now instead of at the next tick's equipment
        // check (`stopLocationBasedEffects`' attribute part); a scale change refreshes the
        // box at once (`LivingEntity.onAttributeUpdated`).
        let refreshed = plank_game::entity::mob::equipment::apply_attribute_changes(entity);
        if refreshed {
            self.block_changes.context.entities.moved(id);
        }
        // `onEquippedItemBroken`: the slot's break entity event, sent at once.
        self.block_changes
            .context
            .events
            .entities
            .push(EntityEvent::EntityEvent {
                id,
                event: break_event(slot),
            });
        self.drain_entity_events();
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
    /// equipment first (Thorns: damage to the attacker, the armor's durability), then
    /// `weapon`'s (Fire Aspect: the victim burns): `getWeaponItem` for an attack, the
    /// stabbing hand's stack for a stab.
    #[allow(
        clippy::too_many_lines,
        reason = "one arm per post-attack effect, players and mobs"
    )]
    pub(super) fn post_attack(
        &mut self,
        connection: ConnectionId,
        target: EntityRef,
        source: &DamageSource,
        weapon: &plank_items::ItemStack,
    ) {
        let victim = match target {
            EntityRef::Player(id) => {
                let Some(victim_player) = self
                    .connection_of(id)
                    .and_then(|victim| self.players.get(&victim))
                else {
                    return;
                };
                (
                    EntityFacts::at(target, victim_player.pos()),
                    crate::game::inventory::equipment::current_equipment(victim_player).to_vec(),
                )
            }
            // M11a: a mob victim's facts and equipment.
            EntityRef::Stored(id) => {
                let Some(victim) = self.mob_facts(id).or_else(|| self.part_facts(id)) else {
                    return;
                };
                victim
            }
        };
        self.post_attack_on(connection, target, victim, source, weapon);
    }

    /// [`ServerState::post_attack`] on a stored entity that is no mob, with the facts read
    /// before its hurt. A stand that the hit broke has dropped its equipment.
    pub(super) fn post_attack_record(
        &mut self,
        connection: ConnectionId,
        id: i32,
        victim: &RecordVictim,
        source: &DamageSource,
        weapon: &plank_items::ItemStack,
    ) {
        let equipment = match self.block_changes.context.entities.get(id).map(|e| &e.kind) {
            Some(EntityKind::Static(stored)) if victim.living => EQUIPMENT_SLOTS
                .map(|slot| armor_stand::item_in(stored, slot))
                .to_vec(),
            _ => Vec::new(),
        };
        let target = EntityRef::Stored(id);
        let victim = (victim.facts.clone(), equipment);
        self.post_attack_on(connection, target, victim, source, weapon);
    }

    /// The effects of [`ServerState::post_attack`] for a victim's facts and equipment.
    #[allow(
        clippy::too_many_lines,
        reason = "one arm per post-attack effect, players, mobs and records"
    )]
    fn post_attack_on(
        &mut self,
        connection: ConnectionId,
        target: EntityRef,
        (facts, equipment): (EntityFacts, Vec<plank_items::ItemStack>),
        source: &DamageSource,
        weapon: &plank_items::ItemStack,
    ) {
        let Some(attacker) = self.players.get(&connection) else {
            return;
        };
        let attacker_id = attacker.entity_id();
        let victim_pos = facts.pos;
        // M10b B44: Wind Burst reads the attacker's fall distance and flight.
        let mut attacker_facts = EntityFacts::at(EntityRef::Player(attacker_id), attacker.pos());
        attacker_facts.fall_distance = attacker.living().fall_distance;
        attacker_facts.on_ground = attacker.facts_on_ground();
        attacker_facts.abilities_flying = attacker.is_flying();
        attacker_facts.player = Some(plank_game::enchant::condition::PlayerFactsPart {
            game_mode: attacker.game_mode(),
            food_level: attacker.living().food.food_level,
            saturation: attacker.living().food.saturation,
            experience_level: 0,
            input: plank_game::entity::riding::RideInput::default(),
        });
        attacker_facts.fall_flying = self.is_fall_flying(connection);
        attacker_facts.silent = attacker.flags().silent;
        let attacker_pos = attacker_facts.pos;
        // The requirements draw from the level random, the effects (Bane's roll included)
        // from the entity random, applied as they are drawn: the stream goes back
        // into the world around each application, so a hurt's own draws land
        // between this effect's draws and the next one's.
        let mut entity_random = std::mem::replace(
            &mut self.block_changes.context.entity_random,
            plank_game::util::java_random::JavaRandom::new(0),
        );
        // One level random for the requirements and for what the effects draw from it.
        let level_random = RefCell::new(self.interaction.level_random().clone());
        let mut apply_effect =
            |effect: PostAttackEffect,
             random: &mut plank_game::util::java_random::JavaRandom,
             _world: &mut Option<&mut dyn plank_game::world::BlockWorld>| {
                self.block_changes.context.entity_random =
                    std::mem::replace(random, plank_game::util::java_random::JavaRandom::new(0));
                *self.interaction.level_random() = level_random.borrow().clone();
                let entity_of = |who: PostAttackTarget| match who {
                    PostAttackTarget::Attacker | PostAttackTarget::DamagingEntity => {
                        EntityRef::Player(attacker_id)
                    }
                    PostAttackTarget::Victim => target,
                };
                match effect {
                    PostAttackEffect::Ignite { target, seconds } => {
                        // `igniteForSeconds`: `Mth.floor(seconds × 20)` ticks.
                        #[allow(clippy::cast_possible_truncation, reason = "vanilla's floor")]
                        let ticks = (seconds * 20.0).floor() as i32;
                        match entity_of(target) {
                            EntityRef::Player(id) => self.ignite_player(id, ticks),
                            EntityRef::Stored(id) => self.ignite_stored(id, ticks),
                        }
                    }
                    PostAttackEffect::DamageEntity {
                        target,
                        kind,
                        amount,
                        owner,
                    } => {
                        let owner = entity_of(owner);
                        let source = DamageSource {
                            kind,
                            direct: Some(owner),
                            causing: Some(owner),
                            position: None,
                        };
                        match entity_of(target) {
                            EntityRef::Player(id) => self.hurt_player(id, &source, amount),
                            EntityRef::Stored(id) => {
                                self.hurt_mob(id, &source, amount);
                            }
                        }
                    }
                    PostAttackEffect::ChangeItemDamage {
                        amount,
                        owner,
                        slot,
                    } => match entity_of(owner) {
                        EntityRef::Player(id) => {
                            if let Some(owner) = self.connection_of(id) {
                                self.damage_equipment(owner, slot, amount);
                            }
                        }
                        // A mob's own armour wears too (M11a: the victim's Thorns).
                        EntityRef::Stored(id) => self.damage_mob_equipment(id, slot, amount),
                    },
                    PostAttackEffect::MobEffect {
                        target,
                        effect,
                        duration,
                        amplifier,
                    } => {
                        let instance = plank_game::living::effects::MobEffectInstance::new(
                            effect, duration, amplifier,
                        );
                        match entity_of(target) {
                            EntityRef::Player(id) => {
                                if let Some(victim) = self.connection_of(id) {
                                    let _ = self.with_living(victim, |state, ctx| {
                                        plank_game::living::effects::add_effect(
                                            state, ctx, instance,
                                        );
                                    });
                                }
                            }
                            EntityRef::Stored(id) => {
                                plank_game::entity::mob::living::give_effect(
                                    &mut self.level_blocks(),
                                    id,
                                    instance,
                                );
                                self.drain_entity_events();
                            }
                        }
                    }
                    // Wind Burst's burst runs here, inside the attack, as `ExplodeEffect`
                    // does: after the smash, before the weapon's wear and the fall reset.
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
                        plank_game::world::explosion::explode(&mut self.level_blocks(), params);
                        // The sounds of the blocks it triggered, then the pushes and the
                        // `explode` packets.
                        self.flush_world_events();
                    }
                }
                *random = std::mem::replace(
                    &mut self.block_changes.context.entity_random,
                    plank_game::util::java_random::JavaRandom::new(0),
                );
                level_random.replace(self.interaction.level_random().clone());
            };
        plank_game::enchant::post_attack_streaming(
            weapon,
            &equipment,
            Some(&facts),
            Some(&attacker_facts),
            source,
            &mut SharedRandom(&level_random),
            None,
            &mut entity_random,
            &mut apply_effect,
        );
        *self.interaction.level_random() = level_random.into_inner();
        self.block_changes.context.entity_random = entity_random;
    }

    /// The enchantment facts of the child hitbox `id` as a victim: its parent's type, its own
    /// place and no equipment (`EnderDragonPart` is no living entity), so what the weapon
    /// does to the victim stays on the part and what it does to the attacker runs.
    fn part_facts(&self, id: i32) -> Option<(EntityFacts, Vec<plank_items::ItemStack>)> {
        let store = &self.block_changes.context.entities;
        let part = store.part(id)?;
        let mut facts = EntityFacts::at(EntityRef::Stored(id), part.pos);
        facts.type_id = u32::try_from(store.get(part.parent)?.base.type_id).ok();
        Some((facts, Vec::new()))
    }

    /// M11a: the enchantment facts of the mob `id` (its type, position, flags, non-empty
    /// equipment) and its eight equipment slots in `EquipmentSlot` order, `None` when it is
    /// not a mob.
    pub(super) fn mob_facts(&self, id: i32) -> Option<(EntityFacts, Vec<plank_items::ItemStack>)> {
        let entity = self.block_changes.context.entities.get(id)?;
        let EntityKind::Mob(mob) = &entity.kind else {
            return None;
        };
        let base = &entity.base;
        let mut facts = EntityFacts::at(EntityRef::Stored(id), base.pos);
        facts.type_id = u32::try_from(base.type_id).ok();
        facts.on_ground = base.on_ground;
        facts.on_fire = base.remaining_fire_ticks > 0;
        facts.in_water = base.physics.in_water;
        facts.baby = mob.is_baby();
        facts.silent = base.silent;
        facts.fall_distance = base.fall_distance;
        facts.tick_count = base.tick_count;
        let equipment: Vec<(EquipmentSlot, plank_items::ItemStack)> = EQUIPMENT_SLOTS
            .into_iter()
            .map(|slot| (slot, mob.mob.equipment.get(slot).clone()))
            .filter(|(_, stack)| !stack.is_empty())
            .collect();
        facts.equipment = equipment;
        Some((facts, mob.mob.equipment.0.to_vec()))
    }

    /// M11a: `igniteForTicks` of the mob `id`: its fire ticks rise to `ticks` times its
    /// `burning_time`, never fall.
    fn ignite_stored(&mut self, id: i32, ticks: i32) {
        let Some(entity) = self.block_changes.context.entities.get_mut(id) else {
            return;
        };
        // `igniteForSeconds` of any entity; only a living one scales it by `burning_time`.
        let burning = match &entity.kind {
            EntityKind::Mob(mob) => mob.living.attributes.value("minecraft:burning_time"),
            _ => 1.0,
        };
        #[allow(clippy::cast_possible_truncation, reason = "Java's (int) floor")]
        let ticks = (f64::from(ticks) * burning).floor() as i32;
        if entity.base.remaining_fire_ticks < ticks {
            entity.base.remaining_fire_ticks = ticks;
        }
    }

    /// `Player.damageStatsAndHearts`: the attacker's `damage_dealt` statistic for the
    /// health the victim lost, in tenths of a heart.
    pub(super) fn damage_dealt_stat(&mut self, connection: ConnectionId, dealt: f32) {
        if dealt == 0.0 {
            return;
        }
        #[allow(
            clippy::cast_possible_truncation,
            reason = "vanilla narrows the rounded damage to int"
        )]
        let amount = (dealt * 10.0).round() as i32;
        self.award_stat(
            connection,
            plank_game::stat::StatKey::custom(plank_game::stat::custom::DAMAGE_DEALT),
            amount,
        );
    }

    /// `damage_indicator` particles for the health the victim lost: `⌊dealt × 0.5⌋` above 2.
    pub(super) fn damage_indicators(&mut self, connection: ConnectionId, hit: Hit, pos: Vec3) {
        let Some(victim) = self.players.get(&hit.victim) else {
            return;
        };
        let dealt = hit.health_before - victim.living().health;
        self.damage_dealt_stat(connection, dealt);
        self.indicators_for(dealt, pos);
    }

    /// The `damage_indicator` particles for `dealt` health: `⌊dealt × 0.5⌋` above 2.
    pub(super) fn indicators_for(&mut self, dealt: f32, pos: Vec3) {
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
