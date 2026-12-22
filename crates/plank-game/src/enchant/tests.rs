//! Tests of the enchantment-effect evaluator (M10 design D34, package EN).

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ComponentType, ComponentValue, ItemStack};
use plank_types::{BlockPos, GameMode, Vec3};
use serde_json::json;

use super::condition::{EffectContext, EntityFacts, PlayerFactsPart, test as condition_test};
use super::effects::{PostAttackEffect, PostAttackTarget};
use super::location::{
    EnchantOutcome, LocationEffectState, facts_from_world, run_location_changed,
    stop_location_based_effects,
};
use super::registry::enchantments;
use super::value::{LevelBasedValue, SourceRandom, ValueEffect};
use super::*;
use crate::attribute::Operation;
use crate::inventory::durability::{Durability, hurt_and_break};
use crate::loot::random::{LegacyRandom, RandomSource};
use crate::loot::table::decode_effect_condition;
use crate::loot::tests::tool;
use crate::world::BlockWorld;
use crate::world::memory::MemoryWorld;

fn source(kind: &str) -> DamageSource {
    DamageSource::of(kind)
}

/// A melee hit by player 1.
fn melee() -> DamageSource {
    DamageSource {
        kind: "minecraft:player_attack".to_owned(),
        direct: Some(EntityRef::Player(1)),
        causing: Some(EntityRef::Player(1)),
        position: None,
    }
}

/// Equipment in [`EQUIPMENT_ORDER`] from `(slot, stack)` pairs.
fn equipment(pieces: Vec<(EquipmentSlot, ItemStack)>) -> Vec<ItemStack> {
    let mut out = vec![ItemStack::EMPTY; EQUIPMENT_ORDER.len()];
    for (slot, stack) in pieces {
        let index = EQUIPMENT_ORDER.iter().position(|s| *s == slot).unwrap();
        out[index] = stack;
    }
    out
}

fn diamond_armor(enchantment: &str, level: i32) -> Vec<ItemStack> {
    equipment(vec![
        (
            EquipmentSlot::Head,
            tool("minecraft:diamond_helmet", &[(enchantment, level)]),
        ),
        (
            EquipmentSlot::Chest,
            tool("minecraft:diamond_chestplate", &[(enchantment, level)]),
        ),
        (
            EquipmentSlot::Legs,
            tool("minecraft:diamond_leggings", &[(enchantment, level)]),
        ),
        (
            EquipmentSlot::Feet,
            tool("minecraft:diamond_boots", &[(enchantment, level)]),
        ),
    ])
}

/// `CombatRules.getDamageAfterMagicAbsorb`'s multiplier: the pipeline's EPF cap of 20.
fn magic_multiplier(epf: f32) -> f32 {
    1.0 - epf.clamp(0.0, 20.0) / 25.0
}

#[test]
fn every_enchantment_parses() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let all = enchantments();
    assert!(all.errors().is_empty(), "{:?}", all.errors());
    let entries = plank_data::registry::registry_data(registry::REGISTRY).unwrap();
    assert_eq!(all.len(), entries.len());
    assert_eq!(all.iter().count(), entries.len());
    // Registry ids are the items' enchantment ids.
    for enchantment in all.iter() {
        assert_eq!(
            plank_items::registry::id_of(registry::REGISTRY, enchantment.key),
            Some(enchantment.id),
            "{}",
            enchantment.key
        );
    }
    let sharpness = all.by_key("minecraft:sharpness").unwrap();
    assert_eq!(sharpness.max_level, 5);
    assert_eq!(sharpness.values("damage").len(), 1);
    let thorns = all.by_key("minecraft:thorns").unwrap();
    assert_eq!(thorns.post_attack[0].enchanted, PostAttackTarget::Victim);
    assert_eq!(thorns.post_attack[0].affected, PostAttackTarget::Attacker);
    let soul_speed = all.by_key("minecraft:soul_speed").unwrap();
    assert_eq!(soul_speed.location_changed.len(), 2);
    assert_eq!(soul_speed.entity_effects("tick").len(), 2);
    assert!(
        all.by_key("minecraft:quick_charge")
            .unwrap()
            .unfiltered("crossbow_charge_time")
            .is_some()
    );
}

#[test]
fn level_based_values() {
    let decode = |value: serde_json::Value| LevelBasedValue::decode(&value).unwrap();
    let linear =
        decode(json!({"type": "minecraft:linear", "base": 1.0, "per_level_above_first": 0.5}));
    assert_eq!(
        (1..=5).map(|l| linear.calculate(l)).collect::<Vec<_>>(),
        [1.0, 1.5, 2.0, 2.5, 3.0]
    );
    // Sweeping Edge: l / (l + 1).
    let fraction = decode(json!({
        "type": "minecraft:fraction",
        "numerator": {"type": "minecraft:linear", "base": 1.0, "per_level_above_first": 1.0},
        "denominator": {"type": "minecraft:linear", "base": 2.0, "per_level_above_first": 1.0}
    }));
    assert_eq!(fraction.calculate(1), 0.5);
    assert_eq!(fraction.calculate(3), 0.75);
    let zero = decode(json!({"type": "minecraft:fraction", "numerator": 1.0, "denominator": 0.0}));
    assert_eq!(zero.calculate(1), 0.0);
    // Wind Burst's knockback: the list, then the fallback.
    let lookup = decode(json!({
        "type": "minecraft:lookup",
        "values": [1.2, 1.75, 2.2],
        "fallback": {"type": "minecraft:linear", "base": 1.5, "per_level_above_first": 0.35}
    }));
    assert_eq!(lookup.calculate(2), 1.75);
    assert_eq!(lookup.calculate(3), 2.2);
    assert_eq!(lookup.calculate(4), 1.5 + 0.35 * 3.0);
    // Frost Walker's radius: 3 + (l − 1), clamped to 0..=16.
    let clamped = decode(json!({
        "type": "minecraft:clamped", "min": 0.0, "max": 16.0,
        "value": {"type": "minecraft:linear", "base": 3.0, "per_level_above_first": 1.0}
    }));
    assert_eq!(clamped.calculate(2), 4.0);
    assert_eq!(clamped.calculate(100), 16.0);
    assert_eq!(clamped.calculate(-10), 0.0);
    // Efficiency: l² + 1.
    let squared = decode(json!({"type": "minecraft:levels_squared", "added": 1.0}));
    assert_eq!(squared.calculate(5), 26.0);
    assert_eq!(decode(json!(2.5)).calculate(9), 2.5);
    // Value effects.
    let mut random = JavaRandom::new(1);
    let effect = |value: serde_json::Value| ValueEffect::decode(&value).unwrap();
    assert_eq!(
        effect(json!({"type": "minecraft:multiply", "factor": 2.0})).process(1, &mut random, 5.0),
        10.0
    );
    assert_eq!(
        effect(json!({"type": "minecraft:set", "value": 0.0})).process(1, &mut random, 5.0),
        0.0
    );
    let all_of = effect(json!({"type": "minecraft:all_of", "effects": [
        {"type": "minecraft:add", "value": 1.0},
        {"type": "minecraft:multiply", "factor": 3.0}
    ]}));
    assert_eq!(all_of.process(1, &mut random, 1.0), 6.0);
}

#[test]
fn sharpness_1_to_5() {
    let mut random = JavaRandom::new(3);
    let victim = Some(EntityRef::Player(2));
    for (level, bonus) in [(1, 1.0), (2, 1.5), (3, 2.0), (4, 2.5), (5, 3.0)] {
        let sword = tool("minecraft:diamond_sword", &[("sharpness", level)]);
        assert_eq!(
            modify_damage(&sword, victim, &melee(), 7.0, &mut random),
            7.0 + bonus
        );
    }
    // Smite never matches a player; no enchantment changes nothing.
    let smite = tool("minecraft:diamond_sword", &[("smite", 5)]);
    assert_eq!(
        modify_damage(&smite, victim, &melee(), 7.0, &mut random),
        7.0
    );
    let plain = tool("minecraft:diamond_sword", &[]);
    assert_eq!(
        modify_damage(&plain, victim, &melee(), 7.0, &mut random),
        7.0
    );
}

#[test]
fn protection_epf_cap_20() {
    let mut random = JavaRandom::new(5);
    let armor = diamond_armor("protection", 4);
    let epf = damage_protection(&armor, &melee(), &mut random);
    assert_eq!(epf, 16.0);
    // S21: 10 → 1.08 after armor (×0.3) and protection (×0.36).
    assert!((magic_multiplier(epf) - 0.36).abs() < 1e-6);
    // Sources that bypass invulnerability ignore protection.
    assert_eq!(
        damage_protection(&armor, &source("minecraft:generic_kill"), &mut random),
        0.0
    );
    // Blast Protection IV adds 8 per piece against explosions: 16 + 32, capped at 20.
    let mut mixed = armor.clone();
    mixed[2] = tool(
        "minecraft:diamond_boots",
        &[("protection", 4), ("blast_protection", 4)],
    );
    let epf = damage_protection(&mixed, &source("minecraft:explosion"), &mut random);
    assert_eq!(epf, 24.0);
    assert!((magic_multiplier(epf) - 0.2).abs() < 1e-6);
    // Protection held in the hand is not worn.
    let held = equipment(vec![(
        EquipmentSlot::Mainhand,
        tool("minecraft:diamond_chestplate", &[("protection", 4)]),
    )]);
    assert_eq!(damage_protection(&held, &melee(), &mut random), 0.0);
}

#[test]
fn feather_falling_only_fall() {
    let mut random = JavaRandom::new(7);
    let boots = equipment(vec![(
        EquipmentSlot::Feet,
        tool("minecraft:diamond_boots", &[("feather_falling", 4)]),
    )]);
    let fall = damage_protection(&boots, &source("minecraft:fall"), &mut random);
    assert_eq!(fall, 12.0);
    // S13: Feather Falling IV leaves 0.52 of a fall hurt.
    assert!((magic_multiplier(fall) - 0.52).abs() < 1e-6);
    assert_eq!(
        damage_protection(&boots, &source("minecraft:ender_pearl"), &mut random),
        12.0
    );
    for kind in [
        "minecraft:generic",
        "minecraft:in_fire",
        "minecraft:explosion",
    ] {
        assert_eq!(
            damage_protection(&boots, &source(kind), &mut random),
            0.0,
            "{kind}"
        );
    }
    assert_eq!(damage_protection(&boots, &melee(), &mut random), 0.0);
}

#[test]
fn blast_projectile_fire_tags() {
    let mut random = JavaRandom::new(9);
    let cases = [
        ("blast_protection", "minecraft:explosion", 8.0),
        ("blast_protection", "minecraft:player_explosion", 8.0),
        ("blast_protection", "minecraft:in_fire", 0.0),
        ("fire_protection", "minecraft:in_fire", 8.0),
        ("fire_protection", "minecraft:lava", 8.0),
        ("fire_protection", "minecraft:hot_floor", 8.0),
        ("fire_protection", "minecraft:arrow", 0.0),
        ("projectile_protection", "minecraft:arrow", 8.0),
        ("projectile_protection", "minecraft:trident", 8.0),
        ("projectile_protection", "minecraft:explosion", 0.0),
    ];
    for (enchantment, kind, expected) in cases {
        let chest = equipment(vec![(
            EquipmentSlot::Chest,
            tool("minecraft:diamond_chestplate", &[(enchantment, 4)]),
        )]);
        assert_eq!(
            damage_protection(&chest, &source(kind), &mut random),
            expected,
            "{enchantment} vs {kind}"
        );
    }
}

#[test]
fn damage_immunity_frost_walker() {
    let boots = equipment(vec![(
        EquipmentSlot::Feet,
        tool("minecraft:diamond_boots", &[("frost_walker", 2)]),
    )]);
    assert!(is_immune_to_damage(&boots, &source("minecraft:hot_floor")));
    assert!(!is_immune_to_damage(&boots, &source("minecraft:fall")));
    assert!(!is_immune_to_damage(&boots, &source("minecraft:in_fire")));
    // Only in the feet slot.
    let held = equipment(vec![(
        EquipmentSlot::Mainhand,
        tool("minecraft:diamond_boots", &[("frost_walker", 2)]),
    )]);
    assert!(!is_immune_to_damage(&held, &source("minecraft:hot_floor")));
    assert!(!is_immune_to_damage(&[], &source("minecraft:hot_floor")));
}

#[test]
fn knockback_add() {
    let mut random = JavaRandom::new(11);
    let victim = Some(EntityRef::Player(2));
    for (level, expected) in [(1, 1.0), (2, 2.0)] {
        let sword = tool("minecraft:iron_sword", &[("knockback", level)]);
        assert_eq!(
            modify_knockback(&sword, victim, &melee(), 0.0, &mut random),
            expected
        );
    }
    // Punch needs an arrow as the direct attacker: not in melee.
    let bow = tool("minecraft:bow", &[("punch", 2)]);
    assert_eq!(
        modify_knockback(&bow, victim, &melee(), 0.0, &mut random),
        0.0
    );
}

#[test]
fn breach_armor_effectiveness() {
    let mut random = JavaRandom::new(13);
    let victim = Some(EntityRef::Player(2));
    for (level, expected) in [(1, 0.85), (2, 0.7), (4, 0.4)] {
        let mace = tool("minecraft:mace", &[("breach", level)]);
        let value = modify_armor_effectiveness(&mace, victim, &melee(), 1.0, &mut random);
        assert!((value - expected).abs() < 1e-6, "{level}: {value}");
    }
}

#[test]
fn sweeping_edge_attribute() {
    let sword = tool("minecraft:diamond_sword", &[("sweeping_edge", 3)]);
    let modifiers = attribute_modifiers(&sword, EquipmentSlot::Mainhand);
    assert_eq!(modifiers.len(), 1);
    let (attribute, modifier) = &modifiers[0];
    assert_eq!(attribute, "minecraft:sweeping_damage_ratio");
    assert_eq!(modifier.id, "minecraft:enchantment.sweeping_edge/mainhand");
    assert!((modifier.amount - 0.75).abs() < 1e-6);
    assert_eq!(modifier.operation, Operation::AddValue);
    assert!(attribute_modifiers(&sword, EquipmentSlot::Offhand).is_empty());
    // Armor attributes per worn slot: Respiration on a helmet.
    let helmet = tool("minecraft:diamond_helmet", &[("respiration", 3)]);
    let modifiers = attribute_modifiers(&helmet, EquipmentSlot::Head);
    assert_eq!(modifiers[0].0, "minecraft:oxygen_bonus");
    assert_eq!(modifiers[0].1.id, "minecraft:enchantment.respiration/head");
    assert_eq!(modifiers[0].1.amount, 3.0);
    assert!(attribute_modifiers(&helmet, EquipmentSlot::Chest).is_empty());
}

#[test]
fn fire_aspect_ignite_effect() {
    let mut random = JavaRandom::new(17);
    let mut level = JavaRandom::new(17);
    let sword = tool("minecraft:diamond_sword", &[("fire_aspect", 2)]);
    assert_eq!(
        post_attack(&sword, &[], &melee(), &mut level, &mut random),
        [PostAttackEffect::Ignite {
            target: PostAttackTarget::Victim,
            seconds: 8.0
        }]
    );
    let level_one = tool("minecraft:diamond_sword", &[("fire_aspect", 1)]);
    assert_eq!(
        post_attack(&level_one, &[], &melee(), &mut level, &mut random),
        [PostAttackEffect::Ignite {
            target: PostAttackTarget::Victim,
            seconds: 4.0
        }]
    );
    // Not direct (a projectile of player 1): nothing.
    let indirect = DamageSource {
        kind: "minecraft:arrow".to_owned(),
        direct: Some(EntityRef::Stored(9)),
        causing: Some(EntityRef::Player(1)),
        position: None,
    };
    assert!(post_attack(&sword, &[], &indirect, &mut level, &mut random).is_empty());
    // No causing entity: the weapon's effects do not run.
    assert!(
        post_attack(
            &sword,
            &[],
            &source("minecraft:generic"),
            &mut level,
            &mut random
        )
        .is_empty()
    );
}

#[test]
fn thorns_random_damage_and_item_damage() {
    let mut random = JavaRandom::new(19);
    let mut level = JavaRandom::new(19);
    let armor = equipment(vec![(
        EquipmentSlot::Chest,
        tool("minecraft:diamond_chestplate", &[("thorns", 3)]),
    )]);
    let fist = ItemStack::EMPTY;
    let hits = 4000;
    let mut procs = 0;
    for _ in 0..hits {
        let effects = post_attack(&fist, &armor, &melee(), &mut level, &mut random);
        if effects.is_empty() {
            continue;
        }
        procs += 1;
        assert_eq!(effects.len(), 2);
        let PostAttackEffect::DamageEntity {
            target,
            kind,
            amount,
            owner,
        } = &effects[0]
        else {
            panic!("{effects:?}");
        };
        assert_eq!(*target, PostAttackTarget::Attacker);
        assert_eq!(kind, "minecraft:thorns");
        assert_eq!(*owner, PostAttackTarget::Victim);
        assert!((1.0..5.0).contains(amount), "{amount}");
        assert_eq!(
            effects[1],
            PostAttackEffect::ChangeItemDamage {
                amount: 2,
                owner: PostAttackTarget::Victim,
                slot: EquipmentSlot::Chest
            }
        );
    }
    // Thorns III procs with chance 0.45.
    let rate = f64::from(procs) / f64::from(hits);
    assert!((0.42..0.48).contains(&rate), "{rate}");
    // Thorns on a held item does nothing (slots: any, but the attacker-side list is empty).
    let sword = tool("minecraft:diamond_sword", &[("thorns", 3)]);
    for _ in 0..50 {
        assert!(post_attack(&sword, &[], &melee(), &mut level, &mut random).is_empty());
    }
}

/// Bane of Arthropods III: the post-attack `apply_mob_effect` draws, in the official order
/// (`ApplyMobEffect.apply`): the effect from `to_apply` (`nextInt(size)`, even for one), the
/// duration between the level-based seconds (`nextFloat`, times 20, rounded), then the
/// amplifier (bounded below by 0); a non-arthropod or an indirect hit draws by its
/// requirements alone and applies nothing.
#[test]
fn bane_of_arthropods_slows_its_victim() {
    let mut world = MemoryWorld::new();
    let spider = world.add_mob("minecraft:spider", Vec3::new(0.5, 64.0, 0.5));
    let victim = facts_from_world(world.as_dyn(), EntityRef::Stored(spider)).unwrap();
    let sword = tool("minecraft:diamond_sword", &[("bane_of_arthropods", 3)]);
    // The twin random walks the official draws for level 3: seconds in [1.5, 2.5], amplifier 3.
    let mut twin = JavaRandom::new(42);
    assert_eq!(RandomSource::next_int_bounded(&mut twin, 1), 0);
    let seconds = twin.next_float() * (2.5 - 1.5) + 1.5;
    #[allow(
        clippy::cast_possible_truncation,
        reason = "Math.round of a tick count"
    )]
    let ticks = (seconds * 20.0 + 0.5).floor() as i32;
    assert_eq!(twin.next_float() * (3.0 - 3.0) + 3.0, 3.0);
    // The effect roll draws from the entity random (`ApplyMobEffect.apply` uses
    // `living.getRandom()`); the level random (the requirements' source) is untouched by
    // it — Bane's requirements themselves draw nothing.
    let mut level = JavaRandom::new(104);
    let mut entity = JavaRandom::new(42);
    let effects = post_attack_for(
        &sword,
        &[],
        Some(&victim),
        &melee(),
        &mut level,
        &mut entity,
    );
    let slowness =
        plank_items::registry::id_of("minecraft:mob_effect", "minecraft:slowness").unwrap();
    assert_eq!(
        effects,
        [PostAttackEffect::MobEffect {
            target: PostAttackTarget::Victim,
            effect: slowness,
            duration: ticks,
            amplifier: 3,
        }]
    );
    // The entity random advanced by exactly the three official draws; the level random
    // is unchanged.
    assert_eq!(entity.next_long(), twin.next_long());
    assert_eq!(level.next_long(), JavaRandom::new(104).next_long());
    // A cow is no arthropod: nothing.
    let cow = world.add_mob("minecraft:cow", Vec3::new(2.5, 64.0, 0.5));
    let cow_facts = facts_from_world(world.as_dyn(), EntityRef::Stored(cow)).unwrap();
    let mut level = JavaRandom::new(104);
    let mut entity = JavaRandom::new(42);
    assert!(
        post_attack_for(
            &sword,
            &[],
            Some(&cow_facts),
            &melee(),
            &mut level,
            &mut entity
        )
        .is_empty()
    );
    // An indirect hit (the bow's arrow) fails `is_direct`: nothing.
    let indirect = DamageSource {
        kind: "minecraft:arrow".to_owned(),
        direct: Some(EntityRef::Stored(9)),
        causing: Some(EntityRef::Player(1)),
        position: None,
    };
    assert!(
        post_attack_for(
            &sword,
            &[],
            Some(&victim),
            &indirect,
            &mut level,
            &mut entity
        )
        .is_empty()
    );
}

/// Channeling's `summon_entity` and `play_sound` run inside the streaming loop when the
/// level is lent: the bolt is spawned on the victim and the thunder queued; with no level
/// lent nothing is summoned.
#[test]
fn channeling_summon_and_thunder_apply_inside_the_streaming_loop() {
    use crate::entity::projectile::Projectile;
    use crate::entity::{Entity, EntityBase, EntityKind, add_fresh_entity};
    use crate::world::events::WorldEvent;

    let mut world = MemoryWorld::new();
    let (min_y, height) = (world.min_y(), world.height());
    world.context().entities.set_height(min_y, height);
    world.context().environment.thundering = true;
    world.set_sky_light(BlockPos::new(0, 64, 0), 15);
    world.add_player(crate::world::PlayerFacts::standing(
        500,
        Vec3::new(-8.5, 64.0, 0.5),
    ));
    // The direct attacker: a thrown trident in the store.
    let type_id = crate::entity::types::type_id("minecraft:trident").unwrap();
    let info = crate::entity::types::info(type_id).unwrap();
    let trident_id = world.context().entity_ids.next();
    add_fresh_entity(
        &mut world,
        Entity {
            base: EntityBase::new(
                trident_id,
                0x7000,
                type_id,
                Vec3::new(1.5, 64.0, 0.5),
                info.width,
                info.height,
            ),
            kind: EntityKind::Projectile(Box::new(
                Projectile::for_type("minecraft:trident").unwrap(),
            )),
        },
    );
    let cow = world.add_mob("minecraft:cow", Vec3::new(0.5, 64.0, 0.5));
    let victim = facts_from_world(world.as_dyn(), EntityRef::Stored(cow)).unwrap();
    let direct = facts_from_world(world.as_dyn(), EntityRef::Stored(trident_id)).unwrap();
    let source = DamageSource {
        kind: "minecraft:trident".to_owned(),
        direct: Some(EntityRef::Stored(trident_id)),
        causing: Some(EntityRef::Player(500)),
        position: None,
    };
    let weapon = tool("minecraft:trident", &[("minecraft:channeling", 1)]);
    let mut level = JavaRandom::new(1);
    let mut entity = JavaRandom::new(2);
    let bolts = |world: &MemoryWorld| {
        world
            .context_ref()
            .entities
            .iter()
            .filter(|e| matches!(e.kind, EntityKind::Lightning(_)))
            .count()
    };
    let thunder = crate::entity::mob::sounds::sound_id("minecraft:item.trident.thunder").unwrap();
    let thunders = |world: &mut MemoryWorld| {
        world
            .context()
            .events
            .drain()
            .filter(|event| matches!(event, WorldEvent::Sound { sound, .. } if *sound == thunder))
            .count()
    };
    // With no level lent, the effects needing one cannot apply.
    post_attack_streaming(
        &weapon,
        &[],
        Some(&victim),
        Some(&direct),
        &source,
        &mut SourceRandom(&mut level),
        None,
        &mut entity,
        &mut |_: PostAttackEffect, _: &mut JavaRandom, _: &mut Option<&mut dyn BlockWorld>| {},
    );
    assert_eq!(bolts(&world), 0, "no bolt without a level");
    assert_eq!(thunders(&mut world), 0, "no thunder without a level");

    // The level lent: the bolt on the victim and the thunder, inside the loop.
    post_attack_streaming(
        &weapon,
        &[],
        Some(&victim),
        Some(&direct),
        &source,
        &mut SourceRandom(&mut level),
        Some(&mut world),
        &mut entity,
        &mut |_: PostAttackEffect, _: &mut JavaRandom, _: &mut Option<&mut dyn BlockWorld>| {},
    );
    assert_eq!(bolts(&world), 1, "the bolt");
    assert_eq!(thunders(&mut world), 1, "the thunder sound");
}

/// The pre-engine Unbreaking of `durability.rs`, as the reference rates.
fn reference_unbreaking(stack: &ItemStack, amount: i32, random: &mut dyn RandomSource) -> i32 {
    let id = plank_items::registry::id_of("minecraft:enchantment", "minecraft:unbreaking").unwrap();
    let level = crate::loot::eval::enchantment_level(stack, id);
    if level <= 0 {
        return amount;
    }
    let armor = plank_data::tags::registry_tag("minecraft:item", "minecraft:enchantable/armor")
        .is_some_and(|tag| tag.contains(u32::from(stack.item().raw())));
    let l = f32::from(u8::try_from(level).unwrap());
    let chance = if armor {
        (2.0 + 2.0 * (l - 1.0)) / (10.0 + 5.0 * (l - 1.0))
    } else {
        (1.0 + (l - 1.0)) / (2.0 + (l - 1.0))
    };
    let removed = (0..amount).filter(|_| random.next_float() < chance).count();
    amount - i32::try_from(removed).unwrap()
}

#[test]
fn unbreaking_on_engine_same_rates() {
    for item in ["minecraft:diamond_pickaxe", "minecraft:diamond_helmet"] {
        for level in 0..=3 {
            let stack = tool(item, &[("unbreaking", level)]);
            let mut engine = LegacyRandom::new(42);
            let mut reference = LegacyRandom::new(42);
            for amount in [1, 2, 5, 17, 100] {
                let got = process_item_value(
                    "item_damage",
                    &stack,
                    &stack,
                    amount,
                    &mut SourceRandom(&mut engine),
                );
                assert_eq!(
                    got,
                    reference_unbreaking(&stack, amount, &mut reference),
                    "{item} {level} {amount}"
                );
            }
        }
    }
    // Through `hurt_and_break`: Unbreaking III on a tool absorbs about 3/4.
    let mut random = LegacyRandom::new(7);
    let mut pickaxe = tool("minecraft:diamond_pickaxe", &[("unbreaking", 3)]);
    for _ in 0..1000 {
        hurt_and_break(&mut pickaxe, 1, false, &mut random);
    }
    assert!(
        (180..=320).contains(&pickaxe.damage()),
        "{}",
        pickaxe.damage()
    );
    // The normal approximation above 128 points stays within 0..=n.
    let mut random = JavaRandom::new(1);
    let left = process_durability_change(
        &tool("minecraft:diamond_pickaxe", &[("unbreaking", 1)]),
        400,
        &mut random,
    );
    assert!((140..=260).contains(&left), "{left}");
    let mut stick = ItemStack::of(
        plank_items::ItemId::from_name("minecraft:stick").unwrap(),
        1,
    );
    assert_eq!(
        hurt_and_break(&mut stick, 1, false, &mut random_source()),
        Durability::Unchanged
    );
}

fn random_source() -> LegacyRandom {
    LegacyRandom::new(3)
}

#[test]
fn mending_repair_with_xp() {
    let mut random = JavaRandom::new(23);
    let mut pickaxe = tool("minecraft:diamond_pickaxe", &[("mending", 1)]);
    pickaxe.set(ComponentType::DAMAGE, ComponentValue::Int(100));
    // S6: an orb of 5 repairs 10.
    assert_eq!(repair_with_xp(&pickaxe, 5, &mut random), 10);
    assert_eq!(repair_with_xp(&pickaxe, 1, &mut random), 2);
    assert!(has_effect(&pickaxe, "repair_with_xp"));
    let plain = tool("minecraft:diamond_pickaxe", &[("unbreaking", 3)]);
    assert_eq!(repair_with_xp(&plain, 5, &mut random), 0);
    assert!(!has_effect(&plain, "repair_with_xp"));
}

fn state(name: &str) -> u16 {
    plank_data::blocks::default_state(name).unwrap()
}

fn walker(on_ground: bool, pos: Vec3) -> EntityFacts {
    let mut facts = EntityFacts::at(EntityRef::Player(1), pos);
    facts.on_ground = on_ground;
    facts.player = Some(PlayerFactsPart {
        game_mode: GameMode::Survival,
        food_level: 20,
        saturation: 5.0,
        experience_level: 0,
        input: crate::entity::riding::RideInput::default(),
    });
    facts
}

#[test]
fn frost_walker_replace_disk() {
    let mut world = MemoryWorld::new();
    let water = state("minecraft:water");
    for x in -8..=8 {
        for z in -8..=8 {
            world.put(BlockPos::new(x, 63, z), water);
        }
    }
    // A block above one water cell: that cell is not frozen.
    world.put(BlockPos::new(2, 64, 0), state("minecraft:stone"));
    let boots = equipment(vec![(
        EquipmentSlot::Feet,
        tool("minecraft:diamond_boots", &[("frost_walker", 2)]),
    )]);
    let mut random = JavaRandom::new(29);
    let mut level = JavaRandom::new(29);
    let mut lifted = LocationEffectState::default();
    // In the air: nothing.
    let out = run_location_changed(
        &mut world,
        &walker(false, Vec3::new(0.5, 64.0, 0.5)),
        &boots,
        &mut lifted,
        &mut level,
        &mut random,
    );
    assert!(out.is_empty());
    assert_eq!(world.state(BlockPos::new(0, 63, 0)), water);
    // On the ground at (0.5, 64, 0.5): radius 4 (Frost Walker II).
    let mut active = LocationEffectState::default();
    let out = run_location_changed(
        &mut world,
        &walker(true, Vec3::new(0.5, 64.0, 0.5)),
        &boots,
        &mut active,
        &mut level,
        &mut random,
    );
    assert!(out.is_empty());
    let frosted = state("minecraft:frosted_ice");
    let mut count = 0;
    for x in -8..=8 {
        for z in -8..=8 {
            let at = BlockPos::new(x, 63, z);
            let dx = f64::from(x) + 0.5 - 0.5;
            let dz = f64::from(z) + 0.5 - 0.5;
            let inside = dx * dx + dz * dz < 16.0 && (x, z) != (2, 0);
            let placed = world.state(at) == frosted;
            assert_eq!(placed, inside, "{at:?}");
            count += usize::from(placed);
        }
    }
    assert_eq!(count, 44);
}

/// Frost Walker's `replace_disk` carries `trigger_game_event: block_place`: every block
/// it replaces emits that game event at the block centre, by the walking entity.
#[test]
fn frost_walker_emits_block_place_per_replaced_block() {
    use crate::world::game_event::{GameEvent, GameEventContext};

    let mut world = MemoryWorld::new();
    let water = state("minecraft:water");
    for x in -8..=8 {
        for z in -8..=8 {
            world.put(BlockPos::new(x, 63, z), water);
        }
    }
    world.listen(BlockPos::new(0, 63, 0), 16);
    let boots = equipment(vec![(
        EquipmentSlot::Feet,
        tool("minecraft:diamond_boots", &[("frost_walker", 2)]),
    )]);
    let mut random = JavaRandom::new(29);
    let mut level = JavaRandom::new(29);
    let mut active = LocationEffectState::default();
    run_location_changed(
        &mut world,
        &walker(true, Vec3::new(0.5, 64.0, 0.5)),
        &boots,
        &mut active,
        &mut level,
        &mut random,
    );
    let frosted = state("minecraft:frosted_ice");
    let mut expected: Vec<Vec3> = Vec::new();
    for x in -8..=8 {
        for z in -8..=8 {
            if world.state(BlockPos::new(x, 63, z)) == frosted {
                expected.push(Vec3::new(f64::from(x) + 0.5, 63.5, f64::from(z) + 0.5));
            }
        }
    }
    assert_eq!(expected.len(), 45);
    let posts = world.take_game_events();
    assert_eq!(posts.len(), expected.len(), "{posts:?}");
    let mut origins: Vec<Vec3> = posts.iter().map(|post| post.origin).collect();
    origins.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.z.total_cmp(&b.z)));
    expected.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.z.total_cmp(&b.z)));
    assert_eq!(origins, expected);
    assert!(posts.iter().all(|post| post.event == GameEvent::BLOCK_PLACE
        && post.context == GameEventContext::of(EntityRef::Player(1))));
}

#[test]
fn soul_speed_attribute_and_boot_damage() {
    let mut world = MemoryWorld::new();
    for x in -2..=2 {
        for z in -2..=2 {
            world.put(BlockPos::new(x, 63, z), state("minecraft:soul_sand"));
            world.put(BlockPos::new(x + 10, 63, z), state("minecraft:stone"));
        }
    }
    let mut boots_stack = tool("minecraft:diamond_boots", &[("soul_speed", 3)]);
    boots_stack.set(ComponentType::DAMAGE, ComponentValue::Int(0));
    let boots = equipment(vec![(EquipmentSlot::Feet, boots_stack.clone())]);
    let on_sand = walker(true, Vec3::new(0.5, 63.875, 0.5));
    let mut state = LocationEffectState::default();
    let mut random = JavaRandom::new(31);
    let mut level = JavaRandom::new(31);
    let first = run_location_changed(
        &mut world,
        &on_sand,
        &boots,
        &mut state,
        &mut level,
        &mut random,
    );
    let adds: Vec<_> = first
        .iter()
        .filter_map(|o| match o {
            EnchantOutcome::AddModifier {
                attribute,
                modifier,
            } => Some((attribute.clone(), modifier.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(adds.len(), 2, "{first:?}");
    assert_eq!(adds[0].0, "minecraft:movement_speed");
    assert_eq!(adds[0].1.id, "minecraft:enchantment.soul_speed/feet");
    assert!((adds[0].1.amount - 0.0615).abs() < 1e-6);
    assert_eq!(adds[1].0, "minecraft:movement_efficiency");
    assert_eq!(adds[1].1.amount, 1.0);
    // Staying on soul sand adds nothing again; the boots take 1 with chance 0.04 (the data's
    // `enchantment_level` amount is a constant, whatever the level).
    let mut damage = 0;
    let moves = 3000;
    for _ in 0..moves {
        for outcome in run_location_changed(
            &mut world,
            &on_sand,
            &boots,
            &mut state,
            &mut level,
            &mut random,
        ) {
            match outcome {
                EnchantOutcome::ItemDamage { slot, amount } => {
                    assert_eq!((slot, amount), (EquipmentSlot::Feet, 1));
                    damage += 1;
                }
                other => panic!("{other:?}"),
            }
        }
    }
    let rate = f64::from(damage) / f64::from(moves);
    assert!((0.025..0.055).contains(&rate), "{rate}");
    // Onto stone: both modifiers removed.
    let on_stone = walker(true, Vec3::new(10.5, 64.0, 0.5));
    let left = run_location_changed(
        &mut world,
        &on_stone,
        &boots,
        &mut state,
        &mut level,
        &mut random,
    );
    let removed: Vec<_> = left
        .iter()
        .filter_map(|o| match o {
            EnchantOutcome::RemoveModifier { attribute, .. } => Some(attribute.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        removed,
        ["minecraft:movement_speed", "minecraft:movement_efficiency"]
    );
    assert!(state.is_empty());
    // Taking the boots off while active removes the modifiers too.
    run_location_changed(
        &mut world,
        &on_sand,
        &boots,
        &mut state,
        &mut level,
        &mut random,
    );
    assert!(!state.is_empty());
    let stopped = stop_location_based_effects(EquipmentSlot::Feet, &boots_stack, &mut state);
    assert_eq!(stopped.len(), 2);
    assert!(state.is_empty());
}

/// Soul Speed's tick `spawn_particles`: the fields decode and the apply draws in the
/// official order (`SpawnParticlesEffect.apply`): the horizontal position in the bounding
/// box (`nextDouble`), the vertical entity position (no draw), the horizontal again, then
/// the velocity bases and the speed (all constant here, so no draws). One soul particle
/// with count 0 and the movement-scaled velocity.
#[test]
fn soul_speed_spawns_soul_particles() {
    let mut world = MemoryWorld::new();
    for x in -2..=2 {
        for z in -2..=2 {
            world.put(BlockPos::new(x, 63, z), state("minecraft:soul_sand"));
        }
    }
    let boots = equipment(vec![(
        EquipmentSlot::Feet,
        tool("minecraft:diamond_boots", &[("soul_speed", 3)]),
    )]);
    let pos = Vec3::new(0.5, 63.875, 0.5);
    let mut facts = walker(true, pos);
    facts.known_movement = Vec3::new(0.1, 0.02, -0.05);
    facts.tick_count = 5;
    facts.bb_width = 0.6;
    facts.bb_height = 1.8;
    // The twin walks the official draws: x in the box, z in the box (y is the entity
    // position plus its offset, the velocity bases and the speed are constants).
    let mut twin = JavaRandom::new(53);
    let x = pos.x + (twin.next_double() - 0.5) * f64::from(0.6_f32);
    let z = pos.z + (twin.next_double() - 0.5) * f64::from(0.6_f32);
    let mut random = JavaRandom::new(53);
    // The requirements draw from the level random: the sound entry's `random_chance` is
    // its only draw here (the particle entry's requirements draw nothing), while the
    // particle draws above come from the entity random.
    let mut level = JavaRandom::new(54);
    let mut level_twin = JavaRandom::new(54);
    level_twin.next_float();
    let outcomes =
        super::location::run_tick_effects(&mut world, &facts, &boots, &mut level, &mut random);
    assert_eq!(level.next_long(), level_twin.next_long());
    let particles: Vec<_> = outcomes
        .iter()
        .filter_map(|outcome| match outcome {
            EnchantOutcome::Particles {
                particle,
                pos,
                velocity,
                speed,
            } => Some((*particle, *pos, *velocity, *speed)),
            _ => None,
        })
        .collect();
    let soul = plank_items::registry::id_of("minecraft:particle_type", "minecraft:soul").unwrap();
    assert_eq!(
        particles,
        [(
            crate::world::events::Particle::Simple(soul),
            [x, pos.y + f64::from(0.1_f32), z],
            [-0.02, 0.1, 0.01],
            1.0,
        )],
        "{outcomes:?}"
    );
    // An entity-position source with a scale other than 1 is refused at decode.
    let bad = json!({
        "type": "minecraft:spawn_particles",
        "particle": {"type": "minecraft:soul"},
        "horizontal_position": {"type": "entity_position", "scale": 2.0},
        "vertical_position": {"type": "entity_position"},
        "horizontal_velocity": {},
        "vertical_velocity": {},
    });
    assert!(super::effects::EntityEffect::decode(&bad).is_err());
}

/// `MovementPredicate.matches(Entity, …)` scales the known movement by 20 (blocks per
/// second) before the speed checks: Soul Speed's `horizontal_speed min 1e-5` passes
/// at 6e-7 blocks per tick (1.2e-5 per second) and fails at 4e-7 (8e-6 per second).
#[test]
fn movement_predicate_scales_by_twenty() {
    let mut world = MemoryWorld::new();
    for x in -2..=2 {
        for z in -2..=2 {
            world.put(BlockPos::new(x, 63, z), state("minecraft:soul_sand"));
        }
    }
    let boots = equipment(vec![(
        EquipmentSlot::Feet,
        tool("minecraft:diamond_boots", &[("soul_speed", 3)]),
    )]);
    let mut run = |per_tick: f64| {
        let mut facts = walker(true, Vec3::new(0.5, 63.875, 0.5));
        facts.known_movement = Vec3::new(per_tick, 0.0, 0.0);
        facts.tick_count = 5;
        let mut random = JavaRandom::new(53);
        let mut level = JavaRandom::new(54);
        super::location::run_tick_effects(&mut world, &facts, &boots, &mut level, &mut random)
            .iter()
            .filter(|outcome| matches!(outcome, EnchantOutcome::Particles { .. }))
            .count()
    };
    assert_eq!(run(6.0e-7), 1, "1.2e-5 per second clears the 1e-5 minimum");
    assert_eq!(run(4.0e-7), 0, "8e-6 per second stays below it");
}

/// `replace_block` and `set_block_properties` (`EnchantmentEntityEffect.apply`): the
/// block at the affected position plus the offset is replaced when the predicate passes
/// (then the trigger game event is emitted at the block centre by the entity), and a
/// property map is applied to the block there (unknown or invalid entries leave it
/// unchanged, and an unchanged block sets and emits nothing).
#[test]
fn replace_block_and_set_block_properties_apply() {
    use crate::enchant::effects::EntityEffect;
    use crate::enchant::location::{apply_replace_block, apply_set_block_properties};
    use crate::world::game_event::{GameEvent, GameEventContext};

    let mut world = MemoryWorld::new();
    let at = BlockPos::new(0, 64, 0);
    world.put(at, state("minecraft:stone"));
    world.listen(at, 16);
    let decode = |value: serde_json::Value| EntityEffect::decode(&value).unwrap();
    let replace = decode(json!({
        "type": "minecraft:replace_block",
        "offset": [0, 0, 0],
        "predicate": {"type": "minecraft:matching_blocks", "blocks": "minecraft:stone"},
        "block_state": {"id": "minecraft:glass"},
        "trigger_game_event": "minecraft:block_change",
    }));
    let EntityEffect::ReplaceBlock(effect) = &replace else {
        panic!("{replace:?}");
    };
    apply_replace_block(
        &mut world,
        EntityRef::Player(1),
        Vec3::new(0.5, 64.5, 0.5),
        effect,
    );
    assert_eq!(world.state(at), state("minecraft:glass"));
    assert_eq!(
        world.take_game_events(),
        [crate::world::memory::GameEventPost {
            event: GameEvent::BLOCK_CHANGE,
            origin: Vec3::new(0.5, 64.5, 0.5),
            context: GameEventContext::of(EntityRef::Player(1)),
        }]
    );
    // The predicate no longer passes (the block is glass): nothing changes, nothing emits.
    apply_replace_block(
        &mut world,
        EntityRef::Player(1),
        Vec3::new(0.5, 64.5, 0.5),
        effect,
    );
    assert_eq!(world.state(at), state("minecraft:glass"));
    assert!(world.take_game_events().is_empty());

    // Properties: the water's level becomes 2; an unknown property name is ignored.
    let water_at = BlockPos::new(3, 64, 0);
    let water = state("minecraft:water");
    world.put(water_at, water);
    world.listen(water_at, 16);
    let props = decode(json!({
        "type": "minecraft:set_block_properties",
        "properties": {"level": "2", "nope": "x"},
        "trigger_game_event": "minecraft:block_change",
    }));
    let EntityEffect::SetBlockProperties(effect) = &props else {
        panic!("{props:?}");
    };
    apply_set_block_properties(
        &mut world,
        EntityRef::Player(1),
        Vec3::new(3.5, 64.5, 0.5),
        effect,
    );
    let level2 = crate::blocks::families::state::with(water, "level", "2");
    assert_eq!(world.state(water_at), level2);
    // Both registered listeners are within the event's radius.
    let posts = world.take_game_events();
    assert_eq!(posts.len(), 2, "{posts:?}");
    assert!(
        posts
            .iter()
            .all(|post| post.event == GameEvent::BLOCK_CHANGE
                && post.origin == Vec3::new(3.5, 64.5, 0.5))
    );
    // Applying the same properties again changes nothing and emits nothing.
    apply_set_block_properties(
        &mut world,
        EntityRef::Player(1),
        Vec3::new(3.5, 64.5, 0.5),
        effect,
    );
    assert_eq!(world.state(water_at), level2);
    assert!(world.take_game_events().is_empty());
}

#[test]
fn binding_and_vanishing_flags() {
    let cursed = tool(
        "minecraft:diamond_helmet",
        &[("binding_curse", 1), ("vanishing_curse", 1)],
    );
    assert!(prevents_armor_change(&cursed));
    assert!(prevents_equipment_drop(&cursed));
    let bound = tool("minecraft:diamond_helmet", &[("binding_curse", 1)]);
    assert!(prevents_armor_change(&bound));
    assert!(!prevents_equipment_drop(&bound));
    let plain = tool("minecraft:diamond_helmet", &[("protection", 4)]);
    assert!(!prevents_armor_change(&plain));
    assert!(!prevents_equipment_drop(&plain));
    assert!(!prevents_armor_change(&ItemStack::EMPTY));
}

#[test]
fn conditions_entity_and_damage_source() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let condition = |value: serde_json::Value| decode_effect_condition(&value).unwrap();
    let mut random = JavaRandom::new(37);
    let player = walker(true, Vec3::new(0.0, 64.0, 0.0));
    let stored = EntityFacts::of_ref(EntityRef::Stored(5));
    let hit = melee();
    let ctx =
        |victim: &'static EntityFacts| EffectContext::damage(1, Some(victim), &hit, None, None);
    let player: &'static EntityFacts = Box::leak(Box::new(player));
    let stored: &'static EntityFacts = Box::leak(Box::new(stored));

    let is_player = condition(
        json!({"type": "minecraft:entity_properties", "entity": "this",
        "predicate": {"minecraft:entity_type": "minecraft:player"}}),
    );
    assert!(condition_test(&is_player, &ctx(player), &mut random));
    assert!(!condition_test(&is_player, &ctx(stored), &mut random));
    let undead = condition(
        json!({"type": "minecraft:entity_properties", "entity": "this",
        "predicate": {"minecraft:entity_type": "#minecraft:sensitive_to_smite"}}),
    );
    assert!(!condition_test(&undead, &ctx(player), &mut random));
    // Flags, vehicle and the player sub-predicate.
    let grounded = condition(
        json!({"type": "minecraft:entity_properties", "entity": "this",
        "predicate": {"minecraft:flags": {"is_on_ground": true, "is_flying": false}}}),
    );
    assert!(condition_test(&grounded, &ctx(player), &mut random));
    let riding = condition(
        json!({"type": "minecraft:entity_properties", "entity": "this",
        "predicate": {"minecraft:vehicle": {}}}),
    );
    assert!(!condition_test(&riding, &ctx(player), &mut random));
    let fed = condition(
        json!({"type": "minecraft:entity_properties", "entity": "this",
        "predicate": {"minecraft:type_specific/player": {"food": {"level": {"min": 7}}}}}),
    );
    assert!(condition_test(&fed, &ctx(player), &mut random));
    let creative = condition(
        json!({"type": "minecraft:entity_properties", "entity": "this",
        "predicate": {"minecraft:type_specific/player": {"gamemode": ["creative"]}}}),
    );
    assert!(!condition_test(&creative, &ctx(player), &mut random));
    assert!(!condition_test(&fed, &ctx(stored), &mut random));
    // The attacker of the context.
    let attacker_is_player = condition(json!({"type": "minecraft:entity_properties",
        "entity": "attacker", "predicate": {"minecraft:entity_type": "minecraft:player"}}));
    let attacker = EntityFacts::of_ref(EntityRef::Player(1));
    let with_attacker = EffectContext::damage(1, Some(player), &hit, Some(&attacker), None);
    assert!(condition_test(
        &attacker_is_player,
        &with_attacker,
        &mut random
    ));
    assert!(!condition_test(
        &attacker_is_player,
        &ctx(player),
        &mut random
    ));
    // Damage source properties: tags and directness.
    let direct = condition(json!({"type": "minecraft:damage_source_properties",
        "predicate": {"is_direct": true}}));
    assert!(condition_test(&direct, &ctx(player), &mut random));
    let fall = condition(
        json!({"type": "minecraft:damage_source_properties", "predicate": {
        "tags": [{"id": "#minecraft:is_fall", "expected": true},
                 {"id": "#minecraft:bypasses_invulnerability", "expected": false}]}}),
    );
    assert!(!condition_test(&fall, &ctx(player), &mut random));
    let falling = source("minecraft:fall");
    let fall_ctx = EffectContext::damage(1, Some(player), &falling, None, None);
    assert!(condition_test(&fall, &fall_ctx, &mut random));
    assert!(!condition_test(&direct, &fall_ctx, &mut random) || falling.causing == falling.direct);
    // Inverted, any_of and the enchantment-level chance.
    let never = condition(json!({"type": "minecraft:random_chance",
        "chance": {"type": "minecraft:enchantment_level", "amount": 0.0}}));
    assert!(!condition_test(&never, &ctx(player), &mut random));
    let always = condition(json!({"type": "minecraft:inverted", "term": {
        "type": "minecraft:random_chance", "chance": 0.0}}));
    assert!(condition_test(&always, &ctx(player), &mut random));
    let either = condition(json!({"type": "minecraft:any_of", "terms": [
        {"type": "minecraft:entity_properties", "entity": "this",
         "predicate": {"minecraft:vehicle": {}}},
        {"type": "minecraft:enchantment_active_check", "active": true}]}));
    assert!(!condition_test(&either, &ctx(player), &mut random));
    let mut located = EffectContext::new(1);
    located.active = Some(true);
    assert!(condition_test(&either, &located, &mut random));
    // Unknown condition types fail decoding.
    assert!(decode_effect_condition(&json!({"type": "minecraft:nonsense"})).is_err());
}

/// Frost Walker freezes water sources only: 26.3 names the `water` fluid type, 26.4 asks for
/// the `source` state of the fluid.
fn frost_walker_leaves_flowing_water(version: plank_data::GameVersion) {
    plank_data::game_data::with_version(version, || {
        let mut world = MemoryWorld::new();
        let source = state("minecraft:water");
        let flowing = plank_data::blocks::block("minecraft:water")
            .unwrap()
            .state_with(&[("level", "1")])
            .unwrap();
        let (still_at, flowing_at) = (BlockPos::new(1, 63, 0), BlockPos::new(-1, 63, 0));
        world.put(still_at, source);
        world.put(flowing_at, flowing);
        let boots = equipment(vec![(
            EquipmentSlot::Feet,
            tool("minecraft:diamond_boots", &[("frost_walker", 2)]),
        )]);
        run_location_changed(
            &mut world,
            &walker(true, Vec3::new(0.5, 64.0, 0.5)),
            &boots,
            &mut LocationEffectState::default(),
            &mut JavaRandom::new(29),
            &mut JavaRandom::new(29),
        );
        assert_eq!(
            world.state(still_at),
            state("minecraft:frosted_ice"),
            "{version}: the source freezes"
        );
        assert_eq!(
            world.state(flowing_at),
            flowing,
            "{version}: flowing water stays"
        );
    });
}

#[test]
fn frost_walker_leaves_flowing_water_in_26_3() {
    frost_walker_leaves_flowing_water(plank_data::GameVersion::V26_3);
}

#[test]
fn frost_walker_leaves_flowing_water_in_26_4() {
    frost_walker_leaves_flowing_water(plank_data::GameVersion::V26_4);
}

/// MV-B2: in 26.4 a mob's `replace_disk` (Frost Walker on the sulfur cube's body item) is
/// skipped when `mob_griefing` is off; a player's and an armor stand's still run, and 26.3
/// never checks. The facts come from the world (`facts_from_world`), as the server builds them.
#[test]
fn mv_b2_replace_disk_obeys_mob_griefing_for_mobs_in_26_4() {
    use plank_data::{GameVersion, game_data};

    // `None`: an armor stand (a stored living entity that is not a Mob).
    let run = |mob_name: Option<&str>, griefing: bool| {
        let mut world = MemoryWorld::new();
        let water = state("minecraft:water");
        for x in -8..=8 {
            for z in -8..=8 {
                world.put(BlockPos::new(x, 63, z), water);
            }
        }
        world.context().rules.mob_griefing = griefing;
        let at = Vec3::new(0.5, 64.0, 0.5);
        let id = if let Some(name) = mob_name {
            world.add_mob(name, at)
        } else {
            let raw = crate::entity::static_entity::armor_stand::new_raw(at, 0.0, None);
            crate::entity::static_entity::place::spawn(&mut world, raw).unwrap()
        };
        world.context().entities.get_mut(id).unwrap().base.on_ground = true;
        let facts =
            crate::enchant::location::facts_from_world(&world, EntityRef::Stored(id)).unwrap();
        let boots = equipment(vec![(
            EquipmentSlot::Feet,
            tool("minecraft:diamond_boots", &[("frost_walker", 2)]),
        )]);
        let mut random = JavaRandom::new(29);
        let mut level = JavaRandom::new(29);
        let mut active = LocationEffectState::default();
        run_location_changed(
            &mut world,
            &facts,
            &boots,
            &mut active,
            &mut level,
            &mut random,
        );
        world.state(BlockPos::new(0, 63, 0)) == state("minecraft:frosted_ice")
    };

    // 26.3: the mob freezes the water whatever the rule.
    assert!(run(Some("minecraft:cow"), false));
    game_data::with_version(GameVersion::V26_4, || {
        assert!(!run(Some("minecraft:cow"), false), "a mob, griefing off");
        assert!(run(Some("minecraft:cow"), true), "a mob, griefing on");
        assert!(run(None, false), "an armor stand is not a Mob");
    });
}

/// `EnchantmentHelper.processEquipmentDropChance`: the victim's equipment runs first
/// (its `enchanted: victim` effects), then the attacker's, and only effects whose
/// `affected` is the victim apply. With synthetic effects: victim multiply x2, then
/// attacker add 0.03, on a 0.085 base: 0.085 x 2 + 0.03 = 0.20; the victim-side
/// multiply aimed at the attacker is ignored.
#[test]
fn equipment_drop_chance_victim_first_and_affected_victim_only() {
    fn synthetic(id: u32, drops: &str) -> super::registry::Enchantment {
        let json = format!(
            r#"{{"max_level":1,"slots":["any"],"supported_items":"minecraft:stick","effects":{{"minecraft:equipment_drops":[{drops}]}}}}"#
        );
        super::registry::Enchantment::decode(id, "minecraft:test", &json).unwrap()
    }
    let victim_times_two = synthetic(
        900,
        r#"{"enchanted":"victim","affected":"victim","effect":{"type":"minecraft:multiply","factor":2.0}}"#,
    );
    let victim_wrong_target = synthetic(
        901,
        r#"{"enchanted":"victim","affected":"attacker","effect":{"type":"minecraft:multiply","factor":10.0}}"#,
    );
    let attacker_add = synthetic(
        902,
        r#"{"enchanted":"attacker","affected":"victim","effect":{"type":"minecraft:add","value":0.03}}"#,
    );
    let victim_items = vec![
        (EquipmentSlot::Chest, &victim_times_two, 1),
        (EquipmentSlot::Legs, &victim_wrong_target, 1),
    ];
    let attacker_items = vec![(EquipmentSlot::Mainhand, &attacker_add, 1)];
    let victim = EntityFacts::of_ref(EntityRef::Player(2));
    let attacker = EntityFacts::of_ref(EntityRef::Player(1));
    let source = melee();
    let mut random = JavaRandom::new(0);
    let chance = equipment_drop_chance_from(
        0.085,
        &victim_items,
        Some(&attacker_items),
        &victim,
        Some(&attacker),
        Some(&attacker),
        &source,
        &mut random,
    );
    assert!((chance - 0.20).abs() < 1e-6, "{chance}");
}
