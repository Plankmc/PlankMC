//! `minecraft:witch` (M11b WPS): goals, drinking, the potion throw and the damage resistance.
//!
//! **Goals** (insertion order): float 1, ranged attack 1.0 every 60 ticks within 10 blocks
//! (2), water-avoiding stroll 1.0 (2), look at players within 8 (3), random look around (3);
//! targets: hurt by (ignoring raiders) 1, the raid healing goal 2, players (interval 10, must
//! see) 3 ([`crate::entity::ai::goal::raider`]). The raider and patrol goals that
//! `PatrollingMonster` and `Raider` register first (M11c1 IP: long-distance patrol, obtain
//! banner, pathfind to raid, move through village, celebrate) come before them; without raids
//! only the patrol goal can start (a witch with a patrol target), and none draws in `canUse`.
//!
//! **`aiStep`** ([`ai_step_pre`], at the start of the mob's `aiStep`, before `serverAiStep`):
//! the healing goal's cooldown counts down and the player goal may attack while it is at or
//! below 0 (always, without raids). Then, for a witch that is drinking, the drink time counts
//! down and at its end the hand is emptied, Paper's `entity.witch_consume_potion` hook runs
//! for a potion (a cancel drinks nothing), the potion's effects are added and the drinking
//! slowdown goes. A witch that is not drinking draws from `E`, stopping at the first match:
//! `< 0.15` with its eyes in water and no water breathing (water breathing), `< 0.15` burning
//! or last hurt by fire within 40 ticks and no fire resistance (fire resistance), `< 0.05`
//! hurt (healing), `< 0.5` with a target farther than 11 blocks and no speed (swiftness). A
//! chosen potion goes through Paper's `entity.witch_ready_potion` hook (a cancel drinks an
//! empty hand for 0 ticks), into the main hand, the drink time is the item's use duration (32
//! ticks), `entity.witch.drink` plays unless silent (pitch `0.8 + E.nextFloat() × 0.4`), and
//! the `drinking` modifier (−0.25 speed) is applied. Last, `E.nextFloat() < 7.5E-4` raises
//! entity event 15 (the witch particles), and `Raider`'s no-action time grows by 2.
//!
//! **The throw** ([`perform_ranged_attack`], not while drinking): aimed at the target's
//! position plus its motion, at its eyes minus 1.1; a raider target gets healing (health at or
//! below 4) or regeneration and the witch drops its target; else slowness from 8 blocks without
//! slowness, poison at 8 health or more without poison, weakness within 3 blocks without
//! weakness when `E.nextFloat() < 0.25`, otherwise harming. Paper's `entity.witch_throw_potion`
//! hook may cancel the throw and its sound. The splash potion starts at the eyes minus 0.1, is
//! shot along the aim raised by a fifth of the horizontal distance with power 0.45 within 2
//! blocks (0.75 beyond) and uncertainty 8 (`projectile.launch` may cancel its add); then
//! `entity.witch.throw` plays unless silent (pitch `0.8 + E.nextFloat() × 0.4`).
//!
//! **Resistance** ([`after_magic`]): after the living reductions, its own damage is 0 and the
//! `#witch_resistant_to` damage types deal 15%.
//!
//! **`finalizeSpawn`** (in [`super::super::spawn`]): `CanJoinRaid` unless a natural spawn, then
//! `PatrollingMonster`'s leader roll `L.nextFloat() < 0.06` (a witch never leads), then the mob
//! part.

use plank_items::components::equippable::EquipmentSlot;
use plank_items::components::potion::PotionContents;
use plank_items::components::{ComponentType, ComponentValue};
use plank_items::registry::Ref;
use plank_items::{ItemId, ItemStack};
use plank_types::Vec3;

use super::super::sounds::{MobSoundSet, sound_id};
use super::super::species::{Species, WitchData};
use super::super::{Mob, MobCtx};
use crate::attribute::{AttributeModifier, Operation};
use crate::entity::ai::goal::GoalKind;
use crate::entity::ai::goal::look::{LookAtPlayerGoal, RandomLookAroundGoal};
use crate::entity::ai::goal::movement::{FloatGoal, RandomStrollGoal};
use crate::entity::ai::goal::raider::{
    NearestAttackableWitchTargetGoal, NearestHealableRaiderTargetGoal,
};
use crate::entity::ai::goal::ranged::RangedAttackGoal;
use crate::entity::ai::goal::target::{
    EntityClass, HurtByTargetGoal, NearestAttackableTargetGoal, TargetSelector,
};
use crate::entity::ai::{AiCx, MobAi};
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::{EntityKind, EntityRef};
use crate::hooks::{ItemRef, ProjectileLaunch, TargetReason, WitchPotion, WitchThrowPotion};
use crate::living::damage::DamageSource;
use crate::living::effects::{MobEffectInstance, effect_id};
use crate::world::game_event::{GameEvent, GameEventContext};

/// The drinking modifier's id.
pub const DRINKING_MODIFIER: &str = "minecraft:drinking";
/// `minecraft:movement_speed`.
const MOVEMENT_SPEED: &str = "minecraft:movement_speed";
/// Entity event 15: the witch's particles.
pub const WITCH_PARTICLES_EVENT: i8 = 15;
/// `rangedAttackUncertainty`.
const UNCERTAINTY: f32 = 8.0;

/// `registerGoals` (see the module documentation).
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    let _ = type_id;
    // M11c1 IP: `PatrollingMonster`'s and `Raider`'s goals first.
    crate::entity::ai::goal::raider::register_raider_goals(ai);
    let float = FloatGoal::new(&mut ai.navigation);
    let goals = &mut ai.goals;
    goals.add(1, GoalKind::Float(float));
    goals.add(
        2,
        GoalKind::RangedAttack(RangedAttackGoal::new(1.0, 60, 10.0)),
    );
    goals.add(
        2,
        GoalKind::RandomStroll(RandomStrollGoal::water_avoiding(1.0)),
    );
    goals.add(
        3,
        GoalKind::LookAtPlayer(LookAtPlayerGoal::new(EntityClass::Player, 8.0)),
    );
    goals.add(
        3,
        GoalKind::RandomLookAround(RandomLookAroundGoal::default()),
    );
    let targets = &mut ai.targets;
    targets.add(
        1,
        GoalKind::HurtByTarget(HurtByTargetGoal::new(vec![EntityClass::Raider])),
    );
    targets.add(
        2,
        GoalKind::HealableRaiderTarget(NearestHealableRaiderTargetGoal::default()),
    );
    targets.add(
        3,
        GoalKind::WitchAttackTarget(NearestAttackableWitchTargetGoal::new(
            NearestAttackableTargetGoal::new(
                EntityClass::Player,
                10,
                true,
                false,
                TargetSelector::None,
            ),
        )),
    );
}

/// The witch fields of the mob in `cx`.
fn witch(cx: &MobCtx<'_>) -> Option<WitchData> {
    match &cx.mob().species {
        Species::Witch(data) => Some(*data),
        _ => None,
    }
}

/// Changes the witch fields of the mob in `cx`, then writes the drinking flag.
fn update(cx: &mut MobCtx<'_>, f: impl FnOnce(&mut WitchData)) {
    let type_id = cx.type_id();
    let data = match &mut cx.mob_mut().species {
        Species::Witch(data) => {
            f(data);
            *data
        }
        _ => return,
    };
    sync_drinking(type_id, &data, &mut cx.base_mut().data);
}

/// Writes the synched `DATA_USING_ITEM` flag (false stays unset).
pub fn sync_drinking(type_id: i32, witch: &WitchData, data: &mut SynchedData) {
    let Some(slot) = index(type_id, "DATA_USING_ITEM") else {
        return;
    };
    if witch.drinking {
        data.set(slot, DataValue::Boolean(true));
    } else {
        data.reset(slot);
    }
}

/// Whether the mob in `cx` has the effect `name`.
fn has_effect(cx: &MobCtx<'_>, name: &str) -> bool {
    cx.mob().living.effects.has(effect_id(name))
}

/// One `potion` item of base potion `potion` (`PotionContents.createItemStack`).
pub fn potion_stack(item: &str, potion: &str) -> ItemStack {
    let Some(id) = ItemId::from_name(item) else {
        return ItemStack::EMPTY;
    };
    let mut stack = ItemStack::of(id, 1);
    if let Some(potion) = Ref::from_name(potion) {
        stack.set(
            ComponentType::POTION_CONTENTS,
            ComponentValue::PotionContents(std::sync::Arc::new(PotionContents {
                potion: Some(potion),
                ..PotionContents::default()
            })),
        );
    }
    stack
}

/// The base potion name of `stack`, if any.
fn base_potion(stack: &ItemStack) -> Option<&'static str> {
    let contents = crate::entity::projectile::potion::contents_of(stack);
    contents.potion.map(Ref::name)
}

/// The witch's part of `aiStep`, before the mob's own (see the module documentation).
pub fn ai_step_pre(cx: &mut MobCtx<'_>) {
    if !cx.is_alive() || cx.mob().living.is_dead_or_dying() {
        return;
    }
    let Some(state) = witch(cx) else {
        return;
    };
    let cooldown = state.heal_cooldown.wrapping_sub(1);
    update(cx, |witch| {
        witch.heal_cooldown = cooldown;
        witch.can_attack = cooldown <= 0;
    });
    if state.drinking {
        let left = state.using_time;
        update(cx, |witch| witch.using_time = left.wrapping_sub(1));
        if left <= 0 {
            finish_drinking(cx);
        }
    } else if let Some(potion) = choose_drink(cx) {
        start_drinking(cx, potion_stack("minecraft:potion", potion));
    }
    if cx.e().next_float() < 7.5e-4 {
        cx.entity_event(WITCH_PARTICLES_EVENT);
    }
    // `Raider.updateNoActionTime` (from `Monster.aiStep`).
    let body = &mut cx.mob_mut().mob.body;
    body.no_action_time = body.no_action_time.wrapping_add(2);
}

/// The drink a witch that is not drinking picks (four `E` rolls at most, see the module
/// documentation).
fn choose_drink(cx: &mut MobCtx<'_>) -> Option<&'static str> {
    // Every roll is drawn before its conditions, and a failed condition falls through to the
    // next roll.
    if cx.e().next_float() < 0.15
        && crate::entity::physics::fluid::eyes_in_water(cx.world.as_dyn(), EntityRef::Stored(cx.id))
        && !has_effect(cx, "minecraft:water_breathing")
    {
        return Some("minecraft:water_breathing");
    }
    if cx.e().next_float() < 0.15
        && (on_fire(cx) || hurt_by_fire(cx))
        && !has_effect(cx, "minecraft:fire_resistance")
    {
        return Some("minecraft:fire_resistance");
    }
    if cx.e().next_float() < 0.05 {
        let living = &cx.mob().living;
        #[allow(clippy::cast_possible_truncation, reason = "getMaxHealth is a float")]
        let max = living.attributes.value("minecraft:max_health") as f32;
        if living.health < max {
            return Some("minecraft:healing");
        }
    }
    if cx.e().next_float() < 0.5
        && let Some(target) = cx.target()
        && !has_effect(cx, "minecraft:speed")
        && cx.living(target).is_some_and(|facts| {
            crate::entity::ai::goal::target::dist_sqr(facts.pos, cx.base().pos) > 121.0
        })
    {
        return Some("minecraft:swiftness");
    }
    None
}

/// `isOnFire`.
fn on_fire(cx: &MobCtx<'_>) -> bool {
    cx.base().remaining_fire_ticks > 0
}

/// `getLastDamageSource()` within 40 ticks is `#is_fire`.
fn hurt_by_fire(cx: &MobCtx<'_>) -> bool {
    let now = cx.game_time();
    cx.mob()
        .living
        .last_damage
        .as_ref()
        .is_some_and(|(source, stamp)| now - stamp <= 40 && source.is_tagged("minecraft:is_fire"))
}

/// Paper's `setDrinkingPotion(potion)`: see the module documentation.
fn start_drinking(cx: &mut MobCtx<'_>, potion: ItemStack) {
    let event = WitchPotion {
        entity: cx.id,
        item: ItemRef::of(&potion),
        potion: base_potion(&potion),
    };
    let hooks = cx.hooks();
    let scope = cx.world.context_ref().hook_scope();
    let stack = if hooks
        .ask(|hooks| hooks.witch_ready_potion(scope, &event))
        .is_cancelled()
    {
        ItemStack::EMPTY
    } else {
        potion
    };
    let duration = crate::interaction::consume::use_duration(&stack).unwrap_or(0);
    cx.mob_mut()
        .mob
        .equipment
        .set(EquipmentSlot::Mainhand, stack);
    update(cx, |witch| {
        witch.using_time = duration;
        witch.drinking = true;
    });
    if !cx.base().silent {
        let pitch = 0.8 + cx.e().next_float() * 0.4;
        if let Some(sound) = sound_id("minecraft:entity.witch.drink") {
            cx.sound(sound, 1.0, pitch);
        }
    }
    let attributes = &mut cx.mob_mut().living.attributes;
    attributes.remove_modifier(MOVEMENT_SPEED, DRINKING_MODIFIER);
    attributes.add_modifier(
        MOVEMENT_SPEED,
        AttributeModifier::new(DRINKING_MODIFIER, -0.25, Operation::AddValue),
        false,
    );
}

/// The end of a drink: see the module documentation.
fn finish_drinking(cx: &mut MobCtx<'_>) {
    update(cx, |witch| witch.drinking = false);
    let stack = cx.mob().mob.equipment.get(EquipmentSlot::Mainhand).clone();
    cx.mob_mut()
        .mob
        .equipment
        .set(EquipmentSlot::Mainhand, ItemStack::EMPTY);
    if stack.item().name() == "minecraft:potion" {
        let event = WitchPotion {
            entity: cx.id,
            item: ItemRef::of(&stack),
            potion: base_potion(&stack),
        };
        let hooks = cx.hooks();
        let scope = cx.world.context_ref().hook_scope();
        let drink = !hooks
            .ask(|hooks| hooks.witch_consume_potion(scope, &event))
            .is_cancelled();
        if drink && stack.get(ComponentType::POTION_CONTENTS).is_some() {
            let contents = crate::entity::projectile::potion::contents_of(&stack);
            let scale = crate::entity::projectile::potion::duration_scale_of(&stack);
            let effects: Vec<MobEffectInstance> =
                crate::entity::projectile::potion::all_effects(&contents)
                    .into_iter()
                    .map(|effect| scaled(effect, scale))
                    .collect();
            super::super::living::with_living(cx.world, cx.id, |state, ctx| {
                for effect in effects {
                    crate::living::effects::add_effect(state, ctx, effect);
                }
            });
        }
    }
    cx.mob_mut()
        .living
        .attributes
        .remove_modifier(MOVEMENT_SPEED, DRINKING_MODIFIER);
    // `this.gameEvent(GameEvent.DRINK)` after the potion's effects.
    let position = cx.base().pos;
    cx.world.post_game_event(
        GameEvent::DRINK,
        position,
        &GameEventContext::of(EntityRef::Stored(cx.id)),
    );
}

/// `MobEffectInstance.withScaledDuration(scale)`: a finite, non-zero duration becomes
/// `max(floor(duration × scale), 1)`.
fn scaled(mut effect: MobEffectInstance, scale: f32) -> MobEffectInstance {
    if effect.duration != crate::living::effects::INFINITE_DURATION && effect.duration != 0 {
        #[allow(clippy::cast_precision_loss, reason = "vanilla's float product")]
        let product = effect.duration as f32 * scale;
        #[allow(clippy::cast_possible_truncation, reason = "Mth.floor")]
        let floored = product.floor() as i32;
        effect.duration = floored.max(1);
    }
    effect
}

/// What the witch reads about its target when it throws.
struct TargetFacts {
    pos: Vec3,
    eye_y: f64,
    motion: Vec3,
    health: f32,
    effects: Vec<u32>,
    raider: bool,
}

/// The facts of the living `target`, `None` when the level does not hold it.
fn target_facts(cx: &MobCtx<'_>, target: EntityRef) -> Option<TargetFacts> {
    let facts = cx.living(target)?;
    match target {
        EntityRef::Player(id) => {
            let living = cx.players.living(id)?;
            Some(TargetFacts {
                pos: facts.pos,
                eye_y: facts.eye_pos.y,
                motion: living.motion,
                health: living.health,
                effects: living.effects,
                raider: false,
            })
        }
        EntityRef::Stored(id) => {
            let entity = cx.world.context_ref().entities.get(id)?;
            let EntityKind::Mob(mob) = &entity.kind else {
                return None;
            };
            Some(TargetFacts {
                pos: entity.base.pos,
                eye_y: facts.eye_pos.y,
                motion: entity.base.motion,
                health: mob.living.health,
                effects: mob.living.effects.active.keys().copied().collect(),
                raider: super::super::tick::type_tagged(entity.base.type_id, "minecraft:raiders"),
            })
        }
    }
}

/// The splash potion a witch throws at a target with `facts` at horizontal distance `dist`
/// (see the module documentation); `E` is drawn only for the weakness roll.
fn choose_splash(cx: &mut AiCx<'_, '_>, facts: &TargetFacts, dist: f64) -> &'static str {
    let has = |name: &str| facts.effects.contains(&effect_id(name));
    if facts.raider {
        let potion = if facts.health <= 4.0 {
            "minecraft:healing"
        } else {
            "minecraft:regeneration"
        };
        cx.mob.set_target(None, TargetReason::Unknown);
        return potion;
    }
    if dist >= 8.0 && !has("minecraft:slowness") {
        return "minecraft:slowness";
    }
    if facts.health >= 8.0 && !has("minecraft:poison") {
        return "minecraft:poison";
    }
    if dist <= 3.0 && !has("minecraft:weakness") && cx.mob.e().next_float() < 0.25 {
        return "minecraft:weakness";
    }
    "minecraft:harming"
}

/// `performRangedAttack(target, power)`: the potion throw (see the module documentation).
/// The thrown potion's id, `None` when nothing was added.
pub fn perform_ranged_attack(cx: &mut AiCx<'_, '_>, target: EntityRef, power: f32) -> Option<i32> {
    let _ = power;
    if witch(cx.mob).is_none_or(|witch| witch.drinking) {
        return None;
    }
    let facts = target_facts(cx.mob, target)?;
    let pos = cx.mob.base().pos;
    let xd = facts.pos.x + facts.motion.x - pos.x;
    let yd = facts.eye_y - f64::from(1.1_f32) - pos.y;
    let zd = facts.pos.z + facts.motion.z - pos.z;
    let dist = (xd * xd + zd * zd).sqrt();
    let potion = choose_splash(cx, &facts, dist);
    let event = WitchThrowPotion {
        entity: cx.mob.id,
        target,
        potion,
    };
    let hooks = cx.mob.hooks();
    let scope = cx.mob.world.context_ref().hook_scope();
    if hooks
        .ask(|hooks| hooks.witch_throw_potion(scope, &event))
        .is_cancelled()
    {
        return None;
    }
    let stack = potion_stack("minecraft:splash_potion", potion);
    let eye = cx.mob.eye_pos();
    let start = Vec3::new(pos.x, eye.y - f64::from(0.1_f32), pos.z);
    let owner = cx.mob.base().uuid;
    let added = throw_splash(
        cx.mob,
        start,
        owner,
        &stack,
        Vec3::new(xd, yd + dist * 0.2, zd),
        dist,
    );
    if !cx.mob.base().silent {
        let pitch = 0.8 + cx.mob.e().next_float() * 0.4;
        if let Some(sound) = sound_id("minecraft:entity.witch.throw") {
            cx.mob.sound(sound, 1.0, pitch);
        }
    }
    added
}

/// `Projectile.spawnProjectileUsingShoot(ThrownSplashPotion::new, ...)`: the potion entity
/// (its UUID from `E`), the shot (three `E` triangles), Paper's `projectile.launch` hook, the
/// add.
fn throw_splash(
    cx: &mut MobCtx<'_>,
    start: Vec3,
    owner: u128,
    stack: &ItemStack,
    direction: Vec3,
    dist: f64,
) -> Option<i32> {
    let name = "minecraft:splash_potion";
    let mut entity = crate::interaction::shoot::fresh_projectile(cx.world, name, start, owner)?;
    if let Some(crate::entity::projectile::ProjectileKind::SplashPotion(thrown)) =
        crate::interaction::shoot::kind_mut(&mut entity)
    {
        thrown.stack = stack.clone();
    }
    let power = if dist <= 2.0 { 0.45 } else { 0.75 };
    crate::entity::projectile::shoot::shoot(
        &mut entity.base,
        &mut cx.world.context().entity_random,
        direction,
        power,
        UNCERTAINTY,
    );
    let launch = ProjectileLaunch {
        projectile: entity.base.id,
        projectile_type: name,
        shooter: Some(EntityRef::Stored(cx.id)),
    };
    let hooks = cx.hooks();
    let scope = cx.world.context_ref().hook_scope();
    if hooks
        .ask(|hooks| hooks.projectile_launch(scope, &launch))
        .is_cancelled()
    {
        return None;
    }
    Some(crate::entity::projectile::shoot::spawn_projectile(
        cx.world,
        entity,
        None,
        Some(stack),
    ))
}

/// `getDamageAfterMagicAbsorb`'s witch part, after the living reductions: its own damage is
/// 0, then `#witch_resistant_to` deals 15%.
pub fn after_magic(self_id: i32, source: &DamageSource, damage: f32) -> f32 {
    let mut damage = damage;
    if source.causing == Some(EntityRef::Stored(self_id)) {
        damage = 0.0;
    }
    if source.is_tagged("minecraft:witch_resistant_to") {
        damage *= 0.15;
    }
    damage
}

/// The mob's sound events.
pub fn sounds(_mob: &Mob, _type_id: i32) -> MobSoundSet {
    MobSoundSet {
        ambient: sound_id("minecraft:entity.witch.ambient"),
        hurt: sound_id("minecraft:entity.witch.hurt"),
        death: sound_id("minecraft:entity.witch.death"),
        step: None,
    }
}

/// `getBaseExperienceReward`: a monster's 5 plus the worn items.
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    super::super::drops::base_experience_reward(cx)
}

#[cfg(test)]
mod tests;
