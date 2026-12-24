//! `minecraft:skeleton` (M11a design §5 ZS, A8.2, M3.3): goals, `reassessWeaponGoal`, the
//! stray tracker and the bow shot.
//!
//! **Goals** ([`register_goals`], insertion order): restrict sun 2, flee sun 3, avoid wolves 3,
//! water-avoiding stroll 5, look at player 6, random look 6, then the constructor's
//! `reassessWeaponGoal` appends the melee goal 4 (no bow yet); targets hurt-by 1, player 2,
//! iron golem 3, baby turtle 3.
//!
//! **`reassessWeaponGoal`** ([`on_equip`], also when the skeleton is added: `finalizeSpawn` and
//! the NBT): the melee goal (speed 1.2, aggressive while it runs; Java's anonymous class has no
//! name) and the bow goal (speed 1.0, radius 15) are stopped if running and removed; a bow in
//! the weapon hand (the main hand when it holds one, else the off hand) appends the bow goal
//! with a minimum interval of 20 ticks on hard, 40 otherwise (read now), else the melee goal.
//! Both keep their state across reassessments, as vanilla's two goal instances do. An equip
//! while the AI is out of the record (a pickup during the mob's own tick) is carried by an
//! [`AiNote::Equipped`] and reassessed when the AI is back, in the same tick.
//!
//! **The stray tracker**: 140 ticks in powder snow (the inside pass's flag for any touched
//! block), then 300, then the conversion into a stray.
//!
//! **The shot** ([`perform_ranged_attack`]): [`crate::entity::projectile::mob_shot`].
//!
//! The living flags' synched value (bit 0 using an item, bit 1 the off hand: the bow's draw
//! pose) follows the use state at the end of the species step (`sync_living_flags`).

use plank_items::ItemId;
use plank_items::components::equippable::EquipmentSlot;

use super::super::convert::{self, TrackerSpec};
use super::super::sounds::MobSoundSet;
use super::super::species::Species;
use super::super::state::AiNote;
use super::super::{Mob, MobCtx};
use super::zombie::sound;
use crate::entity::EntityRef;
use crate::entity::ai::goal::GoalKind;
use crate::entity::ai::goal::combat::{MeleeAttackGoal, MeleeKind, RangedBowAttackGoal};
use crate::entity::ai::goal::look::{LookAtPlayerGoal, RandomLookAroundGoal};
use crate::entity::ai::goal::movement::{
    AvoidEntityGoal, FleeSunGoal, RandomStrollGoal, RestrictSunGoal,
};
use crate::entity::ai::goal::target::{
    EntityClass, HurtByTargetGoal, NearestAttackableTargetGoal, TargetSelector,
};
use crate::entity::ai::{AiCx, MobAi};
use crate::entity::data::{DataValue, index};
use crate::entity::projectile::mob_shot::ArrowExtra;
use crate::hooks::TransformReason;

/// The skeleton's freezing tracker: 140 ticks in powder snow, then 300, into a stray.
pub const FREEZING: TrackerSpec = TrackerSpec {
    data_slot: "DATA_STRAY_CONVERSION_ID",
    total_affliction: 140,
    total_conversion: 300,
    to_type: "minecraft:stray",
    reason: TransformReason::Frozen,
    sound: None,
};

/// `AbstractSkeleton.HARD_ATTACK_INTERVAL`.
const HARD_ATTACK_INTERVAL: i32 = 20;
/// `AbstractSkeleton.NORMAL_ATTACK_INTERVAL`.
const NORMAL_ATTACK_INTERVAL: i32 = 40;
/// `AbstractSkeleton.INCREASED_HARD_ATTACK_INTERVAL` (bogged, parched).
const INCREASED_HARD_ATTACK_INTERVAL: i32 = 50;
/// `AbstractSkeleton.INCREASED_NORMAL_ATTACK_INTERVAL` (bogged, parched).
const INCREASED_NORMAL_ATTACK_INTERVAL: i32 = 70;

/// `getHardAttackInterval()` and `getAttackInterval()` of a skeleton or a variant: the
/// bogged and the parched shoot slower.
const fn attack_intervals(species: &Species) -> (i32, i32) {
    match species {
        Species::Bogged(_) | Species::Parched(_) => (
            INCREASED_HARD_ATTACK_INTERVAL,
            INCREASED_NORMAL_ATTACK_INTERVAL,
        ),
        _ => (HARD_ATTACK_INTERVAL, NORMAL_ATTACK_INTERVAL),
    }
}

/// `getArrow`'s override of a skeleton variant: slowness 600 (stray), poison 100 (bogged),
/// weakness 600 (parched), fire for 100 seconds (wither skeleton).
pub(crate) const fn arrow_extra(species: &Species) -> ArrowExtra {
    match species {
        Species::Stray(_) => ArrowExtra::Effect("minecraft:slowness", 600),
        Species::Bogged(_) => ArrowExtra::Effect("minecraft:poison", 100),
        Species::Parched(_) => ArrowExtra::Effect("minecraft:weakness", 600),
        Species::WitherSkeleton(_) => ArrowExtra::Ignite(100.0),
        _ => ArrowExtra::None,
    }
}

/// The four sounds of a skeleton variant named `name` (`entity.<name>.ambient` ...).
pub fn variant_sounds(name: &str) -> MobSoundSet {
    MobSoundSet {
        ambient: sound(&format!("minecraft:entity.{name}.ambient")),
        hurt: sound(&format!("minecraft:entity.{name}.hurt")),
        death: sound(&format!("minecraft:entity.{name}.death")),
        step: sound(&format!("minecraft:entity.{name}.step")),
    }
}

/// `canBeAffected` of the variants: the parched is immune to weakness and the wither skeleton
/// to wither (Paper's `immune_to_wither_effect` and weakness defaults).
pub fn can_be_affected(type_name: &str, effect: &str) -> bool {
    !matches!(
        (type_name, effect),
        ("minecraft:parched", "minecraft:weakness")
            | ("minecraft:wither_skeleton", "minecraft:wither")
    )
}

/// The skeleton's melee goal (the anonymous `MeleeAttackGoal`).
fn melee_goal() -> MeleeAttackGoal {
    MeleeAttackGoal::new(MeleeKind::Skeleton, 1.2, false)
}

/// `registerGoals` and the constructor's `reassessWeaponGoal`: see the module documentation.
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    let _ = type_id;
    let goals = &mut ai.goals;
    goals.add(2, GoalKind::RestrictSun(RestrictSunGoal::default()));
    goals.add(3, GoalKind::FleeSun(FleeSunGoal::new(1.0)));
    goals.add(
        3,
        GoalKind::AvoidEntity(AvoidEntityGoal::new(EntityClass::Wolf, 6.0, 1.0, 1.2)),
    );
    goals.add(
        5,
        GoalKind::RandomStroll(RandomStrollGoal::water_avoiding(1.0)),
    );
    goals.add(
        6,
        GoalKind::LookAtPlayer(LookAtPlayerGoal::new(EntityClass::Player, 8.0)),
    );
    goals.add(
        6,
        GoalKind::RandomLookAround(RandomLookAroundGoal::default()),
    );
    let targets = &mut ai.targets;
    targets.add(1, GoalKind::HurtByTarget(HurtByTargetGoal::new(Vec::new())));
    targets.add(
        2,
        GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::simple(
            EntityClass::Player,
            true,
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
        3,
        GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::new(
            EntityClass::Turtle,
            10,
            true,
            false,
            TargetSelector::TurtleBabyOnLand,
        )),
    );
    // The constructor's `reassessWeaponGoal`: no bow in hand yet.
    ai.goals.add(4, GoalKind::MeleeAttack(melee_goal()));
}

/// The species part of `aiStep`: the freezing tracker, then the living flags. Vanilla runs the
/// tracker at the start of `Skeleton.tick`, before the base tick and the movement, so it reads
/// the powder snow of the tick before: `was_in_powder_snow` at this later place. 26.4's tracker also needs no freeze-immune
/// wearables (`Skeleton` in the 26.4 tree); 26.3 tracked the powder snow alone.
pub fn ai_step(cx: &mut MobCtx<'_>) {
    let in_powder_snow = cx.base().was_in_powder_snow;
    let converting = if plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
        in_powder_snow && !crate::entity::mob::tick::freeze_immune_wearer(cx.mob())
    } else {
        in_powder_snow
    };
    convert::tick_tracker(cx, &FREEZING, converting);
    if cx.entity().is_some() {
        sync_living_flags(cx);
    }
}

/// Writes the living flags (`DATA_LIVING_ENTITY_FLAGS`: using an item, the off hand) of the
/// mob in `cx` into its synched data when they changed since the last write.
pub(crate) fn sync_living_flags(cx: &mut MobCtx<'_>) {
    let Some(flags) = cx.mob_mut().living.use_state.take_flags_change() else {
        return;
    };
    let type_id = cx.type_id();
    if let Some(slot) = index(type_id, "DATA_LIVING_ENTITY_FLAGS") {
        cx.base_mut().data.set(slot, DataValue::Byte(flags));
    }
}

/// `onEquipItem`'s species part: `reassessWeaponGoal`, now when the AI is here, else through
/// the AI's inbox (see the module documentation).
pub fn on_equip(ai: Option<&mut MobAi>, cx: &mut MobCtx<'_>, slot: EquipmentSlot) {
    match ai {
        Some(ai) => reassess_weapon_goal(ai, cx),
        None => {
            if cx.world.context_ref().mob_tick.detached == Some(cx.id) {
                cx.mob_mut().mob.ai_inbox.push(AiNote::Equipped(slot));
            }
        }
    }
}

/// Whether `goal` is one of the skeleton's two weapon goals.
fn is_weapon_goal(goal: &GoalKind) -> bool {
    matches!(goal, GoalKind::MeleeAttack(melee) if melee.kind == MeleeKind::Skeleton)
        || matches!(goal, GoalKind::RangedBowAttack(_))
}

/// `reassessWeaponGoal` with the AI `ai` of the mob in `cx`.
fn reassess_weapon_goal(ai: &mut MobAi, cx: &mut MobCtx<'_>) {
    let bow = ItemId::from_name("minecraft:bow").unwrap_or(ItemId::AIR);
    let hard = cx.environment().difficulty == 3;
    let (hard_interval, normal_interval) = attack_intervals(&cx.mob().species);
    let (goals, _, _, mut parts) = ai.split();
    let mut melee = None;
    let mut ranged = None;
    {
        let mut acx = parts.cx(cx);
        for wrapped in &mut goals.goals {
            if !is_weapon_goal(&wrapped.goal) {
                continue;
            }
            if wrapped.running {
                wrapped.running = false;
                wrapped.goal.stop(&mut acx);
            }
            match &wrapped.goal {
                GoalKind::MeleeAttack(goal) => melee = Some(goal.clone()),
                GoalKind::RangedBowAttack(goal) => ranged = Some(goal.clone()),
                _ => {}
            }
        }
        goals.remove_where(&mut acx, is_weapon_goal);
    }
    let record = cx.mob();
    let hand = if record.item_id(EquipmentSlot::Mainhand) == bow {
        EquipmentSlot::Mainhand
    } else {
        EquipmentSlot::Offhand
    };
    if record.item_id(hand) == bow {
        let mut goal = ranged.unwrap_or_else(|| RangedBowAttackGoal::new(1.0, 20, 15.0));
        goal.set_min_attack_interval(if hard { hard_interval } else { normal_interval });
        goals.add(4, GoalKind::RangedBowAttack(goal));
    } else {
        goals.add(4, GoalKind::MeleeAttack(melee.unwrap_or_else(melee_goal)));
    }
}

/// The mob's sound events.
pub fn sounds(mob: &Mob, type_id: i32) -> MobSoundSet {
    let _ = (mob, type_id);
    MobSoundSet {
        ambient: sound("minecraft:entity.skeleton.ambient"),
        hurt: sound("minecraft:entity.skeleton.hurt"),
        death: sound("minecraft:entity.skeleton.death"),
        step: sound("minecraft:entity.skeleton.step"),
    }
}

/// `getBaseExperienceReward`: a monster's 5 plus the worn items
/// ([`super::super::drops::base_experience_reward`]).
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    super::super::drops::base_experience_reward(cx)
}

/// `performRangedAttack(target, power)`: the bow shot
/// ([`crate::entity::projectile::mob_shot::shoot_arrow_with`]), with a variant's arrow.
pub fn perform_ranged_attack(cx: &mut AiCx<'_, '_>, target: EntityRef, power: f32) {
    let extra = arrow_extra(&cx.mob.mob().species);
    crate::entity::projectile::mob_shot::shoot_arrow_with(cx.mob, target, power, extra);
}

#[cfg(test)]
#[path = "skeleton_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "sp_tests.rs"]
mod sp_tests;

/// `AbstractSkeleton.canUseNonMeleeWeapon(stack)`: a bow.
pub fn can_use_non_melee_weapon(stack: &plank_items::ItemStack) -> bool {
    stack.item().name() == "minecraft:bow"
}
