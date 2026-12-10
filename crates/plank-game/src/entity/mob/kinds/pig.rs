//! `minecraft:pig` (M11b WPS): goals, food, the variants and the sound variants.
//!
//! **Goals** (insertion order): float 0, panic 1.25 (1), breed 1.0 (3), tempt 1.2 with a
//! carrot on a stick (4), tempt 1.2 with `#pig_food` (4), follow parent 1.1 (5),
//! water-avoiding stroll 1.0 (6), look at players within 6 (7), random look around (8). The
//! variant and the sound variant are drawn by `finalizeSpawn` ([`super::super::spawn`]: the
//! variant by spawn conditions like the cow's, then `L.nextInt(3)` over `big`, `classic`,
//! `mini`); a bred piglet takes either parent's variant (`E.nextBoolean()`, the breeding core).
//!
//! **Sounds**: the sound variant's adult set (`entity.pig`, `entity.pig_big`,
//! `entity.pig_mini`; the step is `entity.pig.step` for all three), and `entity.baby_pig` for a
//! piglet of any variant.
//!
//! Out of scope (design §1, research): the saddle's riding, steering and boost (M11d; the
//! saddle stays in the `saddle` equipment slot and round-trips), the saddle's equip
//! interaction, and the lightning conversion to a zombified piglin (M11c).

use plank_items::ItemId;
use plank_types::Vec3;

use super::super::sounds::{MobSoundSet, sound_id};
use super::super::species::{PIG_SOUND_VARIANTS, PIG_VARIANTS, PigData, Species};
use super::super::{Mob, MobCtx};
use super::cow::{item_tagged, varint};
use crate::entity::ai::MobAi;
use crate::entity::ai::goal::GoalKind;
use crate::entity::ai::goal::animal::{BreedGoal, FollowParentGoal, PanicGoal, TemptGoal};
use crate::entity::ai::goal::look::{LookAtPlayerGoal, RandomLookAroundGoal};
use crate::entity::ai::goal::movement::{FloatGoal, RandomStrollGoal};
use crate::entity::ai::goal::target::EntityClass;
use crate::entity::data::{DataValue, SynchedData, index};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;

/// `registerGoals` (see the module documentation).
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    let float = FloatGoal::new(&mut ai.navigation);
    let goals = &mut ai.goals;
    goals.add(0, GoalKind::Float(float));
    goals.add(1, GoalKind::Panic(PanicGoal::new(1.25)));
    goals.add(3, GoalKind::Breed(BreedGoal::new(1.0)));
    if let Some(stick) = ItemId::from_name("minecraft:carrot_on_a_stick") {
        goals.add(4, GoalKind::Tempt(TemptGoal::for_item(1.2, stick, false)));
    }
    goals.add(4, GoalKind::Tempt(TemptGoal::new(1.2, type_id, false)));
    goals.add(5, GoalKind::FollowParent(FollowParentGoal::new(1.1)));
    goals.add(
        6,
        GoalKind::RandomStroll(RandomStrollGoal::water_avoiding(1.0)),
    );
    goals.add(
        7,
        GoalKind::LookAtPlayer(LookAtPlayerGoal::new(EntityClass::Player, 6.0)),
    );
    goals.add(
        8,
        GoalKind::RandomLookAround(RandomLookAroundGoal::default()),
    );
}

/// `mobInteract`'s species part: a saddle mounts its player, a saddle item equips into the
/// saddle slot; the breeding core decides the rest (M11d RD).
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    let held = super::super::steer::held_item(cx.world.as_dyn(), player, hand);
    let food = is_food(held);
    let saddled = super::super::saddle::is_saddled(cx.mob());
    let riding = !cx.base().passenger_ids.is_empty();
    let sneaking =
        super::super::steer::player_facts(cx.world.as_dyn(), player).is_some_and(|p| p.sneaking);
    // `!hasFood && isSaddled() && !isVehicle() && !player.isSecondaryUseActive()`: start riding.
    if !food && saddled && !riding && !sneaking {
        if crate::entity::mount::mount_player(cx.world, cx.players, player, cx.id) {
            return InteractionResult::Success(crate::interaction::use_on::SwingSource::Server);
        }
        return InteractionResult::Pass;
    }
    // `itemStack.interactLivingEntity`: the saddle equips.
    if super::super::saddle::try_equip_from_use(cx, player, hand) {
        return InteractionResult::Success(crate::interaction::use_on::SwingSource::Server);
    }
    InteractionResult::Pass
}

/// `Saddleable.isSaddleable`: a pig can wear a saddle.
pub fn can_use_saddle(mob: &Mob) -> bool {
    matches!(mob.species, Species::Pig(_))
}

/// `getRiddenInput`: forward only, whatever the keys are.
pub fn ridden_input(_mob: &Mob, _input: crate::entity::riding::RideInput) -> Vec3 {
    Vec3::new(0.0, 0.0, 1.0)
}

/// `getRiddenSpeed`: `movement_speed * 0.225 * boostFactor`.
pub fn ridden_speed(mob: &Mob) -> f32 {
    let speed = mob.living.attributes.value("minecraft:movement_speed");
    #[allow(clippy::cast_possible_truncation, reason = "vanilla casts to float")]
    {
        (speed * 0.225 * f64::from(super::super::steer::boost_factor(mob))) as f32
    }
}

/// `tickRidden`: the rider's yaw and half its pitch, the body and head turned with it, then
/// the boost ticks.
pub fn tick_ridden(cx: &mut MobCtx<'_>, rider: i32, _input: Vec3) {
    let Some(rider_living) = cx.players.living(rider) else {
        return;
    };
    let yaw = rider_living.yaw;
    let pitch = rider_living.pitch * 0.5;
    {
        let base = cx.base_mut();
        base.yaw = yaw;
        base.pitch = pitch;
        base.old_yaw = yaw;
    }
    {
        let body = &mut cx.mob_mut().mob.body;
        body.head_yaw = yaw;
        body.old_head_yaw = yaw;
        body.body_yaw = yaw;
        body.old_body_yaw = yaw;
    }
    super::super::steer::tick_boost(cx.mob_mut());
}

/// `getControllingPassenger() instanceof Player`: saddled and holding a carrot on a stick.
pub fn player_controls(mob: &Mob, hands: &[ItemId]) -> bool {
    super::super::saddle::is_saddled(mob) && super::super::steer::holds_steering_item(mob, hands)
}

/// `isFood`: `#minecraft:pig_food`.
pub fn is_food(item: ItemId) -> bool {
    item_tagged(item, "minecraft:pig_food")
}

/// The mob's sound events: the sound variant's adult set, the piglet's for a baby.
pub fn sounds(mob: &Mob, _type_id: i32) -> MobSoundSet {
    if mob.is_baby() {
        return set(
            "minecraft:entity.baby_pig",
            "minecraft:entity.baby_pig.step",
        );
    }
    let prefix = match &mob.species {
        Species::Pig(PigData { sound_variant, .. }) if *sound_variant == "minecraft:big" => {
            "minecraft:entity.pig_big"
        }
        Species::Pig(PigData { sound_variant, .. }) if *sound_variant == "minecraft:mini" => {
            "minecraft:entity.pig_mini"
        }
        _ => "minecraft:entity.pig",
    };
    set(prefix, "minecraft:entity.pig.step")
}

/// `playEatingSound` after a feeding (`makeSound`): the sound variant's eat sound (the
/// piglet's for a baby) with the mob's volume and voice pitch (two `E` floats).
pub fn play_eating_sound(cx: &mut MobCtx<'_>) {
    let name = if cx.mob().is_baby() {
        "minecraft:entity.baby_pig.eat"
    } else {
        match &cx.mob().species {
            Species::Pig(PigData { sound_variant, .. }) if *sound_variant == "minecraft:big" => {
                "minecraft:entity.pig_big.eat"
            }
            Species::Pig(PigData { sound_variant, .. }) if *sound_variant == "minecraft:mini" => {
                "minecraft:entity.pig_mini.eat"
            }
            _ => "minecraft:entity.pig.eat",
        }
    };
    let Some(sound) = sound_id(name) else {
        return;
    };
    let volume = super::super::living::sound_volume(cx.type_id());
    let pitch = super::super::sounds::voice_pitch(cx);
    cx.sound(sound, volume, pitch);
}

/// A sound set of `prefix` with the step sound `step`.
fn set(prefix: &str, step: &str) -> MobSoundSet {
    MobSoundSet {
        ambient: sound_id(&format!("{prefix}.ambient")),
        hurt: sound_id(&format!("{prefix}.hurt")),
        death: sound_id(&format!("{prefix}.death")),
        step: sound_id(step),
    }
}

/// `getBaseExperienceReward`: an animal's 1 to 3 (none for a piglet).
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    super::super::drops::base_experience_reward(cx)
}

/// Writes a pig's synched variants (`DATA_VARIANT_ID`, `DATA_SOUND_VARIANT_ID`, holder ids
/// in registry order) into `data`; the defaults (`temperate`, `classic`) stay unset.
pub fn sync_variants(type_id: i32, pig: &PigData, data: &mut SynchedData) {
    let entries = [
        (
            "DATA_VARIANT_ID",
            pig.variant,
            PIG_VARIANTS,
            super::super::species::TEMPERATE,
        ),
        (
            "DATA_SOUND_VARIANT_ID",
            pig.sound_variant,
            PIG_SOUND_VARIANTS,
            super::super::species::CLASSIC,
        ),
    ];
    for (name, value, registry, default) in entries {
        let Some(slot) = index(type_id, name) else {
            continue;
        };
        match registry.iter().position(|entry| *entry == value) {
            Some(id) if value != default => data.set(slot, DataValue::Encoded(varint(id))),
            _ => data.reset(slot),
        }
    }
}

#[cfg(test)]
mod tests;

/// `Pig.thunderHit` (M11c1 LT): outside peaceful the pig converts into a zombified piglin
/// (`ConversionParams.single(pig, false, true)`; the new mob gets its default equipment, a
/// golden sword or, on `E.nextInt(20) == 0`, a golden spear, and persistence), with Paper's
/// `PigZapEvent` ([`crate::hooks::GameHooks::entity_zap`]) in place of the transform event and
/// the add's reason `LIGHTNING`. A cancelled zap leaves the pig unhurt; a conversion that made
/// nothing (the type not simulated) and peaceful take the base hit.
pub fn thunder_hit(cx: &mut MobCtx<'_>, bolt: i32) -> crate::entity::lightning::ThunderOutcome {
    use crate::entity::lightning::ThunderOutcome;
    use crate::entity::mob::convert::{ConversionParams, convert_to_gated};
    use crate::hooks::{Decision, EntityZap, TransformReason};
    const REPLACEMENT: &str = "minecraft:zombified_piglin";
    if cx.world.context_ref().environment.difficulty == 0 {
        return ThunderOutcome::Base;
    }
    let Some(to_type) = crate::entity::types::type_id(REPLACEMENT) else {
        return ThunderOutcome::Base;
    };
    let mut cancelled = false;
    let converted = convert_to_gated(
        cx,
        to_type,
        TransformReason::Lightning,
        ConversionParams::single(false, true),
        |cx, converted| {
            let spear = cx.e().next_int(20) == 0;
            let item = if spear {
                "minecraft:golden_spear"
            } else {
                "minecraft:golden_sword"
            };
            if let crate::entity::EntityKind::Mob(mob) = &mut converted.kind {
                if let Some(id) = ItemId::from_name(item) {
                    mob.mob.equipment.set(
                        plank_items::components::equippable::EquipmentSlot::Mainhand,
                        plank_items::ItemStack::of(id, 1),
                    );
                }
                mob.mob.persistence_required = true;
            }
        },
        |cx, _| {
            let event = EntityZap {
                entity: cx.id,
                bolt,
                replacement_type: REPLACEMENT,
            };
            let hooks = cx.hooks();
            let scope = cx.world.context_ref().hook_scope();
            cancelled = matches!(
                hooks.ask(|hooks| hooks.entity_zap(scope, &event)),
                Decision::Cancel
            );
            !cancelled
        },
    );
    if converted.is_some() || cancelled {
        ThunderOutcome::Handled
    } else {
        ThunderOutcome::Base
    }
}
