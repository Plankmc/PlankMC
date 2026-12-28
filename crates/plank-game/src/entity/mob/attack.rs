//! Mob melee (M11a design §5 DR, M3.1): `doHurtTarget` with enchantment damage, extra
//! knockback, post-attack effects and the burning zombie's ignite.
//!
//! In vanilla's order: the attack damage attribute through the main-hand weapon's `damage`
//! effects (Sharpness, Smite and Bane of Arthropods read the victim's type), the hurt with
//! `mob_attack` (direct and causing entity the mob), and on a hit the extra knockback
//! (`attack_knockback` through the weapon's `knockback` effects, halved, along the mob's
//! yaw; the mob's own motion slows to 0.6 laterally), the post-attack effects (Fire Aspect,
//! Thorns), the species' attack sound (`playAttackSound`: the axolotl, dolphin, panda and
//! evil rabbit have one) and, for a zombie or a husk with an empty hand that burns, the
//! ignite roll (`entity.combust`). `setLastHurtMob` has no state in the domain and is
//! skipped; a husk then adds its Hunger
//! ([`super::kinds::husk::after_hurt_target`]).
//!
//! A mob's weapon does not wear by hitting: `doHurtTarget` runs `hurtEnemy` alone, and the
//! durability is in `postHurtEnemy`, which only a player runs.

use plank_items::ItemStack;
use plank_items::components::equippable::EquipmentSlot;

use super::{MobCtx, living};
use crate::attribute::definitions::names;
use crate::combat::attack::yaw_direction;
use crate::enchant::condition::EntityFacts;
use crate::enchant::effects::{PostAttackEffect, PostAttackTarget};
use crate::enchant::location::facts_from_world;
use crate::enchant::{EQUIPMENT_ORDER, modify_damage_with};
use crate::entity::players::PlayerChange;
use crate::entity::static_entity::armor_stand;
use crate::entity::{EntityKind, EntityRef};
use crate::hooks::{Decision, EntityCombust};
use crate::inventory::durability::hurt_and_break;
use crate::living::damage::DamageSource;
use crate::living::knockback::apply_knockback;
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;

/// `Mob.doHurtTarget(target)`: whether the hit went through.
pub fn do_hurt_target(cx: &mut MobCtx<'_>, target: EntityRef) -> bool {
    // M11d IG: `IronGolem.doHurtTarget` is its own attack (damage roll, animation, push).
    if let Some(hurt) = super::kinds::iron_golem::do_hurt_target(cx, target) {
        return hurt;
    }
    // `Bee.doHurtTarget` is its own attack too: the sting.
    if let Some(hurt) = super::kinds::bee::do_hurt_target(cx, target) {
        return hurt;
    }
    // `Creeper.doHurtTarget`: succeeds and deals nothing (M11b CS).
    if !super::kinds::creeper::hurts_target(cx.mob()) {
        return true;
    }
    // M11c1 IP: `Ravager.doHurtTarget`'s attack ticks, event and sound first.
    super::kinds::ravager::before_hurt_target(cx);
    // M11c2 CK: `Creaking.doHurtTarget`'s attack animation, event and sound first.
    super::kinds::creaking::before_hurt_target(cx);
    if cx.entity().is_none() {
        return false;
    }
    let me = EntityRef::Stored(cx.id);
    let weapon = cx.mob().mob.equipment.get(EquipmentSlot::Mainhand).clone();
    let source = mob_damage_source(&weapon, me);

    // The damage, through the weapon's enchantments.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "vanilla's (float) attribute"
    )]
    let base = cx.attribute(names::ATTACK_DAMAGE) as f32;
    let attacker = facts_from_world(cx.world.as_dyn(), me);
    let victim = facts_from_world(cx.world.as_dyn(), target);
    let damage = modify(
        cx,
        "damage",
        &weapon,
        victim.as_ref(),
        attacker.as_ref(),
        &source,
        base,
    );

    let hurt = cx.hurt(target, &source, damage).hurt;
    if !hurt {
        return false;
    }
    // The extra knockback.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "vanilla's (float) attribute"
    )]
    let base_knockback = cx.attribute(names::ATTACK_KNOCKBACK) as f32;
    let knockback = modify(
        cx,
        "knockback",
        &weapon,
        victim.as_ref(),
        attacker.as_ref(),
        &source,
        base_knockback,
    );
    if knockback > 0.0 {
        let yaw = cx.base().yaw;
        let (x, z) = yaw_direction(yaw);
        knock_back(cx, target, f64::from(knockback * 0.5), x, z);
        let motion = cx.base().motion;
        cx.base_mut().motion = plank_types::Vec3::new(motion.x * 0.6, motion.y, motion.z * 0.6);
    }
    post_attack(cx, target, &weapon, &source);
    play_attack_sound(cx);
    ignite_if_burning_zombie(cx, target);
    super::kinds::husk::after_hurt_target(cx, target);
    super::kinds::frostbite::after_hurt_target(cx, target);
    super::kinds::cave_spider::after_hurt_target(cx, target);
    super::kinds::wither_skeleton::after_hurt_target(cx, target);
    true
}

/// `ItemStack.getDamageSource(mob)`: the weapon's `damage_type` component when it has one,
/// else the mob's own `mob_attack` source, with the mob as direct and causing entity.
pub(crate) fn mob_damage_source(weapon: &ItemStack, me: EntityRef) -> DamageSource {
    let kind = match weapon.get(plank_items::ComponentType::DAMAGE_TYPE) {
        Some(plank_items::ComponentValue::Ref(id)) => {
            plank_items::registry::entry_of("minecraft:damage_type", *id)
        }
        _ => None,
    };
    let mut source = DamageSource::of(kind.unwrap_or("minecraft:mob_attack"));
    source.direct = Some(me);
    source.causing = Some(me);
    source
}

/// A value of the `component` effects of `weapon`, with the entity random taken out of the
/// level while the requirements read it.
fn modify(
    cx: &mut MobCtx<'_>,
    component: &str,
    weapon: &ItemStack,
    victim: Option<&EntityFacts>,
    attacker: Option<&EntityFacts>,
    source: &DamageSource,
    value: f32,
) -> f32 {
    if weapon.is_empty() {
        return value;
    }
    let mut random = std::mem::replace(&mut cx.world.context().entity_random, JavaRandom::new(0));
    let out = modify_damage_with(
        component,
        weapon,
        victim,
        attacker,
        attacker,
        source,
        value,
        &mut random,
        Some(cx.world.as_dyn()),
    );
    cx.world.context().entity_random = random;
    out
}

/// `Mob.swingForAttack(MAIN_HAND)`: the main-hand stack's attack animation, its duration
/// adjusted by the mob's haste, conduit power and mining fatigue, queued as a
/// `swing_animation` outbox event for the mob's viewers (vanilla sends it to the tracking
/// players only, never to the swinging entity). Both mob melee paths run it before the hurt
/// (`MeleeAttackGoal.checkAndPerformAttack`, `MeleeAttack`).
pub fn swing_for_attack(cx: &mut MobCtx<'_>) {
    let swing = {
        let mob = cx.mob();
        let effects = &mob.living.effects;
        let amplifier = |name: &str| {
            plank_data::effects::mob_effect_id(name).and_then(|id| effects.amplifier(u32::from(id)))
        };
        crate::combat::strength::swing_of(
            mob.mob.equipment.get(EquipmentSlot::Mainhand),
            crate::combat::strength::SwingUse::Attack,
            amplifier("minecraft:haste"),
            amplifier("minecraft:conduit_power"),
            amplifier("minecraft:mining_fatigue"),
        )
    };
    // `swing(hand, animation, false)`: the packet goes out only when the
    // swing state lets the swing start (`SwingState.startIfAble`).
    let started = cx
        .world
        .context()
        .entities
        .get_mut(cx.id)
        .is_some_and(|entity| crate::entity::start_swing(&mut entity.base, swing.duration));
    if started {
        cx.world.context().events.entities.push(
            crate::entity::events::EntityEvent::SwingAnimation {
                id: cx.id,
                hand: 0,
                kind: swing.kind,
                duration: swing.duration,
            },
        );
    }
}

/// `LivingEntity.knockback(strength, x, z)` of `target`.
pub(crate) fn knock_back(cx: &mut MobCtx<'_>, target: EntityRef, strength: f64, x: f64, z: f64) {
    match target {
        EntityRef::Player(player) => {
            cx.players.apply(
                &mut *cx.world,
                player,
                PlayerChange::Knockback { strength, x, z },
            );
        }
        EntityRef::Stored(id) => {
            if knock_back_stand(&mut *cx.world, id, strength, x, z) {
                return;
            }
            living::with_living(&mut *cx.world, id, |state, ctx| {
                apply_knockback(state, ctx, strength, x, z);
            });
        }
    }
}

/// An armor stand is a living entity without a living state in the port: its knockback,
/// with its own resistance, on the record. Whether `id` is a stand.
fn knock_back_stand(world: &mut dyn BlockWorld, id: i32, strength: f64, x: f64, z: f64) -> bool {
    let context = world.context();
    let Some(entity) = context.entities.get_mut(id) else {
        return false;
    };
    if !armor_stand::is_armor_stand(entity) {
        return false;
    }
    let resistance = armor_stand::resistance(entity, names::KNOCKBACK_RESISTANCE);
    let motion = entity.base.motion;
    let pushed = crate::living::knockback::knockback(
        motion,
        entity.base.on_ground,
        strength,
        x,
        z,
        resistance,
        &mut context.entity_random,
    );
    if pushed != motion {
        entity.base.motion = pushed;
        entity.base.sync_velocity = true;
    }
    true
}

/// `EnchantmentHelper.doPostAttackEffectsWithItemSource`: the weapon's effects enchanted by
/// the attacker (Fire Aspect) and the victim's equipment's (Thorns), applied to whom they
/// name. `change_item_damage` wears the item its effect names (Thorns' piece is the
/// victim's); Wind Burst's explosion is not applied to mob attackers.
pub(crate) fn post_attack(
    cx: &mut MobCtx<'_>,
    target: EntityRef,
    weapon: &ItemStack,
    source: &DamageSource,
) {
    let me = EntityRef::Stored(cx.id);
    let attacker = facts_from_world(cx.world.as_dyn(), me);
    let victim = facts_from_world(cx.world.as_dyn(), target);
    // A player's equipment comes through the port: the world's facts of a player hold none.
    let victim_equipment: Vec<ItemStack> = match target {
        EntityRef::Player(player) => cx.players.equipment(player),
        EntityRef::Stored(_) => EQUIPMENT_ORDER
            .iter()
            .map(|slot| {
                victim
                    .as_ref()
                    .and_then(|v| v.equipment.iter().find(|(s, _)| s == slot))
                    .map_or(ItemStack::EMPTY, |(_, stack)| stack.clone())
            })
            .collect(),
    };
    // The requirements draw from the level random, the effects from the entity
    // random, applied as they are drawn (`Enchantment.doPostAttack`): the stream
    // goes back into the world around each application, so a hurt's own draws
    // (its voice pitch) land between this effect's draws and the next one's.
    let mut entity_random =
        std::mem::replace(&mut cx.world.context().entity_random, JavaRandom::new(0));
    let level_random = std::cell::RefCell::new(cx.world.context().random.clone());
    let mut apply_effect =
        |effect: PostAttackEffect,
         random: &mut JavaRandom,
         _world: &mut Option<&mut dyn crate::world::BlockWorld>| {
            cx.world.context().entity_random = std::mem::replace(random, JavaRandom::new(0));
            cx.world.context().random = level_random.borrow().clone();
            let resolve = |who: PostAttackTarget| match who {
                PostAttackTarget::Victim => target,
                PostAttackTarget::Attacker | PostAttackTarget::DamagingEntity => me,
            };
            match effect {
                PostAttackEffect::Ignite {
                    target: who,
                    seconds,
                } => {
                    ignite(cx, resolve(who), seconds);
                }
                PostAttackEffect::DamageEntity {
                    target: who,
                    kind,
                    amount,
                    owner,
                } => {
                    let owner = resolve(owner);
                    let mut thorns = DamageSource::of(&kind);
                    thorns.direct = Some(owner);
                    thorns.causing = Some(owner);
                    cx.hurt(resolve(who), &thorns, amount);
                }
                PostAttackEffect::MobEffect {
                    target: who,
                    effect,
                    duration,
                    amplifier,
                } => {
                    let instance =
                        crate::living::effects::MobEffectInstance::new(effect, duration, amplifier);
                    match resolve(who) {
                        EntityRef::Player(player) => {
                            cx.players.apply(
                                &mut *cx.world,
                                player,
                                PlayerChange::AddEffect {
                                    effect: instance,
                                    source: None,
                                },
                            );
                        }
                        EntityRef::Stored(id) => {
                            super::living::give_effect(&mut *cx.world, id, instance);
                        }
                    }
                }
                PostAttackEffect::ChangeItemDamage {
                    amount,
                    owner,
                    slot,
                } => {
                    damage_equipment(cx, resolve(owner), slot, amount);
                }
                PostAttackEffect::Explode { .. } => {}
            }
            *random = std::mem::replace(&mut cx.world.context().entity_random, JavaRandom::new(0));
            level_random.replace(cx.world.context().random.clone());
        };
    crate::enchant::post_attack_streaming(
        weapon,
        &victim_equipment,
        victim.as_ref(),
        attacker.as_ref(),
        source,
        &mut crate::enchant::value::SharedRandom(&level_random),
        None,
        &mut entity_random,
        &mut apply_effect,
    );
    cx.world.context().random = level_random.into_inner();
    cx.world.context().entity_random = entity_random;
}

/// `change_item_damage` of a mob melee's post-attack effects on `entity`'s `slot`: a
/// player's through the port, a mob's own equipment through Unbreaking (a broken piece
/// leaves the slot). The owner is the item's holder — for Thorns the victim, not the
/// attacking mob.
fn damage_equipment(cx: &mut MobCtx<'_>, entity: EntityRef, slot: EquipmentSlot, amount: i32) {
    if amount == 0 {
        return;
    }
    match entity {
        EntityRef::Player(player) => {
            cx.players.apply(
                &mut *cx.world,
                player,
                PlayerChange::DamageEquipment { slot, amount },
            );
        }
        EntityRef::Stored(record) => {
            let Some(mut stack) = cx
                .world
                .context_ref()
                .entities
                .get(record)
                .and_then(|entity| match &entity.kind {
                    EntityKind::Mob(mob) => Some(mob.mob.equipment.get(slot).clone()),
                    _ => None,
                })
            else {
                return;
            };
            let outcome = hurt_and_break(&mut stack, amount, false, &mut cx.world.context().random);
            if outcome != crate::inventory::durability::Durability::Unchanged
                && let Some(EntityKind::Mob(mob)) = cx
                    .world
                    .context()
                    .entities
                    .get_mut(record)
                    .map(|entity| &mut entity.kind)
            {
                mob.mob.equipment.set(slot, stack);
            }
        }
    }
}

/// `Mob.doHurtTarget`'s last step, `playAttackSound`: the species' own attack sound at unit
/// volume and pitch (the evil rabbit's pitch is drawn from the entity random). The creaking's
/// plays before its hurt ([`super::kinds::creaking::before_hurt_target`]).
fn play_attack_sound(cx: &mut MobCtx<'_>) {
    let name = match &cx.mob().species {
        super::species::Species::Axolotl(_) => "minecraft:entity.axolotl.attack",
        super::species::Species::Dolphin(_) => "minecraft:entity.dolphin.attack",
        super::species::Species::Panda(_) => "minecraft:entity.panda.bite",
        super::species::Species::Rabbit(data)
            if data.variant == super::kinds::rabbit::RabbitVariant::Evil =>
        {
            "minecraft:entity.rabbit.attack"
        }
        _ => return,
    };
    let Some(sound) = super::sounds::sound_id(name) else {
        return;
    };
    let pitch = if name == "minecraft:entity.rabbit.attack" {
        (cx.e().next_float() - cx.e().next_float()) * 0.2 + 1.0
    } else {
        1.0
    };
    cx.sound(sound, 1.0, pitch);
}

/// `Zombie.doHurtTarget`'s tail (every zombie kind inherits it): with an empty main hand, on fire and
/// `nextFloat < effective difficulty × 0.3`, the target burns for `2 × (int) effective`
/// seconds (the `entity.combust` hook).
fn ignite_if_burning_zombie(cx: &mut MobCtx<'_>, target: EntityRef) {
    let mob = cx.mob();
    if mob.species.zombie().is_none()
        || !mob.mob.equipment.get(EquipmentSlot::Mainhand).is_empty()
        || cx.base().remaining_fire_ticks <= 0
    {
        return;
    }
    let effective = cx.difficulty().effective_difficulty();
    if cx.e().next_float() >= effective * 0.3 {
        return;
    }
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's (int) cast")]
    #[allow(clippy::cast_precision_loss, reason = "a few seconds")]
    let mut seconds = (2 * (effective as i32)) as f32;
    let hooks = cx.hooks();
    let scope = cx.world.context_ref().hook_scope();
    let event = EntityCombust {
        entity: target,
        combuster: Some(EntityRef::Stored(cx.id)),
        seconds,
    };
    match hooks.ask(|hooks| hooks.entity_combust(scope, &event)) {
        Decision::Cancel => return,
        Decision::Modify(changed) => seconds = changed,
        Decision::Allow => {}
    }
    ignite(cx, target, seconds);
}

/// `igniteForSeconds(seconds)` of `target`: a player through the port, a record raises its
/// fire ticks to `⌊seconds × 20⌋` at least.
fn ignite(cx: &mut MobCtx<'_>, target: EntityRef, seconds: f32) {
    match target {
        EntityRef::Player(player) => {
            cx.players
                .apply(&mut *cx.world, player, PlayerChange::Ignite { seconds });
        }
        EntityRef::Stored(id) => {
            #[allow(clippy::cast_possible_truncation, reason = "Mth.floor of a float")]
            let ticks = (seconds * 20.0).floor() as i32;
            if let Some(entity) = cx.world.context().entities.get_mut(id)
                && entity.base.remaining_fire_ticks < ticks
            {
                entity.base.remaining_fire_ticks = ticks;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use plank_items::{ItemId, ItemStack};
    use plank_types::Vec3;

    use super::*;
    use crate::entity::players::NoPlayers;
    use crate::hooks::HookId;
    use crate::hooks::recording::{Answer, RecordingHooks};
    use crate::loot::tests::tool;
    use crate::util::java_random::JavaRandom;
    use crate::world::BlockWorld;
    use crate::world::PlayerFacts;
    use crate::world::memory::MemoryWorld;

    const ATTACKER_AT: Vec3 = Vec3::new(64.5, 64.0, 64.5);
    const VICTIM_AT: Vec3 = Vec3::new(65.5, 64.0, 64.5);

    fn mob_mut(world: &mut MemoryWorld, id: i32) -> &mut super::super::Mob {
        match &mut world.context().entities.get_mut(id).unwrap().kind {
            EntityKind::Mob(mob) => mob,
            _ => panic!("not a mob"),
        }
    }

    fn health(world: &mut MemoryWorld, id: i32) -> f32 {
        mob_mut(world, id).living.health
    }

    fn arena(attacker: &str, victim: &str) -> (MemoryWorld, i32, i32) {
        let mut world = MemoryWorld::new();
        world.context().environment.difficulty = 3;
        world.context().environment.day_time = 18000;
        let a = world.add_mob(attacker, ATTACKER_AT);
        let v = world.add_mob(victim, VICTIM_AT);
        (world, a, v)
    }

    fn hit(world: &mut MemoryWorld, attacker: i32, target: EntityRef) -> bool {
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world,
            players: &mut players,
            id: attacker,
        };
        do_hurt_target(&mut cx, target)
    }

    fn armed(world: &mut MemoryWorld, id: i32, stack: ItemStack) {
        mob_mut(world, id)
            .mob
            .equipment
            .set(EquipmentSlot::Mainhand, stack);
    }

    /// The health a hit takes off a victim of type `victim` from an attacker holding `weapon`.
    fn lost(victim: &str, weapon: Option<ItemStack>) -> f32 {
        let (mut world, a, v) = arena("minecraft:zombie", victim);
        if let Some(weapon) = weapon {
            armed(&mut world, a, weapon);
        }
        let before = health(&mut world, v);
        assert!(hit(&mut world, a, EntityRef::Stored(v)));
        before - health(&mut world, v)
    }

    /// A zombie hits for its attack damage (3), less armour.
    #[test]
    fn plain_hit_takes_the_attack_damage() {
        assert!((lost("minecraft:cow", None) - 3.0).abs() < 1e-6);
        assert!(lost("minecraft:zombie", None) < 3.0);
    }

    /// Smite adds 2.5 per level against the undead (`#sensitive_to_smite`) and nothing against
    /// a cow; Bane of Arthropods does nothing against either.
    #[test]
    fn smite_hits_undead_only() {
        let smite = tool("minecraft:diamond_sword", &[("smite", 5)]);
        assert!((lost("minecraft:cow", Some(smite.clone())) - 3.0).abs() < 1e-6);
        let plain = lost("minecraft:zombie", None);
        let smitten = lost("minecraft:zombie", Some(smite));
        assert!(smitten > plain + 5.0, "{smitten} vs {plain}");
        let bane = tool("minecraft:diamond_sword", &[("bane_of_arthropods", 5)]);
        assert!((lost("minecraft:zombie", Some(bane)) - plain).abs() < 1e-6);
    }

    /// Smite at level 5 gives exactly `3 + 12.5` before armour (the value effect).
    #[test]
    fn smite_value_is_exact() {
        let (world, a, v) = arena("minecraft:zombie", "minecraft:husk");
        let smite = tool("minecraft:diamond_sword", &[("smite", 5)]);
        let victim = facts_from_world(world.as_dyn(), EntityRef::Stored(v));
        let mut source = DamageSource::of("minecraft:mob_attack");
        source.direct = Some(EntityRef::Stored(a));
        source.causing = Some(EntityRef::Stored(a));
        let mut random = JavaRandom::new(0);
        let value = modify_damage_with(
            "damage",
            &smite,
            victim.as_ref(),
            None,
            None,
            &source,
            3.0,
            &mut random,
            None,
        );
        assert!((value - 15.5).abs() < 1e-6, "{value}");
    }

    /// `attack_knockback` halves into an extra knockback along the mob's yaw, and the mob's
    /// own lateral motion slows to 0.6.
    #[test]
    fn extra_knockback_and_self_slowdown() {
        let run = |attack_knockback: f64| {
            let (mut world, a, v) = arena("minecraft:zombie", "minecraft:cow");
            mob_mut(&mut world, a)
                .living
                .attributes
                .set_base(names::ATTACK_KNOCKBACK, attack_knockback);
            world.context().entities.get_mut(a).unwrap().base.motion = Vec3::new(1.0, 0.0, 1.0);
            assert!(hit(&mut world, a, EntityRef::Stored(v)));
            let own = world.context().entities.get(a).unwrap().base.motion;
            let victim = world.context().entities.get(v).unwrap().base.motion;
            (own, victim)
        };
        let (own0, victim0) = run(0.0);
        assert_eq!(own0, Vec3::new(1.0, 0.0, 1.0));
        let (own1, victim1) = run(1.0);
        assert!((own1.x - 0.6).abs() < 1e-12 && (own1.z - 0.6).abs() < 1e-12);
        // Yaw 0 looks along +z: the extra push goes that way.
        assert!(victim1.z > victim0.z + 0.2, "{victim1:?} vs {victim0:?}");
    }

    /// Fire Aspect on the weapon sets a mob victim on fire; a mob's hit does not wear it
    /// (`Mob.doHurtTarget` never runs `postHurtEnemy`).
    #[test]
    fn fire_aspect_ignites_and_the_weapon_does_not_wear() {
        let (mut world, a, v) = arena("minecraft:skeleton", "minecraft:cow");
        armed(
            &mut world,
            a,
            tool("minecraft:iron_sword", &[("fire_aspect", 2)]),
        );
        assert!(hit(&mut world, a, EntityRef::Stored(v)));
        assert_eq!(
            world
                .context()
                .entities
                .get(v)
                .unwrap()
                .base
                .remaining_fire_ticks,
            160
        );
        let worn = mob_mut(&mut world, a)
            .mob
            .equipment
            .get(EquipmentSlot::Mainhand)
            .clone();
        assert_eq!(worn.damage(), 0);
    }

    /// Bane of Arthropods on a mob's weapon slows an arthropod victim (amplifier 3) and leaves
    /// a cow alone.
    #[test]
    fn bane_of_arthropods_slows_an_arthropod() {
        let (mut world, a, v) = arena("minecraft:zombie", "minecraft:spider");
        armed(
            &mut world,
            a,
            tool("minecraft:iron_sword", &[("bane_of_arthropods", 5)]),
        );
        assert!(hit(&mut world, a, EntityRef::Stored(v)));
        let slowness = u32::from(plank_data::effects::mob_effect_id("minecraft:slowness").unwrap());
        let effects = &mob_mut(&mut world, v).living.effects;
        assert!(effects.has(slowness), "the spider is slowed");
        assert_eq!(effects.amplifier(slowness), Some(3));
        let (mut world, a, v) = arena("minecraft:zombie", "minecraft:cow");
        armed(
            &mut world,
            a,
            tool("minecraft:iron_sword", &[("bane_of_arthropods", 5)]),
        );
        assert!(hit(&mut world, a, EntityRef::Stored(v)));
        assert!(!mob_mut(&mut world, v).living.effects.has(slowness));
    }

    /// A hit inside the victim's invulnerability window is refused: no knockback or fire.
    #[test]
    fn refused_hit_does_nothing_more() {
        let (mut world, a, v) = arena("minecraft:zombie", "minecraft:cow");
        assert!(hit(&mut world, a, EntityRef::Stored(v)));
        let before = health(&mut world, v);
        assert!(!hit(&mut world, a, EntityRef::Stored(v)));
        assert_eq!(health(&mut world, v), before);
    }

    /// The burning zombie with an empty hand ignites its victim when
    /// `nextFloat < effective × 0.3`, for `2 × (int) effective` seconds, through
    /// `entity.combust`; a cancel stops it and a modify changes the seconds.
    #[test]
    fn burning_zombie_ignites_through_the_hook() {
        let mut seen = [false; 2];
        for seed in 0..40 {
            let (mut world, a, v) = arena("minecraft:zombie", "minecraft:cow");
            let effective = {
                let cx = MobCtx {
                    world: &mut world,
                    players: &mut NoPlayers,
                    id: a,
                };
                cx.difficulty().effective_difficulty()
            };
            assert!(effective > 1.0);
            world
                .context()
                .entities
                .get_mut(a)
                .unwrap()
                .base
                .remaining_fire_ticks = 100;
            world.seed_randoms(seed, 0, 0);
            let hooks = Arc::new(RecordingHooks::new());
            world.context().hooks = hooks.clone();
            hooks.allow(HookId::EntityCombust);
            assert!(hit(&mut world, a, EntityRef::Stored(v)));
            // The roll comes after the hit's own draws (the victim's voice pitch): a twin
            // world whose attacker does not burn shows the random's state it meets.
            let burns = {
                let (mut twin, a, v) = arena("minecraft:zombie", "minecraft:cow");
                twin.seed_randoms(seed, 0, 0);
                assert!(hit(&mut twin, a, EntityRef::Stored(v)));
                twin.context().entity_random.next_float() < effective * 0.3
            };
            let fire = world
                .context()
                .entities
                .get(v)
                .unwrap()
                .base
                .remaining_fire_ticks;
            #[allow(clippy::cast_possible_truncation)]
            let expected = 20 * 2 * (effective as i32);
            assert_eq!(fire, if burns { expected } else { 0 }, "seed {seed}");
            assert_eq!(
                hooks.calls_of(HookId::EntityCombust).len(),
                usize::from(burns)
            );
            seen[usize::from(burns)] = true;
        }
        assert_eq!(seen, [true, true]);

        // A cancel sets no fire.
        let (mut world, a, v) = arena("minecraft:zombie", "minecraft:cow");
        world
            .context()
            .entities
            .get_mut(a)
            .unwrap()
            .base
            .remaining_fire_ticks = 100;
        world.context().entity_random = JavaRandom::new(0);
        let hooks = Arc::new(RecordingHooks::new());
        world.context().hooks = hooks.clone();
        hooks.answer(HookId::EntityCombust, Answer::Cancel);
        // Seed 0 draws a value below the chance in some seeds only; force it with a loop.
        for seed in 0..40 {
            world.seed_randoms(seed, 0, 0);
            world
                .context()
                .entities
                .get_mut(v)
                .unwrap()
                .base
                .invulnerable_time = 0;
            mob_mut(&mut world, v).living.health = 10.0;
            hit(&mut world, a, EntityRef::Stored(v));
        }
        assert_eq!(
            world
                .context()
                .entities
                .get(v)
                .unwrap()
                .base
                .remaining_fire_ticks,
            0
        );
        assert!(!hooks.calls_of(HookId::EntityCombust).is_empty());
    }

    /// A zombie with an item in hand never ignites its victim.
    #[test]
    fn armed_zombie_does_not_ignite() {
        for seed in 0..20 {
            let (mut world, a, v) = arena("minecraft:zombie", "minecraft:cow");
            world
                .context()
                .entities
                .get_mut(a)
                .unwrap()
                .base
                .remaining_fire_ticks = 100;
            armed(
                &mut world,
                a,
                ItemStack::of(ItemId::from_name("minecraft:iron_shovel").unwrap(), 1),
            );
            world.seed_randoms(seed, 0, 0);
            assert!(hit(&mut world, a, EntityRef::Stored(v)));
            assert_eq!(
                world
                    .context()
                    .entities
                    .get(v)
                    .unwrap()
                    .base
                    .remaining_fire_ticks,
                0
            );
        }
    }

    /// A mob hitting a player goes through the port: the player loses the damage.
    #[test]
    fn mob_hits_a_player_through_the_port() {
        let mut world = MemoryWorld::new();
        world.context().environment.difficulty = 2;
        world.add_player(PlayerFacts::standing(1, VICTIM_AT));
        let zombie = world.add_mob("minecraft:zombie", ATTACKER_AT);
        let mut players = std::mem::take(world.memory_players_mut());
        let hurt = {
            let mut cx = MobCtx {
                world: &mut world,
                players: &mut players,
                id: zombie,
            };
            do_hurt_target(&mut cx, EntityRef::Player(1))
        };
        *world.memory_players_mut() = players;
        assert!(hurt);
        assert!(world.living(1).unwrap().health < 20.0);
    }

    /// Two Thorns pieces apply in the official interleaved order: the first piece's
    /// damage is dealt (its hurt draws the voice pitch from the entity random)
    /// before the second piece's damage float is drawn. The prediction replays that
    /// order piecewise from the plain hit's post-hurt random states; the batched
    /// order (both floats first) predicts a different total on the searched seed.
    #[test]
    #[allow(clippy::too_many_lines, reason = "one seeded trace per order")]
    fn two_thorns_pieces_apply_between_each_other() {
        use crate::enchant::effects::PostAttackEffect;
        use crate::enchant::value::SourceRandom;

        let plain_hit = |seed: i64, thorns: bool| {
            let (mut world, a, v) = arena("minecraft:zombie", "minecraft:cow");
            world.seed_randoms(0, seed, 0);
            let both = ["minecraft:diamond_chestplate", "minecraft:diamond_leggings"];
            for (slot, item) in [
                (EquipmentSlot::Chest, both[0]),
                (EquipmentSlot::Legs, both[1]),
            ] {
                let piece = if thorns {
                    tool(item, &[("thorns", 3)])
                } else {
                    tool(item, &[])
                };
                mob_mut(&mut world, v).mob.equipment.set(slot, piece);
            }
            assert!(hit(&mut world, a, EntityRef::Stored(v)));
            let health = health(&mut world, a);
            let entity_random = world.context().entity_random.clone();
            let level_random = world.context().random.clone();
            (health, entity_random, level_random, a, v)
        };
        let mut source = DamageSource::of("minecraft:mob_attack");
        for i in 0..2000 {
            let seed = i * 7_919 + 11;
            let (_plain_health, entity_random, level_random, a, _v) = plain_hit(seed, false);
            source.direct = Some(EntityRef::Stored(a));
            source.causing = Some(EntityRef::Stored(a));
            let chest = tool("minecraft:diamond_chestplate", &[("thorns", 3)]);
            let legs = tool("minecraft:diamond_leggings", &[("thorns", 3)]);
            let empty = ItemStack::EMPTY;
            // Batched: both pieces drawn in one pass.
            let batched_amounts: Vec<f32> = {
                let mut eq = vec![empty.clone(); 8];
                eq[EQUIPMENT_ORDER
                    .iter()
                    .position(|s| *s == EquipmentSlot::Chest)
                    .unwrap()] = chest.clone();
                eq[EQUIPMENT_ORDER
                    .iter()
                    .position(|s| *s == EquipmentSlot::Legs)
                    .unwrap()] = legs.clone();
                let mut level = level_random.clone();
                let mut entity = entity_random.clone();
                crate::enchant::post_attack_with(
                    &empty,
                    &eq,
                    None,
                    None,
                    &source,
                    &mut SourceRandom(&mut level),
                    &mut entity,
                )
                .iter()
                .filter_map(|effect| match effect {
                    PostAttackEffect::DamageEntity { amount, .. } => Some(*amount),
                    _ => None,
                })
                .collect()
            };
            if batched_amounts.len() != 2 {
                continue;
            }
            // Interleaved, measured: each piece's hurt replays in a scratch world
            // between the two draws, so the stream offsets and the zombie's armour
            // and invulnerability window are the pipeline's own, not modelled here.
            let hurt_amounts = |world: &mut MemoryWorld, za: i32, zv: i32, amounts: &[f32]| {
                for amount in amounts {
                    let mut thorns = DamageSource::of("minecraft:thorns");
                    thorns.direct = Some(EntityRef::Stored(zv));
                    thorns.causing = Some(EntityRef::Stored(zv));
                    crate::entity::physics::inside::hurt_stored(world, za, &thorns, *amount);
                }
            };
            let interleaved_health = {
                let (mut scratch, za, zv) = arena("minecraft:zombie", "minecraft:cow");
                scratch.context().entity_random = entity_random.clone();
                let mut level = level_random.clone();
                let mut outcome = None;
                let mut amounts = Vec::new();
                for piece in [&legs, &chest] {
                    let mut eq = vec![empty.clone(); 8];
                    eq[EQUIPMENT_ORDER
                        .iter()
                        .position(|s| *s == EquipmentSlot::Chest)
                        .unwrap()] = piece.clone();
                    let mut entity = scratch.context().entity_random.clone();
                    let effects = crate::enchant::post_attack_with(
                        &empty,
                        &eq,
                        None,
                        None,
                        &source,
                        &mut SourceRandom(&mut level),
                        &mut entity,
                    );
                    scratch.context().entity_random = entity;
                    match effects.iter().find_map(|effect| match effect {
                        PostAttackEffect::DamageEntity { amount, .. } => Some(*amount),
                        _ => None,
                    }) {
                        Some(amount) => {
                            amounts.push(amount);
                            hurt_amounts(&mut scratch, za, zv, &[amount]);
                        }
                        None => break,
                    }
                }
                if amounts.len() == 2 {
                    outcome = Some(health(&mut scratch, za));
                }
                outcome
            };
            let batched_health = {
                let (mut scratch, za, zv) = arena("minecraft:zombie", "minecraft:cow");
                hurt_amounts(&mut scratch, za, zv, &batched_amounts);
                health(&mut scratch, za)
            };
            let Some(predicted) = interleaved_health else {
                continue;
            };
            if (predicted - batched_health).abs() < 1e-4 {
                continue;
            }
            // The searched seed separates the orders: the real hit must land the
            // interleaved total.
            let (health, ..) = plain_hit(seed, true);
            assert!(
                (health - predicted).abs() < 1e-3,
                "seed {seed}: attacker health {health}, interleaved predicts {predicted} \
                 (batched would be {batched_health}) amounts batched={batched_amounts:?}"
            );
            return;
        }
        panic!("no seed separating batched from interleaved thorns draws");
    }

    /// Thorns on the victim's armour wears the piece by 2 when it triggers against a
    /// mob's melee attack (`change_item_damage`, through Unbreaking): the effect's
    /// owner is the victim, not the attacking mob.
    #[test]
    fn thorns_wears_the_victim_armour_on_mob_melee() {
        let mut triggered = false;
        for i in 0..200 {
            let (mut world, a, v) = arena("minecraft:zombie", "minecraft:cow");
            world.seed_randoms(0, i * 7_919, 0);
            let chest = tool("minecraft:diamond_chestplate", &[("thorns", 3)]);
            mob_mut(&mut world, v)
                .mob
                .equipment
                .set(EquipmentSlot::Chest, chest);
            let attacker_before = health(&mut world, a);
            assert!(hit(&mut world, a, EntityRef::Stored(v)));
            if health(&mut world, a) < attacker_before {
                triggered = true;
                let worn = mob_mut(&mut world, v)
                    .mob
                    .equipment
                    .get(EquipmentSlot::Chest)
                    .clone();
                // Two from Thorns' `change_item_damage`; the hit itself wears nothing off a mob.
                assert_eq!(worn.damage(), 2, "the thorns piece wears by 2");
                break;
            }
        }
        assert!(triggered, "Thorns III triggers within 200 seeds");
    }

    /// `Enchantment.doPostAttack`: the chance of a Thorns piece and the Unbreaking of its
    /// wear draw from one level random, one after the other (the legs', then the chest's).
    #[test]
    fn thorns_wear_draws_from_the_random_of_its_chance() {
        use crate::inventory::durability::hurt_and_break;
        use crate::loot::random::{LegacyRandom, RandomSource};

        let pieces = [
            (EquipmentSlot::Legs, "minecraft:diamond_leggings"),
            (EquipmentSlot::Chest, "minecraft:diamond_chestplate"),
        ];
        // The same hit with armor that has no Thorns leaves the random and the wear where the
        // post-attack effects start.
        let run = |seed: i64, thorns: bool| {
            let (mut world, a, v) = arena("minecraft:zombie", "minecraft:cow");
            world.seed_randoms(0, seed, 0);
            for (slot, item) in pieces {
                let enchantments: &[(&str, i32)] = if thorns {
                    &[("thorns", 3), ("unbreaking", 3)]
                } else {
                    &[("unbreaking", 3)]
                };
                mob_mut(&mut world, v)
                    .mob
                    .equipment
                    .set(slot, tool(item, enchantments));
            }
            assert!(hit(&mut world, a, EntityRef::Stored(v)));
            let worn =
                pieces.map(|(slot, _)| mob_mut(&mut world, v).mob.equipment.get(slot).clone());
            (worn, world.context().random.clone())
        };
        for seed in 0..16 {
            let (mut plain, mut expected): (_, LegacyRandom) = run(seed, false);
            for piece in &mut plain {
                if expected.next_float() < 0.45 {
                    hurt_and_break(piece, 2, false, &mut expected);
                }
            }
            let (worn, random) = run(seed, true);
            assert_eq!(
                worn.map(|piece| piece.damage()),
                plain.map(|piece| piece.damage()),
                "seed {seed}"
            );
            assert_eq!(random, expected, "seed {seed}");
        }
    }

    /// `ItemStack.getDamageSource(mob)`: a weapon's `damage_type` names the hit; without it
    /// the mob's own `mob_attack` source is used.
    #[test]
    fn a_weapons_damage_type_names_the_hit() {
        fn causes(weapon: Option<ItemStack>) -> Vec<String> {
            let (mut world, a, v) = arena("minecraft:zombie", "minecraft:cow");
            let hooks = Arc::new(RecordingHooks::new());
            world.context().hooks = hooks.clone();
            hooks.allow(HookId::Damage);
            if let Some(weapon) = weapon {
                armed(&mut world, a, weapon);
            }
            assert!(hit(&mut world, a, EntityRef::Stored(v)));
            hooks
                .calls_of(HookId::Damage)
                .into_iter()
                .filter_map(|call| match call {
                    crate::hooks::recording::Call::Damage(_, event) => Some(event.cause),
                    _ => None,
                })
                .collect()
        }
        assert_eq!(causes(None), ["minecraft:mob_attack"]);
        let mut sword = tool("minecraft:iron_sword", &[]);
        let magic = plank_items::registry::id_of("minecraft:damage_type", "minecraft:magic")
            .expect("a magic damage type");
        sword.set(
            plank_items::ComponentType::DAMAGE_TYPE,
            plank_items::ComponentValue::Ref(magic),
        );
        assert_eq!(causes(Some(sword)), ["minecraft:magic"]);
    }

    /// `playAttackSound`: the panda bites and the killer bunny attacks audibly (the pitch
    /// from the entity random); another rabbit is quiet, and so is a silent panda.
    #[test]
    fn pandas_and_killer_bunnies_have_an_attack_sound() {
        use super::super::kinds::rabbit::RabbitVariant;
        use crate::entity::events::EntityEvent;
        use crate::world::events::SoundSource;

        let bite = super::super::sounds::sound_id("minecraft:entity.panda.bite").unwrap();
        let rabbit = super::super::sounds::sound_id("minecraft:entity.rabbit.attack").unwrap();
        let heard = |kind: &str, variant: Option<RabbitVariant>, silent: bool| {
            let (mut world, a, v) = arena(kind, "minecraft:cow");
            if let Some(variant) = variant
                && let super::super::species::Species::Rabbit(data) =
                    &mut mob_mut(&mut world, a).species
            {
                data.variant = variant;
            }
            world.context().entities.get_mut(a).unwrap().base.silent = silent;
            mob_mut(&mut world, a)
                .living
                .attributes
                .set_base("minecraft:attack_damage", 2.0);
            world.context().events.entities.take();
            assert!(hit(&mut world, a, EntityRef::Stored(v)), "{kind}");
            world
                .context()
                .events
                .entities
                .take()
                .into_iter()
                .filter_map(|event| match event {
                    EntityEvent::Sound {
                        sound,
                        source,
                        volume,
                        pitch,
                        ..
                    } if sound == bite || sound == rabbit => Some((sound, source, volume, pitch)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            heard("minecraft:panda", None, false),
            [(bite, SoundSource::Neutral, 1.0, 1.0)]
        );
        let killer = heard("minecraft:rabbit", Some(RabbitVariant::Evil), false);
        assert_eq!(killer.len(), 1, "{killer:?}");
        assert_eq!((killer[0].0, killer[0].1), (rabbit, SoundSource::Hostile));
        assert!((0.8..=1.2).contains(&killer[0].3));
        assert!(heard("minecraft:rabbit", Some(RabbitVariant::Brown), false).is_empty());
        assert!(heard("minecraft:panda", None, true).is_empty());
    }
}
