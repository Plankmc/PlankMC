//! `minecraft:spider` (M11b CS, research `m11b-species.md`): goals, wall climbing, daylight
//! targeting, the poison immunity and the spider's `finalizeSpawn` effect.
//!
//! **Goals** ([`register_goals`], insertion order; the cave spider's too): float 1, avoid
//! armadillos that are not scared 2 (6 blocks, 1.0 / 1.2), leap at the target 3 (0.4), the
//! spider's melee 4 (1.0, following unseen targets; not while carrying a passenger; in the
//! light `E.nextInt(100) == 0` forgets the target), water-avoiding stroll 5 (0.8), look at
//! players within 8 (6), random look 6; targets hurt-by 1, then the nearest player 2 and iron
//! golem 3 only in the dark (light magic value below 0.5, before the interval draw). The
//! navigation is the wall climber's ([`crate::entity::ai::navigation`]).
//!
//! **Climbing** ([`tick`], after the living tick): the climbing bit of the synched
//! `DATA_FLAGS_ID` follows the last move's horizontal collision, and `onClimbable` is that bit
//! alone ([`climbable_override`]: the travel climbs, and a climbing spider is not pushable).
//!
//! **Effects**: poison never affects a spider or a cave spider ([`can_be_affected`], Paper's
//! default `spiders-immune-to-poison-effect`); cobwebs do not slow them ([`ignores_cobweb`]).
//!
//! **`finalizeSpawn`** (in [`super::super::spawn`]): `Mob`'s part, then from `L` the skeleton
//! jockey roll `nextInt(100) == 0` (a skeleton is constructed and finalized with the spider's
//! reason for its draws; mounting it is the mount seam's), then for a group without data, on
//! hard, `nextFloat() < 0.1 × special multiplier` picks an effect with `nextInt(5)` (0–1
//! speed, 2 strength, 3 regeneration, 4 invisibility) that every spider of the group gets
//! forever ([`random_effect`]). A cave spider draws nothing.

use super::super::sounds::{MobSoundSet, sound_id};
use super::super::species::Species;
use super::super::{Mob, MobCtx};
use crate::entity::ai::MobAi;
use crate::entity::ai::goal::GoalKind;
use crate::entity::ai::goal::combat::{LeapAtTargetGoal, MeleeAttackGoal, MeleeKind};
use crate::entity::ai::goal::look::{LookAtPlayerGoal, RandomLookAroundGoal};
use crate::entity::ai::goal::movement::{
    AvoidEntityGoal, AvoidPredicate, FloatGoal, RandomStrollGoal,
};
use crate::entity::ai::goal::target::{EntityClass, HurtByTargetGoal, NearestAttackableTargetGoal};
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::{Entity, EntityKind};
use crate::world::BlockWorld;

/// `registerGoals` of the spider and the cave spider (see the module documentation).
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    let _ = type_id;
    let float = FloatGoal::new(&mut ai.navigation);
    let armadillo =
        EntityClass::Exact(crate::entity::types::type_id("minecraft:armadillo").unwrap_or(-1));
    let goals = &mut ai.goals;
    goals.add(1, GoalKind::Float(float));
    goals.add(
        2,
        GoalKind::AvoidEntity(
            AvoidEntityGoal::new(armadillo, 6.0, 1.0, 1.2)
                .with_predicate(AvoidPredicate::NotScaredArmadillo),
        ),
    );
    goals.add(3, GoalKind::LeapAtTarget(LeapAtTargetGoal::new(0.4)));
    goals.add(
        4,
        GoalKind::MeleeAttack(MeleeAttackGoal::new(MeleeKind::Spider, 1.0, true)),
    );
    goals.add(
        5,
        GoalKind::RandomStroll(RandomStrollGoal::water_avoiding(0.8)),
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
        GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::spider(EntityClass::Player)),
    );
    targets.add(
        3,
        GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::spider(
            EntityClass::IronGolem,
        )),
    );
}

/// `getLightLevelDependentMagicValue` of the mob in `cx`: the light at its eyes' block (0 when
/// that column is not loaded), lifted by the dimension's ambient light.
pub fn light_magic_value(cx: &MobCtx<'_>) -> f32 {
    let pos = cx.base().pos;
    let eye = cx.eye_pos();
    #[allow(clippy::cast_possible_truncation, reason = "Java's floor to int")]
    let block = plank_types::BlockPos::new(
        pos.x.floor() as i32,
        eye.y.floor() as i32,
        pos.z.floor() as i32,
    );
    let world = cx.world.as_dyn();
    if !world.is_loaded(cx.base().block_pos()) {
        return 0.0;
    }
    crate::environment::attributes::light_level_dependent_magic_value(
        crate::world::light::max_local_raw_brightness(world, block),
        crate::environment::attributes::ambient_light(cx.environment().dimension),
    )
}

/// `Spider.tick`'s own part, after the living tick: `setClimbing(horizontalCollision)`.
pub fn tick(world: &mut dyn BlockWorld, id: i32) {
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    let collided = entity.base.horizontal_collision;
    let type_id = entity.base.type_id;
    let EntityKind::Mob(mob) = &mut entity.kind else {
        return;
    };
    let Some(data) = mob.species.spider_mut() else {
        return;
    };
    if collided {
        data.flags |= 1;
    } else {
        data.flags &= !1;
    }
    let flags = data.flags;
    sync(type_id, flags, &mut entity.base.data);
}

/// Writes a spider's synched flags (`DATA_FLAGS_ID`) into `synched`; 0 is left unset.
pub fn sync(type_id: i32, flags: u8, synched: &mut SynchedData) {
    let Some(slot) = index(type_id, "DATA_FLAGS_ID") else {
        return;
    };
    if flags == 0 {
        synched.reset(slot);
    } else {
        synched.set(slot, DataValue::Byte(flags));
    }
}

/// The `onClimbable` overrides, which replace the block test: a spider's or cave spider's
/// climbing bit, and `false` for `AbstractHorse` (the horses, donkeys, llamas and camels),
/// the happy ghast, the ghast and the phantom; `None` for every other mob.
pub fn climbable_override(mob: &Mob) -> Option<bool> {
    if super::abstract_horse::with_horse(mob, |_| ()).is_some()
        || super::camel::state(mob).is_some()
        || super::happy_ghast::is_happy_ghast(&mob.species)
        || matches!(mob.species, Species::Ghast(_) | Species::Phantom(_))
    {
        return Some(false);
    }
    mob.species.spider().map(|data| data.climbing())
}

/// [`climbable_override`] of the stored entity `entity`.
pub fn entity_climbable_override(entity: &Entity) -> Option<bool> {
    match &entity.kind {
        EntityKind::Mob(mob) => climbable_override(mob),
        _ => None,
    }
}

/// Whether the entity type `type_name` is a spider or a cave spider.
fn is_spider_type(type_name: &str) -> bool {
    matches!(type_name, "minecraft:spider" | "minecraft:cave_spider")
}

/// `canBeAffected`'s spider part: poison never affects a spider (Paper's default).
pub fn can_be_affected(type_name: &str, effect: u32) -> bool {
    !(is_spider_type(type_name)
        && crate::living::effects::effect_name(effect) == "minecraft:poison")
}

/// `makeStuckInBlock`: cobwebs do not hold a spider or a cave spider.
pub fn ignores_cobweb(type_id: i32) -> bool {
    crate::entity::types::type_name(type_id).is_some_and(is_spider_type)
}

/// `SpiderEffectsGroupData.setRandomEffect`: the effect for `selection` (`nextInt(5)`).
pub const fn random_effect(selection: i32) -> &'static str {
    match selection {
        0 | 1 => "minecraft:speed",
        2 => "minecraft:strength",
        3 => "minecraft:regeneration",
        _ => "minecraft:invisibility",
    }
}

/// The mob's sound events (the cave spider's too).
pub fn sounds(mob: &Mob, type_id: i32) -> MobSoundSet {
    let _ = (mob, type_id);
    MobSoundSet {
        ambient: sound_id("minecraft:entity.spider.ambient"),
        hurt: sound_id("minecraft:entity.spider.hurt"),
        death: sound_id("minecraft:entity.spider.death"),
        step: sound_id("minecraft:entity.spider.step"),
    }
}

/// `getBaseExperienceReward`: a monster's 5 plus the worn items.
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    super::super::drops::base_experience_reward(cx)
}

/// Whether the record is a spider or a cave spider.
pub const fn is_spider(mob: &Mob) -> bool {
    matches!(mob.species, Species::Spider(_) | Species::CaveSpider(_))
}

#[cfg(test)]
mod tests;
