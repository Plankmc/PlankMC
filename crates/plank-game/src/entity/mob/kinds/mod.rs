//! Species wiring (M11a design §3.6): dispatches each species hook to its kind file (ZS:
//! [`zombie`], [`husk`], [`skeleton`]; CC: [`cow`], [`chicken`], [`armadillo`]), with the
//! generic `Mob` and `Animal` parts (the breeding core) around them. This file is SK's; the
//! kind files are their owners'.

pub mod armadillo;
pub mod chicken;
pub mod cow;
pub mod enderman;
pub mod husk;
pub mod skeleton;
pub mod slime;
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
        Which::Enderman => enderman::register_goals(ai, type_id),
        Which::Slime => slime::register_goals(ai, type_id),
        Which::Generic
        | Which::Creeper
        | Which::Spider
        | Which::CaveSpider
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

/// `customServerAiStep`: the armadillo's brain, activity and scute timer, then `Animal`'s
/// love clear.
pub fn custom_server_ai_step(cx: &mut AiCx<'_, '_>, brain: Option<&mut Brain>) {
    let which = Which::of(&cx.mob.mob().species);
    if which == Which::Armadillo {
        armadillo::custom_server_ai_step(cx, brain);
    }
    if which == Which::Enderman {
        enderman::custom_server_ai_step(cx);
    }
    if which.is_animal() {
        breeding::custom_server_ai_step(cx);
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
        Which::Slime => slime::ai_step(cx),
        Which::Generic
        | Which::Cow
        | Which::Armadillo
        | Which::Creeper
        | Which::Spider
        | Which::CaveSpider
        | Which::Enderman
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
        Which::Enderman => enderman::after_hurt(cx, source, outcome),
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
        | Which::Pig
        | Which::Sheep
        | Which::Squid
        | Which::GlowSquid
        | Which::Cod
        | Which::Salmon
        | Which::Pufferfish
        | Which::TropicalFish
        | Which::Bat => InteractionResult::Pass,
    };
    if result == InteractionResult::Pass && which.is_animal() {
        return breeding::interact(cx, player, hand);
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
        Which::Enderman => enderman::sounds(mob, type_id),
        Which::Slime => slime::sounds(mob, type_id),
        Which::Generic
        | Which::Creeper
        | Which::Spider
        | Which::CaveSpider
        | Which::Witch
        | Which::Pig
        | Which::Sheep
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
        Which::Enderman | Which::Slime => super::drops::base_experience_reward(cx),
        Which::Generic
        | Which::Creeper
        | Which::Spider
        | Which::CaveSpider
        | Which::Witch
        | Which::Pig
        | Which::Sheep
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

/// `performRangedAttack(target, power)`: the skeleton's shot; other mobs do nothing.
pub fn perform_ranged_attack(cx: &mut AiCx<'_, '_>, target: EntityRef, power: f32) {
    if Which::of(&cx.mob.mob().species) == Which::Skeleton {
        skeleton::perform_ranged_attack(cx, target, power);
    }
}

// =============================================================================================
// M11b ES: the enderman's and the slime's hooks into the shared mob code
// =============================================================================================

/// `AbstractCubeMob.tick`'s part before the living tick (the squish step) of the stored mob
/// `id`.
pub fn before_tick(world: &mut dyn crate::world::BlockWorld, id: i32) {
    slime::before_tick(world, id);
}

/// `AbstractCubeMob.tick`'s part after the living tick (the landing squish) of the stored mob
/// `id`.
pub fn after_tick(
    world: &mut dyn crate::world::BlockWorld,
    players: &mut dyn crate::entity::players::PlayerPort,
    id: i32,
) {
    slime::after_tick(world, players, id);
}

/// The species' part of `aiStep` before `LivingEntity.aiStep` (the enderman's).
pub fn before_ai_step(cx: &mut MobCtx<'_>) {
    if Which::of(&cx.mob().species) == Which::Enderman {
        enderman::before_ai_step(cx);
    }
}

/// `LivingEntity.aiStep`'s tail for a water-sensitive mob (`isSensitiveToWater`: the
/// enderman): 1 drown damage in water or rain.
pub fn hurt_by_water(cx: &mut MobCtx<'_>) {
    if Which::of(&cx.mob().species) == Which::Enderman {
        enderman::hurt_by_water(cx);
    }
}

/// The species' own move control (the slime's `CubeMobMoveControl`): whether it ran instead
/// of the default one.
pub fn move_control_tick(
    cx: &mut MobCtx<'_>,
    moves: &mut crate::entity::ai::control::MoveControl,
    jump: &mut crate::entity::ai::control::JumpControl,
) -> bool {
    if Which::of(&cx.mob().species) == Which::Slime {
        slime::move_control_tick(cx, moves, jump);
        return true;
    }
    false
}

/// The species' `hurtServer` part before the living one (the enderman's projectile and potion
/// evasion): `Some` answers the hurt without the living pipeline.
pub fn before_hurt(
    world: &mut dyn crate::world::BlockWorld,
    id: i32,
    source: &DamageSource,
    amount: f32,
) -> Option<HurtOutcome> {
    let entity = world.context_ref().entities.get(id)?;
    match &entity.kind {
        crate::entity::EntityKind::Mob(mob) if matches!(mob.species, Species::Enderman(_)) => {
            enderman::before_hurt(world, id, source, amount)
        }
        _ => None,
    }
}

/// The species' part of `remove` (the dying slime's split), before the record leaves.
pub fn before_remove(world: &mut dyn crate::world::BlockWorld, id: i32) {
    let is_slime = matches!(
        world.context_ref().entities.get(id).map(|e| &e.kind),
        Some(crate::entity::EntityKind::Mob(mob)) if matches!(mob.species, Species::Slime(_))
    );
    if is_slime {
        slime::split_on_remove(world, id);
    }
}

/// The species' part of `setTarget` once the target changed (the enderman's).
pub fn on_target_set(cx: &mut MobCtx<'_>) {
    if cx.entity().is_some() && Which::of(&cx.mob().species) == Which::Enderman {
        enderman::on_target_set(cx);
    }
}
