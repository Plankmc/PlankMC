//! Species wiring (M11a design §3.6): dispatches each species hook to its kind file (ZS:
//! [`zombie`], [`husk`], [`skeleton`]; CC: [`cow`], [`chicken`], [`armadillo`]; M11b CS:
//! [`creeper`], [`spider`], [`cave_spider`]; ES: [`enderman`], [`slime`]; BJ: [`bat`]; FI:
//! [`fish`], [`cod`], [`salmon`], [`pufferfish`], [`tropical_fish`]; AQ: [`squid`],
//! [`glow_squid`]; WPS: [`witch`], [`pig`], [`sheep`]), with the generic `Mob` and `Animal` parts
//! (the breeding core) around them. This file is SK's; the kind files are their owners'.

pub mod armadillo;
pub mod bat;
pub mod cave_spider;
pub mod chicken;
pub mod cod;
pub mod cow;
pub mod creeper;
pub mod enderman;
pub mod fish;
pub mod glow_squid;
pub mod husk;
pub mod pig;
pub mod pufferfish;
pub mod salmon;
pub mod sheep;
pub mod skeleton;
pub mod slime;
pub mod spider;
pub mod squid;
pub mod tropical_fish;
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
use crate::entity::ai::control::MoveControl;
use crate::entity::ai::{AiCx, MobAi};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;
use crate::living::LivingCtx;
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;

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
        Which::Creeper => creeper::register_goals(ai, type_id),
        Which::Spider => spider::register_goals(ai, type_id),
        Which::CaveSpider => cave_spider::register_goals(ai, type_id),
        Which::Cod => cod::register_goals(ai),
        Which::Salmon => salmon::register_goals(ai),
        Which::Pufferfish => pufferfish::register_goals(ai),
        Which::TropicalFish => tropical_fish::register_goals(ai),
        Which::Squid | Which::GlowSquid => squid::register_goals(ai),
        Which::Witch => witch::register_goals(ai, type_id),
        Which::Pig => pig::register_goals(ai, type_id),
        Which::Sheep => sheep::register_goals(ai, type_id),
        Which::Generic | Which::Bat => {}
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
    if which == Which::Bat {
        bat::custom_server_ai_step(cx);
    }
    if which.is_animal() {
        breeding::custom_server_ai_step(cx);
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
        Which::Slime => slime::ai_step(cx),
        Which::Pufferfish => pufferfish::ai_step(cx),
        Which::Squid => squid::ai_step(cx),
        Which::GlowSquid => glow_squid::ai_step(cx),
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
        | Which::Cod
        | Which::Salmon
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
/// hurt's death sequence: the zombie's and husk's reinforcements, the squids' ink and the glow
/// squid's darkness.
pub fn after_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    match Which::of(&cx.mob().species) {
        Which::Zombie => zombie::on_hurt(cx, source, outcome),
        Which::Husk => husk::on_hurt(cx, source, outcome),
        Which::Enderman => enderman::after_hurt(cx, source, outcome),
        Which::Squid => squid::after_hurt(cx, source, outcome),
        Which::GlowSquid => glow_squid::after_hurt(cx, source, outcome),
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
        Which::Creeper => creeper::interact(cx, player, hand),
        Which::Cod | Which::Salmon | Which::Pufferfish | Which::TropicalFish => {
            fish::bucket_pickup(cx, player, hand)
        }
        Which::Pig => pig::interact(cx, player, hand),
        Which::Sheep => sheep::interact(cx, player, hand),
        Which::Generic
        | Which::Zombie
        | Which::Husk
        | Which::Skeleton
        | Which::Spider
        | Which::CaveSpider
        | Which::Enderman
        | Which::Slime
        | Which::Witch
        | Which::Squid
        | Which::GlowSquid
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
        Which::Enderman => enderman::sounds(mob, type_id),
        Which::Slime => slime::sounds(mob, type_id),
        Which::Creeper => creeper::sounds(mob, type_id),
        Which::Spider => spider::sounds(mob, type_id),
        Which::CaveSpider => cave_spider::sounds(mob, type_id),
        Which::Bat => bat::sounds(mob, type_id),
        Which::Cod => cod::sounds(mob, type_id),
        Which::Salmon => salmon::sounds(mob, type_id),
        Which::Pufferfish => pufferfish::sounds(mob, type_id),
        Which::TropicalFish => tropical_fish::sounds(mob, type_id),
        Which::Witch => witch::sounds(mob, type_id),
        Which::Pig => pig::sounds(mob, type_id),
        Which::Sheep => sheep::sounds(mob, type_id),
        Which::Generic | Which::Squid | Which::GlowSquid => MobSoundSet::default(),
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
        Which::Enderman | Which::Slime => super::drops::base_experience_reward(cx),
        Which::Creeper => creeper::experience_reward(cx),
        Which::Spider => spider::experience_reward(cx),
        Which::CaveSpider => cave_spider::experience_reward(cx),
        Which::Cod | Which::Salmon | Which::Pufferfish | Which::TropicalFish => {
            super::drops::base_experience_reward(cx)
        }
        Which::Squid | Which::GlowSquid => squid::experience_reward(cx),
        Which::Witch => witch::experience_reward(cx),
        Which::Pig => pig::experience_reward(cx),
        Which::Sheep => sheep::experience_reward(cx),
        Which::Generic | Which::Bat => 0,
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

// =============================================================================================
// M11b species hooks into the shared mob code (one dispatch per hook point)
// =============================================================================================

/// The species of the mob in `cx`, `None` once it left the store.
fn stored_which(cx: &MobCtx<'_>) -> Option<Which> {
    match &cx.entity()?.kind {
        crate::entity::EntityKind::Mob(mob) => Some(Which::of(&mob.species)),
        _ => None,
    }
}

/// The species part of `tick` before the living tick: `Creeper.tick`'s swell and explosion,
/// `AbstractCubeMob.tick`'s squish step, the pufferfish's puff. `true` when the mob left the
/// level (the rest of its tick is skipped).
pub fn pre_tick(cx: &mut MobCtx<'_>) -> bool {
    match stored_which(cx) {
        Some(Which::Creeper) => creeper::tick(cx),
        Some(Which::Slime) => {
            slime::before_tick(cx.world, cx.id);
            false
        }
        Some(Which::Pufferfish) => {
            pufferfish::pre_tick(cx);
            false
        }
        _ => false,
    }
}

/// The species part of `tick` after the living tick: `Spider.tick`'s climbing flag,
/// `AbstractCubeMob.tick`'s landing squish, `Bat.tick`'s tail, a schooling fish's school
/// check.
pub fn post_tick(cx: &mut MobCtx<'_>) {
    match stored_which(cx) {
        Some(Which::Spider | Which::CaveSpider) => spider::tick(cx.world, cx.id),
        Some(Which::Slime) => slime::after_tick(cx.world, cx.players, cx.id),
        Some(Which::Bat) => bat::after_tick(cx.world, cx.id),
        Some(Which::Cod | Which::Salmon | Which::Pufferfish | Which::TropicalFish) => {
            fish::post_tick(cx.world, cx.id);
        }
        _ => {}
    }
}

/// The species part of `baseTick` after the mob's, with `pre_tick_air` the air before the base
/// tick and `in_water` its `wasTouchingWater`: the fish's `WaterAnimal.handleAirSupply`, the
/// squids' `AgeableWaterCreature` one.
pub fn after_base_tick(world: &mut dyn BlockWorld, id: i32, pre_tick_air: i32, in_water: bool) {
    let (fish, squid) = match world.context_ref().entities.get(id).map(|e| &e.kind) {
        Some(crate::entity::EntityKind::Mob(mob)) => (
            fish::is_fish(&mob.species),
            mob.species.is_ageable_water_creature(),
        ),
        _ => (false, false),
    };
    if fish {
        fish::handle_air_supply(world, id, pre_tick_air);
    } else if squid {
        squid::handle_air_supply(world, id, pre_tick_air, in_water);
    }
}

/// The species' part of `aiStep` before `LivingEntity.aiStep`: the enderman's, the witch's
/// drinking, particles and no-action time, the fish's flop, then `Monster.aiStep`'s
/// `updateNoActionTime` (a monster whose light-dependent value is above 0.5 idles two more
/// ticks; the witch, a raider, always adds 2 in its own step).
pub fn pre_ai_step(cx: &mut MobCtx<'_>) {
    let which = Which::of(&cx.mob().species);
    match which {
        Which::Enderman => enderman::before_ai_step(cx),
        Which::Witch => witch::ai_step_pre(cx),
        _ if fish::is_fish(&cx.mob().species) => fish::flop(cx),
        _ => {}
    }
    let monster = matches!(
        which,
        Which::Zombie
            | Which::Husk
            | Which::Skeleton
            | Which::Creeper
            | Which::Spider
            | Which::CaveSpider
            | Which::Enderman
    );
    if monster && cx.entity().is_some() && spider::light_magic_value(cx) > 0.5 {
        let body = &mut cx.mob_mut().mob.body;
        body.no_action_time = body.no_action_time.wrapping_add(2);
    }
}

/// `LivingEntity.aiStep`'s tail for a water-sensitive mob (`isSensitiveToWater`: the
/// enderman): 1 drown damage in water or rain.
pub fn hurt_by_water(cx: &mut MobCtx<'_>) {
    if Which::of(&cx.mob().species) == Which::Enderman {
        enderman::hurt_by_water(cx);
    }
}

/// The species' own move control (the slime's `CubeMobMoveControl`, the fish's), with the
/// navigation's `isDone` before it: whether it ran instead of the default one.
pub fn move_control_tick(
    cx: &mut MobCtx<'_>,
    moves: &mut MoveControl,
    jump: &mut crate::entity::ai::control::JumpControl,
    nav_done: bool,
) -> bool {
    let species = &cx.mob().species;
    if Which::of(species) == Which::Slime {
        slime::move_control_tick(cx, moves, jump);
        return true;
    }
    if fish::is_fish(species) {
        fish::move_control_tick(moves, cx, nav_done);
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

/// The species part of `causeFallDamage` after the living fall damage of a landing from
/// `distance` (the creeper's fuse).
pub fn on_fall(cx: &mut MobCtx<'_>, distance: f64) {
    if stored_which(cx) == Some(Which::Creeper) {
        creeper::on_fall(cx, distance);
    }
}

/// The constructor's species draws from `E` after the goals (a schooling fish's flock follow
/// delay).
pub fn constructor_draws(species: &Species, ai: &mut MobAi, e: &mut JavaRandom) {
    if species.school().is_some() {
        fish::constructor_draws(ai, e);
    }
}

/// `getMaxSpawnClusterSize`: the fish's, else the mob's 4.
pub fn max_spawn_cluster_size(species: &Species) -> i32 {
    fish::max_spawn_cluster_size(species).unwrap_or(4)
}

/// `isMaxGroupSizeReached(groupSize)`: a rare tropical fish's group ends; never otherwise.
pub fn is_max_group_size_reached(species: &Species, group_size: i32) -> bool {
    let _ = group_size;
    fish::is_max_group_size_reached(species)
}

/// Whether the species overrides `travel` ([`travel`]).
pub fn overrides_travel(mob: &Mob) -> bool {
    matches!(Which::of(&mob.species), Which::Squid | Which::GlowSquid)
}

/// The species' own `travel` of the stored mob `id` (the squids': [`squid::travel`]); the
/// landing with a fall it made.
pub fn travel(
    world: &mut dyn crate::world::BlockWorld,
    id: i32,
) -> Option<crate::entity::physics::movement::Landing> {
    squid::travel(world, id)
}
