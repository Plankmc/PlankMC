//! The spear's jab and kinetic charge and the attack on a redirectable projectile in the game
//! loop (M10b design B45–B48; X2 S12, S13).
//!
//! * [`ServerState::perform_stab`] (`player_action` STAB): a dead player (Paper's immobile
//!   check) and a spectator are ignored; the main hand's item must pass
//!   `minimum_attack_charge` five ticks ahead (a punch or a previous jab resets the charge, so
//!   a jab after a punch or a second jab in the window does nothing, X2 S12) and be a
//!   `piercing_weapon`; then the domain jab (`plank_game::combat::spear::stab`) with the
//!   strength read before `onAttack` resets the attack ticker, and its effects.
//! * [`ServerState::kinetic_charge`] (after the living tick that marked the charge due): the
//!   charge's stabs (`plank_game::combat::spear::kinetic_hits`) with the players' known
//!   movements and the records' motions as their speeds, and entity event 2.
//! * [`ServerState::apply_stab_hit`] (`Player.stabAttack` on one target): the hurt, the 0.4
//!   and extra knockbacks (each with the attacker's slowdown; the victim gets its motion
//!   directly only when the hurt marked it, else its trackers see it at the next pass: a
//!   blocked jab, X2 S12), `animate` 2, the post-attack effects, durability, indicators and
//!   exhaustion (a mob is a victim like a player); a redirectable projectile is deflected
//!   instead, primed TNT pushed.
//! * [`ServerState::redirect_projectile`] (`attack` on a large fireball or wind charge, B48):
//!   `AIM_DEFLECT` along the attacker's look with the attacker as the new owner, then
//!   `attack.nodamage` to the others (Paper's `makeSound`); a refused deflection (a wind
//!   charge in its first 5 ticks) plays the attack's own `nodamage`.

use plank_game::attribute::definitions::names;
use plank_game::combat::attack::{COMBAT_EXHAUSTION, StabHit, mid_height, sound_id, sounds};
use plank_game::combat::spear::{self, KineticAttacker, STAB_KNOCKBACK, StabAttacker, Wielder};
use plank_game::combat::strength::{self, ATTACK_TICKS_AHEAD, StrengthEvent};
use plank_game::entity::projectile::deflect::{Deflector, deflect_by_attack};
use plank_game::entity::{EntityKind, EntityRef, mount};
use plank_game::interaction::clip::view_vector;
use plank_items::ItemStack;
use plank_items::components::equippable::EquipmentSlot;
use plank_ports::ConnectionId;
use plank_protocol::packets::play::EntityEvent;
use plank_protocol::{Encode, Packet, encode_packet};
use plank_types::{GameMode, Vec3};

use super::super::ServerState;
use super::apply::Hit;

impl ServerState {
    /// `player_action` STAB (status 8) by `connection` (B45; see the module documentation).
    pub(in crate::game) fn perform_stab(&mut self, connection: ConnectionId) {
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        if player.is_dead() || player.is_spectator() {
            return;
        }
        let weapon = player.main_hand_stack();
        let attack_speed = player.living().attributes.value(names::ATTACK_SPEED);
        let ticker = self.tracking.attack_strength(connection);
        let minimum = strength::minimum_attack_charge(&weapon);
        if ticker.cannot_attack_with(attack_speed, minimum, ATTACK_TICKS_AHEAD)
            || !strength::is_piercing_weapon(&weapon)
        {
            return;
        }
        let strength = ticker.scale(attack_speed, 0.5);
        let Some(attacker) = self.stab_attacker(connection, strength, weapon) else {
            return;
        };
        let facts = self.player_facts();
        let effects = {
            let world = self.level_blocks().with_players(facts);
            spear::stab(&world, &attacker)
        };
        // `onAttack` resets the attack ticker (the jab read the strength above).
        self.tracking
            .strength_event(connection, StrengthEvent::Attack);
        self.apply_attack(connection, effects);
    }

    /// What a stab with `stack` reads about `connection`'s player with attack strength
    /// `strength`.
    fn stab_attacker(
        &mut self,
        connection: ConnectionId,
        strength: f32,
        stack: ItemStack,
    ) -> Option<StabAttacker> {
        let mut attacker = self.attacker_snapshot(connection, strength)?;
        let known_movement = self.known_movement_of(connection);
        let known_speed = self.known_speed_of(connection);
        let player = self.players.get(&connection)?;
        let eyes = self.eye_position(connection, player);
        let living = player.living();
        let using = &living.use_state;
        // `stabAttack` deals the attribute during a Riptide spin too: only `Player.attack`
        // takes the spin's damage.
        attacker.attack_damage = living.attributes.value(names::ATTACK_DAMAGE);
        Some(StabAttacker {
            attacker,
            stack,
            eyes,
            look: view_vector(player.pitch(), player.yaw()),
            known_movement,
            known_speed,
            creative: player.game_mode() == GameMode::Creative,
            pitch: player.pitch(),
            interaction_range: living.attributes.value(names::ENTITY_INTERACTION_RANGE),
            using_main_hand: using.is_using() && using.slot() == EquipmentSlot::Mainhand,
            food_level: living.food.food_level,
            wielder: Wielder::Player,
        })
    }

    /// The kinetic charge of `connection`'s spear when its use tick marked it due (B46; run
    /// after the player's living tick).
    pub(in crate::game) fn kinetic_charge(&mut self, connection: ConnectionId) {
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        let living = player.living_mut();
        let Some(ticks_used) = living.weapons.kinetic_due.take() else {
            return;
        };
        if !living.use_state.is_using() {
            return;
        }
        let (stack, slot) = (living.use_state.item.clone(), living.use_state.slot());
        let base_attack_damage = living.attributes.base(names::ATTACK_DAMAGE);
        let mut memory = std::mem::take(&mut living.weapons.kinetic);
        let Some(mut stab) = self.stab_attacker(connection, 1.0, stack) else {
            return;
        };
        stab.using_main_hand = slot == EquipmentSlot::Mainhand;
        let now = self.game_time();
        let attacker = KineticAttacker {
            heading: stab.look,
            use_key: now - i64::from(ticks_used),
            stab,
            slot,
            base_attack_damage,
        };
        let facts = self.player_facts();
        let effects = {
            let world = self.level_blocks().with_players(facts);
            let speed = |target: EntityRef| spear::target_speed(&world, target);
            spear::kinetic_hits(&world, &attacker, &mut memory, ticks_used, now, &speed)
        };
        let living_count = i32::try_from(
            memory
                .contacts()
                .iter()
                .filter(|(target, _)| match target {
                    EntityRef::Player(_) => true,
                    EntityRef::Stored(id) => self
                        .block_changes
                        .context
                        .entities
                        .get(*id)
                        .is_some_and(|entity| matches!(entity.kind, EntityKind::Mob(_))),
                })
                .count(),
        )
        .unwrap_or(i32::MAX);
        if let Some(player) = self.players.get_mut(&connection) {
            player.living_mut().weapons.kinetic = memory;
        }
        let affected = !effects.is_empty();
        self.apply_attack(connection, effects);
        // `CriteriaTriggers.SPEAR_MOBS_TRIGGER`: the living entities this charge stabbed.
        if affected && living_count > 0 {
            self.trigger_now(
                connection,
                super::super::advancements::TriggerEvent::Facts {
                    trigger: plank_game::award::trigger::SPEAR_MOBS,
                    facts: Box::new(plank_game::award::TriggerFacts {
                        count: Some(living_count),
                        ..plank_game::award::TriggerFacts::default()
                    }),
                },
            );
        }
    }

    /// The kinetic charge's entity event 2 on the attacker, to its viewers and itself (B46).
    pub(super) fn kinetic_hit_event(&mut self, connection: ConnectionId) {
        let Some(entity_id) = self
            .players
            .get(&connection)
            .map(super::super::player::Player::entity_id)
        else {
            return;
        };
        if let Some(bytes) = encode(&EntityEvent::new(entity_id, spear::KINETIC_HIT_EVENT)) {
            self.tracking
                .send_to_player_viewers_and_self(connection, &bytes, &mut self.players);
        }
    }

    /// `Player.stabAttack` of `connection` on one target (see the module documentation);
    /// whether the target was affected.
    pub(super) fn apply_stab_hit(&mut self, connection: ConnectionId, hit: &StabHit) -> bool {
        match hit.target {
            EntityRef::Player(id) => self.stab_player(connection, id, hit),
            EntityRef::Stored(id) => self.stab_record(connection, id, hit),
        }
    }

    fn stab_player(&mut self, connection: ConnectionId, id: i32, hit: &StabHit) -> bool {
        let Some(victim) = self.connection_of(id) else {
            return false;
        };
        let Some(player) = self.players.get(&victim) else {
            return false;
        };
        let stack = self.stabbing_stack(connection, hit.slot);
        let remembered = Hit {
            victim,
            health_before: player.living().health,
            motion_before: player.vitals().body.motion,
        };
        let hurt = hit
            .damage
            .is_some_and(|amount| self.hurt_with_outcome(victim, &hit.source, amount).hurt);
        let knocked = hit.knockback.is_some();
        if let Some(extra) = hit.knockback {
            let (x, z) = hit.direction;
            for strength in [f64::from(STAB_KNOCKBACK), extra] {
                if strength > 0.0 {
                    self.stab_knock_back(victim, strength, x, z);
                    self.slow_attacker(connection);
                }
                self.sync_victim_motion(remembered);
            }
        }
        let dismounted = hit.dismount && self.stab_dismount(hit.target);
        if !hurt && !knocked && !dismounted {
            return false;
        }
        if hit.magic {
            self.animate(connection, hit.target, 2);
        }
        if hurt {
            self.post_attack(connection, hit.target, &hit.source, &stack);
        }
        if let Some(amount) = hit.weapon_damage {
            self.damage_equipment(connection, hit.slot, amount);
        }
        self.damage_indicators(connection, remembered, mid_height(&hit.target_box));
        self.attacker_exhaustion(connection, COMBAT_EXHAUSTION);
        true
    }

    /// `getItemBySlot` of a stab's hand, read before the hit's hurt.
    fn stabbing_stack(&self, connection: ConnectionId, slot: EquipmentSlot) -> ItemStack {
        self.players
            .get(&connection)
            .map_or(ItemStack::EMPTY, |player| match slot {
                EquipmentSlot::Offhand => player.off_hand_stack(),
                _ => player.main_hand_stack(),
            })
    }

    /// `stopRiding` of a stabbed passenger ([`spear::can_be_dismounted`]); whether it was
    /// one.
    fn stab_dismount(&mut self, target: EntityRef) -> bool {
        let facts = self.player_facts();
        let rides = {
            let world = self.level_blocks().with_players(facts);
            spear::can_be_dismounted(&world, target)
        };
        if !rides {
            return false;
        }
        match target {
            EntityRef::Player(id) => {
                let (mut world, mut players) = self.entity_phase_parts();
                mount::dismount_player(&mut world, &mut players, id);
            }
            EntityRef::Stored(id) => {
                mount::dismount(&mut self.level_blocks(), id);
                self.drain_entity_events();
            }
        }
        self.refresh_store_records();
        true
    }

    /// A stab's knockback on the player behind `victim`: the hurt mark stays as the hurt left
    /// it (a knockback alone syncs only to the trackers, at the next pass).
    fn stab_knock_back(&mut self, victim: ConnectionId, strength: f64, x: f64, z: f64) {
        let Some(player) = self.players.get(&victim) else {
            return;
        };
        let marked = player.vitals().body.hurt_marked;
        let id = player.entity_id();
        self.knock_back(EntityRef::Player(id), strength, x, z);
        if let Some(player) = self.players.get_mut(&victim) {
            player.vitals_mut().body.hurt_marked = marked;
        }
    }

    /// `stabAttack` on a record: a redirectable projectile is deflected by a knocking stab;
    /// what takes a hurt is hurt, and everything else is pushed (`push(−sin × k, 0.1,
    /// cos × k)` per knockback).
    fn stab_record(&mut self, connection: ConnectionId, id: i32, hit: &StabHit) -> bool {
        if self.mob_health(id).is_some() {
            return self.stab_mob(connection, id, hit);
        }
        if self.block_changes.context.entities.is_part(id) {
            return self.stab_part(connection, id, hit);
        }
        // `skipAttackInteraction`: an interaction records the stab, and only one with a
        // response takes the rest of it.
        let interaction = self
            .block_changes
            .context
            .entities
            .get(id)
            .is_some_and(|e| matches!(e.kind, EntityKind::Interaction(_)));
        if interaction && !self.record_interaction_attack(connection, id) {
            return false;
        }
        // `ArmorStand.skipAttackInteraction`.
        let stand = self
            .block_changes
            .context
            .entities
            .get(id)
            .is_some_and(plank_game::entity::static_entity::armor_stand::is_armor_stand);
        if stand && !self.may_interact_with_stand(connection, id) {
            return false;
        }
        // `BlockAttachedEntity.skipAttackInteraction`: where the player may interact the
        // stab hurts the frame, painting, knot or cushion and ends there (no push, no
        // exhaustion); one that refuses the hurt is stabbed like anything else, but a
        // block-attached entity is never pushed (Paper).
        let attached = self.is_block_attached(id);
        if attached
            && (!self.may_interact_with_static(connection, id) || self.hurt_static(connection, id))
        {
            return false;
        }
        let redirectable = self.block_changes.context.entities.get(id).is_some_and(
            |e| matches!(&e.kind, EntityKind::Projectile(p) if p.kind.is_redirectable()),
        );
        if hit.knockback.is_some() && redirectable && self.deflect_projectile(connection, id) {
            self.nodamage_to_others(connection);
            return true;
        }
        let victim = self.record_victim(id);
        let hurt = hit
            .damage
            .is_some_and(|amount| self.hurt_record(connection, id, &hit.source, amount));
        let living = victim.as_ref().is_some_and(|victim| victim.living);
        if let Some(extra) = hit.knockback {
            let (x, z) = hit.direction;
            for strength in [f64::from(STAB_KNOCKBACK), extra] {
                if strength > 0.0 {
                    if !attached {
                        self.push_record(id, living, strength, x, z);
                    }
                    self.slow_attacker(connection);
                }
            }
        }
        let dismounted = hit.dismount && self.stab_dismount(hit.target);
        if !hurt && hit.knockback.is_none() && !dismounted {
            return false;
        }
        if hit.magic {
            self.animate(connection, hit.target, 2);
        }
        // `itemAttackInteraction`: the post-attack effects when hurt, the wear for a living
        // target.
        if hurt && let Some(victim) = &victim {
            let stack = self.stabbing_stack(connection, hit.slot);
            self.post_attack_record(connection, id, victim, &hit.source, &stack);
        }
        if living && let Some(amount) = hit.weapon_damage {
            self.damage_equipment(connection, hit.slot, amount);
        }
        self.attacker_exhaustion(connection, COMBAT_EXHAUSTION);
        true
    }

    /// `stabAttack` on the mob `id`: the hurt, the 0.4 and extra knockbacks (each with the
    /// attacker's slowdown), `animate` 2, the post-attack effects, durability, indicators and
    /// exhaustion, as on a player.
    fn stab_mob(&mut self, connection: ConnectionId, id: i32, hit: &StabHit) -> bool {
        let Some(health_before) = self.mob_health(id) else {
            return false;
        };
        let stack = self.stabbing_stack(connection, hit.slot);
        let motion_before = self
            .block_changes
            .context
            .entities
            .get(id)
            .map_or(Vec3::ZERO, |entity| entity.base.motion);
        let hurt = hit
            .damage
            .is_some_and(|amount| self.hurt_or_part(id, &hit.source, amount));
        let knocked = hit.knockback.is_some();
        if let Some(extra) = hit.knockback {
            let (x, z) = hit.direction;
            for strength in [f64::from(STAB_KNOCKBACK), extra] {
                if strength > 0.0 {
                    self.knock_back(hit.target, strength, x, z);
                    self.slow_attacker(connection);
                }
                // Each `causeExtraKnockback` tail (26.4: sync to a controlling rider).
                self.sync_ridden_mount_motion(id, motion_before);
            }
        }
        let dismounted = hit.dismount && self.stab_dismount(hit.target);
        if !hurt && !knocked && !dismounted {
            return false;
        }
        if hit.magic {
            self.animate(connection, hit.target, 2);
        }
        if hurt {
            self.post_attack(connection, hit.target, &hit.source, &stack);
        }
        if let Some(amount) = hit.weapon_damage {
            self.damage_equipment(connection, hit.slot, amount);
        }
        let health = self.mob_health(id).unwrap_or(0.0);
        self.damage_dealt_stat(connection, health_before - health);
        self.indicators_for(health_before - health, mid_height(&hit.target_box));
        self.attacker_exhaustion(connection, COMBAT_EXHAUSTION);
        true
    }

    /// `stabAttack` on a child hitbox of a multipart mob: the parent takes the part's damage
    /// and the weapon's use; the box is no living entity, so a knockback only slows the
    /// attacker and nothing is dismounted or counted as damage dealt.
    fn stab_part(&mut self, connection: ConnectionId, id: i32, hit: &StabHit) -> bool {
        let stack = self.stabbing_stack(connection, hit.slot);
        let hurt = hit
            .damage
            .is_some_and(|amount| self.hurt_or_part(id, &hit.source, amount));
        if let Some(extra) = hit.knockback {
            for strength in [f64::from(STAB_KNOCKBACK), extra] {
                if strength > 0.0 {
                    self.slow_attacker(connection);
                }
            }
        }
        if !hurt && hit.knockback.is_none() {
            return false;
        }
        if hit.magic {
            self.animate(connection, hit.target, 2);
        }
        if hurt {
            self.post_attack(connection, hit.target, &hit.source, &stack);
        }
        if let Some(amount) = hit.weapon_damage {
            self.damage_equipment(connection, hit.slot, amount);
        }
        self.attacker_exhaustion(connection, COMBAT_EXHAUSTION);
        true
    }

    /// `projectile.deflect(AIM_DEFLECT, attacker, attacker, true, 1.0)` of record `id` by
    /// `connection`'s player (its look, its known movement, its UUID as the new owner).
    fn deflect_projectile(&mut self, connection: ConnectionId, id: i32) -> bool {
        let motion = self.known_movement_of(connection);
        let Some(player) = self.players.get(&connection) else {
            return false;
        };
        let deflector = Deflector {
            entity: EntityRef::Player(player.entity_id()),
            uuid: player.uuid().as_u128(),
            look: view_vector(player.pitch(), player.yaw()),
            motion,
        };
        let facts = self.player_facts();
        let deflected = {
            let mut world = self.level_blocks().with_players(facts);
            deflect_by_attack(&mut world, id, &deflector)
        };
        self.drain_entity_events();
        deflected
    }

    /// `makeSound(attack.nodamage)` of the attacker: to everyone in range but itself.
    fn nodamage_to_others(&mut self, connection: ConnectionId) {
        if let (Some(sound), Some(pos)) = (
            sound_id(sounds::NODAMAGE),
            self.players
                .get(&connection)
                .map(super::super::player::Player::pos),
        ) {
            self.send_sound_near(Some(connection), sound, pos, 1.0, 1.0);
        }
    }

    /// `connection` attacks the redirectable projectile `id` (B48; the handler reset the
    /// attack ticker, `onAttack`).
    pub(in crate::game) fn redirect_projectile(&mut self, connection: ConnectionId, id: i32) {
        if self.deflect_projectile(connection, id) {
            self.nodamage_to_others(connection);
        } else {
            // The attack goes on and the projectile refuses the hurt.
            if let Some(sound) = sound_id(sounds::NODAMAGE) {
                self.attack_sound(connection, sound);
            }
        }
    }
}

fn encode<P: Packet + Encode>(packet: &P) -> Option<bytes::Bytes> {
    encode_packet(packet).ok().map(bytes::Bytes::from)
}

#[cfg(test)]
mod tests;
