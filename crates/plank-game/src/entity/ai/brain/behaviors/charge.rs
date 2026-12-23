//! `ChargeAttack` (M11d NT: the nautilus brain's fight step, implemented from M11c1's stub).
//!
//! A timed behavior of 60 ticks: with an attack target and no charge cooldown it charges
//! straight at the target at `speed` (the velocity fixed at start), hurting and knocking back
//! the first chargeable living entity its box meets, then sets the charge cooldown and forgets
//! the target. It stops when the target is gone, the mob is tamed, it charged far enough, the
//! target escaped, the line of sight is lost or a cooldown appeared.

use plank_items::components::equippable::EquipmentSlot;
use plank_types::Vec3;

use crate::entity::EntityRef;
use crate::entity::ai::AiCx;
use crate::entity::ai::brain::behavior::{BehaviorKind, BehaviorNode, Timed};
use crate::entity::ai::brain::memory::{Memories, MemoryId, MemoryStatus};
use crate::entity::ai::targeting::TargetingConditions;

/// `(float)(Math.PI / 180.0)`.
#[allow(clippy::cast_possible_truncation)]
const DEGREES_TO_RADIANS: f32 = (std::f64::consts::PI / 180.0) as f32;

/// `ChargeAttack`: the charge of a nautilus or zombie nautilus.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChargeAttack {
    /// `timeBetweenAttacks`: the charge cooldown set on stop.
    pub time_between_attacks: i32,
    /// `speed`: the charge speed multiplier.
    pub speed: f32,
    /// `knockbackForce`.
    pub knockback_force: f32,
    /// `maxChargeDistance`.
    pub max_charge_distance: f64,
    /// `maxTargetDetectionDistance`.
    pub max_target_detection_distance: f64,
    /// `chargeSound` (the kind's dash sound).
    pub charge_sound: &'static str,
    /// `chargeVelocityVector`.
    pub charge_velocity: Vec3,
    /// `startPosition`.
    pub start_position: Vec3,
}

impl ChargeAttack {
    /// `new ChargeAttack(timeBetweenAttacks, targeting, speed, knockbackForce,
    /// maxChargeDistance, maxTargetDetectionDistance, chargeSound)`.
    pub fn new(
        time_between_attacks: i32,
        speed: f32,
        knockback_force: f32,
        max_charge_distance: f64,
        max_target_detection_distance: f64,
        charge_sound: &'static str,
    ) -> Self {
        Self {
            time_between_attacks,
            speed,
            knockback_force,
            max_charge_distance,
            max_target_detection_distance,
            charge_sound,
            charge_velocity: Vec3::ZERO,
            start_position: Vec3::ZERO,
        }
    }

    /// The node (`Behavior` with the default 60-tick timeout, drawn from `L`).
    pub fn node(self) -> BehaviorNode {
        BehaviorNode::Leaf(Timed::new(BehaviorKind::ChargeAttack(self), 60, 60))
    }

    /// `entryCondition`.
    pub fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        &[
            (MemoryId::ChargeCooldownTicks, MemoryStatus::ValueAbsent),
            (MemoryId::AttackTarget, MemoryStatus::ValuePresent),
        ]
    }

    /// `checkExtraStartConditions`: an attack target.
    pub fn check_extra_start_conditions(
        &mut self,
        _cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
    ) -> bool {
        memories.has(MemoryId::AttackTarget)
    }

    /// `start`: remember the start, aim the charge at the target and play the sound when it
    /// can still go on.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        let Some(target) = memories.entity(MemoryId::AttackTarget) else {
            return;
        };
        self.start_position = cx.mob.base().pos;
        let Some(facts) = cx.mob.living(target) else {
            return;
        };
        let (dx, dy, dz) = (
            facts.pos.x - self.start_position.x,
            facts.pos.y - self.start_position.y,
            facts.pos.z - self.start_position.z,
        );
        let length = (dx * dx + dy * dy + dz * dz).sqrt();
        if length > 0.0 {
            self.charge_velocity = Vec3::new(
                dx / length * f64::from(self.speed),
                dy / length * f64::from(self.speed),
                dz / length * f64::from(self.speed),
            );
        }
        if self.can_still_use(cx, memories, time)
            && let Some(sound) = crate::entity::mob::sounds::sound_id(self.charge_sound)
        {
            cx.mob.sound(sound, 1.0, 1.0);
        }
    }

    /// `canStillUse`: a target, not a tamed animal, within the charge and detection
    /// distances, in line of sight, and no charge cooldown yet.
    pub fn can_still_use(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
        time: i64,
    ) -> bool {
        let _ = time;
        let Some(target) = memories.entity(MemoryId::AttackTarget) else {
            return false;
        };
        let tame = cx
            .mob
            .mob()
            .species
            .nautilus_base()
            .is_some_and(crate::entity::mob::kinds::abstract_nautilus::NautilusBase::is_tame);
        if tame {
            return false;
        }
        let pos = cx.mob.base().pos;
        if pos.distance_squared(self.start_position)
            >= self.max_charge_distance * self.max_charge_distance
        {
            return false;
        }
        let Some(facts) = cx.mob.living(target) else {
            return false;
        };
        if facts.pos.distance_squared(pos)
            >= self.max_target_detection_distance * self.max_target_detection_distance
        {
            return false;
        }
        if !cx.sensing.has_line_of_sight(cx.mob, target) {
            return false;
        }
        !memories.has(MemoryId::ChargeCooldownTicks)
    }

    /// `tick`: look at the target, keep the charge velocity and hurt the first chargeable
    /// entity met.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        let Some(target) = memories.entity(MemoryId::AttackTarget) else {
            return;
        };
        if let Some(facts) = cx.mob.living(target) {
            let y_max = crate::entity::mob::kinds::max_head_yaw(cx.mob.mob());
            let x_max = crate::entity::mob::kinds::max_head_pitch(cx.mob.mob());
            cx.look.set_look_at(
                facts.eye_pos.x,
                facts.eye_pos.y,
                facts.eye_pos.z,
                y_max,
                x_max,
            );
        }
        cx.mob.base_mut().motion = self.charge_velocity;
        let aabb = cx.mob.base().bounding_box();
        let me = EntityRef::Stored(cx.mob.id);
        let mut candidates = cx.mob.living_in(&aabb, &mut |facts| facts.entity != me);
        let conditions = TargetingConditions::combat();
        let hit = candidates
            .iter_mut()
            .find(|facts| {
                // The self check is already done; the line of sight was checked at start.
                conditions.test(cx.mob, None, facts)
            })
            .map(|facts| facts.entity);
        let Some(victim) = hit else {
            return;
        };
        if cx
            .mob
            .base()
            .passenger_ids
            .contains(&stored_id(victim).unwrap_or(-1))
        {
            return;
        }
        Self::deal_damage_to_target(cx, victim);
        self.deal_knockback(cx, victim);
        self.stop(cx, memories, time);
    }

    /// `dealDamageToTarget`: the attack damage attribute through the hurt pipeline, then the
    /// post-attack effects (Thorns) of a hit.
    fn deal_damage_to_target(cx: &mut AiCx<'_, '_>, victim: EntityRef) {
        let source = Self::damage_source(cx);
        #[allow(clippy::cast_possible_truncation, reason = "vanilla casts to float")]
        let damage = cx.mob.attribute("minecraft:attack_damage") as f32;
        if cx.mob.hurt(victim, &source, damage).hurt {
            let weapon = cx.mob.mob().mob.equipment.get(EquipmentSlot::Mainhand);
            let weapon = weapon.clone();
            crate::entity::mob::attack::post_attack(cx.mob, victim, &weapon, &source);
        }
    }

    /// `dealKnockBack`: the speed factor from the charge speed and the speed effects,
    /// then `causeExtraKnockback`.
    fn deal_knockback(&mut self, cx: &mut AiCx<'_, '_>, victim: EntityRef) {
        let movement = {
            #[allow(clippy::cast_possible_truncation, reason = "vanilla casts to float")]
            {
                cx.mob.attribute("minecraft:movement_speed") as f32
            }
        };
        let amplifier = |cx: &AiCx<'_, '_>, name: &str| -> i32 {
            plank_data::effects::mob_effect_id(name).map_or(0, |id| {
                cx.mob
                    .mob()
                    .living
                    .effects
                    .amplifier(u32::from(id))
                    .map_or(0, |a| a + 1)
            })
        };
        let speed_level = amplifier(cx, "minecraft:speed");
        let slowness_level = amplifier(cx, "minecraft:slowness");
        #[allow(clippy::cast_precision_loss, reason = "small amplifier levels")]
        let speed_boost = 0.25 * (speed_level - slowness_level) as f32;
        let factor = (self.speed * movement).clamp(0.2, 2.0) + speed_boost;
        let strength = f64::from(factor * self.knockback_force);
        let yaw = cx.mob.base().yaw;
        let (sin, cos) = (
            crate::util::mth::sin(yaw * DEGREES_TO_RADIANS),
            crate::util::mth::cos(yaw * DEGREES_TO_RADIANS),
        );
        let x = f64::from(sin);
        let z = f64::from(-cos);
        match victim {
            EntityRef::Player(player) => {
                let change = crate::entity::players::PlayerChange::Knockback { strength, x, z };
                let crate::entity::mob::MobCtx { world, players, .. } = cx.mob;
                players.apply(&mut **world, player, change);
            }
            EntityRef::Stored(id) => {
                let world = &mut *cx.mob.world;
                crate::entity::mob::living::with_living(world, id, |state, ctx| {
                    crate::living::knockback::apply_knockback(state, ctx, strength, x, z);
                });
            }
        }
        let motion = cx.mob.base().motion;
        cx.mob.base_mut().motion = Vec3::new(motion.x * 0.6, motion.y, motion.z * 0.6);
    }

    /// The attacker's melee damage source.
    fn damage_source(cx: &AiCx<'_, '_>) -> crate::living::damage::DamageSource {
        let mut source = crate::living::damage::DamageSource::of("minecraft:mob_attack");
        let me = EntityRef::Stored(cx.mob.id);
        source.direct = Some(me);
        source.causing = Some(me);
        source.position = Some(cx.mob.base().pos);
        source
    }

    /// `stop`: the charge cooldown and the target forgotten.
    pub fn stop(&mut self, _cx: &mut AiCx<'_, '_>, memories: &mut Memories, _time: i64) {
        memories.set(
            MemoryId::ChargeCooldownTicks,
            crate::entity::ai::brain::memory::MemoryValue::Int(self.time_between_attacks),
        );
        memories.erase(MemoryId::AttackTarget);
    }
}

/// The stored id of an entity reference, `None` for a player.
fn stored_id(entity: EntityRef) -> Option<i32> {
    match entity {
        EntityRef::Stored(id) => Some(id),
        EntityRef::Player(_) => None,
    }
}
