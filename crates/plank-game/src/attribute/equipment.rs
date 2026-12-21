//! Equipment attribute modifiers (M10 design D21): the item's `attribute_modifiers` per slot
//! group, applied on `detectEquipmentUpdates` (and at packet time after actions, Paper's
//! `update-equipment-on-player-actions`), plus the enchantments' `attributes` effects per
//! slot (D34, evaluated by [`crate::enchant::attribute_modifiers`]).

use plank_items::components::attribute::{AttributeOperation, EquipmentSlotGroup};
use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ComponentType, ComponentValue, ItemStack};

use super::map::AttributeMap;
use super::{AttributeModifier, Operation};

/// `EquipmentSlotGroup.test`: whether a modifier of `group` is active in `slot`.
pub fn slot_group_matches(group: EquipmentSlotGroup, slot: EquipmentSlot) -> bool {
    use EquipmentSlot as S;
    use EquipmentSlotGroup as G;
    match group {
        G::Any => true,
        G::Mainhand => slot == S::Mainhand,
        G::Offhand => slot == S::Offhand,
        G::Hand => matches!(slot, S::Mainhand | S::Offhand),
        G::Feet => slot == S::Feet,
        G::Legs => slot == S::Legs,
        G::Chest => slot == S::Chest,
        G::Head => slot == S::Head,
        // `EquipmentSlot.isArmor`: the humanoid armor slots and the animal BODY slot.
        G::Armor => matches!(slot, S::Feet | S::Legs | S::Chest | S::Head | S::Body),
        G::Body => slot == S::Body,
        G::Saddle => slot == S::Saddle,
    }
}

const fn operation(operation: AttributeOperation) -> Operation {
    match operation {
        AttributeOperation::AddValue => Operation::AddValue,
        AttributeOperation::AddMultipliedBase => Operation::AddMultipliedBase,
        AttributeOperation::AddMultipliedTotal => Operation::AddMultipliedTotal,
    }
}

/// The modifiers `stack` gives in `slot`, as `(attribute key, modifier)` pairs
/// (`ItemStack.forEachModifier`): the `attribute_modifiers` entries of the slot's groups in
/// the component's order, then the enchantments' `attributes` effects.
pub fn modifiers(stack: &ItemStack, slot: EquipmentSlot) -> Vec<(String, AttributeModifier)> {
    if stack.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<(String, AttributeModifier)> =
        match stack.get(ComponentType::ATTRIBUTE_MODIFIERS) {
            Some(ComponentValue::AttributeModifiers(entries)) => entries
                .iter()
                .filter(|entry| slot_group_matches(entry.slot, slot))
                .map(|entry| {
                    (
                        entry.attribute.name().to_owned(),
                        AttributeModifier::new(
                            entry.id.as_str(),
                            entry.amount,
                            operation(entry.operation),
                        ),
                    )
                })
                .collect(),
            _ => Vec::new(),
        };
    out.extend(crate::enchant::attribute_modifiers(stack, slot));
    out
}

/// `ItemStack.isBroken`: a damageable stack whose damage reached its maximum.
pub fn is_broken(stack: &ItemStack) -> bool {
    !stack.is_empty()
        && !stack.has(ComponentType::UNBREAKABLE)
        && stack.max_damage().is_some_and(|max| stack.damage() >= max)
}

/// One changed equipment slot of `collectEquipmentChanges`: the old stack's modifiers are
/// removed, then the new stack's are added (each replacing the one with its id), unless the
/// new stack is empty or broken. Every instance touched becomes dirty, so a held weapon whose
/// damage changed re-sends its `attack_speed` (S16, S19).
pub fn apply_change(map: &mut AttributeMap, slot: EquipmentSlot, old: &ItemStack, new: &ItemStack) {
    if !old.is_empty() {
        map.remove_modifiers(&modifiers(old, slot));
    }
    if !new.is_empty() && !is_broken(new) {
        map.add_transient_modifiers(&modifiers(new, slot));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use plank_items::ItemId;
    use plank_items::components::attribute::{AttributeDisplay, AttributeEntry};
    use plank_items::registry::Ref;
    use plank_types::Identifier;

    use super::super::definitions::names;
    use super::*;

    fn item(name: &str) -> ItemStack {
        plank_mojang::testing::install_registries().expect("official server jar");
        ItemStack::of(ItemId::from_name(name).unwrap(), 1)
    }

    fn entry(attribute: &str, id: &str, amount: f64, slot: EquipmentSlotGroup) -> AttributeEntry {
        AttributeEntry {
            attribute: Ref::from_name(attribute).unwrap(),
            id: Identifier::parse(id).unwrap(),
            amount,
            operation: AttributeOperation::AddValue,
            slot,
            display: AttributeDisplay::Default,
        }
    }

    fn with_modifiers(name: &str, entries: Vec<AttributeEntry>) -> ItemStack {
        let mut stack = item(name);
        stack.set(
            ComponentType::ATTRIBUTE_MODIFIERS,
            ComponentValue::AttributeModifiers(Arc::new(entries)),
        );
        stack
    }

    #[test]
    fn equipment_slot_groups() {
        let stick = with_modifiers(
            "minecraft:stick",
            vec![
                entry(names::ARMOR, "t:main", 1.0, EquipmentSlotGroup::Mainhand),
                entry(names::ARMOR, "t:armor", 2.0, EquipmentSlotGroup::Armor),
                entry(names::ARMOR, "t:any", 4.0, EquipmentSlotGroup::Any),
                entry(names::ARMOR, "t:hand", 8.0, EquipmentSlotGroup::Hand),
                entry(names::ARMOR, "t:body", 16.0, EquipmentSlotGroup::Body),
            ],
        );
        let ids = |slot| -> Vec<String> {
            modifiers(&stick, slot)
                .into_iter()
                .map(|(_, m)| m.id)
                .collect()
        };
        assert_eq!(ids(EquipmentSlot::Mainhand), ["t:main", "t:any", "t:hand"]);
        assert_eq!(ids(EquipmentSlot::Offhand), ["t:any", "t:hand"]);
        assert_eq!(ids(EquipmentSlot::Head), ["t:armor", "t:any"]);
        assert_eq!(ids(EquipmentSlot::Feet), ["t:armor", "t:any"]);
        // `armor` is `EquipmentSlot.isArmor`: humanoid armor and the animal BODY slot.
        assert_eq!(ids(EquipmentSlot::Body), ["t:armor", "t:any", "t:body"]);
        assert_eq!(ids(EquipmentSlot::Saddle), ["t:any"]);
        assert!(modifiers(&ItemStack::EMPTY, EquipmentSlot::Mainhand).is_empty());
    }

    #[test]
    fn sword_attack_speed_sync() {
        let sword = item("minecraft:diamond_sword");
        let mut map = AttributeMap::for_player();
        apply_change(&mut map, EquipmentSlot::Mainhand, &ItemStack::EMPTY, &sword);
        // S19: attack_speed base 4 with base_attack_speed −2.4 (an f32 widened); attack
        // damage changes too but is never synced.
        assert_eq!(map.take_dirty(), ["minecraft:attack_speed"]);
        let speed = map.instance(names::ATTACK_SPEED).unwrap();
        assert_eq!(speed.base, 4.0);
        let base = speed.modifier("minecraft:base_attack_speed").unwrap();
        // -2.4000000953674316: the f32 widened.
        assert_eq!(base.amount, f64::from(-2.4_f32));
        assert_eq!(base.operation, Operation::AddValue);
        assert_eq!(map.value(names::ATTACK_DAMAGE), 7.0);
        assert!((map.value(names::ATTACK_SPEED) - 1.6).abs() < 1e-6);
        // A durability hit is a changed stack: the modifier is removed and re-added.
        let mut damaged = sword.clone();
        damaged.set(ComponentType::DAMAGE, ComponentValue::Int(1));
        apply_change(&mut map, EquipmentSlot::Mainhand, &sword, &damaged);
        assert_eq!(map.take_dirty(), ["minecraft:attack_speed"]);
        // Back to an empty hand: an empty modifier list.
        apply_change(
            &mut map,
            EquipmentSlot::Mainhand,
            &damaged,
            &ItemStack::EMPTY,
        );
        assert_eq!(map.take_dirty(), ["minecraft:attack_speed"]);
        assert!(
            map.instance(names::ATTACK_SPEED)
                .unwrap()
                .modifiers
                .is_empty()
        );
        assert_eq!(map.value(names::ATTACK_DAMAGE), 1.0);
        // A sword in the off-hand gives nothing.
        apply_change(&mut map, EquipmentSlot::Offhand, &ItemStack::EMPTY, &sword);
        assert!(map.take_dirty().is_empty());
    }

    #[test]
    fn armor_toughness_from_equipment() {
        let mut map = AttributeMap::for_player();
        apply_change(
            &mut map,
            EquipmentSlot::Chest,
            &ItemStack::EMPTY,
            &item("minecraft:diamond_chestplate"),
        );
        apply_change(
            &mut map,
            EquipmentSlot::Feet,
            &ItemStack::EMPTY,
            &item("minecraft:netherite_boots"),
        );
        // Knockback resistance (netherite) changes too but is not syncable.
        assert_eq!(
            map.take_dirty(),
            ["minecraft:armor", "minecraft:armor_toughness"]
        );
        assert!((map.value(names::KNOCKBACK_RESISTANCE) - 0.1).abs() < 1e-6);
        assert_eq!(map.value(names::ARMOR), 11.0);
        assert_eq!(map.value(names::ARMOR_TOUGHNESS), 5.0);
        let armor = map.instance(names::ARMOR).unwrap();
        let ids: Vec<&str> = armor.modifiers.iter().map(|(m, _)| m.id.as_str()).collect();
        assert_eq!(ids, ["minecraft:armor.chestplate", "minecraft:armor.boots"]);
        // A chestplate in the hand gives no armor.
        let mut hand = AttributeMap::for_player();
        apply_change(
            &mut hand,
            EquipmentSlot::Mainhand,
            &ItemStack::EMPTY,
            &item("minecraft:diamond_chestplate"),
        );
        assert_eq!(hand.value(names::ARMOR), 0.0);
    }

    #[test]
    fn broken_stacks_give_nothing() {
        let mut sword = item("minecraft:diamond_sword");
        let max = sword.max_damage().unwrap();
        sword.set(ComponentType::DAMAGE, ComponentValue::Int(max));
        assert!(is_broken(&sword));
        let mut map = AttributeMap::for_player();
        apply_change(&mut map, EquipmentSlot::Mainhand, &ItemStack::EMPTY, &sword);
        assert_eq!(map.value(names::ATTACK_DAMAGE), 1.0);
    }

    #[test]
    fn enchantment_attributes_per_slot() {
        // The enchantments' `attributes` effects come from the enchantment evaluator (EN, W1);
        // until it lands, an enchanted stack gives only its own modifiers.
        let sword = item("minecraft:diamond_sword");
        let from_enchantments =
            crate::enchant::attribute_modifiers(&sword, EquipmentSlot::Mainhand);
        let all = modifiers(&sword, EquipmentSlot::Mainhand);
        assert_eq!(all.len(), 2 + from_enchantments.len());
        assert!(all.ends_with(&from_enchantments));
    }
}
