//! Species wiring (M11a design §3.6): dispatches each species hook to its kind file (ZS:
//! [`zombie`], [`husk`], [`skeleton`]; CC: [`cow`], [`chicken`], [`armadillo`]), with the
//! generic `Mob` and `Animal` parts (the breeding core) around them. This file is SK's; the
//! kind files are their owners'. M11b WPS: [`witch`], [`pig`], [`sheep`].

pub mod armadillo;
pub mod chicken;
pub mod cow;
pub mod husk;
pub mod pig;
pub mod sheep;
pub mod skeleton;
pub mod witch;
pub mod zombie;

use plank_items::ItemId;
use plank_items::components::equippable::EquipmentSlot;

use super::breeding;
use super::sounds::MobSoundSet;
use super::species::Species;
use super::{Mob, MobCtx};
use crate::entity::EntityRef;
use crate::entity::ai::brain::Brain;
use crate::entity::ai::{AiCx, MobAi};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;
use crate::living::LivingCtx;
use crate::living::damage::{DamageSource, HurtOutcome};

/// `Mob.getMaxHeadYRot`'s default.
const DEFAULT_MAX_HEAD_YAW: f32 = 75.0;

/// The species of a record, without its fields.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Which {
    Generic,
    Zombie,
    Husk,
    Skeleton,
    Cow,
    Chicken,
    Armadillo,
    Creeper,
    Spider,
    CaveSpider,
    Enderman,
    Slime,
    Witch,
    Pig,
    Sheep,
    Squid,
    GlowSquid,
    Cod,
    Salmon,
    Pufferfish,
    TropicalFish,
    Bat,
}

impl Which {
    const fn of(species: &Species) -> Self {
        match species {
            Species::Generic => Self::Generic,
            Species::Zombie(_) => Self::Zombie,
            Species::Husk(_) => Self::Husk,
            Species::Skeleton(_) => Self::Skeleton,
            Species::Cow(_) => Self::Cow,
            Species::Chicken(_) => Self::Chicken,
            Species::Armadillo(_) => Self::Armadillo,
            Species::Creeper(_) => Self::Creeper,
            Species::Spider(_) => Self::Spider,
            Species::CaveSpider(_) => Self::CaveSpider,
            Species::Enderman(_) => Self::Enderman,
            Species::Slime(_) => Self::Slime,
            Species::Witch(_) => Self::Witch,
            Species::Pig(_) => Self::Pig,
            Species::Sheep(_) => Self::Sheep,
            Species::Squid(_) => Self::Squid,
            Species::GlowSquid(_) => Self::GlowSquid,
            Species::Cod(_) => Self::Cod,
            Species::Salmon(_) => Self::Salmon,
            Species::Pufferfish(_) => Self::Pufferfish,
            Species::TropicalFish(_) => Self::TropicalFish,
            Species::Bat(_) => Self::Bat,
        }
    }

    /// An `Animal` (the breeding core applies).
    const fn is_animal(self) -> bool {
        matches!(
            self,
            Self::Cow | Self::Chicken | Self::Armadillo | Self::Pig | Self::Sheep
        )
    }
}

/// `registerGoals` (and the brain of a brain mob) of a fresh mob of `species`.
pub fn register_goals(species: &Species, ai: &mut MobAi, type_id: i32) {
    match Which::of(species) {
        Which::Zombie => zombie::register_goals(ai, type_id),
        Which::Husk => husk::register_goals(ai, type_id),
        Which::Skeleton => skeleton::register_goals(ai, type_id),
        Which::Cow => cow::register_goals(ai, type_id),
        Which::Chicken => chicken::register_goals(ai, type_id),
        Which::Armadillo => armadillo::register_goals(ai, type_id),
        Which::Witch => witch::register_goals(ai, type_id),
        Which::Pig => pig::register_goals(ai, type_id),
        Which::Sheep => sheep::register_goals(ai, type_id),
        Which::Generic
        | Which::Creeper
        | Which::Spider
        | Which::CaveSpider
        | Which::Enderman
        | Which::Slime
        | Which::Squid
        | Which::GlowSquid
        | Which::Cod
        | Which::Salmon
        | Which::Pufferfish
        | Which::TropicalFish
        | Which::Bat => {}
    }
}

/// `customServerAiStep`: the armadillo's brain, activity and scute timer, then `Animal`'s
/// love clear.
pub fn custom_server_ai_step(cx: &mut AiCx<'_, '_>, brain: Option<&mut Brain>) {
    let which = Which::of(&cx.mob.mob().species);
    if which == Which::Armadillo {
        armadillo::custom_server_ai_step(cx, brain);
    }
    if which.is_animal() {
        breeding::custom_server_ai_step(cx);
    }
}

/// The species part at the start of `aiStep`, before `serverAiStep`: the witch's drinking,
/// particles and no-action time.
pub fn ai_step_pre(cx: &mut MobCtx<'_>) {
    if Which::of(&cx.mob().species) == Which::Witch {
        witch::ai_step_pre(cx);
    }
}

/// `ate()`: the sheep's wool regrowth (other mobs only raise a game event, not simulated).
pub fn ate(cx: &mut MobCtx<'_>) {
    if Which::of(&cx.mob().species) == Which::Sheep {
        sheep::ate(cx);
    }
}

/// `Animal.playEatingSound` after a feeding: the pig's eat sound (other animals have none).
pub fn play_eating_sound(cx: &mut MobCtx<'_>) {
    if Which::of(&cx.mob().species) == Which::Pig {
        pig::play_eating_sound(cx);
    }
}

/// `getDamageAfterMagicAbsorb`'s species part, after the living reductions: the witch's
/// resistance. `ctx` is the hurt entity's living context.
pub fn damage_after_magic(ctx: &dyn LivingCtx, source: &DamageSource, damage: f32) -> f32 {
    if ctx.entity_type() == "minecraft:witch" {
        witch::after_magic(ctx.entity_id(), source, damage)
    } else {
        damage
    }
}

/// The species part of `aiStep`: the chicken's flapping and egg, the zombie and skeleton
/// conversion trackers.
pub fn ai_step(cx: &mut MobCtx<'_>) {
    match Which::of(&cx.mob().species) {
        Which::Zombie => zombie::ai_step(cx),
        Which::Husk => husk::ai_step(cx),
        Which::Skeleton => skeleton::ai_step(cx),
        Which::Chicken => chicken::ai_step(cx),
        Which::Generic
        | Which::Cow
        | Which::Armadillo
        | Which::Creeper
        | Which::Spider
        | Which::CaveSpider
        | Which::Enderman
        | Which::Slime
        | Which::Witch
        | Which::Pig
        | Which::Sheep
        | Which::Squid
        | Which::GlowSquid
        | Which::Cod
        | Which::Salmon
        | Which::Pufferfish
        | Which::TropicalFish
        | Which::Bat => {}
    }
}

/// The species part of `actuallyHurt` after a hurt: `Animal`'s love reset, then the
/// armadillo's roll-up. Both come before a killing hurt's death sequence.
pub fn on_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    let which = Which::of(&cx.mob().species);
    if which.is_animal() {
        breeding::on_hurt(cx, source, outcome);
    }
    if which == Which::Armadillo {
        armadillo::on_hurt(cx, source, outcome);
    }
}

/// The species part of `hurtServer` once the living `hurtServer` returned, so after a killing
/// hurt's death sequence: the zombie's and husk's reinforcements.
pub fn after_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    match Which::of(&cx.mob().species) {
        Which::Zombie => zombie::on_hurt(cx, source, outcome),
        Which::Husk => husk::on_hurt(cx, source, outcome),
        _ => {}
    }
}

/// `setItemSlot`'s species part: the skeleton's `reassessWeaponGoal`.
pub fn on_equip(ai: Option<&mut MobAi>, cx: &mut MobCtx<'_>, slot: EquipmentSlot) {
    if Which::of(&cx.mob().species) == Which::Skeleton {
        skeleton::on_equip(ai, cx, slot);
    }
}

/// `mobInteract`: milking and brushing, else the breeding core for animals.
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    let which = Which::of(&cx.mob().species);
    let result = match which {
        Which::Cow => cow::interact(cx, player, hand),
        Which::Chicken => chicken::interact(cx, player, hand),
        Which::Armadillo => armadillo::interact(cx, player, hand),
        Which::Pig => pig::interact(cx, player, hand),
        Which::Sheep => sheep::interact(cx, player, hand),
        Which::Generic
        | Which::Zombie
        | Which::Husk
        | Which::Skeleton
        | Which::Creeper
        | Which::Spider
        | Which::CaveSpider
        | Which::Enderman
        | Which::Slime
        | Which::Witch
        | Which::Squid
        | Which::GlowSquid
        | Which::Cod
        | Which::Salmon
        | Which::Pufferfish
        | Which::TropicalFish
        | Which::Bat => InteractionResult::Pass,
    };
    if result == InteractionResult::Pass && which.is_animal() {
        let bred = breeding::interact(cx, player, hand);
        // `interactOn` then tries the item on the mob: a dye on a sheep.
        if bred == InteractionResult::Pass && which == Which::Sheep {
            return sheep::dye(cx, player, hand);
        }
        return bred;
    }
    result
}

/// The mob's sound events (variants, babies, the scared armadillo).
pub fn sounds(mob: &Mob, type_id: i32) -> MobSoundSet {
    match Which::of(&mob.species) {
        Which::Zombie => zombie::sounds(mob, type_id),
        Which::Husk => husk::sounds(mob, type_id),
        Which::Skeleton => skeleton::sounds(mob, type_id),
        Which::Cow => cow::sounds(mob, type_id),
        Which::Chicken => chicken::sounds(mob, type_id),
        Which::Armadillo => armadillo::sounds(mob, type_id),
        Which::Witch => witch::sounds(mob, type_id),
        Which::Pig => pig::sounds(mob, type_id),
        Which::Sheep => sheep::sounds(mob, type_id),
        Which::Generic
        | Which::Creeper
        | Which::Spider
        | Which::CaveSpider
        | Which::Enderman
        | Which::Slime
        | Which::Squid
        | Which::GlowSquid
        | Which::Cod
        | Which::Salmon
        | Which::Pufferfish
        | Which::TropicalFish
        | Which::Bat => MobSoundSet::default(),
    }
}

/// `isFood`: whether `item` is food for mobs of type `type_id`.
pub fn is_food(type_id: i32, item: ItemId) -> bool {
    match crate::entity::types::type_name(type_id) {
        Some("minecraft:cow") => cow::is_food(item),
        Some("minecraft:chicken") => chicken::is_food(item),
        Some("minecraft:armadillo") => armadillo::is_food(item),
        Some("minecraft:pig") => pig::is_food(item),
        Some("minecraft:sheep") => sheep::is_food(item),
        _ => false,
    }
}

/// `getBaseExperienceReward`: Monster, Animal, the baby zombie, the chicken jockey.
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    match Which::of(&cx.mob().species) {
        Which::Zombie => zombie::experience_reward(cx),
        Which::Husk => husk::experience_reward(cx),
        Which::Skeleton => skeleton::experience_reward(cx),
        Which::Cow => cow::experience_reward(cx),
        Which::Chicken => chicken::experience_reward(cx),
        Which::Armadillo => armadillo::experience_reward(cx),
        Which::Witch => witch::experience_reward(cx),
        Which::Pig => pig::experience_reward(cx),
        Which::Sheep => sheep::experience_reward(cx),
        Which::Generic
        | Which::Creeper
        | Which::Spider
        | Which::CaveSpider
        | Which::Enderman
        | Which::Slime
        | Which::Squid
        | Which::GlowSquid
        | Which::Cod
        | Which::Salmon
        | Which::Pufferfish
        | Which::TropicalFish
        | Which::Bat => 0,
    }
}

/// `canFallInLove`: animals through the breeding core.
pub fn can_fall_in_love(mob: &Mob) -> bool {
    Which::of(&mob.species).is_animal() && breeding::can_fall_in_love(mob)
}

/// `getMaxHeadYRot`: 75, the armadillo's own.
pub fn max_head_yaw(mob: &Mob) -> f32 {
    match Which::of(&mob.species) {
        Which::Armadillo => armadillo::max_head_yaw(mob),
        _ => DEFAULT_MAX_HEAD_YAW,
    }
}

/// `performRangedAttack(target, power)`: the skeleton's shot, the witch's potion; other mobs
/// do nothing.
pub fn perform_ranged_attack(cx: &mut AiCx<'_, '_>, target: EntityRef, power: f32) {
    match Which::of(&cx.mob.mob().species) {
        Which::Skeleton => skeleton::perform_ranged_attack(cx, target, power),
        Which::Witch => {
            let _ = witch::perform_ranged_attack(cx, target, power);
        }
        _ => {}
    }
}
