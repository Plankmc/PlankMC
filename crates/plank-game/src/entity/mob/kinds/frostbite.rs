//! `minecraft:frostbite` (26.4; MV-B): a `RangedZombie` zombie variant that throws ice balls,
//! freezes its melee targets and converts with the frozen zombie family.
//!
//! **Goals** ([`register_goals`]): the zombie's base goals (turtle egg 4, look at player 8,
//! random look 8) then Frostbite's own `addBehaviourGoals`, which replaces the zombie's: the
//! ranged attack at 1, the zombie melee attack with a 30-tick interval at 2, a plain random
//! stroll at 3; targets hurt-by 1 (alerting zombified piglins), player 2, villager 3, iron
//! golem 3, baby turtle on land 5.
//!
//! **Ranged attack** ([`perform_ranged_attack`]): the `RangedZombie.performRangedAttack`
//! body - it throws an ice ball with power 1.6, the trajectory correction `gravity × 4`, the
//! difficulty-scaled uncertainty (14 − 4 × difficulty), and plays `entity.frostbite.throw`
//! with the usual random pitch. The ranged goal runs only while an ice ball is in the main
//! hand and the target is in the ranged window; see [`crate::entity::ai::goal::ranged`].
//!
//! **Melee freezing** ([`after_hurt_target`]): a melee hit that went through gives the target
//! `freezing` for 60 ticks.
//!
//! **Conversions**: frostbite ticks the drowning tracker (into a zombie) and the freezing
//! tracker (into a zombie); a zombie in powder snow freezes into a frostbite, a husk or drowned
//! into a zombie. See [`super::zombie`].

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ItemId, ItemStack};
use plank_nbt::Compound;
use plank_types::Vec3;

use super::super::convert::TrackerSpec;
use super::super::sounds::MobSoundSet;
use super::super::species::{Species, ZombieData};
use super::super::{Mob, MobCtx};
use super::zombie;
use crate::entity::ai::goal::GoalKind;
use crate::entity::ai::goal::combat::{MeleeAttackGoal, MeleeKind};
use crate::entity::ai::goal::movement::RandomStrollGoal;
use crate::entity::ai::goal::ranged::RangedAttackGoal;
use crate::entity::ai::goal::target::{
    EntityClass, HurtByTargetGoal, NearestAttackableTargetGoal, TargetSelector,
};
use crate::entity::ai::path::types::PathType;
use crate::entity::ai::{AiCx, MobAi};
use crate::entity::players::PlayerChange;
use crate::entity::{EntityKind, EntityRef};
use crate::hooks::TransformReason;
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::living::effects::MobEffectInstance;
use crate::util::java_random::JavaRandom;

/// The frostbite's own fields: the zombie fields plus the ranged-attack state.
#[derive(Debug, Clone, PartialEq)]
pub struct FrostbiteData {
    /// The zombie fields (baby, doors, drowning, freezing, day burning).
    pub zombie: ZombieData,
    /// `RangedZombie.rangedAttackUncertainty` (−1: the difficulty default).
    pub ranged_attack_uncertainty: f32,
    /// `RangedZombie.isRanged` (set while the ranged goal runs).
    pub is_ranged: bool,
}

impl Default for FrostbiteData {
    fn default() -> Self {
        Self {
            zombie: ZombieData::default(),
            ranged_attack_uncertainty: -1.0,
            is_ranged: false,
        }
    }
}

impl FrostbiteData {
    /// `Zombie.readAdditionalSaveData`.
    pub fn load(&mut self, nbt: &Compound) {
        // `Frostbite.convertsWhenFreezing` is false: the freezing tracker is not saved.
        super::zombie::load_data_with(&mut self.zombie, nbt, true, false);
    }

    /// `Zombie.addAdditionalSaveData`.
    pub fn save(&self, out: &mut Compound) {
        super::zombie::save_data_with(&self.zombie, out, true, false);
    }
}

/// The frostbite fields of a mob.
pub fn data(mob: &Mob) -> Option<&FrostbiteData> {
    match &mob.species {
        Species::Frostbite(data) => Some(data),
        _ => None,
    }
}

/// The frostbite fields of a mob, mutable.
pub fn data_mut<'a>(cx: &'a mut MobCtx<'_>) -> Option<&'a mut FrostbiteData> {
    match &mut cx.mob_mut().species {
        Species::Frostbite(data) => Some(data),
        _ => None,
    }
}

/// `Frostbite.registerGoals`.
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    let _ = type_id;
    super::zombie::register_base_goals(ai);
    if let Some(ice_ball) = ItemId::from_name("minecraft:ice_ball") {
        ai.goals.add(
            1,
            GoalKind::RangedAttack(RangedAttackGoal::ranged_zombie(ice_ball)),
        );
    }
    ai.goals.add(
        2,
        GoalKind::MeleeAttack(
            MeleeAttackGoal::new(MeleeKind::Zombie, 1.0, false).with_attack_interval(30),
        ),
    );
    ai.goals
        .add(3, GoalKind::RandomStroll(RandomStrollGoal::new(1.0)));
    let targets = &mut ai.targets;
    let zombified_piglin = crate::entity::types::type_id("minecraft:zombified_piglin");
    targets.add(
        1,
        GoalKind::HurtByTarget(
            HurtByTargetGoal::new(Vec::new()).alert_others(zombified_piglin.into_iter().collect()),
        ),
    );
    targets.add(
        2,
        GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::new(
            EntityClass::Player,
            10,
            true,
            false,
            TargetSelector::None,
        )),
    );
    targets.add(
        3,
        GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::simple(
            EntityClass::AbstractVillager,
            false,
        )),
    );
    targets.add(
        3,
        GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::simple(
            EntityClass::IronGolem,
            true,
        )),
    );
    targets.add(
        5,
        GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::new(
            EntityClass::Turtle,
            10,
            true,
            false,
            TargetSelector::TurtleBabyOnLand,
        )),
    );
}

/// The constructor's species draws from `E` after the goals (none): only the pathfinding
/// malus of powder snow (0, walkable).
pub fn constructor_draws(ai: &mut MobAi, e: &mut JavaRandom) {
    let _ = e;
    ai.navigation.set_malus(PathType::PowderSnow, 0.0);
    ai.navigation.set_malus(PathType::OnTopOfPowderSnow, 0.0);
}

/// `performRangedAttack`: throws an ice ball at `target`; see the module documentation.
pub fn perform_ranged_attack(cx: &mut AiCx<'_, '_>, target: EntityRef, power: f32) {
    let _ = power;
    let Some(ice_ball) = ItemId::from_name("minecraft:ice_ball") else {
        return;
    };
    let held = cx
        .mob
        .mob()
        .mob
        .equipment
        .get(EquipmentSlot::Mainhand)
        .clone();
    let stack = if held.item() == ice_ball {
        held
    } else {
        ItemStack::of(ice_ball, 1)
    };
    let (target_pos, target_height) = match target {
        EntityRef::Stored(id) => {
            let Some(entity) = cx.mob.world.context_ref().entities.get(id) else {
                return;
            };
            (entity.base.pos, f64::from(entity.base.height))
        }
        EntityRef::Player(_) => {
            let Some(facts) = cx.mob.living(target) else {
                return;
            };
            (facts.pos, facts.bounding_box[4] - facts.bounding_box[1])
        }
    };
    let pos = cx.mob.base().pos;
    let eye = cx.mob.eye_pos();
    let start = Vec3::new(
        pos.x,
        eye.y - f64::from(crate::interaction::shoot::EYE_OFFSET),
        pos.z,
    );
    let owner = cx.mob.base().uuid;
    let Some(mut entity) = crate::interaction::shoot::fresh_projectile(
        cx.mob.world,
        "minecraft:ice_ball",
        start,
        owner,
    ) else {
        return;
    };
    if let Some(crate::entity::projectile::ProjectileKind::IceBall(thrown)) =
        crate::interaction::shoot::kind_mut(&mut entity)
    {
        thrown.stack = stack.clone();
    }
    let dx = target_pos.x - pos.x;
    let dy = target_pos.y + target_height * 0.333_333_333_333_333_3 - start.y;
    let dz = target_pos.z - pos.z;
    let distance = (dx * dx + dz * dz).sqrt();
    // `Projectile.getTrajectoryCorrectionFactor`: gravity × 4 (0.03 × 4 for a throwable).
    let correction = crate::entity::projectile::motion::trajectory_correction_factor(
        crate::entity::projectile::motion::THROWABLE_GRAVITY,
    );
    let direction = Vec3::new(dx, dy + distance * correction, dz);
    let uncertainty = match data(cx.mob.mob()) {
        Some(data) if data.ranged_attack_uncertainty >= 0.0 => data.ranged_attack_uncertainty,
        _ => crate::entity::mob::crossbow::uncertainty(cx.mob.environment().difficulty),
    };
    crate::entity::projectile::shoot::shoot(
        &mut entity.base,
        &mut cx.mob.world.context().entity_random,
        direction,
        1.6,
        uncertainty,
    );
    crate::entity::projectile::shoot::spawn_projectile(cx.mob.world, entity, None, Some(&stack));
    let pitch = 0.4 / (cx.mob.e().next_float() * 0.4 + 0.8);
    if let Some(sound) = super::super::sounds::sound_id("minecraft:entity.frostbite.throw") {
        cx.mob.sound(sound, 1.0, pitch);
    }
    // `Frostbite.performRangedAttack` ends with `swingForAttack(MAIN_HAND)`.
    swing_for_attack(cx, &stack);
}

/// `swingForAttack(MAIN_HAND)` of the thrown stack: the swing packet goes
/// out only when the swing state lets the swing start.
fn swing_for_attack(cx: &mut AiCx<'_, '_>, stack: &plank_items::ItemStack) {
    let effects = &cx.mob.mob().living.effects;
    let amp = |name: &str| {
        plank_data::effects::mob_effect_id(name).and_then(|id| effects.amplifier(u32::from(id)))
    };
    let swing = crate::combat::strength::swing_of(
        stack,
        crate::combat::strength::SwingUse::Attack,
        amp("minecraft:haste"),
        amp("minecraft:conduit_power"),
        amp("minecraft:mining_fatigue"),
    );
    let started = cx
        .mob
        .world
        .context()
        .entities
        .get_mut(cx.mob.id)
        .is_some_and(|entity| crate::entity::start_swing(&mut entity.base, swing.duration));
    if started {
        cx.mob.world.context().events.entities.push(
            crate::entity::events::EntityEvent::SwingAnimation {
                id: cx.mob.id,
                hand: 0,
                kind: swing.kind,
                duration: swing.duration,
            },
        );
    }
}

/// `Frostbite.doHurtTarget`: the zombie's hit, then 60 ticks of freezing on a living target.
pub fn after_hurt_target(cx: &mut MobCtx<'_>, target: EntityRef) {
    if !matches!(cx.mob().species, Species::Frostbite(_)) {
        return;
    }
    let Some(freezing) = plank_data::effects::mob_effect_id("minecraft:freezing") else {
        return;
    };
    let effect = MobEffectInstance::new(u32::from(freezing), 60, 0);
    match target {
        EntityRef::Player(player) => {
            let source = Some(EntityRef::Stored(cx.id));
            cx.players.apply(
                &mut *cx.world,
                player,
                PlayerChange::AddEffect { effect, source },
            );
        }
        EntityRef::Stored(id) => {
            let living = matches!(
                cx.world.context_ref().entities.get(id).map(|e| &e.kind),
                Some(EntityKind::Mob(_))
            );
            if living {
                super::super::living::with_living(&mut *cx.world, id, |state, ctx| {
                    crate::living::effects::add_effect(state, ctx, effect);
                });
            }
        }
    }
}

/// `Frostbite.aiStep`'s conversion part: the drowning tracker (into a zombie), then the
/// freezing tracker (into a zombie).
pub fn ai_step(cx: &mut MobCtx<'_>) {
    let drowning = TrackerSpec {
        data_slot: "DATA_DROWNED_CONVERSION_ID",
        total_affliction: 600,
        total_conversion: 300,
        to_type: "minecraft:zombie",
        reason: TransformReason::Drowned,
        // `Frostbite.getConversionSound` is 1057 (the drowning tracker uses it; there is no
        // freezing conversion, `convertsWhenFreezing` is false).
        sound: Some(1057),
    };
    zombie::tick_drowning(cx, &drowning);
    if cx.entity().is_some() {
        zombie::tick_freezing(cx);
    }
}

/// The species part of `actuallyHurt` after a hurt: the zombie's reinforcements.
pub fn on_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    super::zombie::on_hurt(cx, source, outcome);
}

/// The mob's sound events.
pub fn sounds(mob: &Mob, type_id: i32) -> MobSoundSet {
    let _ = (mob, type_id);
    let sound = super::zombie::sound;
    MobSoundSet {
        ambient: sound("minecraft:entity.frostbite.ambient"),
        hurt: sound("minecraft:entity.frostbite.hurt"),
        death: sound("minecraft:entity.frostbite.death"),
        step: sound("minecraft:entity.frostbite.step"),
    }
}

/// `getBaseExperienceReward`: the zombie's.
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    super::zombie::experience_reward(cx)
}

#[cfg(test)]
mod tests;
