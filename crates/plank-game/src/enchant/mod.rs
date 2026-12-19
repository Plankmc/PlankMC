//! The enchantment-effect evaluator (M10 design D34): every enchantment from the registry
//! data ([`registry`]), value effects with level-based values ([`value`]), effect components
//! ([`effects`]) and location effects ([`location`]), requirements through the loot-condition
//! engine ([`condition`]). These are the entry points the damage pipeline, melee, durability,
//! Mending and the living tick call (vanilla's `EnchantmentHelper`).
//!
//! Iteration follows vanilla: an item's enchantments in the component's order (registry id
//! order, as `enchantments` stores them), the equipment in `EquipmentSlot.VALUES` order
//! ([`EQUIPMENT_ORDER`]) keeping only the enchantments whose `slots` hold the slot. An
//! `equipment` slice passed to the entry points is indexed by [`EQUIPMENT_ORDER`]: element `i`
//! is the stack in slot `EQUIPMENT_ORDER[i]` (a shorter slice leaves the remaining slots
//! empty).
//!
//! Randomness: vanilla draws the requirements (the loot context's random, which defaults
//! to the level random) from the level random and every entity effect's values from the
//! affected entity's random; the post-attack, tick and location entry points therefore
//! take both randoms (the level context's `random` and its `entity_random` of D3). The
//! value-effect entry points (`modify_damage` and friends) and the item ones
//! (`process_durability_change`, `repair_with_xp`) keep the one random their callers pass.
//!
//! Smite, Bane of Arthropods and Impaling match mobs when the caller hands in the victim's
//! facts ([`location::facts_from_world`] knows a stored mob's type); an entity known only by
//! [`EntityRef`] has a known type only when it is a player.

pub mod condition;
pub mod effects;
pub mod location;
pub mod provider;
pub mod registry;
pub mod summon;
pub mod value;

#[cfg(test)]
mod tests;

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ComponentType, ComponentValue, ItemStack};

use crate::attribute::AttributeModifier;
use crate::entity::EntityRef;
use crate::living::damage::DamageSource;
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;
use condition::{EffectContext, EntityFacts, requirements_met};
use effects::{EntityEffect, PostAttackEffect, PostAttackTarget};
use registry::{Enchantment, enchantments};
use value::{EffectRandom, float_to_int};

/// `EquipmentSlot.VALUES`: the order of the equipment iteration, and the index order of the
/// `equipment` slices the entry points take.
pub const EQUIPMENT_ORDER: [EquipmentSlot; 8] = [
    EquipmentSlot::Mainhand,
    EquipmentSlot::Offhand,
    EquipmentSlot::Feet,
    EquipmentSlot::Legs,
    EquipmentSlot::Chest,
    EquipmentSlot::Head,
    EquipmentSlot::Body,
    EquipmentSlot::Saddle,
];

/// The enchantments of `stack`'s `enchantments` component with their levels, in the
/// component's order (`runIterationOnItem`), skipping ids the registry does not know.
pub fn item_enchantments(stack: &ItemStack) -> Vec<(&'static Enchantment, i32)> {
    let Some(ComponentValue::Enchantments(component)) = stack.get(ComponentType::ENCHANTMENTS)
    else {
        return Vec::new();
    };
    component
        .levels
        .iter()
        .filter_map(|(id, level)| enchantments().get(id.id()).map(|e| (e, *level)))
        .collect()
}

/// `runIterationOnEquipment`: per slot of [`EQUIPMENT_ORDER`], the stack's enchantments whose
/// slots hold the slot.
pub fn equipment_enchantments(
    equipment: &[ItemStack],
) -> Vec<(EquipmentSlot, &ItemStack, &'static Enchantment, i32)> {
    let mut out = Vec::new();
    for (slot, stack) in EQUIPMENT_ORDER.iter().zip(equipment) {
        if stack.is_empty() {
            continue;
        }
        for (enchantment, level) in item_enchantments(stack) {
            if enchantment.matching_slot(*slot) {
                out.push((*slot, stack, enchantment, level));
            }
        }
    }
    out
}

/// Whether an enchantment of `stack` has effect component `component` (`EnchantmentHelper.has`;
/// the XP orb picks the items to mend with `repair_with_xp`).
pub fn has_effect(stack: &ItemStack, component: &str) -> bool {
    item_enchantments(stack).iter().any(|(enchantment, _)| {
        !enchantment.values(component).is_empty()
            || !enchantment.entity_effects(component).is_empty()
            || match component {
                "damage_immunity" => !enchantment.damage_immunity.is_empty(),
                "attributes" => !enchantment.attributes.is_empty(),
                "post_attack" => !enchantment.post_attack.is_empty(),
                "equipment_drops" => !enchantment.equipment_drops.is_empty(),
                "location_changed" => !enchantment.location_changed.is_empty(),
                "prevent_equipment_drop" => enchantment.prevent_equipment_drop,
                "prevent_armor_change" => enchantment.prevent_armor_change,
                other => enchantment.unfiltered(other).is_some(),
            }
    })
}

/// The entities of a damage context known only by reference.
struct DamageEntities {
    victim: Option<EntityFacts>,
    attacker: Option<EntityFacts>,
    direct: Option<EntityFacts>,
}

impl DamageEntities {
    fn of(victim: Option<EntityRef>, source: &DamageSource) -> Self {
        Self {
            victim: victim.map(EntityFacts::of_ref),
            attacker: source.causing.map(EntityFacts::of_ref),
            direct: source.direct.map(EntityFacts::of_ref),
        }
    }

    fn context<'a>(&'a self, level: i32, source: &'a DamageSource) -> EffectContext<'a> {
        EffectContext::damage(
            level,
            self.victim.as_ref(),
            source,
            self.attacker.as_ref(),
            self.direct.as_ref(),
        )
    }
}

/// `modifyDamageFilteredValue` over every enchantment of `weapon` (`runIterationOnItem`, no
/// slot check), for component `component`.
pub fn modify_damage_filtered(
    component: &str,
    weapon: &ItemStack,
    victim: Option<&EntityFacts>,
    source: &DamageSource,
    value: f32,
    random: &mut dyn EffectRandom,
) -> f32 {
    let attacker = source.causing.map(EntityFacts::of_ref);
    let direct = source.direct.map(EntityFacts::of_ref);
    let mut value = value;
    for (enchantment, level) in item_enchantments(weapon) {
        let ctx = EffectContext::damage(level, victim, source, attacker.as_ref(), direct.as_ref());
        for effect in enchantment.values(component) {
            if requirements_met(effect.requirements.as_ref(), &ctx, random) {
                value = effect.effect.process(level, random, value);
            }
        }
    }
    value
}

/// [`modify_damage_filtered`] with the attacker's and direct attacker's facts handed in and the
/// level for location-based requirements (M11a: a mob's melee and a projectile hit know both
/// entities' types, so Smite, Bane of Arthropods and Impaling read the victim's type and
/// Power and Punch the arrow).
#[allow(clippy::too_many_arguments, reason = "vanilla's damage context")]
pub fn modify_damage_with(
    component: &str,
    weapon: &ItemStack,
    victim: Option<&EntityFacts>,
    attacker: Option<&EntityFacts>,
    direct: Option<&EntityFacts>,
    source: &DamageSource,
    value: f32,
    random: &mut dyn EffectRandom,
    world: Option<&dyn crate::world::BlockWorld>,
) -> f32 {
    let mut value = value;
    for (enchantment, level) in item_enchantments(weapon) {
        let ctx = EffectContext {
            world,
            ..EffectContext::damage(level, victim, source, attacker, direct)
        };
        for effect in enchantment.values(component) {
            if requirements_met(effect.requirements.as_ref(), &ctx, random) {
                value = effect.effect.process(level, random, value);
            }
        }
    }
    value
}

/// `EnchantmentHelper.processEquipmentDropChance`: `chance` through the `equipment_drops`
/// effects of the victim's equipment first (effects enchanted by the victim), then the
/// attacker's (effects enchanted by the attacker, Looting); only effects whose `affected`
/// is the victim apply. The requirements see the victim as `this` and the source's entities.
pub fn process_equipment_drop_chance(
    victim: &EntityFacts,
    attacker: Option<&EntityFacts>,
    direct: Option<&EntityFacts>,
    source: &DamageSource,
    chance: f32,
    random: &mut dyn EffectRandom,
) -> f32 {
    let items_of = |owner: &EntityFacts| -> Vec<(EquipmentSlot, &Enchantment, i32)> {
        let mut out = Vec::new();
        for slot in EQUIPMENT_ORDER {
            let Some((_, stack)) = owner.equipment.iter().find(|(s, _)| *s == slot) else {
                continue;
            };
            for (enchantment, level) in item_enchantments(stack) {
                if enchantment.matching_slot(slot) {
                    out.push((slot, enchantment, level));
                }
            }
        }
        out
    };
    equipment_drop_chance_from(
        chance,
        &items_of(victim),
        attacker.map(items_of).as_deref(),
        victim,
        attacker,
        direct,
        source,
        random,
    )
}

/// `processEquipmentDropChance` over already-collected equipment enchantments: one
/// side's `equipment_drops` effects whose `enchanted` names that side run in slot
/// order, the requirements seeing the victim as `this`.
#[allow(clippy::too_many_arguments, reason = "vanilla's damage context")]
fn equipment_drop_chance_from(
    chance: f32,
    victim_items: &[(EquipmentSlot, &Enchantment, i32)],
    attacker_items: Option<&[(EquipmentSlot, &Enchantment, i32)]>,
    victim: &EntityFacts,
    attacker: Option<&EntityFacts>,
    direct: Option<&EntityFacts>,
    source: &DamageSource,
    random: &mut dyn EffectRandom,
) -> f32 {
    let mut chance = chance;
    let mut run = |items: &[(EquipmentSlot, &Enchantment, i32)], enchanted: PostAttackTarget| {
        for (_, enchantment, level) in items {
            let ctx = EffectContext::damage(*level, Some(victim), source, attacker, direct);
            for effect in &enchantment.equipment_drops {
                if effect.enchanted == enchanted
                    && effect.affected == PostAttackTarget::Victim
                    && requirements_met(effect.requirements.as_ref(), &ctx, random)
                {
                    chance = effect.effect.process(*level, random, chance);
                }
            }
        }
    };
    run(victim_items, PostAttackTarget::Victim);
    if let Some(items) = attacker_items {
        run(items, PostAttackTarget::Attacker);
    }
    chance
}

fn modify_with_refs(
    component: &str,
    weapon: &ItemStack,
    target: Option<EntityRef>,
    source: &DamageSource,
    value: f32,
    random: &mut dyn EffectRandom,
) -> f32 {
    let victim = target.map(EntityFacts::of_ref);
    modify_damage_filtered(component, weapon, victim.as_ref(), source, value, random)
}

/// `EnchantmentHelper.modifyDamage`: the melee damage of `weapon` against `target`.
pub fn modify_damage(
    weapon: &ItemStack,
    target: Option<EntityRef>,
    source: &DamageSource,
    damage: f32,
    random: &mut JavaRandom,
) -> f32 {
    modify_with_refs("damage", weapon, target, source, damage, random)
}

/// `EnchantmentHelper.getDamageProtection`: the summed protection of `equipment` against
/// `source` (the pipeline caps it at 20).
pub fn damage_protection(
    equipment: &[ItemStack],
    source: &DamageSource,
    random: &mut JavaRandom,
) -> f32 {
    damage_protection_for(equipment, None, source, random)
}

/// [`damage_protection`] with the wearer's facts (the context's `this`).
pub fn damage_protection_for(
    equipment: &[ItemStack],
    victim: Option<&EntityFacts>,
    source: &DamageSource,
    random: &mut dyn EffectRandom,
) -> f32 {
    let attacker = source.causing.map(EntityFacts::of_ref);
    let direct = source.direct.map(EntityFacts::of_ref);
    let mut protection = 0.0;
    for (_, _, enchantment, level) in equipment_enchantments(equipment) {
        let ctx = EffectContext::damage(level, victim, source, attacker.as_ref(), direct.as_ref());
        for effect in enchantment.values("damage_protection") {
            if requirements_met(effect.requirements.as_ref(), &ctx, random) {
                protection = effect.effect.process(level, random, protection);
            }
        }
    }
    protection
}

/// `EnchantmentHelper.isImmuneToDamage`: a `damage_immunity` effect of `equipment` matches.
pub fn is_immune_to_damage(equipment: &[ItemStack], source: &DamageSource) -> bool {
    let entities = DamageEntities::of(None, source);
    // No vanilla immunity draws; a fixed random stands in for the level's.
    let mut random = JavaRandom::new(0);
    equipment_enchantments(equipment)
        .into_iter()
        .any(|(_, _, enchantment, level)| {
            let ctx = entities.context(level, source);
            enchantment
                .damage_immunity
                .iter()
                .any(|requirements| requirements_met(requirements.as_ref(), &ctx, &mut random))
        })
}

/// `EnchantmentHelper.modifyKnockback`.
pub fn modify_knockback(
    weapon: &ItemStack,
    target: Option<EntityRef>,
    source: &DamageSource,
    knockback: f32,
    random: &mut JavaRandom,
) -> f32 {
    modify_with_refs("knockback", weapon, target, source, knockback, random)
}

/// `EnchantmentHelper.modifyArmorEffectiveness` (Breach).
pub fn modify_armor_effectiveness(
    weapon: &ItemStack,
    target: Option<EntityRef>,
    source: &DamageSource,
    effectiveness: f32,
    random: &mut JavaRandom,
) -> f32 {
    modify_with_refs(
        "armor_effectiveness",
        weapon,
        target,
        source,
        effectiveness,
        random,
    )
}

/// `EnchantmentHelper.doPostAttackEffects`: what Fire Aspect, Thorns and friends do after a
/// hit, in the components' order: first the victim's equipment (effects run by the victim's
/// enchanted items, Thorns), then, when the source has a causing entity, the weapon in the main
/// hand (effects run by the attacker's item, Fire Aspect). `explode` (Wind Burst) is reported
/// for the caller to run (M10b B44); `apply_impulse` and the other M10b effects give nothing.
pub fn post_attack(
    weapon: &ItemStack,
    victim_equipment: &[ItemStack],
    source: &DamageSource,
    level_random: &mut dyn EffectRandom,
    entity_random: &mut dyn EffectRandom,
) -> Vec<PostAttackEffect> {
    post_attack_for(
        weapon,
        victim_equipment,
        None,
        source,
        level_random,
        entity_random,
    )
}

/// [`post_attack`] with the victim's facts (the context's `this`).
pub fn post_attack_for(
    weapon: &ItemStack,
    victim_equipment: &[ItemStack],
    victim: Option<&EntityFacts>,
    source: &DamageSource,
    level_random: &mut dyn EffectRandom,
    entity_random: &mut dyn EffectRandom,
) -> Vec<PostAttackEffect> {
    post_attack_with(
        weapon,
        victim_equipment,
        victim,
        None,
        source,
        level_random,
        entity_random,
    )
}

/// [`post_attack_for`] with the attacker's facts (M10b B44: Wind Burst's requirement reads the
/// direct attacker's fall distance and flight): `attacker` stands for the source's causing and
/// direct entity when it is that entity; otherwise they are known by reference only.
/// The collecting form: every effect is drawn first and returned for the caller to apply.
pub fn post_attack_with<'e>(
    weapon: &ItemStack,
    victim_equipment: &[ItemStack],
    victim: Option<&EntityFacts>,
    attacker_facts: Option<&EntityFacts>,
    source: &DamageSource,
    level_random: &mut dyn EffectRandom,
    entity_random: &'e mut (dyn EffectRandom + 'e),
) -> Vec<PostAttackEffect> {
    let mut out = Vec::new();
    {
        let mut collect =
            |effect: PostAttackEffect,
             _: &mut (dyn EffectRandom + 'e),
             _: &mut Option<&mut dyn BlockWorld>| out.push(effect);
        post_attack_run(
            weapon,
            victim_equipment,
            victim,
            attacker_facts,
            source,
            level_random,
            None,
            entity_random,
            &mut collect,
        );
    }
    out
}

/// [`post_attack_with`] applied as it is drawn, in the official order
/// (`Enchantment.doPostAttack` applies each effect before the next one's
/// requirements and values draw): `apply` runs per effect with the entity random,
/// so a hurt the effect deals (its voice-pitch draws on the same stream) lands
/// between this effect's draws and the next one's. The caller keeps that stream
/// in the world while `apply` runs (swap it in around the application).
#[allow(clippy::too_many_arguments, reason = "vanilla's damage context")]
pub fn post_attack_streaming<ER: EffectRandom, A>(
    weapon: &ItemStack,
    victim_equipment: &[ItemStack],
    victim: Option<&EntityFacts>,
    attacker_facts: Option<&EntityFacts>,
    source: &DamageSource,
    level_random: &mut dyn EffectRandom,
    world: Option<&mut dyn BlockWorld>,
    entity_random: &mut ER,
    apply: A,
) where
    A: for<'x> FnMut(PostAttackEffect, &mut ER, &'x mut Option<&mut dyn BlockWorld>),
{
    post_attack_run(
        weapon,
        victim_equipment,
        victim,
        attacker_facts,
        source,
        level_random,
        world,
        entity_random,
        apply,
    );
}

#[allow(clippy::too_many_arguments, reason = "vanilla's damage context")]
fn post_attack_run<ER: EffectRandom + ?Sized, A>(
    weapon: &ItemStack,
    victim_equipment: &[ItemStack],
    victim: Option<&EntityFacts>,
    attacker_facts: Option<&EntityFacts>,
    source: &DamageSource,
    level_random: &mut dyn EffectRandom,
    mut world: Option<&mut dyn BlockWorld>,
    entity_random: &mut ER,
    mut apply: A,
) where
    A: for<'x> FnMut(PostAttackEffect, &mut ER, &'x mut Option<&mut dyn BlockWorld>),
{
    let known = |entity: crate::entity::EntityRef| match attacker_facts {
        Some(facts) if facts.entity == entity => facts.clone(),
        _ => EntityFacts::of_ref(entity),
    };
    let attacker = source.causing.map(known);
    let direct = source.direct.map(known);
    let mut run = |enchanted: PostAttackTarget,
                   slot: EquipmentSlot,
                   stack: &ItemStack,
                   enchantment: &Enchantment,
                   level: i32,
                   level_random: &mut dyn EffectRandom,
                   entity_random: &mut ER,
                   apply: &mut A| {
        for effect in &enchantment.post_attack {
            if effect.enchanted != enchanted {
                continue;
            }
            // The context (and its borrow of the level) lives for the check only.
            let met = {
                let ctx = EffectContext {
                    world: world.as_deref(),
                    ..EffectContext::damage(
                        level,
                        victim,
                        source,
                        attacker.as_ref(),
                        direct.as_ref(),
                    )
                };
                requirements_met(effect.requirements.as_ref(), &ctx, level_random)
            };
            if !met {
                continue;
            }
            let present = match effect.affected {
                PostAttackTarget::Attacker => source.causing.is_some(),
                PostAttackTarget::DamagingEntity => source.direct.is_some(),
                PostAttackTarget::Victim => true,
            };
            if present {
                let item = EnchantedItem {
                    owner: enchanted,
                    slot,
                    stack,
                };
                post_attack_effect(
                    &effect.effect,
                    level,
                    effect.affected,
                    &item,
                    entity_random,
                    apply,
                    &mut world,
                    victim,
                    attacker.as_ref(),
                    direct.as_ref(),
                    source,
                );
            }
        }
    };
    for (slot, stack, enchantment, level) in equipment_enchantments(victim_equipment) {
        run(
            PostAttackTarget::Victim,
            slot,
            stack,
            enchantment,
            level,
            level_random,
            entity_random,
            &mut apply,
        );
    }
    if source.causing.is_some() && !weapon.is_empty() {
        for (enchantment, level) in item_enchantments(weapon) {
            if enchantment.matching_slot(EquipmentSlot::Mainhand) {
                run(
                    PostAttackTarget::Attacker,
                    EquipmentSlot::Mainhand,
                    weapon,
                    enchantment,
                    level,
                    level_random,
                    entity_random,
                    &mut apply,
                );
            }
        }
    }
}

/// `EnchantedItemInUse`: the item, its slot and whose it is.
struct EnchantedItem<'a> {
    owner: PostAttackTarget,
    slot: EquipmentSlot,
    stack: &'a ItemStack,
}

#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "vanilla's damage context; one arm per effect"
)]
fn post_attack_effect<ER: EffectRandom + ?Sized, A>(
    effect: &EntityEffect,
    level: i32,
    target: PostAttackTarget,
    item: &EnchantedItem<'_>,
    random: &mut ER,
    apply: &mut A,
    world: &mut Option<&mut dyn BlockWorld>,
    victim: Option<&EntityFacts>,
    attacker: Option<&EntityFacts>,
    direct: Option<&EntityFacts>,
    source: &DamageSource,
) where
    A: for<'x> FnMut(PostAttackEffect, &mut ER, &'x mut Option<&mut dyn BlockWorld>),
{
    match effect {
        EntityEffect::AllOf(effects) => {
            for effect in effects {
                post_attack_effect(
                    effect, level, target, item, random, apply, world, victim, attacker, direct,
                    source,
                );
            }
        }
        EntityEffect::Ignite(duration) => apply(
            PostAttackEffect::Ignite {
                target,
                seconds: duration.calculate(level),
            },
            random,
            world,
        ),
        EntityEffect::DamageEntity { min, max, kind } => {
            let (min, max) = (min.calculate(level), max.calculate(level));
            // `Mth.randomBetween(random, min, max)`.
            let amount = random.next_float() * (max - min) + min;
            apply(
                PostAttackEffect::DamageEntity {
                    target,
                    kind: kind.clone(),
                    amount,
                    owner: item.owner,
                },
                random,
                world,
            );
        }
        EntityEffect::ChangeItemDamage(amount) => {
            if item.stack.max_damage().is_some() && item.stack.has(ComponentType::DAMAGE) {
                apply(
                    PostAttackEffect::ChangeItemDamage {
                        amount: float_to_int(amount.calculate(level)),
                        owner: item.owner,
                        slot: item.slot,
                    },
                    random,
                    world,
                );
            }
        }
        EntityEffect::Deferred(effects::DeferredEffect::ApplyMobEffect(effect)) => {
            if let Some((effect_id, duration, amplifier)) = effect.roll(level, random) {
                apply(
                    PostAttackEffect::MobEffect {
                        target,
                        effect: effect_id,
                        duration,
                        amplifier,
                    },
                    random,
                    world,
                );
            }
        }
        // M10b B44: Wind Burst's burst at the affected entity.
        EntityEffect::Deferred(effects::DeferredEffect::Explode(effect)) => {
            apply(
                PostAttackEffect::Explode {
                    target,
                    effect: effect.clone(),
                    level,
                },
                random,
                world,
            );
        }
        // Channeling's bolt and thunder, applied at their place in the effect list: the
        // level is lent by a caller that has one (a projectile hit), never by a melee
        // caller whose world lives inside the state its apply closes over.
        EntityEffect::SummonEntity(effect) => {
            let facts = match target {
                PostAttackTarget::Victim => victim,
                PostAttackTarget::Attacker => attacker,
                PostAttackTarget::DamagingEntity => direct,
            };
            if let (Some(world), Some(facts)) = (world.as_deref_mut(), facts) {
                summon::apply_summon(
                    world,
                    item.stack,
                    effect,
                    facts.entity,
                    facts.pos,
                    level,
                    source.causing,
                );
            }
        }
        EntityEffect::PlaySound(sound) => {
            let facts = match target {
                PostAttackTarget::Victim => victim,
                PostAttackTarget::Attacker => attacker,
                PostAttackTarget::DamagingEntity => direct,
            };
            if let (Some(world), Some(facts)) = (world.as_deref_mut(), facts) {
                summon::apply_sound(world, sound, facts.entity, facts.pos, level);
            }
        }
        EntityEffect::ReplaceDisk(_)
        | EntityEffect::ReplaceBlock(_)
        | EntityEffect::SetBlockProperties(_)
        | EntityEffect::SpawnParticles(_)
        | EntityEffect::NoOp(_)
        | EntityEffect::Deferred(_) => {}
    }
}

/// `processDurabilityChange`-style value components of the item context (`item_damage`,
/// `repair_with_xp`, `ammo_use`, ...): `amount` through every enchantment of `stack`, as a
/// float, truncated to an int at the end.
pub fn process_item_value(
    component: &str,
    stack: &ItemStack,
    tool: &ItemStack,
    amount: i32,
    random: &mut dyn EffectRandom,
) -> i32 {
    let mut value = value::int_to_float(amount);
    for (enchantment, level) in item_enchantments(stack) {
        let ctx = EffectContext::item(level, tool);
        for effect in enchantment.values(component) {
            if requirements_met(effect.requirements.as_ref(), &ctx, random) {
                value = effect.effect.process(level, random, value);
            }
        }
    }
    float_to_int(value)
}

/// `EnchantmentHelper.processDurabilityChange` (Unbreaking's `remove_binomial` on the
/// engine): the damage `stack` actually takes.
pub fn process_durability_change(stack: &ItemStack, damage: i32, random: &mut JavaRandom) -> i32 {
    process_item_value("item_damage", stack, stack, damage, random)
}

/// `EnchantmentHelper.modifyDurabilityToRepairFromXp` (Mending): the durability `xp` points
/// repair on `stack`, never negative; 0 for a stack none of whose enchantments has a
/// `repair_with_xp` effect (the orb never picks it).
pub fn repair_with_xp(stack: &ItemStack, xp: i32, random: &mut JavaRandom) -> i32 {
    if !has_effect(stack, "repair_with_xp") {
        return 0;
    }
    process_item_value("repair_with_xp", stack, stack, xp, random).max(0)
}

/// The `attributes` effects of `stack`'s enchantments in `slot` (D21 applies them): the
/// attribute key and the modifier, whose id is suffixed with `/<slot>`
/// (`minecraft:enchantment.sweeping_edge/mainhand`).
pub fn attribute_modifiers(
    stack: &ItemStack,
    slot: EquipmentSlot,
) -> Vec<(String, AttributeModifier)> {
    let mut out = Vec::new();
    for (enchantment, level) in item_enchantments(stack) {
        if !enchantment.matching_slot(slot) {
            continue;
        }
        for effect in &enchantment.attributes {
            out.push((
                effect.attribute.clone(),
                effect.modifier(level, slot.name()),
            ));
        }
    }
    out
}

/// `prevent_equipment_drop` (Curse of Vanishing).
pub fn prevents_equipment_drop(stack: &ItemStack) -> bool {
    has_effect(stack, "prevent_equipment_drop")
}

/// `prevent_armor_change` (Curse of Binding).
pub fn prevents_armor_change(stack: &ItemStack) -> bool {
    has_effect(stack, "prevent_armor_change")
}
